//! The launcher these run is a shell script in a temp install: nothing is ever updated.
use super::*;

#[test]
fn quiet_hours_may_wrap_midnight() {
    assert!(in_quiet_hours(9, &json!([9, 17])));
    assert!(!in_quiet_hours(17, &json!([9, 17])));
    for hour in [22, 23, 0, 5] {
        assert!(in_quiet_hours(hour, &json!([22, 6])), "{hour}");
    }
    assert!(!in_quiet_hours(6, &json!([22, 6])));
    assert!(!in_quiet_hours(5, &json!([5, 5])));
    assert!(!in_quiet_hours(5, &Value::Null));
}

#[test]
fn backoff_doubles_up_to_a_week_and_deferrals_are_short() {
    assert_eq!(backoff_ms(1, 24.0), 24.0 * HOUR_MS);
    assert_eq!(backoff_ms(3, 24.0), 96.0 * HOUR_MS);
    assert_eq!(backoff_ms(40, 24.0), MAX_BACKOFF_MS);
    assert_eq!(backoff_ms(5, 300.0), 300.0 * HOUR_MS);
    let config = json!({ "checkIntervalHours": 6 });
    assert_eq!(next_delay(Outcome::Busy, &config), DEFER);
    assert_eq!(next_delay(Outcome::QuietHours, &config), DEFER);
    assert_eq!(
        next_delay(Outcome::Disabled, &config),
        Duration::from_secs(6 * 3600)
    );
    assert!(local_hour() < 24);
}

#[cfg(unix)]
mod ticks {
    use super::*;
    use std::sync::Mutex;

    struct Rig {
        dir: PathBuf,
        updater: AutoUpdater,
        config: Arc<Mutex<Value>>,
        busy: Arc<Mutex<bool>>,
        hour: Arc<Mutex<u32>>,
        now: Arc<Mutex<i64>>,
    }

    fn read<T: Clone + Send + 'static>(cell: &Arc<Mutex<T>>) -> Read<T> {
        let cell = cell.clone();
        Box::new(move || cell.lock().unwrap().clone())
    }

    /// `available`: whether the fake CLI's `--check` offers 1.1.0. A run of it logs its
    /// arguments to `runs` and fails.
    fn rig(available: bool) -> Rig {
        let (dir, info) = daemon_update::tests::install(&format!(
            r#"case "$*" in
*--check*) echo '{{"event":"result","status":"ok","targetVersion":"1.1.0","updateAvailable":{available}}}' ;;
*) echo "$*" >> "$(dirname "$0")/../../../runs"
   echo '{{"event":"result","status":"failed","reason":"fake"}}' ;;
esac"#
        ));
        let service = Arc::new(Service::new(info, "1.0.0", &dir, None));
        let mut updater = AutoUpdater::new(service, &dir, Box::new(|| false));
        let config = Arc::new(Mutex::new(json!({
            "enabled": true, "channel": "beta", "checkIntervalHours": 24, "quietHours": [1, 3],
        })));
        let busy = Arc::new(Mutex::new(false));
        let hour = Arc::new(Mutex::new(12));
        let now = Arc::new(Mutex::new(1_800_000_000_000));
        updater.config = read(&config);
        updater.agents_running = read(&busy);
        updater.local_hour = read(&hour);
        updater.now_ms = read(&now);
        Rig {
            dir,
            updater,
            config,
            busy,
            hour,
            now,
        }
    }

    impl Rig {
        /// Waits for the fake run to end and returns how many have.
        async fn runs(&self) -> usize {
            for _ in 0..200 {
                if self.updater.service.status()["run"].is_null() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            std::fs::read_to_string(self.dir.join("runs"))
                .map(|t| t.lines().count())
                .unwrap_or(0)
        }
    }

    #[tokio::test]
    async fn waits_while_off_quiet_or_busy_then_starts_and_backs_off() {
        let r = rig(true);
        r.config.lock().unwrap()["enabled"] = json!(false);
        assert_eq!(r.updater.tick().await, Outcome::Disabled);
        r.config.lock().unwrap()["enabled"] = json!(true);
        *r.hour.lock().unwrap() = 2;
        assert_eq!(r.updater.tick().await, Outcome::QuietHours);
        *r.hour.lock().unwrap() = 12;
        *r.busy.lock().unwrap() = true;
        assert_eq!(r.updater.tick().await, Outcome::Busy);
        assert_eq!(r.runs().await, 0);
        *r.busy.lock().unwrap() = false;

        assert_eq!(r.updater.tick().await, Outcome::Started);
        assert_eq!(r.runs().await, 1);
        let args = std::fs::read_to_string(r.dir.join("runs")).unwrap();
        assert!(args.contains("--channel beta --to 1.1.0"), "{args}");

        // Not applied: a day before the second attempt, two before the third.
        assert_eq!(r.updater.tick().await, Outcome::BackedOff);
        *r.now.lock().unwrap() += 24 * HOUR_MS as i64;
        assert_eq!(r.updater.tick().await, Outcome::Started);
        assert_eq!(r.runs().await, 2);
        *r.now.lock().unwrap() += 47 * HOUR_MS as i64;
        assert_eq!(r.updater.tick().await, Outcome::BackedOff);
        assert_eq!(read_attempts(&r.updater.attempts).unwrap().attempts, 2);
    }

    #[tokio::test]
    async fn a_current_daemon_forgets_old_attempts() {
        let r = rig(false);
        let old = Attempts {
            version: "1.0.0".into(),
            attempts: 4,
            last_at: iso_millis(0),
        };
        write_attempts(&r.updater.attempts, Some(&old));
        assert_eq!(read_attempts(&r.updater.attempts), Some(old));
        assert_eq!(r.updater.tick().await, Outcome::UpToDate);
        assert_eq!(read_attempts(&r.updater.attempts), None);
    }

    #[tokio::test]
    async fn a_failed_result_counts_as_an_attempt_and_a_new_version_does_not() {
        let r = rig(true);
        let write = |to: &str| {
            let at = iso_millis(*r.now.lock().unwrap());
            let last = json!({ "from": "1.0.0", "to": to, "status": "rolled_back", "at": at });
            std::fs::write(r.dir.join("last-update.json"), last.to_string()).unwrap();
        };
        write("1.1.0");
        assert_eq!(r.updater.tick().await, Outcome::BackedOff);
        write("1.0.9");
        assert_eq!(r.updater.tick().await, Outcome::Started);
        assert_eq!(r.runs().await, 1);
    }

    #[tokio::test]
    async fn the_schedule_runs_the_first_check() {
        let r = rig(true);
        let (service, dir) = (r.updater.service.clone(), r.dir.clone());
        let task = tokio::spawn(r.updater.run(Duration::from_millis(10)));
        for _ in 0..300 {
            if dir.join("runs").exists() && service.status()["run"].is_null() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        task.abort();
        assert!(dir.join("runs").exists());
    }
}
