//! What the daemon listens on (`listen-target.ts`): an address, a Unix socket or a Windows
//! named pipe.
//!
//! A client on a socket or pipe has no address. It is on this machine and passed the file's
//! permissions, so it counts as a loopback client: every handler sees [`LOCAL_PEER`]. What
//! needs an address to give out (links to pair with, dev server and hook URLs) is left out
//! there, as in 1.7.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

/// The caller's address for connections that have none.
const LOCAL_PEER: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// A host name or IP address (without brackets), and a port.
    Tcp(String, u16),
    Socket(PathBuf),
    Pipe(String),
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Target::Tcp(host, port) if host.contains(':') => write!(f, "[{host}]:{port}"),
            Target::Tcp(host, port) => write!(f, "{host}:{port}"),
            Target::Socket(path) => write!(f, "{}", path.display()),
            Target::Pipe(path) => f.write_str(path),
        }
    }
}

impl Target {
    /// `host:port`, a bare port (every interface), `unix://` or an absolute path, or
    /// `pipe://` or `\\.\pipe\`.
    pub fn parse(value: &str) -> anyhow::Result<Self> {
        let value = value.trim();
        if value.starts_with(r"\\.\pipe\") {
            return Ok(Target::Pipe(value.into()));
        }
        if let Some(name) = value.strip_prefix("pipe://") {
            return Ok(Target::Pipe(name.into()));
        }
        let path = value
            .strip_prefix("unix://")
            .or(value.starts_with(['/', '~']).then_some(value));
        if let Some(path) = path {
            anyhow::ensure!(!path.is_empty(), "the listen address {value:?} has no path");
            let path = match path.strip_prefix("~/") {
                Some(rest) => PathBuf::from(crate::agents::user_home()).join(rest),
                None => PathBuf::from(path),
            };
            return Ok(Target::Socket(path));
        }
        if let Ok(port) = value.parse::<u16>() {
            return Ok(Target::Tcp("0.0.0.0".into(), port));
        }
        let (host, port) = value.rsplit_once(':').ok_or_else(|| {
            anyhow::anyhow!(
                "the listen address must be host:port, a port or a socket path, got {value:?}"
            )
        })?;
        anyhow::ensure!(
            !port.starts_with(['\\', '/']),
            "a Windows path is not a listen address: {value:?}"
        );
        let port: u16 = port
            .parse()
            .map_err(|_| anyhow::anyhow!("the listen address has a non-numeric port: {value:?}"))?;
        let host = match host.trim_matches(|c| c == '[' || c == ']') {
            "" => "0.0.0.0",
            "localhost" => "127.0.0.1",
            host => host,
        };
        Ok(Target::Tcp(host.into(), port))
    }

    pub fn port(&self) -> Option<u16> {
        match self {
            Target::Tcp(_, port) => Some(*port),
            _ => None,
        }
    }

    /// Opens it. A service (`retry`) waits for one that is taken, for an address that is not up
    /// yet or a name that does not resolve yet, as Node's supervisor does: from `delay`,
    /// doubling up to 30 seconds.
    pub async fn bind(&self, retry: bool, mut delay: Duration) -> anyhow::Result<Listener> {
        use std::io::ErrorKind::{AddrInUse, AddrNotAvailable};
        loop {
            let (error, passing) = match self.open().await {
                Ok(listener) => return Ok(listener),
                Err(Failed::Name(error)) => (error, true),
                Err(Failed::Bind(error)) => {
                    let passing = matches!(error.kind(), AddrInUse | AddrNotAvailable);
                    (error, passing)
                }
            };
            if !(retry && passing) {
                tracing::error!(listen = %self, %error, "cannot listen");
                anyhow::bail!("cannot listen on {self}: {error}");
            }
            tracing::error!(listen = %self, %error, ?delay, "cannot listen; trying again after a delay");
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    }

    async fn open(&self) -> Result<Listener, Failed> {
        match self {
            Target::Tcp(host, port) => {
                let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), *port))
                    .await
                    .map_err(Failed::Name)?
                    .collect();
                let bound = tokio::net::TcpListener::bind(&addrs[..]).await;
                Ok(Listener::Tcp(bound.map_err(Failed::Bind)?))
            }
            #[cfg(unix)]
            Target::Socket(path) => {
                let bound = socket::open(path).await;
                Ok(Listener::Local(bound.map_err(Failed::Bind)?))
            }
            #[cfg(windows)]
            Target::Pipe(name) => {
                let bound = pipe::open(name);
                Ok(Listener::Local(bound.map_err(Failed::Bind)?))
            }
            #[cfg(unix)]
            Target::Pipe(_) => Err(unsupported("Named pipes exist only on Windows")),
            #[cfg(windows)]
            Target::Socket(_) => Err(unsupported("Use a named pipe (pipe://) on Windows")),
        }
    }
}

enum Failed {
    /// The host name did not resolve.
    Name(std::io::Error),
    Bind(std::io::Error),
}

fn unsupported(message: &str) -> Failed {
    let kind = std::io::ErrorKind::Unsupported;
    Failed::Bind(std::io::Error::new(kind, message.to_string()))
}

#[cfg(unix)]
use socket::Local;

#[cfg(windows)]
use pipe::Local;

pub enum Listener {
    Tcp(tokio::net::TcpListener),
    Local(Local),
}

impl Listener {
    /// The address it got; None for a socket or pipe.
    pub fn address(&self) -> std::io::Result<Option<SocketAddr>> {
        match self {
            Listener::Tcp(listener) => listener.local_addr().map(Some),
            Listener::Local(_) => Ok(None),
        }
    }
}

#[cfg(unix)]
mod socket {
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    use tokio::net::{UnixListener, UnixStream};

    /// A listening Unix socket. Its file goes when the daemon does.
    pub struct Local {
        listener: UnixListener,
        path: PathBuf,
        file: (u64, u64),
    }

    fn file_id(path: &Path) -> std::io::Result<(u64, u64)> {
        let meta = std::fs::symlink_metadata(path)?;
        Ok((meta.dev(), meta.ino()))
    }

    /// Listens on `path`, which only this user can open. A socket nobody answers on is what a
    /// daemon that was killed left behind, and is replaced; anything else there is kept.
    pub async fn open(path: &Path) -> std::io::Result<Local> {
        use std::io::{Error, ErrorKind};
        match std::fs::symlink_metadata(path) {
            Ok(meta) if !meta.file_type().is_socket() => {
                let message = "there is a file at that path that is not a socket";
                return Err(Error::new(ErrorKind::AlreadyExists, message));
            }
            Ok(_) => match UnixStream::connect(path).await {
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => std::fs::remove_file(path)?,
                Err(e) => return Err(e),
                Ok(_) => return Err(ErrorKind::AddrInUse.into()),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let socket = tokio::net::UnixSocket::new_stream()?;
        socket.bind(path)?;
        // Nobody can connect before `listen`, so there is no moment it is open to others.
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Local {
            listener: socket.listen(1024)?,
            path: path.to_path_buf(),
            file: file_id(path)?,
        })
    }

    impl Local {
        pub async fn accept(&mut self) -> std::io::Result<UnixStream> {
            self.listener.accept().await.map(|(stream, _)| stream)
        }
    }

    impl Drop for Local {
        fn drop(&mut self) {
            // Not one that another daemon has put there since.
            if file_id(&self.path).is_ok_and(|file| file == self.file) {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

#[cfg(windows)]
mod pipe {
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    /// A named pipe: the instance the next client gets. With the default security only this
    /// user, administrators and the system may write to it, and nobody over the network.
    pub struct Local {
        name: String,
        next: NamedPipeServer,
    }

    pub fn open(name: &str) -> std::io::Result<Local> {
        let next = ServerOptions::new()
            // Fails when another process already serves this name.
            .first_pipe_instance(true)
            .create(name)?;
        Ok(Local {
            name: name.to_string(),
            next,
        })
    }

    impl Local {
        pub async fn accept(&mut self) -> std::io::Result<NamedPipeServer> {
            self.next.connect().await?;
            let next = ServerOptions::new().create(&self.name)?;
            Ok(std::mem::replace(&mut self.next, next))
        }
    }
}

/// Serves `app` until `stop` ends, then waits for requests that are still being answered.
pub async fn serve(
    listener: Listener,
    app: axum::Router,
    stop: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let mut local = match listener {
        Listener::Tcp(listener) => {
            let app = app.into_make_service_with_connect_info::<SocketAddr>();
            return axum::serve(listener, app)
                // Small request/response frames: never hold one back waiting for an ACK.
                .tcp_nodelay(true)
                .with_graceful_shutdown(stop)
                .await;
        }
        Listener::Local(local) => local,
    };
    use hyper_util::rt::TokioIo;
    let app = app.layer(axum::Extension(axum::extract::ConnectInfo(LOCAL_PEER)));
    let server = hyper::server::conn::http1::Builder::new();
    let (close, closing) = tokio::sync::watch::channel(());
    let (open, mut all_closed) = tokio::sync::mpsc::channel::<()>(1);
    tokio::pin!(stop);
    loop {
        let stream = tokio::select! {
            _ = &mut stop => break,
            accepted = local.accept() => match accepted {
                Ok(stream) => stream,
                Err(error) => {
                    // Out of file descriptors, mostly: some are given back in time.
                    tracing::error!(%error, "accepting a local connection failed");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
            },
        };
        let service = hyper_util::service::TowerToHyperService::new(app.clone());
        let connection = server.serve_connection(TokioIo::new(stream), service);
        let (mut closing, open) = (closing.clone(), open.clone());
        tokio::spawn(async move {
            let connection = connection.with_upgrades();
            tokio::pin!(connection);
            let ended = tokio::select! {
                ended = &mut connection => ended,
                _ = closing.changed() => {
                    connection.as_mut().graceful_shutdown();
                    connection.await
                }
            };
            if let Err(error) = ended {
                tracing::debug!(%error, "a local connection ended");
            }
            drop(open);
        });
    }
    drop((local, close, open));
    // Ends when every connection has dropped its sender.
    all_closed.recv().await;
    Ok(())
}

/// The sessions this daemon dials into itself (the relay's and a Hub's) need an address. A
/// daemon on a socket or pipe gives them a loopback port that serves nothing else: a request
/// without their marks is refused, and those marks never add trust by themselves.
pub async fn serve_own_dials(app: axum::Router) -> std::io::Result<SocketAddr> {
    use axum::response::IntoResponse;
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = listener.local_addr()?;
    let own_only = |request: axum::extract::Request, next: axum::middleware::Next| async move {
        let marks = [
            crate::proxy::RELAY_SESSION_HEADER,
            crate::proxy::HUB_TICKET_HEADER,
        ];
        let marked = marks.iter().any(|m| request.headers().contains_key(*m));
        if !marked || request.uri().path() != "/ws" {
            return axum::http::StatusCode::NOT_FOUND.into_response();
        }
        next.run(request).await
    };
    let app = app.layer(axum::middleware::from_fn(own_only));
    tokio::spawn(async move {
        let app = app.into_make_service_with_connect_info::<SocketAddr>();
        if let Err(error) = axum::serve(listener, app).tcp_nodelay(true).await {
            tracing::error!(%error, "the daemon's own port closed");
        }
    });
    Ok(addr)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tcp(host: &str, port: u16) -> Target {
        Target::Tcp(host.into(), port)
    }

    #[test]
    fn parses_the_forms_the_node_daemon_accepts() {
        for (text, target, shown) in [
            ("0.0.0.0:9999", tcp("0.0.0.0", 9999), "0.0.0.0:9999"),
            ("9999", tcp("0.0.0.0", 9999), "0.0.0.0:9999"),
            (":9999", tcp("0.0.0.0", 9999), "0.0.0.0:9999"),
            ("localhost:80", tcp("127.0.0.1", 80), "127.0.0.1:80"),
            ("[::1]:9999", tcp("::1", 9999), "[::1]:9999"),
            ("myhost:9999", tcp("myhost", 9999), "myhost:9999"),
            (
                "unix:///run/f.sock",
                Target::Socket("/run/f.sock".into()),
                "/run/f.sock",
            ),
            (
                "/run/f.sock",
                Target::Socket("/run/f.sock".into()),
                "/run/f.sock",
            ),
            (
                r"\\.\pipe\frogg",
                Target::Pipe(r"\\.\pipe\frogg".into()),
                r"\\.\pipe\frogg",
            ),
            (
                r"pipe://\\.\pipe\frogg",
                Target::Pipe(r"\\.\pipe\frogg".into()),
                r"\\.\pipe\frogg",
            ),
        ] {
            let parsed = Target::parse(text).unwrap();
            assert_eq!(parsed, target, "{text}");
            assert_eq!(parsed.to_string(), shown);
            assert_eq!(Target::parse(shown).unwrap(), target, "{shown}");
        }
        let home = PathBuf::from(crate::agents::user_home());
        let under_home = Target::Socket(home.join("f.sock"));
        assert_eq!(Target::parse("~/f.sock").unwrap(), under_home);
        for bad in ["0.0.0.0:not-a-port", "nowhere", "unix://", r"C:\f.sock"] {
            assert!(Target::parse(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_host_name_is_resolved() {
        let listener = tcp("localhost", 0).bind(false, Duration::ZERO).await;
        let bound = listener.unwrap().address().unwrap().unwrap();
        assert!(bound.ip().is_loopback());
        let nowhere = tcp("no-such-host.invalid", 0);
        assert!(nowhere.bind(false, Duration::ZERO).await.is_err());
    }

    #[tokio::test]
    async fn a_taken_port_is_waited_for_when_supervised() {
        let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = holder.local_addr().unwrap();
        let listen = Target::parse(&addr.to_string()).unwrap();
        let delay = Duration::from_millis(20);
        assert!(listen.bind(false, delay).await.is_err());
        let waiting = tokio::spawn(async move { listen.bind(true, delay).await });
        tokio::time::sleep(delay * 3).await;
        assert!(!waiting.is_finished());
        drop(holder);
        let bound = waiting.await.unwrap().unwrap();
        assert_eq!(bound.address().unwrap(), Some(addr));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_socket_is_private_and_leaves_nothing_behind() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("frogg-sock-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f.sock");
        let target = Target::Socket(path.clone());
        let bind = || target.bind(false, Duration::ZERO);

        // Left behind by a daemon that was killed.
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        let listener = bind().await.unwrap();
        assert!(listener.address().unwrap().is_none());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // Another daemon's is left alone.
        assert!(bind().await.is_err());
        drop(listener);
        assert!(!path.exists());

        std::fs::write(&path, "notes").unwrap();
        assert!(bind().await.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "notes");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
