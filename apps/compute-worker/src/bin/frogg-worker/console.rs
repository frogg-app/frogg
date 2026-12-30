//! Terminal version, for systems without a status bar item yet.
use crate::{app::App, say};
use std::{io, sync::Arc, time::Duration};

pub fn fatal(_: &str) {}

pub fn only_one() -> bool {
    true
}

pub fn keep_autostart() -> io::Result<()> {
    Ok(())
}

pub fn run(app: Arc<App>) -> io::Result<()> {
    let a = app.clone();
    std::thread::spawn(move || {
        println!("Type p to pause or resume, or paste a pairing link.");
        for line in io::stdin().lines().map_while(Result::ok) {
            if line.trim().eq_ignore_ascii_case("p") {
                a.toggle_pause();
            } else if matches!(a.pair(&line), Ok(true)) {
                say!("paired");
            }
        }
    });
    let mut last = String::new();
    loop {
        let (look, text) = app.status();
        if text != last {
            say!("status: {text} ({look:?})");
            last = text;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}
