//! `relationship-controller.ts` and `relationship-retry.ts`: this daemon's one Hub
//! relationship. Enrollment, the outbound socket and its retries, permission
//! updates and disconnect, persisted in `hub-relationship.json`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde_json::{json, Value};
use sha2::Digest;
use tokio::sync::watch;

use super::executions::Executions;
use super::record::{self, Record, Relationship};
use super::remote::{EnrollError, Enrollment, HubStream, OpenError, Remote, SocketCredentials};

/// `BoundedExponentialHubRetryPolicy`: 500 ms doubling to 30 s, ±25 % jitter.
pub fn retry_delay(attempt: u32, random: f64) -> Duration {
    let base = (500f64 * 2f64.powi(attempt.min(30) as i32)).min(30_000.0);
    let jitter = 0.75 + random * 0.5;
    Duration::from_millis((base * jitter).round().max(1.0) as u64)
}

fn random_unit() -> f64 {
    let mut bytes = [0u8; 8];
    let _ = getrandom::getrandom(&mut bytes);
    (u64::from_le_bytes(bytes) >> 11) as f64 / (1u64 << 53) as f64
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn sha256_b64url(text: &str) -> String {
    b64url(&sha2::Sha256::digest(text.as_bytes()))
}

/// `hub:<daemonId>:<sha256(secret)>`: the session principal of the Hub's socket.
pub fn principal_id(daemon_id: &str, secret: &str) -> String {
    format!("hub:{daemon_id}:{}", sha256_b64url(secret))
}

/// What an opened Hub socket is attached with (`attachSocket`'s options).
pub struct Attach {
    pub stream: HubStream,
    pub session_v1: bool,
    pub daemon_id: String,
    pub principal_id: String,
    pub permissions: watch::Receiver<Vec<String>>,
    pub executions: Arc<Executions>,
    /// Closing it (or dropping the sender) ends the session.
    pub stop: watch::Receiver<bool>,
    /// Called once with the close code when the socket ends on its own.
    pub closed: Box<dyn FnOnce(u16) + Send + Sync>,
}

pub struct Options {
    pub home: PathBuf,
    pub hostname: String,
    pub server_id: String,
    pub daemon_public_key: String,
    pub remote: Arc<dyn Remote>,
    pub retry: Arc<dyn Fn(u32) -> Duration + Send + Sync>,
    pub attach: Arc<dyn Fn(Attach) + Send + Sync>,
    pub executions: Arc<dyn Fn(&str) -> Arc<Executions> + Send + Sync>,
    /// Tells Node a changed grant for an attached principal (`updateAttachedPermissions`).
    pub permissions_changed: Arc<dyn Fn(String, Vec<String>) + Send + Sync>,
}

#[derive(Default)]
struct Inner {
    record: Option<Record>,
    state: &'static str,
    connected_at: Option<String>,
    last_error: Option<String>,
    /// Stops the current socket (attempt or session).
    socket: Option<watch::Sender<bool>>,
    retry: Option<tokio::task::JoinHandle<()>>,
    generation: u64,
    enrollment_generation: u64,
    retry_attempt: u32,
    executions: Option<Arc<Executions>>,
    permissions: Option<watch::Sender<Vec<String>>>,
}

pub struct Controller {
    path: PathBuf,
    options: Options,
    inner: Mutex<Inner>,
    /// Enrollment requests in flight; a graceful disconnect waits them out.
    in_flight: watch::Sender<usize>,
}

impl Controller {
    pub fn new(options: Options) -> Arc<Self> {
        let path = options.home.join(record::FILE_NAME);
        let this = Arc::new(Self {
            path,
            options,
            inner: Mutex::new(Inner {
                state: "not_connected",
                ..Inner::default()
            }),
            in_flight: watch::channel(0).0,
        });
        let loaded = this.load();
        let mut inner = this.inner.lock().unwrap();
        inner.record = loaded;
        if let Some(Record::Disconnecting { relationship, .. }) = &inner.record {
            // COMPAT(hubUnilateralDisconnect): legacy records from before unilateral disconnect.
            tracing::warn!(daemon_id = %relationship.daemon_id,
                "Removed legacy disconnecting Hub relationship during startup");
            let _ = std::fs::remove_file(&this.path);
            inner.record = None;
        }
        match inner.record.clone() {
            Some(Record::Revoked { reason, .. }) => {
                inner.state = "revoked";
                inner.last_error = reason;
            }
            Some(_) => inner.state = "connecting",
            None => {}
        }
        drop(inner);
        this
    }

    fn load(&self) -> Option<Record> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        let parsed = serde_json::from_str::<Value>(&text)
            .map_err(|e| e.to_string())
            .and_then(|raw| Record::parse(&raw).map(|r| (r, record::is_legacy(&raw))));
        match parsed {
            Ok((record, legacy)) => {
                if legacy {
                    self.persist(&record);
                }
                record::ensure_private(&self.path);
                Some(record)
            }
            Err(error) => {
                let millis = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let quarantine = self.path.with_file_name(format!(
                    "hub-relationship.invalid-{millis}-{}.json",
                    uuid::Uuid::new_v4()
                ));
                let _ = std::fs::rename(&self.path, &quarantine);
                record::ensure_private(&quarantine);
                tracing::error!(%error, quarantine = %quarantine.display(),
                    "Quarantined invalid Hub relationship authority");
                None
            }
        }
    }

    fn persist(&self, record: &Record) {
        if let Err(error) = record::write_private(&self.path, &record.to_file_text()) {
            tracing::error!(%error, "failed to write the Hub relationship");
        }
    }

    pub fn status(&self) -> Value {
        let inner = self.inner.lock().unwrap();
        let rel = inner.record.as_ref().map(Record::relationship);
        json!({
            "state": inner.state,
            "daemonId": rel.map(|r| r.daemon_id.clone()),
            "hubOrigin": rel.map(|r| r.hub_origin.clone()),
            "permissions": rel.map(|r| r.permissions.clone()).unwrap_or_default(),
            "connectedAt": inner.connected_at,
            "lastError": inner.last_error,
        })
    }

    /// `start`: resumes an active relationship's socket or a pending enrollment.
    pub async fn start(self: &Arc<Self>) {
        let record = self.inner.lock().unwrap().record.clone();
        match record {
            Some(Record::Active { .. }) => self.open_socket(false),
            Some(pending @ Record::Pending { .. }) => {
                let generation = self.begin_enrollment();
                if let Err(EnrollError::Rejected(code)) =
                    self.try_enrollment(pending, generation).await
                {
                    tracing::warn!(
                        status = code,
                        "Discarded rejected pending Hub enrollment during startup"
                    );
                }
            }
            _ => {}
        }
    }

    pub async fn connect(
        self: &Arc<Self>,
        hub_url: &str,
        token: &str,
        permissions: &[String],
    ) -> Result<Value, String> {
        let permissions = record::parse_permissions(permissions)?;
        let existing = self.inner.lock().unwrap().record.clone();
        if let Some(Record::Pending {
            relationship,
            secret,
            server_id,
            daemon_public_key,
            ..
        }) = existing.clone()
        {
            if record::normalize_hub_url(hub_url)? != relationship.hub_origin {
                return Err("A pending Hub enrollment already exists for a different Hub".into());
            }
            let pending = Record::Pending {
                relationship,
                secret,
                token: token.to_string(),
                server_id,
                daemon_public_key,
            };
            let generation = self.begin_enrollment();
            self.persist(&pending);
            {
                let mut inner = self.inner.lock().unwrap();
                inner.record = Some(pending.clone());
                inner.state = "connecting";
                inner.last_error = None;
            }
            self.try_enrollment(pending, generation)
                .await
                .map_err(|e| e.to_string())?;
            return Ok(self.status());
        }
        if existing
            .as_ref()
            .is_some_and(|r| !matches!(r, Record::Revoked { .. }))
        {
            return Err("This daemon already has a Hub relationship".into());
        }
        let mut secret = [0u8; 32];
        getrandom::getrandom(&mut secret).map_err(|e| e.to_string())?;
        let pending = Record::Pending {
            relationship: Relationship {
                daemon_id: uuid::Uuid::new_v4().to_string(),
                idempotency_key: Some(uuid::Uuid::new_v4().to_string()),
                hub_origin: record::normalize_hub_url(hub_url)?,
                created_at: crate::now_iso8601(),
                permissions,
            },
            secret: b64url(&secret),
            token: token.to_string(),
            server_id: self.options.server_id.clone(),
            daemon_public_key: self.options.daemon_public_key.clone(),
        };
        self.persist(&pending);
        {
            let mut inner = self.inner.lock().unwrap();
            inner.record = Some(pending.clone());
            inner.state = "connecting";
            inner.last_error = None;
        }
        let generation = self.begin_enrollment();
        self.try_enrollment(pending, generation)
            .await
            .map_err(|e| e.to_string())?;
        Ok(self.status())
    }

    pub async fn update_permissions(
        &self,
        grant: &[String],
        revoke: &[String],
    ) -> Result<Value, String> {
        let Some(Record::Active {
            relationship,
            secret,
            web_socket_url,
        }) = self.inner.lock().unwrap().record.clone()
        else {
            return Err("This daemon is not connected to a Hub".into());
        };
        let grant = record::parse_permissions(grant)?;
        let revoke = record::parse_permissions(revoke)?;
        let mut next: Vec<String> = relationship
            .permissions
            .iter()
            .filter(|p| !revoke.contains(p))
            .cloned()
            .collect();
        next.extend(grant);
        let permissions = record::parse_permissions(&next)?;
        let result = self
            .options
            .remote
            .update_permissions(
                relationship.daemon_id.clone(),
                relationship.hub_origin.clone(),
                secret.clone(),
                permissions.clone(),
            )
            .await?;
        if !record::same_permissions(&result, &permissions) {
            return Err("Hub permission response did not match the local grant".into());
        }
        let updated = Record::Active {
            relationship: Relationship {
                permissions: permissions.clone(),
                ..relationship
            },
            secret: secret.clone(),
            web_socket_url,
        };
        self.persist(&updated);
        let daemon_id = updated.relationship().daemon_id.clone();
        {
            let mut inner = self.inner.lock().unwrap();
            inner.record = Some(updated);
            if let Some(tx) = &inner.permissions {
                let _ = tx.send(permissions.clone());
            }
        }
        (self.options.permissions_changed)(principal_id(&daemon_id, &secret), permissions);
        Ok(self.status())
    }

    /// Returns the status and, when the Hub could not be told, a warning.
    pub async fn disconnect(&self, force: bool) -> (Value, Option<String>) {
        let (waiting, retired, record) = {
            let mut inner = self.inner.lock().unwrap();
            let waiting = matches!(inner.record, Some(Record::Pending { .. }));
            let retired = inner.executions.take();
            Self::cancel_lifecycle(&mut inner);
            (waiting, retired, inner.record.clone())
        };
        let retire = async {
            if let Some(executions) = retired {
                executions.invalidate_authority().await;
            }
        };
        let (relationship, secret, url) = match record {
            None | Some(Record::Revoked { .. }) => {
                self.remove();
                retire.await;
                return (self.status(), None);
            }
            Some(Record::Pending {
                relationship,
                secret,
                ..
            }) => (relationship, secret, None),
            Some(Record::Active {
                relationship,
                secret,
                web_socket_url,
            }) => (relationship, secret, Some(web_socket_url)),
            Some(Record::Disconnecting {
                relationship,
                secret,
                web_socket_url,
            }) => (relationship, secret, web_socket_url),
        };
        let disconnecting = Record::Disconnecting {
            relationship: relationship.clone(),
            secret: secret.clone(),
            web_socket_url: url,
        };
        self.persist(&disconnecting);
        {
            let mut inner = self.inner.lock().unwrap();
            inner.record = Some(disconnecting);
            inner.state = "disconnecting";
        }
        if waiting && !force {
            let mut rx = self.in_flight.subscribe();
            let _ = rx.wait_for(|n| *n == 0).await;
        }
        let mut warning = None;
        if !force {
            let revoked = self
                .options
                .remote
                .revoke(
                    relationship.daemon_id.clone(),
                    relationship.hub_origin.clone(),
                    secret,
                )
                .await;
            if let Err(error) = revoked {
                tracing::warn!(%error, daemon_id = %relationship.daemon_id,
                    "Failed to notify Hub before removing local relationship");
                warning = Some(
                    "Hub could not be reached; local relationship removed, but server-side revocation may remain pending."
                        .to_string(),
                );
            }
        }
        self.remove();
        retire.await;
        (self.status(), warning)
    }

    /// `stop`: ends the socket and retries (process shutdown ends them anyway).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn stop(&self) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(executions) = inner.executions.take() {
            tokio::spawn(async move { executions.invalidate_authority().await });
        }
        Self::cancel_lifecycle(&mut inner);
    }

    fn begin_enrollment(&self) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        if let Some(retry) = inner.retry.take() {
            retry.abort();
        }
        inner.retry_attempt = 0;
        inner.enrollment_generation += 1;
        inner.enrollment_generation
    }

    fn try_enrollment(
        self: &Arc<Self>,
        pending: Record,
        generation: u64,
    ) -> super::remote::BoxFuture<Result<(), EnrollError>> {
        let this = self.clone();
        Box::pin(async move {
            let Record::Pending {
                relationship,
                secret,
                token,
                server_id,
                daemon_public_key,
            } = pending.clone()
            else {
                return Ok(());
            };
            if generation != this.inner.lock().unwrap().enrollment_generation {
                return Ok(());
            }
            let request = this.options.remote.enroll(Enrollment {
                daemon_id: relationship.daemon_id.clone(),
                idempotency_key: relationship.idempotency_key.clone().unwrap_or_default(),
                hub_origin: relationship.hub_origin.clone(),
                token,
                hostname: this.options.hostname.clone(),
                server_id,
                daemon_public_key,
                credential_verifier: sha256_b64url(&secret),
                permissions: relationship.permissions.clone(),
            });
            this.in_flight.send_modify(|n| *n += 1);
            let result = request.await;
            this.in_flight.send_modify(|n| *n -= 1);
            if generation != this.inner.lock().unwrap().enrollment_generation {
                return Ok(());
            }
            let checked = result.and_then(|enrollment| {
                if enrollment.daemon_id != relationship.daemon_id
                    || !record::same_permissions(&enrollment.permissions, &relationship.permissions)
                {
                    return Err(EnrollError::Other(
                        "Hub enrollment response did not match the pending relationship".into(),
                    ));
                }
                Ok(enrollment)
            });
            match checked {
                Ok(enrollment) => {
                    let active = Record::Active {
                        relationship,
                        secret,
                        web_socket_url: enrollment.web_socket_url,
                    };
                    this.persist(&active);
                    {
                        let mut inner = this.inner.lock().unwrap();
                        inner.record = Some(active);
                        inner.retry = None;
                        inner.retry_attempt = 0;
                    }
                    this.open_socket(false);
                    Ok(())
                }
                Err(EnrollError::Rejected(code)) => {
                    this.remove();
                    Err(EnrollError::Rejected(code))
                }
                Err(EnrollError::Other(message)) => {
                    this.inner.lock().unwrap().last_error = Some(message);
                    this.schedule_enrollment(pending, generation);
                    Ok(())
                }
            }
        })
    }

    fn schedule_enrollment(self: &Arc<Self>, pending: Record, generation: u64) {
        let mut inner = self.inner.lock().unwrap();
        if generation != inner.enrollment_generation {
            return;
        }
        inner.state = "reconnecting";
        if let Some(retry) = inner.retry.take() {
            retry.abort();
        }
        let delay = (self.options.retry)(inner.retry_attempt);
        inner.retry_attempt += 1;
        let this = Arc::downgrade(self);
        inner.retry = Some(tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let Some(this) = this.upgrade() else { return };
            if generation != this.inner.lock().unwrap().enrollment_generation {
                return;
            }
            if let Err(error) = this.try_enrollment(pending, generation).await {
                if !matches!(error, EnrollError::Rejected(_)) {
                    tracing::error!(%error, "Scheduled Hub enrollment retry failed");
                }
            }
        }));
    }

    fn open_socket(self: &Arc<Self>, reconnecting: bool) {
        let (stop_rx, generation, record) = {
            let mut inner = self.inner.lock().unwrap();
            let Some(record @ Record::Active { .. }) = inner.record.clone() else {
                return;
            };
            inner.generation += 1;
            inner.state = if reconnecting {
                "reconnecting"
            } else {
                "connecting"
            };
            if let Some(previous) = inner.socket.take() {
                let _ = previous.send(true);
            }
            let (tx, rx) = watch::channel(false);
            inner.socket = Some(tx);
            (rx, inner.generation, record)
        };
        let Record::Active {
            relationship,
            secret,
            web_socket_url,
        } = record.clone()
        else {
            return;
        };
        let open = self.options.remote.open_socket(SocketCredentials {
            daemon_id: relationship.daemon_id.clone(),
            web_socket_url,
            credential: secret,
        });
        let this = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut stop = stop_rx.clone();
            let outcome = tokio::select! {
                outcome = open => outcome,
                _ = stop.wait_for(|s| *s) => return,
            };
            let Some(this) = this.upgrade() else { return };
            match outcome {
                Ok((stream, v1)) => this.socket_connected(generation, &record, stream, v1, stop_rx),
                Err(OpenError::Rejected(code)) => this.socket_rejected(generation, code),
                Err(OpenError::Closed(code)) => this.socket_closed(generation, code),
                Err(OpenError::Failed(error)) => this.socket_failed(generation, error),
            }
        });
    }

    fn socket_connected(
        self: &Arc<Self>,
        generation: u64,
        record: &Record,
        stream: HubStream,
        session_v1: bool,
        stop: watch::Receiver<bool>,
    ) {
        let rel = record.relationship();
        let secret = record.secret().unwrap_or("").to_string();
        let (executions, permissions) = {
            let mut inner = self.inner.lock().unwrap();
            if generation != inner.generation {
                return;
            }
            inner.retry_attempt = 0;
            inner.state = "connected";
            inner.connected_at = Some(crate::now_iso8601());
            inner.last_error = None;
            let executions = match &inner.executions {
                Some(e) if e.daemon_id() == rel.daemon_id => e.clone(),
                _ => {
                    let e = (self.options.executions)(&rel.daemon_id);
                    inner.executions = Some(e.clone());
                    e
                }
            };
            let current = inner
                .record
                .as_ref()
                .map(|r| r.relationship().permissions.clone())
                .unwrap_or_default();
            let (tx, rx) = watch::channel(current);
            inner.permissions = Some(tx);
            (executions, rx)
        };
        let this = Arc::downgrade(self);
        (self.options.attach)(Attach {
            stream,
            session_v1,
            daemon_id: rel.daemon_id.clone(),
            principal_id: principal_id(&rel.daemon_id, &secret),
            permissions,
            executions,
            stop,
            closed: Box::new(move |code| {
                if let Some(this) = this.upgrade() {
                    this.socket_closed(generation, code);
                }
            }),
        });
    }

    fn socket_rejected(self: &Arc<Self>, generation: u64, code: u16) {
        if generation != self.inner.lock().unwrap().generation {
            return;
        }
        self.revoke(format!("Hub rejected socket authentication ({code})"));
    }

    fn socket_closed(self: &Arc<Self>, generation: u64, code: u16) {
        if generation != self.inner.lock().unwrap().generation {
            return;
        }
        if code == 4403 {
            self.revoke("Hub revoked this relationship".into());
            return;
        }
        self.schedule_socket();
    }

    fn socket_failed(self: &Arc<Self>, generation: u64, error: String) {
        {
            let mut inner = self.inner.lock().unwrap();
            if generation != inner.generation {
                return;
            }
            inner.last_error = Some(error);
        }
        self.schedule_socket();
    }

    fn schedule_socket(self: &Arc<Self>) {
        let mut inner = self.inner.lock().unwrap();
        if !matches!(inner.record, Some(Record::Active { .. })) {
            return;
        }
        inner.state = "reconnecting";
        if let Some(retry) = inner.retry.take() {
            retry.abort();
        }
        let generation = inner.generation;
        let delay = (self.options.retry)(inner.retry_attempt);
        inner.retry_attempt += 1;
        let this = Arc::downgrade(self);
        inner.retry = Some(tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let Some(this) = this.upgrade() else { return };
            if generation == this.inner.lock().unwrap().generation {
                this.open_socket(true);
            }
        }));
    }

    fn revoke(&self, reason: String) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(executions) = inner.executions.take() {
            tokio::spawn(async move { executions.invalidate_authority().await });
        }
        Self::cancel_lifecycle(&mut inner);
        let Some(current) = inner.record.clone() else {
            return;
        };
        let rel = current.relationship();
        let revoked = Record::Revoked {
            relationship: Relationship {
                idempotency_key: None,
                ..rel.clone()
            },
            web_socket_url: current.web_socket_url().map(str::to_owned),
            reason: Some(reason.clone()),
        };
        self.persist(&revoked);
        inner.record = Some(revoked);
        inner.state = "revoked";
        inner.last_error = Some(reason);
    }

    fn cancel_lifecycle(inner: &mut Inner) {
        inner.generation += 1;
        inner.enrollment_generation += 1;
        if let Some(retry) = inner.retry.take() {
            retry.abort();
        }
        if let Some(socket) = inner.socket.take() {
            let _ = socket.send(true);
        }
        inner.permissions = None;
    }

    fn remove(&self) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(executions) = inner.executions.take() {
            tokio::spawn(async move { executions.invalidate_authority().await });
        }
        Self::cancel_lifecycle(&mut inner);
        let _ = std::fs::remove_file(&self.path);
        inner.record = None;
        inner.state = "not_connected";
        inner.connected_at = None;
        inner.last_error = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hubexec::remote::{BoxFuture, EnrollmentResult};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct FakeRemote {
        enroll: Mutex<Vec<Result<EnrollmentResult, EnrollError>>>,
        enrolls: AtomicUsize,
        revokes: AtomicUsize,
        revoke_fails: bool,
        granted: Mutex<Option<Vec<String>>>,
        opens: AtomicUsize,
    }

    impl Remote for FakeRemote {
        fn enroll(&self, input: Enrollment) -> BoxFuture<Result<EnrollmentResult, EnrollError>> {
            self.enrolls.fetch_add(1, Ordering::SeqCst);
            let next = self.enroll.lock().unwrap().pop().unwrap_or_else(|| {
                Ok(EnrollmentResult {
                    daemon_id: input.daemon_id.clone(),
                    permissions: input.permissions.clone(),
                    web_socket_url: format!("{}/ws", input.hub_origin.replace("http", "ws")),
                })
            });
            Box::pin(async move { next })
        }
        fn update_permissions(
            &self,
            _: String,
            _: String,
            _: String,
            permissions: Vec<String>,
        ) -> BoxFuture<Result<Vec<String>, String>> {
            let granted = self.granted.lock().unwrap().clone().unwrap_or(permissions);
            Box::pin(async move { Ok(granted) })
        }
        fn revoke(&self, _: String, _: String, _: String) -> BoxFuture<Result<(), String>> {
            self.revokes.fetch_add(1, Ordering::SeqCst);
            let fails = self.revoke_fails;
            Box::pin(async move {
                if fails {
                    Err("unreachable".into())
                } else {
                    Ok(())
                }
            })
        }
        fn open_socket(
            &self,
            _: SocketCredentials,
        ) -> BoxFuture<Result<(HubStream, bool), OpenError>> {
            let n = self.opens.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    Err(OpenError::Failed("refused".into()))
                } else {
                    Err(OpenError::Closed(4403))
                }
            })
        }
    }

    fn home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-hubrel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn controller(home: &std::path::Path, remote: Arc<FakeRemote>) -> Arc<Controller> {
        let hub = crate::agents::Hub::load(home);
        Controller::new(Options {
            home: home.to_path_buf(),
            hostname: "host".into(),
            server_id: "srv".into(),
            daemon_public_key: "pk".into(),
            remote,
            retry: Arc::new(|_| Duration::from_millis(5)),
            attach: Arc::new(|_| {}),
            executions: Arc::new(move |id| {
                Executions::new(id, hub.clone(), Arc::new(|_, _| Box::pin(async { Ok(()) })))
            }),
            permissions_changed: Arc::new(|_, _| {}),
        })
    }

    fn file(home: &std::path::Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(home.join(record::FILE_NAME)).unwrap())
            .unwrap()
    }

    #[test]
    fn retry_delay_is_bounded_exponential_with_jitter() {
        assert_eq!(retry_delay(0, 0.5), Duration::from_millis(500));
        assert_eq!(retry_delay(1, 0.0), Duration::from_millis(750));
        assert_eq!(retry_delay(20, 1.0), Duration::from_millis(37_500));
        assert_eq!(retry_delay(u32::MAX, 0.5), Duration::from_millis(30_000));
    }

    #[test]
    fn principal_id_fingerprints_the_secret() {
        assert_eq!(
            principal_id("d", "abc"),
            "hub:d:ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0"
        );
    }

    #[tokio::test]
    async fn connect_enrolls_persists_active_and_revokes_on_4403() {
        let home = home();
        let remote = Arc::new(FakeRemote::default());
        let c = controller(&home, remote.clone());
        let status = c
            .connect("http://hub.test:9/", "tok", &["hub.execute".into()])
            .await
            .unwrap();
        assert_eq!(status["hubOrigin"], json!("http://hub.test:9"));
        assert_eq!(status["permissions"], json!(["hub.execute"]));
        let stored = file(&home);
        assert_eq!(stored["state"], json!("active"));
        assert_eq!(
            stored["transport"]["webSocketUrl"],
            json!("ws://hub.test:9/ws")
        );
        assert_eq!(
            stored.as_object().unwrap().keys().collect::<Vec<_>>(),
            [
                "version",
                "state",
                "relationship",
                "credential",
                "transport"
            ]
        );
        // First socket attempt fails (retry), the second closes 4403 (revoked).
        for _ in 0..200 {
            if c.status()["state"] == json!("revoked") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let status = c.status();
        assert_eq!(status["state"], json!("revoked"));
        assert_eq!(status["lastError"], json!("Hub revoked this relationship"));
        let stored = file(&home);
        assert_eq!(stored["state"], json!("revoked"));
        assert!(stored["relationship"].get("idempotencyKey").is_none());
        assert!(stored.get("credential").is_none());
        // A revoked relationship can be replaced.
        assert!(c.connect("http://hub.test:9", "t2", &[]).await.is_ok());
    }

    #[tokio::test]
    async fn rejected_enrollment_removes_the_pending_record() {
        let home = home();
        let remote = Arc::new(FakeRemote::default());
        remote
            .enroll
            .lock()
            .unwrap()
            .push(Err(EnrollError::Rejected(401)));
        let c = controller(&home, remote);
        let error = c.connect("http://hub.test", "bad", &[]).await.unwrap_err();
        assert_eq!(error, "Hub enrollment failed (401)");
        assert!(!home.join(record::FILE_NAME).exists());
        assert_eq!(c.status()["state"], json!("not_connected"));
    }

    #[tokio::test]
    async fn failed_enrollment_retries_and_keeps_the_pending_record() {
        let home = home();
        let remote = Arc::new(FakeRemote::default());
        remote.enroll.lock().unwrap().push(Err(EnrollError::Other(
            "Hub enrollment failed (500)".into(),
        )));
        let c = controller(&home, remote.clone());
        let status = c.connect("http://hub.test", "tok", &[]).await.unwrap();
        assert_eq!(status["state"], json!("reconnecting"));
        assert_eq!(status["lastError"], json!("Hub enrollment failed (500)"));
        assert_eq!(file(&home)["state"], json!("pending"));
        for _ in 0..200 {
            if remote.enrolls.load(Ordering::SeqCst) >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(remote.enrolls.load(Ordering::SeqCst) >= 2);
        c.stop();
    }

    #[tokio::test]
    async fn second_connect_is_refused_and_disconnect_revokes() {
        let home = home();
        let remote = Arc::new(FakeRemote {
            revoke_fails: true,
            ..FakeRemote::default()
        });
        let c = controller(&home, remote.clone());
        c.connect("http://hub.test", "tok", &[]).await.unwrap();
        assert_eq!(
            c.connect("http://other.test", "tok", &[])
                .await
                .unwrap_err(),
            "This daemon already has a Hub relationship"
        );
        let (status, warning) = c.disconnect(false).await;
        assert_eq!(status["state"], json!("not_connected"));
        assert!(warning.unwrap().starts_with("Hub could not be reached"));
        assert_eq!(remote.revokes.load(Ordering::SeqCst), 1);
        assert!(!home.join(record::FILE_NAME).exists());
        // Forced disconnect of nothing is fine and does not call the Hub.
        let (status, warning) = c.disconnect(true).await;
        assert_eq!(status["state"], json!("not_connected"));
        assert!(warning.is_none());
    }

    #[tokio::test]
    async fn permission_updates_must_match_the_hub_answer() {
        let home = home();
        let remote = Arc::new(FakeRemote::default());
        let c = controller(&home, remote.clone());
        c.connect("http://hub.test", "tok", &["hub.execute".into()])
            .await
            .unwrap();
        let status = c
            .update_permissions(&["daemon.read".into()], &["hub.execute".into()])
            .await
            .unwrap();
        assert_eq!(status["permissions"], json!(["daemon.read"]));
        assert_eq!(
            file(&home)["relationship"]["permissions"],
            json!(["daemon.read"])
        );
        *remote.granted.lock().unwrap() = Some(vec![]);
        assert_eq!(
            c.update_permissions(&["hub.execute".into()], &[])
                .await
                .unwrap_err(),
            "Hub permission response did not match the local grant"
        );
        assert!(c.update_permissions(&["bogus".into()], &[]).await.is_err());
        c.stop();
    }

    #[tokio::test]
    async fn startup_quarantines_invalid_files_and_drops_legacy_disconnecting() {
        let home = home();
        std::fs::write(home.join(record::FILE_NAME), "{not json").unwrap();
        let c = controller(&home, Arc::new(FakeRemote::default()));
        assert_eq!(c.status()["state"], json!("not_connected"));
        let names: Vec<String> = std::fs::read_dir(&home)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names
            .iter()
            .any(|n| n.starts_with("hub-relationship.invalid-")));

        let disconnecting = json!({ "version": 2, "state": "disconnecting",
            "relationship": { "daemonId": "d", "idempotencyKey": "k", "hubOrigin": "http://h",
                "createdAt": "x", "permissions": [] },
            "credential": { "secret": "s" } });
        std::fs::write(home.join(record::FILE_NAME), disconnecting.to_string()).unwrap();
        let c = controller(&home, Arc::new(FakeRemote::default()));
        assert_eq!(c.status()["state"], json!("not_connected"));
        assert!(!home.join(record::FILE_NAME).exists());

        let revoked = json!({ "version": 2, "state": "revoked",
            "relationship": { "daemonId": "d", "hubOrigin": "http://h",
                "createdAt": "x", "permissions": ["hub.execute"] },
            "reason": "gone" });
        std::fs::write(home.join(record::FILE_NAME), revoked.to_string()).unwrap();
        let c = controller(&home, Arc::new(FakeRemote::default()));
        let status = c.status();
        assert_eq!(status["state"], json!("revoked"));
        assert_eq!(status["lastError"], json!("gone"));
        assert_eq!(status["daemonId"], json!("d"));
    }
}

/// Default jittered policy for production.
pub fn default_retry() -> Arc<dyn Fn(u32) -> Duration + Send + Sync> {
    Arc::new(|attempt| retry_delay(attempt, random_unit()))
}
