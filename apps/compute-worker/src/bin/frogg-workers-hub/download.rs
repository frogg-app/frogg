//! Serves the worker app to computers that don't have it yet, on the port workers dial. Plain HTTP:
//! the plugin shows each file's checksum. Read-only, one folder, no listing.
use super::*;
use compute_worker::ws;
use std::path::PathBuf;

/// A worker's first two bytes are a message length, never the start of an HTTP request.
pub fn is_http(s: &TcpStream) -> bool {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut b = [0; 2];
    matches!(s.peek(&mut b), Ok(2)) && (&b == b"GE" || &b == b"HE")
}

/// The one file a request may name, or nothing.
fn file_name(request: &str) -> Option<&str> {
    let name = request.split(' ').nth(1)?.strip_prefix("/download/")?;
    let ok = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
    (!name.is_empty() && !name.starts_with('.') && name.bytes().all(ok)).then_some(name)
}

/// Gives the connection back when it is a worker's, coming through a web address.
pub fn answer(mut s: TcpStream) -> io::Result<Option<TcpStream>> {
    s.set_write_timeout(Some(Duration::from_secs(30)))?;
    let (mut head, mut b) = (Vec::new(), [0; 1024]);
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut b)?;
        if n == 0 || head.len() > 8192 {
            return Ok(None);
        }
        head.extend_from_slice(&b[..n]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    if ws::wants(&head) {
        return ws::accept(s, &head).map(Some);
    }
    let dir = std::env::var_os("FROGG_WORKERS_DOWNLOADS").map(PathBuf::from);
    let file = file_name(&head)
        .zip(dir)
        .and_then(|(n, d)| Some((n, fs::File::open(d.join(n)).ok()?)));
    let Some((name, mut file)) = file.filter(|(_, f)| f.metadata().is_ok_and(|m| m.is_file()))
    else {
        s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
        return Ok(None);
    };
    let len = file.metadata()?.len();
    write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\n\
         Content-Disposition: attachment; filename=\"{name}\"\r\nX-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n"
    )?;
    if head.starts_with("GET ") {
        io::copy(&mut file, &mut s)?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn only_plain_names_in_the_download_folder() {
        assert_eq!(file_name("GET /download/a-1.zip HTTP/1.1"), Some("a-1.zip"));
        for bad in [
            "/download/../hub.key",
            "/download/",
            "/download/.x",
            "/hub.key",
            "/download/a%2f",
            "/download/a/b",
        ] {
            assert_eq!(file_name(&format!("GET {bad} HTTP/1.1")), None, "{bad}");
        }
    }
}
