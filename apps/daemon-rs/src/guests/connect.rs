//! Links that stay the same, through the owner's sandbox gateway (`deploy/sandbox-gateway/`).
//!
//! The gateway is a service on this computer with a Cloudflare tunnel and a domain of its own. With
//! `guests/connect.json` in this home, which its `setup.mjs` writes, a public sandbox needs no tunnel:
//! the gateway is told its port, makes its DNS record, and it is always at
//! `https://<host>/connect/<id>`. The gateway forgets what is not repeated, because the port can be
//! another program's later.

use std::path::Path;
use std::time::Duration;

use axum::body::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use serde::Deserialize;
use serde_json::{json, Value};

use super::accounts::Secret;

/// The gateway keeps a port for 90 seconds.
const AGAIN: Duration = Duration::from_secs(30);
/// Long enough for Cloudflare to make a record.
const LIMIT: Duration = Duration::from_secs(45);
const DAMAGED: &str = "guests/connect.json is damaged. Run the gateway's setup.mjs again.";
const SILENT: &str = "The sandbox gateway does not answer. Is its Docker container running?";

#[derive(Deserialize)]
struct File {
    url: String,
    host: String,
    key: String,
}

#[derive(Clone)]
pub struct Connect {
    url: String,
    /// Where the links are.
    pub host: String,
    key: Secret,
}

/// Where the gateway has a sandbox.
#[derive(Debug, PartialEq, Deserialize)]
pub struct Place {
    /// To share.
    pub link: String,
    /// The page the link leads to.
    pub page: String,
}

impl Connect {
    /// None without the file. A file that cannot be used is an error: quietly giving out links that
    /// change is not what its owner set up. `root` is the folder of the sandboxes.
    pub fn load(root: &Path) -> Result<Option<Self>, String> {
        let broken = || DAMAGED.to_string();
        let text = match std::fs::read(root.join("connect.json")) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(broken()),
        };
        let file: File = serde_json::from_slice(&text).map_err(|_| broken())?;
        // The key goes nowhere but to this computer.
        let port = file.url.strip_prefix("http://127.0.0.1:");
        let port = port.and_then(|p| p.parse::<u16>().ok());
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
        let host = !file.host.is_empty() && file.host.chars().all(plain);
        if port.is_none() || !host || file.key.is_empty() {
            return Err(broken());
        }
        Ok(Some(Self {
            url: file.url,
            host: file.host,
            key: Secret::new(file.key),
        }))
    }

    /// An id for a new sandbox. The gateway has its name made already: Cloudflare takes some two
    /// minutes to use a new one everywhere.
    pub async fn id(&self) -> Result<String, String> {
        let answer = self.call("POST", "", String::new()).await?;
        let id = answer["id"].as_str().unwrap_or_default();
        let plain = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
        match id.len() == 12 && id.chars().all(plain) {
            true => Ok(id.into()),
            false => Err(SILENT.into()),
        }
    }

    /// Says where the sandbox is now.
    pub async fn tell(&self, id: &str, port: u16) -> Result<Place, String> {
        let body = json!({ "port": port });
        let place = self.call("PUT", id, body.to_string()).await?;
        let place: Place = serde_json::from_value(place).map_err(|_| SILENT.to_string())?;
        if place.link.starts_with("https://") && place.page.starts_with("https://") {
            Ok(place)
        } else {
            Err(SILENT.into())
        }
    }

    /// Repeats it for as long as this runs. One that fails is made good by the next.
    pub async fn keep_telling(self, id: String, port: u16) {
        loop {
            tokio::time::sleep(AGAIN).await;
            if let Err(error) = self.tell(&id, port).await {
                tracing::warn!(%id, %error, "the sandbox's link was not renewed");
            }
        }
    }

    /// The link leads nowhere until the sandbox runs again. The gateway would notice by itself, a
    /// little later.
    pub async fn forget(&self, id: &str) {
        if let Err(error) = self.call("DELETE", id, String::new()).await {
            tracing::warn!(%id, %error, "the sandbox's link was not taken back");
        }
    }

    /// Deletes its DNS record. Returns what is left at Cloudflare.
    pub async fn release(&self, id: &str) -> Option<String> {
        let record = format!("{id}/record");
        let error = self.call("DELETE", &record, String::new()).await.err()?;
        tracing::warn!(%id, %error, "the sandbox's DNS record was not deleted");
        Some(format!("the DNS record {id}-{} (CNAME)", self.host))
    }

    async fn call(&self, method: &str, id: &str, body: String) -> Result<Value, String> {
        let silent = || SILENT.to_string();
        let mut key = axum::http::HeaderValue::from_str(&format!("Bearer {}", self.key.expose()))
            .map_err(|_| DAMAGED.to_string())?;
        key.set_sensitive(true);
        let request = axum::http::Request::builder()
            .method(method)
            .uri(format!("{}/sandboxes/{id}", self.url).trim_end_matches('/'))
            .header("authorization", key)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| silent())?;
        let answer = async {
            let answer = super::gateway::https_client().request(request).await;
            let answer = answer.map_err(|_| silent())?;
            let status = answer.status();
            if status == axum::http::StatusCode::UNAUTHORIZED {
                return Err("The sandbox gateway has another key. Run its setup.mjs again.".into());
            }
            let body = Limited::new(answer.into_body(), 1 << 16).collect().await;
            let body: Value = serde_json::from_slice(&body.map_err(|_| silent())?.to_bytes())
                .map_err(|_| silent())?;
            if !status.is_success() {
                let why = body["error"].as_str().unwrap_or("it gave no reason");
                return Err(format!("The sandbox gateway failed: {why}"));
            }
            Ok(body)
        };
        tokio::time::timeout(LIMIT, answer)
            .await
            .map_err(|_| silent())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::{HeaderMap, Method, StatusCode, Uri};
    use std::sync::{Arc, Mutex};

    type Said = Arc<Mutex<Vec<String>>>;
    const ID: &str = "0123456789ab";

    async fn gateway(
        State(said): State<Said>,
        method: Method,
        uri: Uri,
        headers: HeaderMap,
        body: String,
    ) -> (StatusCode, String) {
        if headers["authorization"] != "Bearer KEY" {
            return (StatusCode::UNAUTHORIZED, "{}".into());
        }
        said.lock().unwrap().push(format!("{method} {uri} {body}"));
        if uri.path().contains("ffffffffffff") {
            let error = json!({ "error": "the record is not ours" });
            return (StatusCode::BAD_GATEWAY, error.to_string());
        }
        let place = json!({ "link": format!("https://s.example.com/connect/{ID}"),
            "page": format!("https://{ID}-s.example.com"), "id": ID });
        (StatusCode::OK, place.to_string())
    }

    #[tokio::test]
    async fn tells_the_gateway_and_takes_it_back() {
        let said = Said::default();
        let app = axum::Router::new()
            .fallback(gateway)
            .with_state(said.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let with = |key: &str| Connect {
            url: url.clone(),
            host: "s.example.com".into(),
            key: Secret::new(key),
        };
        assert_eq!(with("KEY").id().await.unwrap(), ID);
        let place = with("KEY").tell(ID, 4321).await.unwrap();
        assert_eq!(place.link, format!("https://s.example.com/connect/{ID}"));
        assert_eq!(place.page, format!("https://{ID}-s.example.com"));
        with("KEY").forget(ID).await;
        assert_eq!(with("KEY").release(ID).await, None);
        let all = said.lock().unwrap().clone();
        assert_eq!(
            all,
            [
                "POST /sandboxes ".to_string(),
                format!("PUT /sandboxes/{ID} {{\"port\":4321}}"),
                format!("DELETE /sandboxes/{ID} "),
                format!("DELETE /sandboxes/{ID}/record "),
            ]
        );
        let refused = with("OLD-KEY").tell(ID, 4321).await.unwrap_err();
        assert!(refused.contains("another key") && !refused.contains("OLD-KEY"));
        let other = "ffffffffffff";
        let why = with("KEY").tell(other, 4321).await.unwrap_err();
        assert!(why.ends_with("the record is not ours"), "{why}");
        let left = with("KEY").release(other).await.unwrap();
        assert_eq!(left, "the DNS record ffffffffffff-s.example.com (CNAME)");
    }

    #[test]
    fn a_file_that_cannot_be_used_is_said() {
        let root = std::env::temp_dir().join(format!("frogg-connect-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(matches!(Connect::load(&root), Ok(None)));
        let load = |url: &str, host: &str, key: &str| {
            let text = json!({ "url": url, "host": host, "key": key }).to_string();
            std::fs::write(root.join("connect.json"), text).unwrap();
            Connect::load(&root)
        };
        let here = "http://127.0.0.1:4321";
        let good = load(here, "s.example.com", "K");
        assert_eq!(good.ok().flatten().unwrap().host, "s.example.com");
        for (url, host, key) in [
            ("https://s.example.com", "s.example.com", "K"),
            ("http://127.0.0.1:1@s.example.com", "s.example.com", "K"),
            (here, "s.example.com/x", "K"),
            (here, "", "K"),
            (here, "s.example.com", ""),
        ] {
            assert!(load(url, host, key).is_err(), "{url} {host} {key}");
        }
        std::fs::write(root.join("connect.json"), "{").unwrap();
        assert!(Connect::load(&root).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
