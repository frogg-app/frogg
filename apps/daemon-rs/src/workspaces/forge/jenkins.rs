//! Jenkins CI listing, ported from `services/ci/jenkins.ts` (`listJenkinsRuns`)
//! and `readJenkinsCredentials` in `services/ci/ci-service.ts`.

use crate::workspaces::https;
use serde_json::{json, Value};
use std::time::Duration;

const REQUEST_TIMEOUT: Duration = Duration::from_millis(10_000);
const TREE: &str = "displayName,lastBuild[number,url,building,result,timestamp,duration,estimatedDuration,builtOn,actions[causes[shortDescription]]]";

#[derive(Debug, Clone)]
pub struct Config {
    pub url: String,
    pub job: String,
    pub multibranch: Option<bool>,
}

impl Config {
    /// `ci.jenkins` from frogg.json; None when absent. Err when malformed (TS's
    /// `FroggCiConfigSchema.safeParse` then drops the whole `ci` block).
    pub fn from_ci(ci: &Value) -> Result<Option<Config>, ()> {
        let Some(j) = ci.get("jenkins") else {
            return Ok(None);
        };
        if j.is_null() {
            return Err(());
        }
        let url = j.get("url").and_then(Value::as_str).ok_or(())?;
        let job = j.get("job").and_then(Value::as_str).ok_or(())?;
        let multibranch = match j.get("multibranch") {
            None => None,
            Some(v) => Some(v.as_bool().ok_or(())?),
        };
        Ok(Some(Config {
            url: url.into(),
            job: job.into(),
            multibranch,
        }))
    }
}

#[derive(Debug, Clone)]
pub struct Credentials {
    pub user: String,
    pub token: String,
}

/// `FROGG_JENKINS_USER` + `FROGG_JENKINS_TOKEN`, both non-blank.
pub fn read_credentials(get: impl Fn(&str) -> Option<String>) -> Option<Credentials> {
    let user = get("FROGG_JENKINS_USER")?.trim().to_string();
    let token = get("FROGG_JENKINS_TOKEN")?.trim().to_string();
    (!user.is_empty() && !token.is_empty()).then_some(Credentials { user, token })
}

/// JS `encodeURIComponent`.
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn build_job_url(config: &Config, branch: &str) -> String {
    let base = config.url.trim_end_matches('/');
    let mut segments: Vec<String> = config
        .job
        .split('/')
        .filter(|p| !p.is_empty())
        .map(|p| format!("job/{}", encode_uri_component(p)))
        .collect();
    if config.multibranch != Some(false) {
        segments.push(format!(
            "job/{}",
            encode_uri_component(&encode_uri_component(branch))
        ));
    }
    format!("{base}/{}/", segments.join("/"))
}

pub fn map_result(building: bool, result: Option<&str>) -> &'static str {
    if building {
        return "running";
    }
    match result {
        Some("SUCCESS") => "success",
        Some("ABORTED") => "cancelled",
        Some("NOT_BUILT") => "skipped",
        None => "queued",
        Some(_) => "failure",
    }
}

pub fn map_stage_status(status: &str) -> &'static str {
    match status {
        "SUCCESS" => "success",
        "IN_PROGRESS" | "PAUSED_PENDING_INPUT" => "running",
        "ABORTED" => "cancelled",
        "NOT_EXECUTED" => "skipped",
        "FAILED" | "UNSTABLE" => "failure",
        _ => "queued",
    }
}

fn stage_progress(status: &str) -> Value {
    match status {
        "running" => Value::Null,
        "queued" => json!(0),
        _ => json!(1),
    }
}

enum GetError {
    Status(u16, String),
    Other(String),
}

async fn get_json(url: &str, creds: Option<&Credentials>) -> Result<Value, GetError> {
    let mut headers = vec![("Accept", "application/json".to_string())];
    if let Some(c) = creds {
        let token = https::base64(format!("{}:{}", c.user, c.token).as_bytes());
        headers.push(("Authorization", format!("Basic {token}")));
    }
    let res = https::get(url, &headers, REQUEST_TIMEOUT)
        .await
        .map_err(GetError::Other)?;
    if !res.ok() {
        let reason = if res.status == 401 || res.status == 403 {
            "Jenkins rejected the credentials (set FROGG_JENKINS_USER and FROGG_JENKINS_TOKEN on the daemon host)".to_string()
        } else {
            format!("Jenkins returned HTTP {}", res.status)
        };
        return Err(GetError::Status(res.status, reason));
    }
    serde_json::from_slice(&res.body).map_err(|e| GetError::Other(e.to_string()))
}

/// JS `new Date(ms).toISOString()`.
pub fn iso(ms: f64) -> String {
    let ms = ms as i64;
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // civil_from_days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn num(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

/// The parsed `lastBuild` (BuildSchema); None when it does not validate.
struct Build {
    number: f64,
    url: String,
    building: bool,
    result: Option<String>,
    timestamp: f64,
    duration: Option<f64>,
    estimated: Option<f64>,
    built_on: Option<String>,
    cause: Option<String>,
}

fn opt_f64(v: &Value, k: &str) -> Result<Option<f64>, ()> {
    match v.get(k) {
        None => Ok(None),
        Some(x) => x.as_f64().map(Some).ok_or(()),
    }
}
fn opt_str_nullable(v: &Value, k: &str) -> Result<Option<String>, ()> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        _ => Err(()),
    }
}

fn parse_build(b: &Value) -> Result<Build, ()> {
    let cause = match b.get("actions") {
        None => None,
        Some(Value::Array(actions)) => {
            let mut found = None;
            for a in actions {
                if a.is_null() {
                    continue;
                }
                if !a.is_object() {
                    return Err(());
                }
                match a.get("causes") {
                    None => {}
                    Some(Value::Array(causes)) => {
                        for c in causes {
                            match c.get("shortDescription") {
                                None => {}
                                Some(Value::String(s)) => {
                                    if found.is_none() && !s.is_empty() {
                                        found = Some(s.clone());
                                    }
                                }
                                _ => return Err(()),
                            }
                        }
                    }
                    _ => return Err(()),
                }
            }
            found
        }
        _ => return Err(()),
    };
    Ok(Build {
        number: b.get("number").and_then(Value::as_f64).ok_or(())?,
        url: b.get("url").and_then(Value::as_str).ok_or(())?.to_string(),
        building: b.get("building").and_then(Value::as_bool).ok_or(())?,
        result: opt_str_nullable(b, "result")?,
        timestamp: b.get("timestamp").and_then(Value::as_f64).ok_or(())?,
        duration: opt_f64(b, "duration")?,
        estimated: opt_f64(b, "estimatedDuration")?,
        built_on: opt_str_nullable(b, "builtOn")?,
        cause,
    })
}

/// (id, name, status, startTimeMillis, durationMillis)
type Stage = (String, String, String, Option<f64>, Option<f64>);

fn parse_stages(v: &Value) -> Option<Vec<Stage>> {
    v.get("stages")?
        .as_array()?
        .iter()
        .map(|s| {
            Some((
                s.get("id")?.as_str()?.to_string(),
                s.get("name")?.as_str()?.to_string(),
                s.get("status")?.as_str()?.to_string(),
                opt_f64(s, "startTimeMillis").ok()?,
                opt_f64(s, "durationMillis").ok()?,
            ))
        })
        .collect()
}

/// `listJenkinsRuns`: the branch job's latest build, one job per pipeline stage.
pub async fn list_runs(
    config: &Config,
    branch: &str,
    creds: Option<&Credentials>,
    now_ms: f64,
) -> Result<Vec<Value>, String> {
    let job_url = build_job_url(config, branch);
    let job = match get_json(
        &format!("{job_url}api/json?tree={}", encode_uri_component(TREE)),
        creds,
    )
    .await
    {
        Ok(v) => v,
        Err(GetError::Status(404, _)) => return Ok(vec![]),
        Err(GetError::Status(_, m)) | Err(GetError::Other(m)) => return Err(m),
    };
    let schema_err = || "Invalid Jenkins job response".to_string();
    if !job.is_object() {
        return Err(schema_err());
    }
    let display_name = match job.get("displayName") {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(schema_err()),
    };
    let build = match job.get("lastBuild") {
        None | Some(Value::Null) => return Ok(vec![]),
        Some(b) => parse_build(b).map_err(|_| schema_err())?,
    };
    let pipeline = display_name.clone().unwrap_or_else(|| config.job.clone());
    let status = map_result(build.building, build.result.as_deref());
    let runner = json!({
        "name": build.built_on.as_deref().filter(|s| !s.is_empty()).unwrap_or("built-in"),
        "hosted": false,
        "labels": [],
    });
    let progress = if status == "running" {
        match build.estimated {
            Some(e) if e > 0.0 => num(((now_ms - build.timestamp) / e).min(0.99)),
            _ => Value::Null,
        }
    } else {
        json!(1)
    };
    let started = iso(build.timestamp);
    let stages = match get_json(&format!("{}wfapi/describe", build.url), creds).await {
        Ok(v) => parse_stages(&v),
        Err(_) => None,
    };
    let jobs: Vec<Value> = match stages {
        Some(stages) => stages
            .into_iter()
            .map(|(id, name, raw, start, dur)| {
                let mapped = map_stage_status(&raw);
                let st = if mapped == "skipped" && status == "running" {
                    "queued"
                } else {
                    mapped
                };
                let started_at = start.filter(|s| *s != 0.0).map(iso);
                let finished = st != "running" && st != "queued";
                let completed = match (finished, start, dur) {
                    (true, Some(s), Some(d)) => json!(iso(s + d)),
                    _ => Value::Null,
                };
                json!({
                    "id": format!("jenkins:stage:{}:{id}", build.url),
                    "name": name,
                    "status": st,
                    "progress": stage_progress(st),
                    "startedAt": started_at,
                    "completedAt": completed,
                    "url": format!("{}execution/node/{id}/", build.url),
                    "runner": if st == "queued" { Value::Null } else { runner.clone() },
                    "steps": [],
                })
            })
            .collect(),
        None => vec![json!({
            "id": format!("jenkins:build:{}", build.url),
            "name": pipeline,
            "status": status,
            "progress": progress,
            "startedAt": started,
            "completedAt": null,
            "url": build.url,
            "runner": runner,
            "steps": [],
        })],
    };
    let completed = match (status, build.duration) {
        ("running", _) | (_, None) => Value::Null,
        (_, Some(d)) => json!(iso(build.timestamp + d)),
    };
    Ok(vec![json!({
        "id": format!("jenkins:build:{}", build.url),
        "provider": "jenkins",
        "pipeline": pipeline,
        "branch": branch,
        "number": num(build.number),
        "trigger": build.cause,
        "status": status,
        "progress": progress,
        "startedAt": started,
        "completedAt": completed,
        "url": build.url,
        "jobs": jobs,
    })])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::https::mock;

    fn cfg(url: &str, multibranch: Option<bool>) -> Config {
        Config {
            url: url.into(),
            job: "team/frogg daemon".into(),
            multibranch,
        }
    }

    #[test]
    fn job_urls_iso_and_status_maps() {
        assert_eq!(
            build_job_url(&cfg("https://ci.x//", None), "feature/x"),
            "https://ci.x/job/team/job/frogg%20daemon/job/feature%252Fx/"
        );
        assert_eq!(
            build_job_url(&cfg("https://ci.x", Some(false)), "main"),
            "https://ci.x/job/team/job/frogg%20daemon/"
        );
        assert_eq!(iso(0.0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_700_000_000_123.0), "2023-11-14T22:13:20.123Z");
        assert_eq!(map_result(true, Some("SUCCESS")), "running");
        assert_eq!(map_result(false, Some("UNSTABLE")), "failure");
        assert_eq!(map_result(false, None), "queued");
        assert_eq!(map_stage_status("PAUSED_PENDING_INPUT"), "running");
        assert_eq!(map_stage_status("WHATEVER"), "queued");
        let env = |k: &str| match k {
            "FROGG_JENKINS_USER" => Some(" u ".to_string()),
            "FROGG_JENKINS_TOKEN" => Some("t".to_string()),
            _ => None,
        };
        let c = read_credentials(env).unwrap();
        assert_eq!((c.user.as_str(), c.token.as_str()), ("u", "t"));
        assert!(read_credentials(|_| Some(" ".into())).is_none());
        assert!(Config::from_ci(&json!({"jenkins": {"url": "u"}})).is_err());
        assert!(Config::from_ci(&json!({})).unwrap().is_none());
    }

    #[tokio::test]
    async fn lists_the_latest_build_with_stages_and_auth() {
        let (base, seen) = mock::serve(|path| {
            if path.starts_with("/job/team/job/frogg%20daemon/job/main/api/json?tree=displayName%2ClastBuild%5B") {
                (200, r#"{"displayName":"daemon","lastBuild":{"number":7,"url":"{BASE}/b/7/","building":true,"result":null,"timestamp":1000,"estimatedDuration":4000,"builtOn":"","actions":[null,{"causes":[{"shortDescription":"Started by user a"}]}]}}"#.into())
            } else if path == "/b/7/wfapi/describe" {
                (200, r#"{"stages":[{"id":"1","name":"Build","status":"SUCCESS","startTimeMillis":1000,"durationMillis":500},{"id":"2","name":"Test","status":"IN_PROGRESS","startTimeMillis":1500},{"id":"3","name":"Deploy","status":"NOT_EXECUTED"}]}"#.into())
            } else {
                (500, String::new())
            }
        })
        .await;
        let creds = Credentials {
            user: "u".into(),
            token: "t".into(),
        };
        let runs = list_runs(&cfg(&base, None), "main", Some(&creds), 3000.0)
            .await
            .unwrap();
        let run = &runs[0];
        assert_eq!(run["id"], format!("jenkins:build:{base}/b/7/"));
        assert_eq!(run["pipeline"], "daemon");
        assert_eq!(run["number"], 7);
        assert_eq!(run["status"], "running");
        assert_eq!(run["progress"], json!(0.5));
        assert_eq!(run["trigger"], "Started by user a");
        assert_eq!(run["completedAt"], Value::Null);
        let jobs = run["jobs"].as_array().unwrap();
        assert_eq!(jobs.len(), 3);
        assert_eq!(jobs[0]["status"], "success");
        assert_eq!(jobs[0]["completedAt"], "1970-01-01T00:00:01.500Z");
        assert_eq!(jobs[0]["runner"]["name"], "built-in");
        assert_eq!(jobs[0]["url"], format!("{base}/b/7/execution/node/1/"));
        assert_eq!(jobs[1]["status"], "running");
        assert_eq!(jobs[1]["progress"], Value::Null);
        assert_eq!(jobs[1]["completedAt"], Value::Null);
        // Not reached yet mid-build: queued, not skipped.
        assert_eq!(jobs[2]["status"], "queued");
        assert_eq!(jobs[2]["progress"], 0);
        assert_eq!(jobs[2]["runner"], Value::Null);
        assert_eq!(jobs[2]["startedAt"], Value::Null);
        let seen = seen.lock().unwrap();
        assert!(seen
            .iter()
            .all(|h| h.to_ascii_lowercase().contains("authorization: basic dtp0")));
    }

    #[tokio::test]
    async fn freestyle_build_reports_as_one_job() {
        let (base, _) = mock::serve(|path| {
            if path.contains("/api/json") {
                (200, r#"{"lastBuild":{"number":3,"url":"{BASE}/b/3/","building":false,"result":"FAILURE","timestamp":0,"duration":2000,"builtOn":"agent-1"}}"#.into())
            } else {
                (404, String::new())
            }
        })
        .await;
        let runs = list_runs(&cfg(&base, Some(false)), "main", None, 0.0)
            .await
            .unwrap();
        assert_eq!(runs[0]["status"], "failure");
        assert_eq!(runs[0]["trigger"], Value::Null);
        assert_eq!(runs[0]["completedAt"], "1970-01-01T00:00:02.000Z");
        assert_eq!(runs[0]["pipeline"], "team/frogg daemon");
        let jobs = runs[0]["jobs"].as_array().unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["name"], "team/frogg daemon");
        assert_eq!(jobs[0]["runner"]["name"], "agent-1");
        assert_eq!(jobs[0]["progress"], 1);
    }

    #[tokio::test]
    async fn errors_404_and_credentials() {
        let (base, _) = mock::serve(|p| {
            if p.starts_with("/job/team/job/frogg%20daemon/job/gone/") {
                (404, String::new())
            } else if p.contains("/job/denied/") {
                (401, String::new())
            } else {
                (502, String::new())
            }
        })
        .await;
        assert!(list_runs(&cfg(&base, None), "gone", None, 0.0)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            list_runs(&cfg(&base, None), "denied", None, 0.0).await.unwrap_err(),
            "Jenkins rejected the credentials (set FROGG_JENKINS_USER and FROGG_JENKINS_TOKEN on the daemon host)"
        );
        assert_eq!(
            list_runs(&cfg(&base, None), "other", None, 0.0)
                .await
                .unwrap_err(),
            "Jenkins returned HTTP 502"
        );
    }
}
