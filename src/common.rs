//! Shared types and helpers: errors, metrics, limits, time, HTTP, processes.

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime, civil};
use serde_json::{Value, json};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------- errors

#[derive(Debug, Clone)]
pub struct Fail {
    pub class: &'static str,
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
    pub hint: String,
    pub provider: Option<&'static str>,
}

impl Fail {
    pub fn new(
        code: &'static str,
        message: impl Into<String>,
        retryable: bool,
        hint: impl Into<String>,
    ) -> Self {
        let class = match code.split('.').next().unwrap_or("") {
            "input" => "input",
            "auth" => "auth",
            "network" => "network",
            "api" => "api",
            "io" => "io",
            "setup" => "setup",
            _ => "internal",
        };
        Fail {
            class,
            code,
            message: message.into(),
            retryable,
            hint: hint.into(),
            provider: None,
        }
    }

    pub fn for_provider(mut self, id: &'static str) -> Self {
        self.provider = Some(id);
        self
    }

    pub fn exit_code(&self) -> i32 {
        match self.class {
            "input" => 2,
            "auth" => 3,
            "network" => 4,
            "api" => 5,
            "io" => 6,
            "setup" => 7,
            _ => 1,
        }
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "class": self.class,
            "code": self.code,
            "message": self.message,
            "retryable": self.retryable,
            "hint": self.hint,
        });
        if let Some(p) = self.provider {
            v["provider"] = json!(p);
        }
        v
    }
}

pub fn bad_arg(message: impl Into<String>) -> Fail {
    Fail::new(
        "input.bad_argument",
        message,
        false,
        "run `room --help` for usage",
    )
}

// --------------------------------------------------------------- metrics

#[derive(Default, Clone, Copy)]
pub struct Metrics {
    pub http_requests: u32,
    pub retries: u32,
    pub subprocesses: u32,
}

impl Metrics {
    pub fn add(&mut self, o: &Metrics) {
        self.http_requests += o.http_requests;
        self.retries += o.retries;
        self.subprocesses += o.subprocesses;
    }
}

// ---------------------------------------------------------------- limits

/// Settings that every provider fetch needs.
pub struct Ctx {
    pub tz: TimeZone,
    pub now: Timestamp,
    pub timeout_ms: u64,
    pub max_retries: u32,
    pub details: bool,
    pub hours: i64,
}

/// One quota window, normalized across providers.
pub struct Limit {
    pub kind: String,
    pub label: String,
    pub window: String,
    pub used_percent: f64,
    pub used: Option<f64>,
    pub limit: Option<f64>,
    pub remaining: Option<f64>,
    pub reset_at: Option<Timestamp>,
    pub breakdown: Vec<(String, f64)>,
    /// Limits in the same group draw from the same quota. When one is used
    /// up, the others in the group cannot be used either.
    pub group: Option<String>,
    /// Kind of the used-up limit in the same group that blocks this one.
    pub blocked_by: Option<String>,
}

/// At or above this percent used, a limit counts as used up.
pub const EXHAUSTED_PERCENT: f64 = 99.5;

/// Set `blocked_by` on limits whose group has another limit used up.
pub fn mark_blocked(limits: &mut [Limit]) {
    let exhausted: Vec<(Option<String>, String)> = limits
        .iter()
        .filter(|l| l.group.is_some() && l.used_percent >= EXHAUSTED_PERCENT)
        .map(|l| (l.group.clone(), l.kind.clone()))
        .collect();
    for l in limits.iter_mut() {
        l.blocked_by = exhausted
            .iter()
            .find(|(g, k)| *g == l.group && *k != l.kind)
            .map(|(_, k)| k.clone());
    }
}

/// Keep each group together, in the order the provider reports the groups.
/// In a group, put the shortest window first.
pub fn sort_limits(limits: &mut [Limit]) {
    let mut groups: Vec<Option<String>> = vec![];
    for l in limits.iter() {
        if !groups.contains(&l.group) {
            groups.push(l.group.clone());
        }
    }
    limits.sort_by_key(|l| {
        let group = groups.iter().position(|g| *g == l.group);
        (group, window_minutes(&l.window))
    });
}

/// The length of a window such as "5h" or "weekly". Unknown windows count
/// as the longest.
fn window_minutes(window: &str) -> u64 {
    match window {
        "weekly" => return 7 * 1440,
        "monthly" => return 30 * 1440,
        _ => {}
    }
    [("m", 1), ("h", 60), ("d", 1440)]
        .iter()
        .find_map(|(unit, mins)| Some(window.strip_suffix(unit)?.parse::<u64>().ok()? * mins))
        .unwrap_or(u64::MAX)
}

impl Limit {
    pub fn new(
        kind: impl Into<String>,
        label: impl Into<String>,
        window: impl Into<String>,
        used_percent: f64,
        reset_at: Option<Timestamp>,
    ) -> Self {
        Limit {
            kind: kind.into(),
            label: label.into(),
            window: window.into(),
            used_percent: used_percent.clamp(0.0, 100.0),
            used: None,
            limit: None,
            remaining: None,
            reset_at,
            breakdown: vec![],
            group: None,
            blocked_by: None,
        }
    }

    pub fn in_group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    pub fn to_json(&self, ctx: &Ctx) -> Value {
        let round = |x: f64| (x * 10.0).round() / 10.0;
        let mut v = json!({
            "kind": self.kind,
            "label": self.label,
            "window": self.window,
            "used_percent": round(self.used_percent),
            "remaining_percent": round(100.0 - self.used_percent),
            "used": self.used,
            "limit": self.limit,
            "remaining": self.remaining,
            "reset_at": self.reset_at.map(|ts| rfc3339(&ts.to_zoned_datetime(ctx.tz.clone()))),
            "reset_in_seconds": self.reset_at.map(|ts| (ts.as_second() - ctx.now.as_second()).max(0)),
            "group": self.group,
            "active": self.used_percent > 0.0,
            "exhausted": self.used_percent >= EXHAUSTED_PERCENT,
            "blocked_by": self.blocked_by,
        });
        if !self.breakdown.is_empty() {
            v["breakdown"] = self
                .breakdown
                .iter()
                .map(|(n, u)| json!({ "name": n, "used": u }))
                .collect();
        }
        v
    }
}

/// What one provider reports when the fetch works.
#[derive(Default)]
pub struct Report {
    pub plan: Option<String>,
    pub limits: Vec<Limit>,
    pub notes: Vec<String>,
    pub details: Option<Value>,
    pub cache: Option<CacheInfo>,
}

pub struct CacheInfo {
    pub age_seconds: i64,
    pub stale: bool,
}

// ------------------------------------------------------------------ time

pub fn rfc3339(z: &ZonedDateTime) -> String {
    z.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

pub fn tz_name(tz: &TimeZone) -> String {
    tz.iana_name().unwrap_or("local").to_string()
}

/// Parse a time such as "2026-12-10 14:00" in `from` and convert it to `to`.
pub fn civil_to_zone(s: &str, from: &TimeZone, to: &TimeZone) -> Option<ZonedDateTime> {
    let dt = civil::DateTime::strptime("%Y-%m-%d %H:%M", s).ok()?;
    Some(
        dt.to_zoned_datetime(from.clone())
            .ok()?
            .with_time_zone(to.clone()),
    )
}

/// Treat zero or pre-2000 timestamps as "not reported".
pub fn plausible(ts: Timestamp) -> Option<Timestamp> {
    (ts.as_second() > 946_684_800).then_some(ts)
}

pub fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

pub fn arr(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

// ------------------------------------------------------------------ HTTP

pub fn http_agent(timeout_ms: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(timeout_ms)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn net_fail(label: &str, e: ureq::Error) -> Fail {
    use ureq::Error as E;
    let msg = format!("{label}: {e}");
    match e {
        E::Timeout(_) => Fail::new(
            "network.timeout",
            msg,
            true,
            "retry later or raise --timeout-ms",
        ),
        E::HostNotFound => Fail::new(
            "network.dns",
            msg,
            true,
            "check the network connection and DNS",
        ),
        E::ConnectionFailed | E::Io(_) => Fail::new(
            "network.connection",
            msg,
            true,
            "check the network connection and retry",
        ),
        _ => Fail::new(
            "network.request",
            msg,
            false,
            "check TLS, proxy, and network settings",
        ),
    }
}

/// GET a URL with bounded retries. Returns the status and body for any
/// status other than 429 and 5xx, which are retried and then reported.
pub fn http_get(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(&str, &str)],
    query: &[(&str, &str)],
    max_retries: u32,
    m: &mut Metrics,
) -> Result<(u16, String), Fail> {
    let label = url.rsplit_once("://").map_or(url, |x| x.1);
    let once = || -> Result<(u16, String), Fail> {
        let mut req = agent.get(url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        let mut resp = req.call().map_err(|e| net_fail(label, e))?;
        let status = resp.status().as_u16();
        let body = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| net_fail(label, e))?;
        match status {
            429 => Err(Fail::new(
                "api.rate_limited",
                format!("{label}: HTTP 429"),
                true,
                "wait and retry",
            )),
            500..=599 => Err(Fail::new(
                "api.server_error",
                format!("{label}: HTTP {status}"),
                true,
                "the service has a problem; retry later",
            )),
            _ => Ok((status, body)),
        }
    };
    let mut attempt = 0;
    let mut waited = Duration::ZERO;
    loop {
        m.http_requests += 1;
        match once() {
            Err(e) if e.retryable && attempt < max_retries => {
                let Some(wait) = retry_wait(attempt, waited) else {
                    return Err(e);
                };
                std::thread::sleep(wait);
                waited += wait;
                attempt += 1;
                m.retries += 1;
            }
            result => return result,
        }
    }
}

/// The longest wait before one retry.
const RETRY_WAIT_MAX: Duration = Duration::from_secs(4);
/// The most time that all retries of one request can spend waiting.
const RETRY_WAIT_TOTAL: Duration = Duration::from_secs(10);

/// The wait before retry number `attempt` (0 first): 0.5 s, doubled each
/// time, at most `RETRY_WAIT_MAX`. None when the wait would take the
/// total past `RETRY_WAIT_TOTAL`.
pub fn retry_wait(attempt: u32, waited: Duration) -> Option<Duration> {
    let wait =
        Duration::from_millis(500u64.saturating_mul(1 << attempt.min(16))).min(RETRY_WAIT_MAX);
    (waited + wait <= RETRY_WAIT_TOTAL).then_some(wait)
}

pub fn parse_json(label: &str, body: &str) -> Result<Value, Fail> {
    serde_json::from_str(body).map_err(|e| {
        Fail::new(
            "api.bad_response",
            format!("{label}: response is not JSON: {e}"),
            true,
            "retry; if it persists, the response format may have changed",
        )
    })
}

// ------------------------------------------------------------- processes

/// Find an executable on PATH.
pub fn which(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

pub struct ProcOut {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Run a command with no stdin, capture its output, and kill it after
/// `timeout`.
pub fn run_with_timeout(mut cmd: Command, label: &str, timeout: Duration) -> Result<ProcOut, Fail> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            Fail::new(
                "setup.spawn_failed",
                format!("cannot start {label}: {e}"),
                false,
                format!("check that {label} is installed and runs"),
            )
        })?;
    let deadline = Instant::now() + timeout;
    let stdout = read_pipe(child.stdout.take());
    let stderr = read_pipe(child.stderr.take());
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Fail::new(
                    "network.timeout",
                    format!("{label} did not finish within {} ms", timeout.as_millis()),
                    true,
                    "retry later or raise --timeout-ms",
                ));
            }
        }
    };
    // A helper process that the command started can keep a pipe open after
    // the command exits. Wait a short time for the end of the output, then
    // use what has arrived.
    let grace = Instant::now() + PIPE_GRACE;
    Ok(ProcOut {
        success: status.success(),
        stdout: stdout.finish(grace),
        stderr: stderr.finish(grace),
    })
}

/// How long to wait for the end of the output after a command exits.
const PIPE_GRACE: Duration = Duration::from_millis(500);

/// Output that a thread reads from a pipe.
struct PipeReader {
    buf: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    done: std::sync::mpsc::Receiver<()>,
}

impl PipeReader {
    /// Wait until the pipe closes or `until`, then return the text so far.
    fn finish(self, until: Instant) -> String {
        let _ = self
            .done
            .recv_timeout(until.saturating_duration_since(Instant::now()));
        let buf = self.buf.lock().map(|b| b.clone()).unwrap_or_default();
        String::from_utf8_lossy(&buf).into_owned()
    }
}

fn read_pipe(pipe: Option<impl Read + Send + 'static>) -> PipeReader {
    let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (tx, done) = std::sync::mpsc::channel();
    let shared = buf.clone();
    std::thread::spawn(move || {
        if let Some(mut p) = pipe {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = p.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                if let Ok(mut b) = shared.lock() {
                    b.extend_from_slice(&chunk[..n]);
                }
            }
        }
        let _ = tx.send(());
    });
    PipeReader { buf, done }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_wait_doubles_caps_and_stops_at_the_total() {
        let ms = |n| Some(Duration::from_millis(n));
        assert_eq!(retry_wait(0, Duration::ZERO), ms(500));
        assert_eq!(retry_wait(1, Duration::ZERO), ms(1000));
        assert_eq!(retry_wait(3, Duration::ZERO), ms(4000));
        assert_eq!(retry_wait(30, Duration::ZERO), ms(4000));
        assert_eq!(retry_wait(3, Duration::from_secs(6)), ms(4000));
        assert_eq!(retry_wait(3, Duration::from_secs(7)), None);
    }

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    fn run_with_timeout_captures_output_and_status() {
        let out = run_with_timeout(
            sh("echo out; echo err >&2; exit 3"),
            "sh",
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(!out.success);
        assert_eq!(out.stdout, "out\n");
        assert_eq!(out.stderr, "err\n");
    }

    #[test]
    fn run_with_timeout_does_not_wait_for_a_helper_that_keeps_the_pipe() {
        let started = Instant::now();
        let out = run_with_timeout(
            sh("echo done; sleep 5 & exit 0"),
            "sh",
            Duration::from_secs(10),
        )
        .unwrap();
        assert!(out.success);
        assert_eq!(out.stdout, "done\n");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn run_with_timeout_kills_a_slow_command() {
        let started = Instant::now();
        let err = run_with_timeout(sh("sleep 5"), "sh", Duration::from_millis(200))
            .err()
            .unwrap();
        assert_eq!(err.code, "network.timeout");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn mark_blocked_links_limits_in_the_same_group_only() {
        let mut limits = [
            Limit::new("weekly", "Weekly", "weekly", 100.0, None).in_group("a"),
            Limit::new("5h", "5h", "5h", 0.0, None).in_group("a"),
            Limit::new("other", "Other", "5h", 0.0, None).in_group("b"),
            Limit::new("loose", "Loose", "5h", 0.0, None),
        ];
        mark_blocked(&mut limits);
        let blocked: Vec<_> = limits.iter().map(|l| l.blocked_by.as_deref()).collect();
        assert_eq!(blocked, [None, Some("weekly"), None, None]);
    }

    #[test]
    fn sort_limits_puts_short_windows_first_in_each_group() {
        let limit = |kind: &str, window: &str| Limit::new(kind, kind, window, 0.0, None);
        let mut limits = vec![
            limit("b_weekly", "weekly").in_group("b"),
            limit("b_5h", "5h").in_group("b"),
            limit("a_weekly", "weekly").in_group("a"),
            limit("a_30m", "30m").in_group("a"),
            limit("odd", "unknown"),
            limit("monthly", "monthly"),
            limit("2d", "2d"),
        ];
        sort_limits(&mut limits);
        let kinds: Vec<_> = limits.iter().map(|l| l.kind.as_str()).collect();
        assert_eq!(
            kinds,
            [
                "b_5h", "b_weekly", "a_30m", "a_weekly", "2d", "monthly", "odd"
            ]
        );
    }
}
