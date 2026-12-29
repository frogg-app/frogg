//! CI jobs on the PC's side. Like a build, but always in a sandbox of its own: emptied before and
//! after, and never beside anything else. Only while one runs may the sandbox's connections pass.
use crate::{
    app::{App, Job},
    builds::Build,
    config,
    policy::Verdict,
    say,
};
use compute_worker::{
    frame::{Frame, Kind},
    runs::Header,
};
use std::{
    io,
    sync::{atomic::Ordering, mpsc, Arc},
    time::{Duration, Instant},
};

/// For sending tools and starting the sandbox, on top of the job's own limit.
const EXTRA: Duration = Duration::from_secs(30 * 60);
const OFF: &str = "CI jobs are turned off on this PC";

fn no(why: &str) -> io::Error {
    io::Error::other(why.to_string())
}

impl App {
    pub fn open_ci(self: &Arc<Self>, stream: u32, header: &[u8]) -> io::Result<()> {
        // Read again, so that turning it off counts at once.
        if !config::load().is_ok_and(|c| c.accept_ci) {
            return Err(no(OFF));
        }
        let header = Header::decode(header).ok_or_else(|| no("unreadable CI job"))?;
        if let Verdict::Pause(why) = *self.verdict.lock().unwrap() {
            return Err(no(why));
        }
        let mut job = self.job.lock().unwrap();
        if job.build.is_some() || !job.streams.is_empty() {
            return Err(no("this PC is busy with another job"));
        }
        self.take_down(&mut job);
        let (tx, bytes) = mpsc::sync_channel(crate::builds::QUEUE);
        let limit = Duration::from_secs(u64::from(header.minutes) * 60) + EXTRA;
        job.build = Some(Build {
            stream,
            inbox: Some(tx),
            until: Some(Instant::now() + limit),
        });
        *self.ci.lock().unwrap() = Some(header.label.clone());
        drop(job);
        say!("CI job started: {}", header.label);
        self.tell_state();
        let app = self.clone();
        std::thread::spawn(move || {
            let first = Frame::new(Kind::Run, stream, header.encode());
            if let Err(e) = app.begin(None, &header.packs, first, bytes) {
                if app.end_build(Some(stream)) {
                    say!("CI job not run: {e}");
                    app.reply(&Frame::new(Kind::Close, stream, e.to_string()));
                    app.tell_state();
                }
            }
        });
        Ok(())
    }

    /// Forgets the build or CI job. After a CI job, nothing in the sandbox may stay.
    pub fn finish(&self, job: &mut Job) -> Option<Build> {
        let b = job.build.take()?;
        if b.until.is_some() {
            say!("CI job ended");
            self.take_down(job);
        }
        Some(b)
    }

    /// A connection's data, on its way in or out. Browsers and builds have no connections.
    pub fn may_connect(&self) -> bool {
        self.connects.load(Ordering::Relaxed)
    }

    pub fn pass_connection(&self, f: &Frame) {
        if !self.may_connect() {
            return;
        }
        let mut job = self.job.lock().unwrap();
        if !job.build.as_ref().is_some_and(|b| b.until.is_some()) {
            return;
        }
        let Some(s) = &mut job.sandbox else { return };
        let sent = s.send(f);
        drop(job);
        if let Err(e) = sent {
            say!("stopping the sandbox: {e}");
            self.stop_sandbox(&e.to_string());
        }
    }

    /// For when the owner turned something off. While the job is busy, the next second will do.
    pub fn stop_unwanted(&self, builds: bool, ci: bool) {
        let Ok(mut job) = self.job.try_lock() else {
            return;
        };
        let Some(b) = &job.build else { return };
        let (on, why) = if b.until.is_some() {
            (ci, OFF)
        } else {
            (builds, "builds are turned off on this PC")
        };
        if on {
            return;
        }
        let b = self.finish(&mut job).unwrap();
        if let Some(s) = &mut job.sandbox {
            let _ = s.send(&Frame::new(Kind::Close, b.stream, []));
        }
        drop(job);
        say!("stopping the job: {why}");
        self.reply(&Frame::new(Kind::Close, b.stream, why));
        self.tell_state();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compute_worker::keys::Keys;

    /// Only `begin` lets connections pass, and only for a CI job; taking the sandbox down ends it.
    #[test]
    fn connections_pass_only_during_a_ci_job() {
        let keys = Keys {
            private: vec![0; 32],
            public: vec![0; 32],
        };
        let app = App::new(config::Config::default(), keys, "none".into());
        assert!(!app.may_connect());
        let build = |until| Build {
            stream: 1,
            inbox: None,
            until,
        };
        let mut job = app.job.lock().unwrap();
        job.build = Some(build(None));
        assert!(app.finish(&mut job).is_some() && !app.may_connect());
        job.build = Some(build(Some(Instant::now())));
        app.connects.store(true, Ordering::Relaxed);
        *app.ci.lock().unwrap() = Some("x".into());
        assert!(app.may_connect());
        app.finish(&mut job);
        assert!(!app.may_connect() && app.ci.lock().unwrap().is_none());
    }
}
