use super::*;
use std::io::Write as _;

/// A throwaway key made for these tests, a one-file zip and its signature by `cargo tauri signer`.
const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEI3MjY2N0Y4RjY0OTlDRDAKUldUUW5FbjIrR2NtdDZUVjFObFY5aW9IWHlYdmRPRFhvdjlFdkdTVXBJQzRHV3Blb0pKdUZKWEMK";
const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUUW5FbjIrR2NtdDdtSGN4MjZBQ0NOYnl5Q0w1Z2E1RytTYUNJQmNFeUJzTERibnZtcXNPNnY3UUY0b29xMDdrWTVkVlZLYzVxN3hkTXM1L0U0WkpqVWV5aTczM1BIWHdvPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4NTE3NTY1CWZpbGU6RnJvZ2ctV29ya2VyLTEuOC4wLW5leHQuNDUtd2luZG93cy14NjQuemlwCkNpTFRtSUYxUFdWSCtxcmpob1BZZDdZa3ZVWXdmOHZ0NE1aZjFLRG1LVmZUTVFBalNkVjcwNU9WOXFOY2k2djNsYzBRWTl1dlI3elN3Nkp4YTRWWkN3PT0K";
const PACKAGE: &str = "UEsDBBQAAAAAAAAAIVCDFtyMAQAAAAEAAAAdAAAAZnJvZ2ctd29ya2VyL2Zyb2dnLXdvcmtlci5leGV4UEsBAhQDFAAAAAAAAAAhUIMW3IwBAAAAAQAAAB0AAAAAAAAAAAAAAIABAAAAAGZyb2dnLXdvcmtlci9mcm9nZy13b3JrZXIuZXhlUEsFBgAAAAABAAEASwAAADwAAAAAAA==";

fn package() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(PACKAGE)
        .unwrap()
}

fn version(v: &str) -> semver::Version {
    semver::Version::parse(v).unwrap()
}

fn name(v: &str) -> String {
    package_name(&version(v))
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
    let file = name("1.8.0-next.45");
    assert_eq!(verify(&package(), SIGNATURE, KEY, &file), Ok(()));
}

#[test]
fn refuses_a_tampered_package() {
    let file = name("1.8.0-next.45");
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
    let file = name("1.8.0-next.45");
    let e = verify(&package(), SIGNATURE, frogg, &file).unwrap_err();
    // The key itself must be readable: a broken one would fail this test for the wrong reason.
    assert!(e.to_lowercase().contains("key"), "{e}");
    for bad in ["", "not a signature", KEY] {
        assert!(verify(&package(), bad, KEY, &file).is_err());
    }
}

#[test]
fn refuses_an_older_or_renamed_package() {
    // Rightly signed, but as next.45: serving it for another version or product must fail.
    for file in [
        name("1.8.0-next.46"),
        name("1.8.0-next.44"),
        "Frogg-Next-1.8.0-next.45-windows-x64.exe".into(),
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
    let edited = text(SIGNATURE).replace("next.45", "next.46");
    let edited = base64::engine::general_purpose::STANDARD.encode(edited);
    assert!(verify(&package(), &edited, KEY, &name("1.8.0-next.46")).is_err());
}

#[test]
fn never_replaces_a_newer_worker() {
    let dir = tempfile::tempdir().unwrap();
    let ours = version("1.8.0-next.45");
    assert!(needs_install(dir.path(), &ours));
    fs::write(dir.path().join(EXE), "x").unwrap();
    assert!(needs_install(dir.path(), &ours), "no version: incomplete");
    for (installed, replace) in [
        ("1.8.0-next.44", true),
        ("1.8.0-next.9", true),
        ("1.8.0-next.45\n", false),
        ("1.8.0-next.46", false),
        ("1.8.0", false),
        ("garbage", true),
    ] {
        fs::write(dir.path().join(VERSION_FILE), installed).unwrap();
        assert_eq!(needs_install(dir.path(), &ours), replace, "{installed}");
    }
    fs::write(dir.path().join(VERSION_FILE), "9.0.0").unwrap();
    fs::remove_file(dir.path().join(EXE)).unwrap();
    assert!(needs_install(dir.path(), &ours), "nothing to start");
}

fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in entries {
        z.start_file(*name, options).unwrap();
        z.write_all(text.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

const GOOD: [(&str, &str); 3] = [
    ("frogg-worker/frogg-worker.exe", "worker"),
    ("frogg-worker/runtime/frogg-worker-guest.exe", "guest"),
    ("frogg-worker/runtime/node.exe", "node"),
];

#[test]
fn unpacks_a_good_package() {
    let dir = tempfile::tempdir().unwrap();
    let mut files = GOOD.to_vec();
    files.push(("frogg-worker/runtime/browsers/chromium-1/a b.pak", "x"));
    unpack(&zip_of(&files), dir.path()).unwrap();
    let read = |p: &str| fs::read_to_string(dir.path().join(p)).unwrap();
    assert_eq!(read("frogg-worker.exe"), "worker");
    assert_eq!(read("runtime/browsers/chromium-1/a b.pak"), "x");
    assert!(unpack(&zip_of(&GOOD[..2]), tempfile::tempdir().unwrap().path()).is_err());
}

#[test]
fn refuses_paths_outside_the_package() {
    for bad in [
        "../evil.exe",
        "/evil.exe",
        "evil.exe",
        "frogg-worker/evil.exe",
        "frogg-worker/version",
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
    let mut files = GOOD.to_vec();
    files.push(("frogg-worker/runtime/../../evil.exe", "evil"));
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

    let mut files = GOOD.to_vec();
    files.push(("frogg-worker/runtime/NODE.exe", "other"));
    assert!(unpack(&zip_of(&files), tempfile::tempdir().unwrap().path()).is_err());
}
