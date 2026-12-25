//! Device names nobody chose. Clients name themselves when they pair and in every hello; older
//! ones could only say "Frogg Next on Android". Such a name gives way to a better one the
//! device sends later, while a name a person typed is kept.

const OSES: [&str; 10] = [
    "android", "iphone", "ipad", "ios", "windows", "mac", "macos", "linux", "chromeos", "web",
];
const BROWSERS: [&str; 6] = ["chrome", "edge", "opera", "firefox", "safari", "browser"];
const PLACEHOLDERS: [&str; 6] = [
    "unnamed device",
    "paired device",
    "browser",
    "mobile",
    "cli",
    "mcp",
];

/// How much a name tells: 0 the kind of app or system, 1 the browser, 2 the device itself.
fn detail(name: &str) -> u8 {
    let name = name.trim().to_lowercase();
    if name.is_empty() || PLACEHOLDERS.contains(&name.as_str()) || OSES.contains(&name.as_str()) {
        return 0;
    }
    match name.rsplit_once(" on ") {
        Some((app, os)) if OSES.contains(&os) => {
            if BROWSERS.contains(&app) {
                1
            } else if app == "frogg" || app.starts_with("frogg ") {
                0
            } else {
                2
            }
        }
        _ => 2,
    }
}

/// Whether the name says nothing about which device, or whose, it is.
pub fn is_generic(name: &str) -> bool {
    detail(name) < 2
}

/// Whether `offered`, from the device itself, should replace its `stored` name.
pub fn improves(stored: &str, offered: &str) -> bool {
    detail(offered) > detail(stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_better_name_replaces_only_an_automatic_one() {
        assert!(improves("Frogg Next on Android", "Pixel 8 Pro"));
        assert!(improves("Frogg Next RS on Android", "Pixel 8 Pro"));
        assert!(improves("Frogg Next on Web", "Chrome on Windows"));
        assert!(improves("Windows", "STEVE-PC"));
        assert!(improves("Chrome on Mac", "studio"));
        assert!(!improves("Steve PC", "DESKTOP-1"));
        assert!(!improves("Work on Windows", "DESKTOP-1"));
        assert!(!improves("Frogg Next on Android", "Android"));
        assert!(!improves("Pixel 8 Pro", "Chrome on Windows"));
        assert!(is_generic("Frogg Next on Mac") && !is_generic("Ada"));
    }
}
