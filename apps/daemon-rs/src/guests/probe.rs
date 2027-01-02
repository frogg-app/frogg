//! Whether a public address really answers, asked the way someone elsewhere would: a new name is
//! known to Cloudflare's resolver first, and a resolver on the way that was asked too early
//! remembers for a while that there is no such name. So the name is looked up at 1.1.1.1, and only
//! when that cannot be reached with this host's own resolver.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::Request;
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::client::legacy::connect::dns::Name;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::Value;

const LOOKUP: &str = "https://1.1.1.1/dns-query";

/// Cloudflare's servers learn of a new name one by one, and each try can reach another of them.
const IN_A_ROW: u32 = 5;

/// Waits until `https://<host>/` shows a page each time. `edge` stands in for Cloudflare in tests.
pub async fn wait(host: &str, edge: Option<SocketAddr>, limit: Duration) -> bool {
    let asking = async {
        let mut good = 0;
        loop {
            let once = tokio::time::timeout(Duration::from_secs(8), answers(host, edge)).await;
            good = if once == Ok(true) { good + 1 } else { 0 };
            if good == IN_A_ROW {
                return;
            }
            let pause = if good > 0 { 100 } else { 700 };
            tokio::time::sleep(Duration::from_millis(pause)).await;
        }
    };
    tokio::time::timeout(limit, asking).await.is_ok()
}

async fn answers(host: &str, edge: Option<SocketAddr>) -> bool {
    let (address, uri) = match edge {
        Some(edge) => (edge.ip(), format!("http://{host}:{}/", edge.port())),
        None => match look_up(host).await {
            Some(address) => (address, format!("https://{host}/")),
            None => return false,
        },
    };
    let request = Request::get(uri)
        .header("accept", "text/html")
        .body(Full::new(Bytes::new()));
    let Ok(request) = request else { return false };
    let to = move |_: Name| async move {
        Ok::<_, std::io::Error>(std::iter::once(SocketAddr::new(address, 0)))
    };
    let mut http = HttpConnector::new_with_resolver(tower::service_fn(to));
    http.enforce_http(false);
    let client: Client<_, Full<Bytes>> =
        Client::builder(TokioExecutor::new()).build(super::gateway::https(http));
    // Cloudflare answers with an error of its own while the tunnel is not there.
    client
        .request(request)
        .await
        .is_ok_and(|answer| answer.status().is_success())
}

async fn look_up(host: &str) -> Option<IpAddr> {
    let request = Request::get(format!("{LOOKUP}?name={host}&type=A"))
        .header("accept", "application/dns-json")
        .body(Full::new(Bytes::new()))
        .ok()?;
    let answer = match super::gateway::https_client().request(request).await {
        Ok(answer) if answer.status().is_success() => answer,
        _ => {
            let mut found = tokio::net::lookup_host((host, 443)).await.ok()?;
            return found.next().map(|a| a.ip());
        }
    };
    let body = Limited::new(answer.into_body(), 1 << 16).collect().await;
    first_address(&serde_json::from_slice(&body.ok()?.to_bytes()).ok()?)
}

fn first_address(answer: &Value) -> Option<IpAddr> {
    let answers = answer["Answer"].as_array()?;
    let found = answers.iter().filter(|a| a["type"] == 1);
    found
        .filter_map(|a| a["data"].as_str()?.parse().ok())
        .find(|ip| super::egress::is_public(*ip))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn takes_the_first_public_address() {
        let answer = json!({ "Answer": [
            { "type": 5, "data": "x.cfargotunnel.com." },
            { "type": 1, "data": "10.0.0.1" },
            { "type": 1, "data": "104.16.0.35" } ] });
        assert_eq!(first_address(&answer), "104.16.0.35".parse().ok());
        assert_eq!(first_address(&json!({ "Status": 3 })), None);
    }

    #[tokio::test]
    async fn an_error_page_is_not_an_answer() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let edge = listener.local_addr().ok();
        tokio::spawn(async move {
            let (bad, ok) = ("502 Bad Gateway", "200 OK");
            // One server that knows the name already, among others that do not.
            for status in [bad, ok, ok, bad, ok, ok, ok, ok, ok] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut head = [0u8; 1024];
                let n = stream.read(&mut head).await.unwrap();
                assert!(String::from_utf8_lossy(&head[..n]).contains("host: shop.example.com"));
                let answer =
                    format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        assert!(wait("shop.example.com", edge, Duration::from_secs(10)).await);
        // It took all nine: nobody answers any more.
        assert!(!wait("shop.example.com", edge, Duration::from_millis(300)).await);
    }
}
