use super::*;
use std::io::Write as _;

/// A throwaway key made for these tests, a one-file zip and its signature by `cargo tauri signer`.
const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEIzQThEQzVBMzVERkNDQzAKUldUQXpOODFXdHlvczAveFo5eUlQcndUR1R0ZjNCQjBzTkM5Uk0wK1pQTE5TTVVZb25RaDdzYmYK";
const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUQXpOODFXdHlvcy9lZDFIbXNublNwcVllcU44VzdxZktLeXVkZkdpYk95eG5BM1NGNmVpRGlmYlU5VDNGRVNieis1T0RMNTVKU2RwVERRVUpsT0RHOG5IbFNNNldhRVEwPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4NzAyNTQ5CWZpbGU6RnJvZ2ctV29ya2VyLTAuOC4zLXdpbmRvd3MteDY0LnppcApEeUhUVEhRTWpqckd2ajJ1bEVJWmJab3F1NFZtUU55b1hGbGFMNGxncGYyYmJZalh3eDhVNDhxZ2xBU3RHYmorRGg0a3RLQ1Rqd01pRnptcHNlL2VDdz09Cg==";
const PACKAGE: &str = "UEsDBBQAAAAAAAAAIVCDFtyMAQAAAAEAAAAdAAAAZnJvZ2ctd29ya2VyL2Zyb2dnLXdvcmtlci5leGV4UEsBAhQDFAAAAAAAAAAhUIMW3IwBAAAAAQAAAB0AAAAAAAAAAAAAAIABAAAAAGZyb2dnLXdvcmtlci9mcm9nZy13b3JrZXIuZXhlUEsFBgAAAAABAAEASwAAADwAAAAAAA==";

/// `frogg-worker.json` for that package, its signature, and one of the same text as `other.json`.
const MANIFEST: &str = r#"{
  "version": "0.8.3",
  "packages": {
    "windows-x64": {
      "file": "Frogg-Worker-0.8.3-windows-x64.zip",
      "url": "https://github.com/frogg-app/frogg/releases/download/worker-v0.8.3/Frogg-Worker-0.8.3-windows-x64.zip",
      "sha256": "e26a72f23dabfa59802011129282ae82e210c9004dd4616888cc8bf7e07fccae",
      "bytes": 157,
      "signature": "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUQXpOODFXdHlvcy9lZDFIbXNublNwcVllcU44VzdxZktLeXVkZkdpYk95eG5BM1NGNmVpRGlmYlU5VDNGRVNieis1T0RMNTVKU2RwVERRVUpsT0RHOG5IbFNNNldhRVEwPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4NzAyNTQ5CWZpbGU6RnJvZ2ctV29ya2VyLTAuOC4zLXdpbmRvd3MteDY0LnppcApEeUhUVEhRTWpqckd2ajJ1bEVJWmJab3F1NFZtUU55b1hGbGFMNGxncGYyYmJZalh3eDhVNDhxZ2xBU3RHYmorRGg0a3RLQ1Rqd01pRnptcHNlL2VDdz09Cg=="
    }
  }
}
"#;
const MANIFEST_SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUQXpOODFXdHlvczgwWEhvUTNSdmtTb1N5TEdQY1NlZ2ZraWZUdnRBTkgvRkJvMlpacDZXVmdoNHk0czZPeFd1Ui91WnpZSU44WElSYkFVSEUzcGJxM1BjMkRnMy9JMGdVPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4NzAyNTQ5CWZpbGU6ZnJvZ2ctd29ya2VyLmpzb24KeDNLUGNBQ0VxTzQ0QWprd1Z2eGdLd1QvajhEV3dWMHpjMElNSHU2QWE5NXRBekJIS2lxbGxSN1hoRHhoUnJhazliRitRa0xONG5yRWk1YW1FczdFREE9PQo=";
const OTHER_SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUQXpOODFXdHlvcyt5NnJRWjl2bkJpZ3VNT3lXaEJGa1BFSE0vRzZUK1RITnN6eGxlNjlObzQyWkNHMWFUblJUdTZNb3dCVmJyT2Q0T3Z5dCtlTXM1dWZwZWdZSklkYmdrPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4NzAyNTQ5CWZpbGU6b3RoZXIuanNvbgpPOXovbE9XWDU1Vm8rd3hPM1dnOC9ZbDlMbkNxWnVmQ1QxWmEyOHNpb3g2N1RiQ0VBZnhENmdXcmhJRHptK3pFUGp3SDlIQ1ducHNDUEJ4bGxXU3ZBZz09Cg==";
const WINDOWS: &str = "windows-x64";

fn package() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(PACKAGE)
        .unwrap()
}

fn version(v: &str) -> Version {
    Version::parse(v).unwrap()
}

fn name(v: &str) -> String {
    package_name(&version(v), WINDOWS)
}

#[test]
fn accepts_only_exact_pairing_links() {
    let key = format!("{}a", "b".repeat(51));
    for at in [
        "10.0.0.2:6970",
        "my-host.lan:1",
        "[fe80::1]:65535",
        "h:6970",
    ] {
        assert_eq!(parse_link(&format!("frogg-worker://{at}/{key}")), Some(at));
    }
    for bad in [
        format!("http://10.0.0.2:6970/{key}"),
        format!("FROGG-WORKER://10.0.0.2:6970/{key}"),
        format!(" frogg-worker://10.0.0.2:6970/{key}"),
        format!("frogg-worker://10.0.0.2:6970/{key}\n"),
        format!("frogg-worker://10.0.0.2:6970/{key} --quit"),
        format!("frogg-worker://10.0.0.2:6970/{key}/"),
        format!("frogg-worker://10.0.0.2:6970/{key}a"),
        format!("frogg-worker://10.0.0.2:6970/{}", &key[1..]),
        // A 33rd, incomplete byte, and characters outside the alphabet.
        format!("frogg-worker://10.0.0.2:6970/{}", "b".repeat(52)),
        format!("frogg-worker://10.0.0.2:6970/{}a", "1".repeat(51)),
        format!("frogg-worker://10.0.0.2:6970/{}a", "B".repeat(51)),
        format!("frogg-worker://10.0.0.2/{key}"),
        format!("frogg-worker://10.0.0.2:/{key}"),
        format!("frogg-worker://10.0.0.2:0/{key}"),
        format!("frogg-worker://10.0.0.2:+80/{key}"),
        format!("frogg-worker://10.0.0.2:65536/{key}"),
        format!("frogg-worker://:6970/{key}"),
        format!("frogg-worker://a b:6970/{key}"),
        format!("frogg-worker://user@host:6970/{key}"),
        format!("frogg-worker://\"host:6970/{key}"),
        format!("frogg-worker://\u{202e}host:6970/{key}"),
        format!("frogg-worker://-host:6970/{key}"),
        format!("frogg-worker://a..b:6970/{key}"),
        format!("frogg-worker://[::g]:6970/{key}"),
        String::new(),
    ] {
        assert_eq!(parse_link(&bad), None, "{bad:?}");
    }
}

#[test]
fn accepts_the_signed_package_under_its_own_name() {
    let file = name("0.8.3");
    assert_eq!(verify(&package(), SIGNATURE, KEY, &file), Ok(()));
}

#[test]
fn refuses_a_tampered_package() {
    let file = name("0.8.3");
    for i in [0, 60, package().len() - 1] {
        let mut bytes = package();
        bytes[i] ^= 1;
        assert!(verify(&bytes, SIGNATURE, KEY, &file).is_err(), "byte {i}");
    }
    assert!(verify(b"", SIGNATURE, KEY, &file).is_err());
}

#[test]
fn refuses_another_key_and_missing_signatures() {
    let conf: serde_json::Value =
        serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
    let frogg = conf["plugins"]["updater"]["pubkey"].as_str().unwrap();
    let file = name("0.8.3");
    let e = verify(&package(), SIGNATURE, frogg, &file).unwrap_err();
    // The key itself must be readable: a broken one would fail this test for the wrong reason.
    assert!(e.to_lowercase().contains("key"), "{e}");
    for bad in ["", "not a signature", KEY] {
        assert!(verify(&package(), bad, KEY, &file).is_err());
    }
}

#[test]
fn refuses_an_older_or_renamed_package() {
    // Rightly signed, but as 0.8.3: serving it for another version or product must fail.
    for file in [
        name("0.8.4"),
        name("0.8.2"),
        "Frogg-Next-0.8.3-windows-x64.exe".into(),
    ] {
        assert!(verify(&package(), SIGNATURE, KEY, &file).is_err(), "{file}");
    }
}

#[test]
fn refuses_an_edited_signed_name() {
    let text = |s: &str| {
        let b = base64::engine::general_purpose::STANDARD.decode(s).unwrap();
        String::from_utf8(b).unwrap()
    };
    let edited = text(SIGNATURE).replace("0.8.3", "0.8.4");
    let edited = base64::engine::general_purpose::STANDARD.encode(edited);
    assert!(verify(&package(), &edited, KEY, &name("0.8.4")).is_err());
}

fn code<T: std::fmt::Debug>(result: Result<T, Failure>) -> &'static str {
    result.unwrap_err().0
}

fn feed() -> Feed {
    read_feed(MANIFEST.as_bytes(), MANIFEST_SIGNATURE, KEY, WINDOWS).unwrap()
}

#[test]
fn reads_a_signed_manifest_and_its_package() {
    let feed = feed();
    assert_eq!(feed.version, version("0.8.3"));
    assert_eq!(
        feed.url,
        "https://github.com/frogg-app/frogg/releases/download/worker-v0.8.3/\
         Frogg-Worker-0.8.3-windows-x64.zip"
    );
    assert_eq!(check(&package(), &feed, KEY), Ok(()));
    let elsewhere = read_feed(MANIFEST.as_bytes(), MANIFEST_SIGNATURE, KEY, "linux-x64");
    assert_eq!(code(elsewhere), "missing");
}

#[test]
fn refuses_a_manifest_not_signed_as_the_feed() {
    let read =
        |text: &str, signature: &str| code(read_feed(text.as_bytes(), signature, KEY, WINDOWS));
    // Rightly signed, but under another name.
    assert_eq!(
        verify(MANIFEST.as_bytes(), OTHER_SIGNATURE, KEY, "other.json"),
        Ok(())
    );
    assert_eq!(read(MANIFEST, OTHER_SIGNATURE), "untrusted");
    let edited = MANIFEST.replace("\"bytes\": 157", "\"bytes\": 158");
    assert_ne!(edited, MANIFEST);
    assert_eq!(read(&edited, MANIFEST_SIGNATURE), "untrusted");
    assert_eq!(read(MANIFEST, SIGNATURE), "untrusted");
    assert_eq!(read(MANIFEST, ""), "untrusted");
}

#[test]
fn refuses_a_manifest_that_names_anything_else() {
    assert!(parse_feed(MANIFEST.as_bytes(), WINDOWS).is_ok());
    for (from, to) in [
        ("\"version\": \"0.8.3\"", "\"version\": \"0.8.4\""),
        ("0.8.3", "0.8.3-next.1"),
        ("0.8.3", "0.8"),
        ("0.8.3", " 0.8.3"),
        ("0.8.3", "../0.8.3"),
        ("\"file\": \"Frogg-Worker", "\"file\": \"Other"),
        ("https://github.com", "http://github.com"),
        ("frogg-app/frogg", "someone/frogg"),
        ("/worker-v0.8.3/", "/worker-v0.8.2/"),
        ("{", ""),
    ] {
        let text = MANIFEST.replace(from, to);
        assert_ne!(text, MANIFEST, "{from}");
        let result = parse_feed(text.as_bytes(), WINDOWS);
        assert_eq!(code(result), "untrusted", "{from} -> {to}");
    }
}

#[test]
fn refuses_a_package_the_manifest_does_not_describe() {
    let (good, zip) = (feed(), package());
    let mut other = zip.clone();
    other[60] ^= 1;
    let refused = |package: &[u8], feed: &Feed| match check(package, feed, KEY) {
        Err(Failure("untrusted", why)) => why,
        other => panic!("{other:?}"),
    };
    assert!(refused(&other, &good).contains("checksum"));
    assert!(refused(&zip[1..], &good).contains("bytes"));
    let mut feed = good.clone();
    feed.bytes += 1;
    assert!(refused(&zip, &feed).contains("bytes"));
    let mut feed = good.clone();
    feed.sha256 = "0".repeat(64);
    assert!(refused(&zip, &feed).contains("checksum"));
    // Size and checksum are right, the package's own signature isn't.
    let mut feed = good;
    feed.signature = MANIFEST_SIGNATURE.into();
    refused(&zip, &feed);
}

/// A PC's [`base`].
struct Pc(tempfile::TempDir);

impl Pc {
    fn new() -> Self {
        Pc(tempfile::tempdir().unwrap())
    }
    fn put(&self, path: &str, text: &str) -> PathBuf {
        let path = self.0.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
    fn installed(&self, version: &str) -> PathBuf {
        self.put(&format!("{PROGRAMS}/{FOLDER}/version"), version);
        self.put(&format!("{PROGRAMS}/{FOLDER}/{EXE}"), "x")
    }
    fn ran(&self, version: &str) {
        self.put(&format!("{SETTINGS}/running"), version);
    }
    fn settings(&self, text: &str) {
        self.put(&format!("{SETTINGS}/settings.json"), text);
    }
    fn updated(&self, version: &str) -> PathBuf {
        self.ran(version);
        let exe = format!("{SETTINGS}/versions/{version}/frogg-worker/{EXE}");
        self.put(&exe, "x")
    }
    fn plan(&self, latest: &str) -> Result<Plan, Failure> {
        plan(self.0.path(), Some(&version(latest)))
    }
}

#[test]
fn installs_only_a_newer_worker() {
    let pc = Pc::new();
    assert_eq!(pc.plan("0.8.3"), Ok(Plan::Install));
    assert_eq!(code(plan(pc.0.path(), None)), "missing");
    let exe = pc.installed("0.8.3\n");
    assert_eq!(pc.plan("0.8.10"), Ok(Plan::Install));
    assert_eq!(pc.plan("0.8.3"), Ok(Plan::Start(exe.clone())));
    assert_eq!(pc.plan("0.8.2"), Ok(Plan::Start(exe.clone())), "downgrade");
    assert_eq!(plan(pc.0.path(), None), Ok(Plan::Start(exe.clone())));
    fs::remove_file(exe).unwrap();
    assert_eq!(pc.plan("0.8.3"), Ok(Plan::Install), "nothing to start");
}

#[test]
fn counts_the_version_a_worker_updated_itself_to() {
    let pc = Pc::new();
    pc.installed("0.8.3");
    let updated = pc.updated("0.8.5");
    assert_eq!(pc.plan("0.8.6"), Ok(Plan::Install));
    for latest in ["0.8.5", "0.8.4"] {
        assert_eq!(pc.plan(latest), Ok(Plan::Start(updated.clone())));
    }
    // Installed again later: that one is the newest.
    let installed = pc.installed("0.8.6");
    assert_eq!(pc.plan("0.8.6"), Ok(Plan::Start(installed)));
}

#[test]
fn never_goes_below_a_worker_run_from_elsewhere() {
    let pc = Pc::new();
    pc.ran("0.8.5");
    assert_eq!(code(pc.plan("0.8.4")), "failed");
    assert_eq!(pc.plan("0.8.5"), Ok(Plan::Install));
    let exe = pc.installed("0.8.3");
    assert_eq!(pc.plan("0.8.4"), Ok(Plan::Start(exe)));
    assert_eq!(pc.plan("0.8.5"), Ok(Plan::Install));
}

#[test]
fn tells_what_the_worker_here_is_up_to() {
    let pc = Pc::new();
    let latest = version("0.8.5");
    let look = |running| here(pc.0.path(), Some(&latest), running);
    let link = format!("frogg-worker://10.0.0.2:6970/{}a", "b".repeat(51));
    let settings = serde_json::json!({ "link": link }).to_string();
    pc.settings(&settings);
    pc.ran("0.8.4");
    assert_eq!(look(false), Here::default(), "only settings are left");
    // Run from a folder of its owner's.
    let elsewhere = look(true);
    assert!(!elsewhere.installed && elsewhere.outdated);
    assert_eq!(elsewhere.have.as_deref(), Some("0.8.4"));
    assert_eq!(elsewhere.paired, Some(format!("{}a", "b".repeat(51))));
    pc.updated("0.8.5");
    let current = look(true);
    assert!(current.installed && current.running && !current.outdated);
    assert!(!here(pc.0.path(), None, true).outdated, "feed unknown");
    for unpaired in [r#"{"link":""}"#, "{}", "damaged"] {
        pc.settings(unpaired);
        assert_eq!(look(true).paired, None, "{unpaired}");
    }
}

#[test]
fn an_app_version_is_older_than_any_worker() {
    for old in ["1.8.0-next.56", "1.8.0+1", "garbage", ""] {
        let pc = Pc::new();
        let exe = pc.installed(old);
        assert_eq!(pc.plan("0.8.3"), Ok(Plan::Install), "{old:?}");
        assert_eq!(plan(pc.0.path(), None), Ok(Plan::Start(exe)));
        pc.ran(old);
        assert_eq!(pc.plan("0.8.3"), Ok(Plan::Install), "{old:?}");
    }
}

fn zip_of(entries: &[(String, &str)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in entries {
        z.start_file(name.as_str(), options).unwrap();
        z.write_all(text.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

/// The least a package has, each file with its own name as text.
fn good() -> Vec<(String, &'static str)> {
    let file = |n: &&'static str| (format!("frogg-worker/{n}"), *n);
    NEEDED.iter().map(file).collect()
}

#[test]
fn unpacks_a_good_package() {
    let dir = tempfile::tempdir().unwrap();
    let mut files = good();
    files.push((
        "frogg-worker/runtime/browsers/chromium-1/a b.pak".into(),
        "x",
    ));
    unpack(&zip_of(&files), dir.path()).unwrap();
    let read = |p: &str| fs::read_to_string(dir.path().join(p)).unwrap();
    assert_eq!(read(EXE), EXE);
    assert_eq!(read("runtime/browsers/chromium-1/a b.pak"), "x");
    for i in 0..NEEDED.len() {
        let mut files = good();
        files.remove(i);
        assert!(unpack(&zip_of(&files), tempfile::tempdir().unwrap().path()).is_err());
    }
}

#[cfg(unix)]
#[test]
fn keeps_programs_runnable() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut z = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    for (name, text) in good() {
        let mode = if name.ends_with("node") { 0o755 } else { 0o644 };
        let options = zip::write::SimpleFileOptions::default().unix_permissions(mode);
        z.start_file(name, options).unwrap();
        z.write_all(text.as_bytes()).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    unpack(&z.finish().unwrap().into_inner(), dir.path()).unwrap();
    let runs = |p: &str| {
        let mode = fs::metadata(dir.path().join(p))
            .unwrap()
            .permissions()
            .mode();
        mode & 0o100 != 0
    };
    assert_eq!(runs("runtime/node"), cfg!(target_os = "linux"));
    assert!(!runs(EXE));
}

#[test]
fn refuses_paths_outside_the_package() {
    for bad in [
        "../evil.exe",
        "/evil.exe",
        "evil.exe",
        "frogg-worker/evil.exe",
        "frogg-worker/version",
        "frogg-worker/runtime",
        "frogg-worker/../evil.exe",
        "frogg-worker/runtime/../../evil.exe",
        "frogg-worker/runtime/..\\..\\evil.exe",
        "frogg-worker/runtime//evil.exe",
        "frogg-worker/runtime/./evil.exe",
        "frogg-worker/runtime/C:/evil.exe",
        "frogg-worker/runtime/a.txt:stream",
        "frogg-worker/runtime/.. /evil.exe",
        "frogg-worker/runtime/a.",
        "frogg-worker/runtime/NUL",
        "frogg-worker/runtime/com1.txt",
        "frogg-worker/runtime/a\u{202e}b",
    ] {
        assert_eq!(target(bad), None, "{bad:?}");
    }
    let outer = tempfile::tempdir().unwrap();
    let to = outer.path().join("in");
    fs::create_dir(&to).unwrap();
    let mut files = good();
    files.push(("frogg-worker/runtime/../../evil.exe".into(), "evil"));
    assert!(unpack(&zip_of(&files), &to).is_err());
    assert!(!outer.path().join("evil.exe").exists());
}

#[test]
fn refuses_links_and_repeated_names() {
    let mut z = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    z.add_symlink("frogg-worker/runtime/link", "/etc", options)
        .unwrap();
    let bytes = z.finish().unwrap().into_inner();
    let dir = tempfile::tempdir().unwrap();
    assert!(unpack(&bytes, dir.path()).is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

    let mut files = good();
    let node = NEEDED[NEEDED.len() - 1].replace("node", "NODE");
    files.push((format!("frogg-worker/{node}"), "other"));
    assert!(unpack(&zip_of(&files), tempfile::tempdir().unwrap().path()).is_err());
}
