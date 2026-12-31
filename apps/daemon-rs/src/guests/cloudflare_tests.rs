use super::*;
use std::os::unix::fs::PermissionsExt;

const TOKEN: &str = "CERT-TOKEN-SECRET";
const ZONE: &str = "zone1";

/// A stand-in for cloudflared. It keeps its tunnels in `cloud/`, writes down how it was called,
/// and does as the files next to it say.
const FAKE: &str = r##"#!/bin/bash
root="$(dirname "$0")"
echo "$*" >> "$root/calls"
env | sort > "$root/env"
case "$*" in
  *"tunnel login"*)
    echo "Please open the following URL and log in with your Cloudflare account:" >&2
    echo >&2
    echo "https://dash.cloudflare.com/argotunnel?aud=&callback=https%3A%2F%2Flogin.cloudflareaccess.org%2FLINK-SECRET%3D" >&2
    echo $$ > "$root/login.pid"
    while [ ! -e "$root/approve" ]; do sleep 0.05; done
    [ "$(cat "$root/approve")" = no ] && { echo "Failed to write the certificate. CERT-TOKEN-SECRET" >&2; exit 1; }
    cp "$root/cert.pem" "$HOME/.cloudflared/cert.pem"; chmod 644 "$HOME/.cloudflared/cert.pem" ;;
  *" create "*)
    [ -e "$root/fail-create" ] && { cat "$root/fail-create" >&2; exit 1; }
    while [ $# -gt 1 ]; do [ "$1" = --credentials-file ] && file="$2"; shift; done
    id="00000000-0000-4000-8000-$(printf %012d $((RANDOM * RANDOM)))"
    echo "{\"AccountTag\":\"a\",\"TunnelSecret\":\"TUNNEL-SECRET\",\"TunnelID\":\"$id\"}" > "$file"
    mkdir -p "$root/cloud"; echo "$1" > "$root/cloud/$id"
    echo "Created tunnel with token TUNNEL-SECRET" ;;
  *" route dns "*)
    [ -e "$root/fail-route" ] && { cat "$root/fail-route" >&2; exit 1; }
    name="${@: -1}"; case "$name" in *.*) ;; *) name="$name.example.com" ;; esac
    grep -qsx "$name" "$root/taken" && { echo 'ERR Failed to add route: code: 1003, reason: Failed to create record '"$name"' with err An A, AAAA, or CNAME record with that host already exists.' >&2; exit 1; }
    echo "2026-12-31T00:00:00Z INF Added CNAME $name which will route to this tunnel tunnelID=x" >&2 ;;
  *" delete "*)
    [ -e "$root/fail-delete" ] && { cat "$root/fail-delete" >&2; exit 1; }
    which="${@: -1}"
    for f in "$root"/cloud/*; do [ "$(basename "$f")" = "$which" ] || [ "$(cat "$f")" = "$which" ] && { rm "$f"; exit 0; }; done
    echo "ERR $which is neither the ID nor the name of any of your tunnels" >&2; exit 1 ;;
esac
"##;

struct Cloud {
    dir: PathBuf,
    cloudflare: Arc<Cloudflare>,
    /// What the API was asked, and the records it has: (id, name, content).
    asked: Arc<Mutex<Vec<String>>>,
    records: Arc<Mutex<Vec<(String, String, String)>>>,
}

impl Drop for Cloud {
    fn drop(&mut self) {
        self.cloudflare.cancel();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `allowed`: whether the certificate's token may use the API.
async fn cloud(allowed: bool) -> Cloud {
    let dir = std::env::temp_dir().join(format!("frogg-cloud-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("cloudflared");
    std::fs::write(&program, FAKE).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let token = serde_json::json!({ "zoneID": ZONE, "accountID": "a", "apiToken": TOKEN });
    let token = base64::engine::general_purpose::STANDARD.encode(token.to_string());
    let lines: Vec<_> = token
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    let pem = format!(
        "-----BEGIN ARGO TUNNEL TOKEN-----\n{}\n-----END ARGO TUNNEL TOKEN-----\n",
        lines.join("\n")
    );
    std::fs::write(dir.join("cert.pem"), pem).unwrap();
    let (asked, records) = (
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
    );
    let api = api(allowed, asked.clone(), records.clone()).await;
    let cloudflare = Cloudflare::new(program.to_str().unwrap(), &dir.join("guests"), Some(api));
    Cloud {
        dir,
        cloudflare: Arc::new(cloudflare),
        asked,
        records,
    }
}

async fn api(
    allowed: bool,
    asked: Arc<Mutex<Vec<String>>>,
    records: Arc<Mutex<Vec<(String, String, String)>>>,
) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut head = vec![0u8; 8192];
            let n = stream.read(&mut head).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&head[..n]).into_owned();
            let line = head.lines().next().unwrap_or("").to_string();
            let right = head.contains(&format!("Bearer {TOKEN}"));
            asked.lock().unwrap().push(line.clone());
            let (status, body) = if !(allowed && right) {
                ("403 Forbidden", serde_json::json!({ "success": false }))
            } else if line.starts_with("DELETE") {
                let id = line.split(['/', ' ']).rfind(|p| p.starts_with("rec"));
                records.lock().unwrap().retain(|r| Some(r.0.as_str()) != id);
                ("200 OK", serde_json::json!({ "result": {} }))
            } else if line.contains("dns_records") {
                let all = records.lock().unwrap();
                let found: Vec<_> = all
                    .iter()
                    .filter(|r| line.contains(&format!("name={} ", r.1)))
                    .map(|r| serde_json::json!({ "id": r.0, "type": "CNAME", "name": r.1, "content": r.2 }))
                    .collect();
                ("200 OK", serde_json::json!({ "result": found }))
            } else {
                (
                    "200 OK",
                    serde_json::json!({ "result": { "name": "example.com" } }),
                )
            };
            let body = body.to_string();
            let answer = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    base
}

impl Cloud {
    fn say(&self, file: &str, text: &str) {
        std::fs::write(self.dir.join(file), text).unwrap();
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default()
    }

    async fn settled(&self) {
        for _ in 0..200 {
            if !matches!(self.cloudflare.login(), Login::Waiting(_)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("still waiting");
    }

    async fn connect(&self) {
        self.say("approve", "yes");
        self.cloudflare.connect(|| {}).await.unwrap();
        self.settled().await;
        assert!(self.cloudflare.connected());
    }

    fn tunnels(&self) -> usize {
        std::fs::read_dir(self.dir.join("cloud")).map_or(0, Iterator::count)
    }

    /// Adds the record `route dns` made to the API's list, as Cloudflare would.
    fn publish(&self, made: &Made) {
        let name = made.hostname.clone().unwrap();
        let mut all = self.records.lock().unwrap();
        let id = format!("rec{}", all.len());
        all.push((id, name, made.target().unwrap()));
    }
}

#[tokio::test]
async fn signing_in_takes_one_link_and_ends_by_itself() {
    let cloud = cloud(true).await;
    let told = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let tell = told.clone();
    let done = move || tell.store(true, std::sync::atomic::Ordering::Relaxed);
    cloud.cloudflare.connect(done).await.unwrap();
    let Login::Waiting(link) = cloud.cloudflare.login() else {
        panic!("no link");
    };
    assert!(link.expose().starts_with(LOGIN_PAGE) && link.expose().contains("LINK-SECRET"));
    assert!(!format!("{:?}", cloud.cloudflare.login()).contains("LINK-SECRET"));
    // Asking again shows the same link, and starts nothing.
    cloud.cloudflare.connect(|| {}).await.unwrap();
    assert_eq!(cloud.calls().lines().count(), 1);
    assert!(!cloud.cloudflare.connected());
    cloud.say("approve", "yes");
    cloud.settled().await;
    assert!(cloud.cloudflare.connected() && told.load(std::sync::atomic::Ordering::Relaxed));
    assert_eq!(cloud.cloudflare.domain().as_deref(), Some("example.com"));
    assert!(cloud.cloudflare.connect(|| {}).await.is_err(), "one domain");
    // Its own home, nothing of the owner's, and files only the owner reads.
    let env = std::fs::read_to_string(cloud.dir.join("env")).unwrap();
    let home = cloud.cloudflare.home();
    assert!(env.contains(&format!("HOME={}\n", home.display())), "{env}");
    assert!(!env.contains("CARGO") && !env.contains("TUNNEL_"), "{env}");
    let mode = |p: PathBuf| p.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(home.join(".cloudflared/cert.pem")), 0o600);
    assert_eq!(
        (mode(home.join(".cloudflared")), mode(home)),
        (0o700, 0o700)
    );
}

#[tokio::test]
async fn a_refused_or_cancelled_sign_in_leaves_nothing() {
    let cloud = cloud(true).await;
    cloud.say("approve", "no");
    cloud
        .cloudflare
        .connect(|| panic!("nobody agreed"))
        .await
        .unwrap();
    cloud.settled().await;
    let Login::Failed(why) = cloud.cloudflare.login() else {
        panic!("it failed");
    };
    assert!(!why.contains(TOKEN), "{why}");
    assert!(!cloud.cloudflare.connected());
    std::fs::remove_file(cloud.dir.join("approve")).unwrap();
    cloud
        .cloudflare
        .connect(|| panic!("cancelled"))
        .await
        .unwrap();
    let pid = std::fs::read_to_string(cloud.dir.join("login.pid")).unwrap();
    cloud.cloudflare.cancel();
    assert_eq!(cloud.cloudflare.login(), Login::Idle);
    for _ in 0..100 {
        let line = std::fs::read(format!("/proc/{}/cmdline", pid.trim())).unwrap_or_default();
        if line.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("cloudflared goes on after a cancel");
}

#[tokio::test]
async fn an_address_is_made_and_deleted_with_all_that_belongs_to_it() {
    let cloud = cloud(true).await;
    cloud.connect().await;
    let made = cloud.cloudflare.allocate("abc", "shop").await.unwrap();
    assert_eq!(made.hostname.as_deref(), Some("shop.example.com"));
    assert!(!cloud.calls().contains("overwrite") && !cloud.calls().contains("route dns -f"));
    assert!(!cloud.calls().contains("SECRET"), "{}", cloud.calls());
    assert_eq!(cloud.cloudflare.of("abc"), Some(made.clone()));
    cloud.publish(&made);
    // Somebody else's, and one of ours that was since pointed elsewhere.
    let mut others = vec![(
        "recx".to_string(),
        "www.example.com".to_string(),
        "x".to_string(),
    )];
    others.push((
        "recy".into(),
        "shop.example.com".into(),
        "other.cfargotunnel.com".into(),
    ));
    cloud.records.lock().unwrap().extend(others.clone());
    assert!(cloud.cloudflare.release("abc").await.is_empty());
    assert_eq!(*cloud.records.lock().unwrap(), others);
    assert_eq!((cloud.tunnels(), cloud.cloudflare.made().len()), (0, 0));
    assert!(!cloud.cloudflare.credentials("abc").exists());
    // Nothing was made for this one, so nothing is asked.
    let before = cloud.calls();
    assert!(cloud.cloudflare.release("unknown").await.is_empty());
    assert_eq!(cloud.calls(), before);
}

#[tokio::test]
async fn a_name_in_use_is_left_alone() {
    let cloud = cloud(true).await;
    cloud.connect().await;
    cloud.say("taken", "www.example.com\n");
    let error = cloud.cloudflare.allocate("abc", "www").await.unwrap_err();
    assert_eq!(error, Refused::Taken("www.example.com".into()));
    let asked = cloud.asked.lock().unwrap().join("\n");
    assert!(
        !asked.contains("DELETE") && !asked.contains("dns_records"),
        "{asked}"
    );
    assert_eq!((cloud.tunnels(), cloud.cloudflare.made().len()), (0, 0));
    let other = suggestion("www");
    assert!(other.starts_with("www-") && label(&other).is_ok());
}

#[tokio::test]
async fn without_the_api_the_domain_is_learned_and_the_rest_is_told() {
    let cloud = cloud(false).await;
    cloud.connect().await;
    assert_eq!(cloud.cloudflare.domain(), None);
    let made = cloud.cloudflare.allocate("abc", "shop").await.unwrap();
    assert_eq!(made.hostname.as_deref(), Some("shop.example.com"));
    assert_eq!(cloud.cloudflare.domain().as_deref(), Some("example.com"));
    let left = cloud.cloudflare.release("abc").await;
    assert_eq!(left.len(), 1, "{left:?}");
    let target = made.target().unwrap();
    assert!(left[0].contains("shop.example.com") && left[0].contains(&target));
    assert!(!left[0].contains(TOKEN));
    // The tunnel itself is gone, and the record stays written down for another try.
    assert_eq!((cloud.tunnels(), cloud.cloudflare.made().len()), (0, 1));
}

#[tokio::test]
async fn failures_clean_up_and_say_nothing_secret() {
    let cloud = cloud(true).await;
    cloud.connect().await;
    let expired = format!("ERR Unauthorized: token {TOKEN} was refused");
    cloud.say("fail-create", &expired);
    let Refused::Other(error) = cloud.cloudflare.allocate("a", "shop").await.unwrap_err() else {
        panic!("not taken");
    };
    assert!(
        error.contains("connect it again") && !error.contains(TOKEN),
        "{error}"
    );
    std::fs::remove_file(cloud.dir.join("fail-create")).unwrap();
    cloud.say("fail-route", "ERR code: 1234, reason: no TUNNEL-SECRET");
    let Refused::Other(error) = cloud.cloudflare.allocate("a", "shop").await.unwrap_err() else {
        panic!("not taken");
    };
    assert!(
        error.contains("1234") && !error.contains("SECRET"),
        "{error}"
    );
    assert_eq!((cloud.tunnels(), cloud.cloudflare.made().len()), (0, 0));
    std::fs::remove_file(cloud.dir.join("fail-route")).unwrap();
    // A tunnel that could not be deleted is tried again later.
    cloud.cloudflare.allocate("a", "shop").await.unwrap();
    cloud.say("fail-delete", "ERR status 500");
    let left = cloud.cloudflare.release("a").await;
    assert!(left[0].contains("frogg-sandbox-a"), "{left:?}");
    std::fs::remove_file(cloud.dir.join("fail-delete")).unwrap();
    cloud.cloudflare.sweep(|id| id == "a").await;
    assert_eq!(cloud.tunnels(), 1, "still in use");
    cloud.cloudflare.sweep(|_| false).await;
    assert_eq!((cloud.tunnels(), cloud.cloudflare.made().len()), (0, 0));
}

#[tokio::test]
async fn a_crash_between_making_and_noting_is_found_by_name() {
    let cloud = cloud(true).await;
    cloud.connect().await;
    cloud.cloudflare.allocate("abc", "shop").await.unwrap();
    let mut made = cloud.cloudflare.of("abc").unwrap();
    (made.tunnel_id, made.hostname) = (None, None);
    cloud.cloudflare.note(&made).unwrap();
    assert!(cloud.cloudflare.release("abc").await.is_empty());
    assert_eq!(cloud.tunnels(), 0);
}

#[tokio::test]
async fn forgetting_deletes_the_certificate() {
    let cloud = cloud(true).await;
    cloud.connect().await;
    cloud.cloudflare.forget().unwrap();
    assert!(!cloud.cloudflare.connected() && !cloud.dir.join("guests/cloudflare").exists());
    assert_eq!(cloud.cloudflare.domain(), None);
}

#[test]
fn names_and_what_cloudflared_says() {
    for good in ["shop", "a", "web-shop-2", " Shop "] {
        assert!(label(good).is_ok(), "{good}");
    }
    for bad in ["", "-a", "a-", "a.b", "a_b", "a b", "é", &"a".repeat(51)] {
        assert!(label(bad).is_err(), "{bad}");
    }
    let said = "2026 INF Added CNAME Shop.example.com which will route to this tunnel tunnelID=1";
    assert_eq!(routed(said).as_deref(), Some("shop.example.com"));
    let said = "2026 INF shop.example.com is already configured to route to your tunnel";
    assert_eq!(routed(said).as_deref(), Some("shop.example.com"));
    assert_eq!(routed("Added CNAME x;y which"), None);
}

#[test]
fn it_is_found_on_the_path_and_knows_only_froggs_home() {
    let command = cloudflared("cloudflared", Path::new("/frogg/home"));
    let of = |name: &str| {
        let mut all = command.as_std().get_envs();
        all.find(|(k, _)| *k == name).and_then(|(_, v)| v)
    };
    assert_eq!(of("PATH"), std::env::var_os("PATH").as_deref());
    assert_eq!(of("HOME"), Some(std::ffi::OsStr::new("/frogg/home")));
    assert!(of("CARGO_MANIFEST_DIR").is_none());
}
