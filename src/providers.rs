//! Usage providers: z.ai, Claude Code, Codex, and Antigravity (agy).
//!
//! Each provider reports whether it is set up (`unavailable`) and fetches
//! its limits (`fetch`). Providers never write credential files.

use crate::common::*;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const ALL: [&str; 4] = ["zai", "claude", "codex", "agy"];

pub fn display_name(id: &str) -> &'static str {
    match id {
        "zai" => "z.ai",
        "claude" => "Claude Code",
        "codex" => "Codex",
        "agy" => "Antigravity",
        _ => "?",
    }
}

/// Returns why a provider cannot run, or None when it is set up.
pub fn unavailable(id: &str) -> Option<String> {
    match id {
        "zai" => std::env::var("ZAI_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
            .is_none()
            .then(|| "ZAI_API_KEY is not set".to_string()),
        "claude" => claude_credentials().is_none().then(|| {
            let path = claude_credentials_path();
            if cfg!(target_os = "macos") {
                format!(
                    "no Claude Code login at {} or in the macOS Keychain",
                    path.display()
                )
            } else {
                format!("no Claude Code login at {}", path.display())
            }
        }),
        "codex" => which("codex")
            .is_none()
            .then(|| "codex is not on PATH".to_string()),
        "agy" => which("agy")
            .is_none()
            .then(|| "agy is not on PATH".to_string()),
        _ => Some("unknown provider".into()),
    }
}

/// The error for a provider the user asked for that is not set up.
pub fn not_set_up(id: &'static str, reason: String) -> Fail {
    let hint = match id {
        "zai" => "export ZAI_API_KEY=<your z.ai API key>",
        "claude" => "install Claude Code and sign in with `claude` (subscription login)",
        "codex" => "install Codex and sign in with `codex login`",
        "agy" => "install the Antigravity CLI (agy) and sign in",
        _ => "",
    };
    Fail::new("setup.not_configured", reason, false, hint).for_provider(id)
}

pub fn fetch(id: &'static str, ctx: &Ctx, m: &mut Metrics) -> Result<Report, Fail> {
    let r = match id {
        "zai" => zai(ctx, m),
        "claude" => claude(ctx, m),
        "codex" => codex(ctx, m),
        "agy" => agy(ctx, m),
        _ => Err(bad_arg(format!("unknown provider '{id}'"))),
    };
    r.map(|mut rep| {
        mark_blocked(&mut rep.limits);
        sort_limits(&mut rep.limits);
        rep
    })
    .map_err(|e| e.for_provider(id))
}

// ------------------------------------------------------------------ z.ai

const ZAI_BASE: &str = "https://api.z.ai/api/monitor/usage";
/// The z.ai monitor API reads and writes times in Beijing time (UTC+8).
const ZAI_SERVER_TZ: &str = "Asia/Shanghai";

fn zai_get(
    agent: &ureq::Agent,
    key: &str,
    path: &str,
    query: &[(&str, &str)],
    ctx: &Ctx,
    m: &mut Metrics,
) -> Result<Value, Fail> {
    let url = format!("{ZAI_BASE}/{path}");
    let headers = [("Authorization", key), ("Accept-Language", "en-US,en")];
    let (status, body) = http_get(agent, &url, &headers, query, ctx.max_retries, m)?;
    if status != 200 {
        return Err(Fail::new(
            "api.http_status",
            format!("z.ai {path}: HTTP {status}"),
            false,
            "the API endpoint may have changed",
        ));
    }
    let v = parse_json(&format!("z.ai {path}"), &body)?;
    if v["success"].as_bool() == Some(true) {
        return Ok(v);
    }
    let code = v["code"].as_i64().unwrap_or(0);
    let msg = v["msg"].as_str().unwrap_or("unknown API error");
    Err(match code {
        401 => Fail::new(
            "auth.invalid_key",
            format!("z.ai: {msg}"),
            false,
            "check that ZAI_API_KEY is a valid, active z.ai key",
        ),
        1001 => Fail::new(
            "auth.missing_key",
            format!("z.ai: {msg}"),
            false,
            "export ZAI_API_KEY=<your z.ai API key>",
        ),
        _ => Fail::new(
            "api.error",
            format!("z.ai {path}: API code {code}: {msg}"),
            false,
            "check the request; the API format may have changed",
        ),
    })
}

fn zai(ctx: &Ctx, m: &mut Metrics) -> Result<Report, Fail> {
    let key = std::env::var("ZAI_API_KEY").unwrap_or_default();
    let agent = http_agent(ctx.timeout_ms);
    let quota = zai_get(&agent, &key, "quota/limit", &[], ctx, m)?;
    let q = &quota["data"];

    let limits = zai_limits(q);

    // Keep the quota when only the breakdown fails.
    let mut notes = vec![];
    let details = if ctx.details {
        zai_details(&agent, &key, ctx, m)
            .map_err(|e| notes.push(format!("usage breakdown failed: {}", e.message)))
            .ok()
    } else {
        None
    };
    Ok(Report {
        plan: q["level"].as_str().map(String::from),
        limits,
        notes,
        details,
        cache: None,
    })
}

/// Turn the `data` of a z.ai quota response into limits.
fn zai_limits(q: &Value) -> Vec<Limit> {
    arr(&q["limits"])
        .map(|l| {
            let reset = l["nextResetTime"]
                .as_i64()
                .and_then(|ms| Timestamp::from_millisecond(ms).ok())
                .and_then(plausible);
            let pct = f(&l["percentage"]);
            let mut lim = match l["type"].as_str() {
                Some("TOKENS_LIMIT") => {
                    let window = zai_window(l);
                    Limit::new(
                        format!("tokens_{window}"),
                        format!("Tokens ({window})"),
                        window,
                        pct,
                        reset,
                    )
                }
                Some("TIME_LIMIT") => Limit::new(
                    "mcp_calls_monthly",
                    "MCP calls (monthly)",
                    "monthly",
                    pct,
                    reset,
                ),
                other => {
                    let t = other.unwrap_or("unknown").to_lowercase();
                    Limit::new(t.clone(), t, "unknown", pct, reset)
                }
            };
            lim.used = l["currentValue"].as_f64();
            lim.limit = l["usage"].as_f64();
            lim.remaining = l["remaining"].as_f64();
            lim.breakdown = arr(&l["usageDetails"])
                .map(|d| {
                    (
                        d["modelCode"].as_str().unwrap_or("?").to_string(),
                        f(&d["usage"]),
                    )
                })
                .collect();
            lim
        })
        .collect()
}

/// The window name of a z.ai token limit. The API sends a unit code (3 is
/// hours, 5 is months, 6 is weeks) and a count of units.
fn zai_window(l: &Value) -> String {
    match (l["unit"].as_i64(), l["number"].as_i64()) {
        (None, _) => "5h".into(),
        (Some(3), Some(n)) => format!("{n}h"),
        (Some(5), Some(1)) => "monthly".into(),
        (Some(6), Some(1)) => "weekly".into(),
        _ => "unknown".into(),
    }
}

/// Model and tool usage over the last `ctx.hours` hours.
fn zai_details(agent: &ureq::Agent, key: &str, ctx: &Ctx, m: &mut Metrics) -> Result<Value, Fail> {
    let server = TimeZone::get(ZAI_SERVER_TZ).map_err(|e| {
        Fail::new(
            "internal.tzdb",
            format!("missing {ZAI_SERVER_TZ}: {e}"),
            false,
            "install tzdata",
        )
    })?;
    let start = ctx.now - SignedDuration::from_hours(ctx.hours);
    let fmt_server = |ts: Timestamp| {
        ts.to_zoned_datetime(server.clone())
            .strftime("%Y-%m-%d %H:%M:%S")
            .to_string()
    };
    let (s, e) = (fmt_server(start), fmt_server(ctx.now));
    let range = [("startTime", s.as_str()), ("endTime", e.as_str())];
    let models = zai_get(agent, key, "model-usage", &range, ctx, m)?;
    let tools = zai_get(agent, key, "tool-usage", &range, ctx, m)?;

    // Sum the hourly series per model: the API's per-model `totalTokens`
    // ignores the requested time window.
    let md = &models["data"];
    let mut by_model: Vec<(String, f64)> = arr(&md["modelDataList"])
        .map(|x| {
            let sum = arr(&x["tokensUsage"]).map(f).sum();
            (x["modelName"].as_str().unwrap_or("?").to_string(), sum)
        })
        .filter(|(_, t)| *t > 0.0)
        .collect();
    by_model.sort_by(|a, b| b.1.total_cmp(&a.1));
    let total: f64 = by_model.iter().map(|x| x.1).sum();
    let by_model: Vec<Value> = by_model
        .into_iter()
        .map(|(model, tokens)| {
            let share = if total > 0.0 { tokens / total * 100.0 } else { 0.0 };
            json!({ "model": model, "tokens": tokens as u64, "share_percent": (share * 10.0).round() / 10.0 })
        })
        .collect();
    let hourly: Vec<Value> = arr(&md["x_time"])
        .zip(arr(&md["tokensUsage"]))
        .zip(arr(&md["modelCallCount"]))
        .map(|((t, tok), calls)| {
            json!({
                "start": t.as_str().and_then(|s| civil_to_zone(s, &server, &ctx.tz)).map(|z| rfc3339(&z)),
                "tokens": tok,
                "calls": calls,
            })
        })
        .collect();
    let by_tool: Vec<Value> = arr(&tools["data"]["totalUsage"]["toolSummaryList"])
        .map(|x| {
            json!({
                "tool": x["toolCode"],
                "name": x.get("toolNameI18n").or(x.get("toolCode")),
                "calls": x["totalUsageCount"],
            })
        })
        .collect();
    let tool_calls: f64 = by_tool.iter().map(|x| f(&x["calls"])).sum();

    let local = |ts: Timestamp| rfc3339(&ts.to_zoned_datetime(ctx.tz.clone()));
    Ok(json!({
        "window": { "hours": ctx.hours, "start": local(start), "end": local(ctx.now) },
        "models": {
            "calls": md["totalUsage"]["totalModelCallCount"],
            "tokens": md["totalUsage"]["totalTokensUsage"],
            "by_model": by_model,
            "hourly": hourly,
        },
        "tools": { "calls": tool_calls as u64, "by_tool": by_tool },
    }))
}

// ----------------------------------------------------------- Claude Code

fn claude_credentials_path() -> PathBuf {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".claude")
        });
    dir.join(".credentials.json")
}

/// The macOS Keychain item where Claude Code keeps its login.
const KEYCHAIN_SERVICE: &str = "Claude Code-credentials";
/// An absolute path, so that no other `security` on PATH can supply the login.
const SECURITY_BIN: &str = "/usr/bin/security";

/// Where the Claude Code login is stored.
#[derive(Debug, PartialEq)]
enum ClaudeCreds {
    File(PathBuf),
    Keychain,
}

impl ClaudeCreds {
    fn describe(&self) -> String {
        match self {
            ClaudeCreds::File(path) => path.display().to_string(),
            ClaudeCreds::Keychain => format!("the Keychain item \"{KEYCHAIN_SERVICE}\""),
        }
    }
}

/// Finds the Claude Code login. The credentials file comes first. On macOS,
/// Claude Code keeps the login in the Keychain when there is no file.
fn claude_credentials() -> Option<ClaudeCreds> {
    let path = claude_credentials_path();
    let is_file = path.is_file();
    claude_source(path, is_file, || {
        cfg!(target_os = "macos") && keychain_has_item()
    })
}

fn claude_source(
    path: PathBuf,
    is_file: bool,
    keychain_has_item: impl FnOnce() -> bool,
) -> Option<ClaudeCreds> {
    if is_file {
        Some(ClaudeCreds::File(path))
    } else {
        keychain_has_item().then_some(ClaudeCreds::Keychain)
    }
}

/// Checks that the Keychain item exists. Without `-w`, `security` does not
/// read the secret, so macOS does not show an access prompt.
fn keychain_has_item() -> bool {
    let mut cmd = Command::new(SECURITY_BIN);
    cmd.args(["find-generic-password", "-s", KEYCHAIN_SERVICE]);
    run_with_timeout(cmd, "security", Duration::from_secs(5)).is_ok_and(|o| o.success)
}

/// Gets the login JSON from the output of `security find-generic-password -w`.
fn keychain_secret(out: ProcOut) -> Result<String, Fail> {
    let secret = out.stdout.trim();
    if out.success && !secret.is_empty() {
        return Ok(secret.to_string());
    }
    let detail = out.stderr.trim();
    Err(Fail::new(
        "auth.keychain_read",
        format!(
            "cannot read the Keychain item \"{KEYCHAIN_SERVICE}\": {}",
            if detail.is_empty() { "no data" } else { detail }
        ),
        false,
        "allow access when macOS asks (choose Always Allow), or run `claude` to sign in",
    ))
}

/// Read the Claude Code login from the credentials file or, on macOS, the
/// Keychain. Returns the `claudeAiOauth` object, its access token, and
/// its expiry time in milliseconds, when the login has one.
fn claude_read_login(m: &mut Metrics, relogin: &str) -> Result<(Value, String, Option<i64>), Fail> {
    let src = claude_credentials().ok_or_else(|| {
        Fail::new(
            "setup.not_configured",
            "no Claude Code login found",
            false,
            relogin,
        )
    })?;
    let text = match &src {
        ClaudeCreds::File(path) => std::fs::read_to_string(path).map_err(|e| {
            Fail::new(
                "io.credentials_read",
                format!("cannot read {}: {e}", path.display()),
                false,
                "check the file permissions",
            )
        })?,
        ClaudeCreds::Keychain => {
            let mut cmd = Command::new(SECURITY_BIN);
            cmd.args(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-w"]);
            m.subprocesses += 1;
            // The first read can show a Keychain access prompt, so allow time to answer it.
            keychain_secret(run_with_timeout(cmd, "security", Duration::from_secs(60))?)?
        }
    };
    let cred: Value = serde_json::from_str(&text).map_err(|e| {
        Fail::new(
            "io.credentials_parse",
            format!("{} is not valid JSON: {e}", src.describe()),
            false,
            relogin,
        )
    })?;
    let oauth = cred["claudeAiOauth"].clone();
    let token = oauth["accessToken"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(String::from)
        .ok_or_else(|| {
            Fail::new(
                "auth.not_logged_in",
                "Claude Code has no subscription (OAuth) login",
                false,
                "sign in to Claude Code with a Claude subscription",
            )
        })?;
    let expires_at = oauth["expiresAt"].as_i64();
    Ok((oauth, token, expires_at))
}

/// Refresh a token that has less than this many milliseconds left, so that
/// it does not expire between the check and the request.
const CLAUDE_REFRESH_MARGIN_MS: i64 = 5 * 60 * 1000;

#[derive(Debug, PartialEq)]
enum TokenState {
    Valid,
    ExpiresSoon,
    Expired,
}

fn token_state(expires_at: Option<i64>, now_ms: i64) -> TokenState {
    match expires_at {
        Some(exp) if exp <= now_ms => TokenState::Expired,
        Some(exp) if exp - now_ms < CLAUDE_REFRESH_MARGIN_MS => TokenState::ExpiresSoon,
        _ => TokenState::Valid,
    }
}

/// The usage cache file for one Claude account, so that two logins never
/// share cached data.
fn claude_cache_name(oauth: &Value) -> String {
    let id: String = oauth["accountUuid"]
        .as_str()
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(64)
        .collect();
    if id.is_empty() {
        "claude-usage.json".to_string()
    } else {
        format!("claude-usage-{id}.json")
    }
}

/// Ask Claude Code to refresh its own login. `claude auth status` renews
/// an expired or nearly expired access token and makes no model call. headroom never writes
/// the credentials file itself, because the refresh token is single-use.
fn claude_refresh(ctx: &Ctx, m: &mut Metrics) {
    let bin = which("claude").unwrap_or_else(|| "claude".into());
    let mut cmd = Command::new(bin);
    cmd.args(["auth", "status", "--json"])
        .current_dir(std::env::temp_dir());
    m.subprocesses += 1;
    let timeout = Duration::from_millis(ctx.timeout_ms.max(15_000));
    let _ = run_with_timeout(cmd, "claude auth status", timeout);
}

fn claude(ctx: &Ctx, m: &mut Metrics) -> Result<Report, Fail> {
    let relogin =
        "run `claude auth status` or `claude` to refresh the login (or /login), then retry";
    let now_ms = ctx.now.as_millisecond();
    let (mut oauth, mut token, mut expires_at) = claude_read_login(m, relogin)?;
    let mut notes = Vec::new();
    if token_state(expires_at, now_ms) != TokenState::Valid {
        claude_refresh(ctx, m);
        let before = expires_at;
        (oauth, token, expires_at) = claude_read_login(m, relogin)?;
        if expires_at != before {
            notes.push("refreshed the login".to_string());
        }
    }
    // A token that expires soon still works for this request.
    if token_state(expires_at, now_ms) == TokenState::Expired {
        return Err(Fail::new(
            "auth.expired",
            "the Claude Code access token has expired and the refresh failed",
            false,
            relogin,
        ));
    }

    let bearer = format!("Bearer {token}");
    let ua = format!("headroom/{VERSION}");
    let headers = [
        ("Authorization", bearer.as_str()),
        ("anthropic-beta", "oauth-2025-04-20"),
        ("User-Agent", ua.as_str()),
    ];
    let (v, cache) = claude_usage(ctx, m, &headers, relogin, &claude_cache_name(&oauth))?;

    let limits = claude_limits(&v);

    if let Some(cache) = &cache {
        let age = age_text(cache.age_seconds);
        notes.push(if cache.stale {
            format!("rate limited; showing data from {age} ago")
        } else {
            format!("cached {age} ago")
        });
    }
    let extra = &v["extra_usage"];
    if extra["is_enabled"].as_bool() == Some(true) {
        notes.push(match extra["utilization"].as_f64() {
            Some(u) => format!("extra usage on, {u:.0}% of the monthly limit used"),
            None => "extra usage on".to_string(),
        });
    }
    Ok(Report {
        plan: oauth["subscriptionType"].as_str().map(String::from),
        limits,
        notes,
        details: None,
        cache,
    })
}

/// Turn a Claude usage response into limits.
fn claude_limits(v: &Value) -> Vec<Limit> {
    let windows = [
        ("five_hour", "session_5h", "Session (5h)", "5h"),
        ("seven_day", "weekly", "Weekly (all models)", "weekly"),
        ("seven_day_opus", "weekly_opus", "Weekly (Opus)", "weekly"),
        (
            "seven_day_sonnet",
            "weekly_sonnet",
            "Weekly (Sonnet)",
            "weekly",
        ),
    ];
    windows
        .iter()
        .filter_map(|(key, kind, label, window)| {
            let w = &v[*key];
            let pct = w["utilization_precise"]
                .as_f64()
                .or(w["utilization"].as_f64())?;
            let reset = w["resets_at"]
                .as_str()
                .and_then(|s| s.parse::<Timestamp>().ok());
            let lim = Limit::new(*kind, *label, *window, pct, reset);
            // The session and all-model weekly limits gate every model.
            Some(match *key {
                "five_hour" | "seven_day" => lim.in_group("all"),
                _ => lim,
            })
        })
        .collect()
}

/// The Claude usage endpoint has a strict rate limit. Reuse a response
/// younger than this many seconds instead of asking again.
const CLAUDE_CACHE_FRESH_SECS: i64 = 60;
/// On HTTP 429, show a cached response up to this age, with a note.
const CLAUDE_CACHE_STALE_SECS: i64 = 6 * 3600;

fn cache_path(name: &str) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(base.join("headroom").join(name))
}

/// Returns the cached body and its age in seconds.
fn read_cache(name: &str, now: i64) -> Option<(Value, i64)> {
    let text = std::fs::read_to_string(cache_path(name)?).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let age = now - v["fetched_at"].as_i64()?;
    (age >= 0).then(|| (v["body"].clone(), age))
}

fn write_cache(name: &str, now: i64, body: &Value) {
    if let Some(path) = cache_path(name) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, json!({ "fetched_at": now, "body": body }).to_string());
    }
}

fn age_text(secs: i64) -> String {
    match secs {
        s if s < 120 => format!("{s}s"),
        s if s < 7200 => format!("{} min", s / 60),
        s => format!("{} h", s / 3600),
    }
}

/// Fetch the Claude usage JSON, using the cache as described above.
/// Returns the body and its cache status.
fn claude_usage(
    ctx: &Ctx,
    m: &mut Metrics,
    headers: &[(&str, &str)],
    relogin: &str,
    cache_name: &str,
) -> Result<(Value, Option<CacheInfo>), Fail> {
    let now = ctx.now.as_second();
    let cached = read_cache(cache_name, now);
    if let Some((body, age)) = &cached
        && *age < CLAUDE_CACHE_FRESH_SECS
    {
        return Ok((
            body.clone(),
            Some(CacheInfo {
                age_seconds: *age,
                stale: false,
            }),
        ));
    }

    let agent = http_agent(ctx.timeout_ms);
    let url = "https://api.anthropic.com/api/oauth/usage";
    // No retries: retrying makes the rate limit worse.
    let result =
        http_get(&agent, url, headers, &[], 0, m).and_then(|(status, body)| match status {
            200 => parse_json("Claude usage API", &body),
            401 | 403 => Err(Fail::new(
                "auth.invalid_key",
                format!("Claude usage API rejected the login token (HTTP {status})"),
                false,
                relogin,
            )),
            _ => Err(Fail::new(
                "api.http_status",
                format!("Claude usage API: HTTP {status}"),
                false,
                "the endpoint is internal to Claude Code and may have changed",
            )),
        });
    match result {
        Ok(v) => {
            write_cache(cache_name, now, &v);
            Ok((v, None))
        }
        Err(e) if e.code == "api.rate_limited" => match cached {
            Some((body, age)) if age < CLAUDE_CACHE_STALE_SECS => Ok((
                body,
                Some(CacheInfo {
                    age_seconds: age,
                    stale: true,
                }),
            )),
            _ => Err(Fail {
                hint: "the Claude usage API is rate limited; wait a few minutes and retry".into(),
                ..e
            }),
        },
        Err(e) => Err(e),
    }
}

// ----------------------------------------------------------------- Codex

/// Ask the official `codex app-server` for rate limits over JSON-RPC.
fn codex(ctx: &Ctx, m: &mut Metrics) -> Result<Report, Fail> {
    let bin = which("codex").unwrap_or_else(|| "codex".into());
    m.subprocesses += 1;
    let mut child = Command::new(bin)
        .arg("app-server")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            Fail::new(
                "setup.spawn_failed",
                format!("cannot start `codex app-server`: {e}"),
                false,
                "check that codex is installed and runs",
            )
        })?;

    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize",
               "params":{"clientInfo":{"name":"headroom","version":VERSION}}}),
        json!({"jsonrpc":"2.0","method":"initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"account/rateLimits/read"}),
    ];
    let mut stdin = child.stdin.take();
    if let Some(w) = stdin.as_mut() {
        for r in &requests {
            let _ = writeln!(w, "{r}");
        }
        let _ = w.flush();
    }

    let (tx, rx) = mpsc::channel::<String>();
    let stdout = child.stdout.take();
    std::thread::spawn(move || {
        if let Some(out) = stdout {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        }
    });

    let deadline = Instant::now() + Duration::from_millis(ctx.timeout_ms);
    let response = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(line) => {
                if let Ok(v) = serde_json::from_str::<Value>(&line)
                    && v["id"] == json!(2)
                {
                    break Ok(v);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                break Err(Fail::new(
                    "network.timeout",
                    format!(
                        "codex app-server did not answer within {} ms",
                        ctx.timeout_ms
                    ),
                    true,
                    "retry later or raise --timeout-ms",
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err(Fail::new(
                    "api.bad_response",
                    "codex app-server exited before it answered",
                    true,
                    "run `codex app-server` by hand to see the error",
                ));
            }
        }
    };
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    codex_report(&response?)
}

/// Turn the `account/rateLimits/read` answer into a report.
fn codex_report(v: &Value) -> Result<Report, Fail> {
    if let Some(err) = v.get("error") {
        let msg = err["message"].as_str().unwrap_or("unknown error");
        return Err(Fail::new(
            "api.error",
            format!("codex: {msg}"),
            false,
            "check the Codex login with `codex login status`",
        ));
    }
    let r = &v["result"];
    let mut limits = vec![];
    let by_id = r["rateLimitsByLimitId"]
        .as_object()
        .map(|o| o.values().collect::<Vec<_>>())
        .unwrap_or_else(|| vec![&r["rateLimits"]]);
    for rl in by_id {
        let id = rl["limitId"].as_str().unwrap_or("codex");
        let name = rl["limitName"].as_str().unwrap_or(id);
        for key in ["primary", "secondary"] {
            let w = &rl[key];
            let Some(pct) = w["usedPercent"].as_f64() else {
                continue;
            };
            let window = codex_window(w["windowDurationMins"].as_i64().unwrap_or(0));
            let reset = w["resetsAt"]
                .as_i64()
                .and_then(|s| Timestamp::from_second(s).ok())
                .and_then(plausible);
            let title = |w: &str| {
                if w == "weekly" {
                    "Weekly".to_string()
                } else {
                    w.to_string()
                }
            };
            let (kind, label) = if id == "codex" {
                (window.clone(), title(&window))
            } else {
                (format!("{id}_{window}"), format!("{name} ({window})"))
            };
            limits.push(Limit::new(kind, label, window, pct, reset).in_group(id));
        }
    }

    let mut notes = vec![];
    if r["ordinaryUsageAllowed"].as_bool() == Some(false) {
        notes.push("usage is currently blocked".to_string());
    }
    let resets = r["rateLimitResetCredits"]["availableCount"]
        .as_i64()
        .unwrap_or(0);
    if resets > 0 {
        notes.push(format!("{resets} free rate limit reset(s) available"));
    }
    let credits = &r["rateLimits"]["credits"];
    if credits["hasCredits"].as_bool() == Some(true) {
        notes.push(format!(
            "credits balance {}",
            credits["balance"].as_str().unwrap_or("?")
        ));
    }
    Ok(Report {
        plan: r["rateLimits"]["planType"].as_str().map(String::from),
        limits,
        notes,
        details: None,
        cache: None,
    })
}

/// A short name for a Codex window length in minutes.
fn codex_window(mins: i64) -> String {
    match mins {
        300 => "5h".to_string(),
        10080 => "weekly".to_string(),
        m if m <= 0 => "?".to_string(),
        m if m % 1440 == 0 => format!("{}d", m / 1440),
        m if m % 60 == 0 => format!("{}h", m / 60),
        m => format!("{m}m"),
    }
}

// ----------------------------------------------------------- Antigravity

fn agy(ctx: &Ctx, m: &mut Metrics) -> Result<Report, Fail> {
    let bin = which("agy").unwrap_or_else(|| "agy".into());
    let mut cmd = Command::new(bin);
    cmd.args(["usage", "--json"])
        .current_dir(std::env::temp_dir());
    m.subprocesses += 1;
    let out = run_with_timeout(cmd, "agy usage", Duration::from_millis(ctx.timeout_ms))?;
    agy_report(&out)
}

/// Turn the output of `agy usage --json` into a report.
fn agy_report(out: &ProcOut) -> Result<Report, Fail> {
    let v = serde_json::from_str::<Value>(out.stdout.trim()).map_err(|e| {
        let detail = out.stderr.lines().last().unwrap_or("").trim().to_string();
        Fail::new(
            "api.bad_response",
            format!("agy usage did not print JSON ({e}) {detail}"),
            !out.success,
            "run `agy usage` by hand; you may need to sign in",
        )
    })?;
    if v["status"].as_str() != Some("SUCCESS") {
        return Err(Fail::new(
            "api.error",
            format!(
                "agy usage: {}",
                v["response"].as_str().unwrap_or("unknown error").trim()
            ),
            false,
            "run `agy usage` by hand; you may need to sign in",
        ));
    }

    let mut limits = vec![];
    for g in arr(&v["command"]["data"]["groups"]) {
        let group = g["name"].as_str().unwrap_or("?");
        // "Claude and GPT models" -> "Claude/GPT", to keep labels short.
        let short = group
            .trim_end_matches(" Models")
            .trim_end_matches(" models")
            .replace(" and ", "/");
        for b in arr(&g["buckets"]) {
            let Some(rem) = b["remaining_fraction"].as_f64() else {
                continue;
            };
            let window = b["window"].as_str().unwrap_or("?").to_string();
            let reset = b["reset_time"]
                .as_str()
                .and_then(|s| s.parse::<Timestamp>().ok())
                .and_then(plausible);
            let kind = b["id"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| format!("{}_{window}", short.to_lowercase().replace(' ', "_")));
            limits.push(
                Limit::new(
                    kind,
                    format!("{short} ({window})"),
                    window,
                    (1.0 - rem) * 100.0,
                    reset,
                )
                .in_group(group),
            );
        }
    }
    Ok(Report {
        plan: None,
        limits,
        notes: vec![],
        details: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(success: bool, stdout: &str, stderr: &str) -> ProcOut {
        ProcOut {
            success,
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    fn kinds(limits: &[Limit]) -> Vec<&str> {
        limits.iter().map(|l| l.kind.as_str()).collect()
    }

    #[test]
    fn token_state_refreshes_before_the_token_expires() {
        let now = 1_000_000_000;
        assert_eq!(token_state(None, now), TokenState::Valid);
        assert_eq!(token_state(Some(now + 3_600_000), now), TokenState::Valid);
        assert_eq!(
            token_state(Some(now + 60_000), now),
            TokenState::ExpiresSoon
        );
        assert_eq!(token_state(Some(now), now), TokenState::Expired);
        assert_eq!(token_state(Some(now - 1), now), TokenState::Expired);
    }

    #[test]
    fn claude_cache_name_is_per_account_and_safe() {
        let name = claude_cache_name(&json!({"accountUuid": "ab12-cd34"}));
        assert_eq!(name, "claude-usage-ab12-cd34.json");
        let other = claude_cache_name(&json!({"accountUuid": "ff00-0000"}));
        assert_ne!(name, other);
        assert_eq!(
            claude_cache_name(&json!({"accountUuid": "../../etc"})),
            "claude-usage-etc.json"
        );
        assert_eq!(claude_cache_name(&json!({})), "claude-usage.json");
    }

    #[test]
    fn claude_limits_reads_windows_and_skips_missing_ones() {
        let v = json!({
            "five_hour": {"utilization": 12.0, "resets_at": "2026-12-12T17:39:59Z"},
            "seven_day": {"utilization": 3.0, "utilization_precise": 3.6,
                          "resets_at": "2026-12-18T10:59:59Z"},
            "seven_day_opus": null,
        });
        let limits = claude_limits(&v);
        assert_eq!(kinds(&limits), ["session_5h", "weekly"]);
        assert_eq!(limits[1].used_percent, 3.6);
        assert_eq!(limits[0].group.as_deref(), Some("all"));
        assert!(limits[0].reset_at.is_some());
    }

    #[test]
    fn zai_limits_maps_types_counts_and_details() {
        let q = json!({"level": "max", "limits": [
            {"type": "TOKENS_LIMIT", "percentage": 17, "nextResetTime": 1797079440000i64},
            {"type": "TIME_LIMIT", "percentage": 56, "currentValue": 2260, "usage": 4000,
             "remaining": 1740, "nextResetTime": 0,
             "usageDetails": [{"modelCode": "search-prime", "usage": 1766}]},
            {"type": "NEW_LIMIT", "percentage": 1},
        ]});
        let limits = zai_limits(&q);
        assert_eq!(
            kinds(&limits),
            ["tokens_5h", "mcp_calls_monthly", "new_limit"]
        );
        assert!(limits[0].reset_at.is_some());
        assert!(
            limits[1].reset_at.is_none(),
            "a zero reset time means not reported"
        );
        assert_eq!(limits[1].used, Some(2260.0));
        assert_eq!(limits[1].breakdown, [("search-prime".to_string(), 1766.0)]);
    }

    #[test]
    fn zai_limits_reads_the_window_of_each_token_limit() {
        let q = json!({"limits": [
            {"type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 100},
            {"type": "TOKENS_LIMIT", "unit": 6, "number": 1, "percentage": 80},
            {"type": "TOKENS_LIMIT", "unit": 99, "number": 1, "percentage": 1},
        ]});
        let limits = zai_limits(&q);
        assert_eq!(
            kinds(&limits),
            ["tokens_5h", "tokens_weekly", "tokens_unknown"]
        );
        assert_eq!(limits[1].label, "Tokens (weekly)");
        assert_eq!(limits[1].window, "weekly");
    }

    #[test]
    fn codex_report_reads_windows_notes_and_extra_limits() {
        let v = json!({"id": 2, "result": {
            "rateLimits": {"planType": "plus", "credits": {"hasCredits": false}},
            "rateLimitsByLimitId": {
                "codex": {"limitId": "codex",
                    "primary": {"usedPercent": 84.0, "windowDurationMins": 300,
                                "resetsAt": 1797081241},
                    "secondary": {"usedPercent": 13.0, "windowDurationMins": 10080,
                                  "resetsAt": 1797668041}},
                "spark": {"limitId": "spark", "limitName": "Spark",
                    "primary": {"usedPercent": 5.0, "windowDurationMins": 30}},
            },
            "rateLimitResetCredits": {"availableCount": 2},
        }});
        let r = codex_report(&v).unwrap();
        assert_eq!(r.plan.as_deref(), Some("plus"));
        assert_eq!(kinds(&r.limits), ["5h", "weekly", "spark_30m"]);
        assert_eq!(r.limits[2].label, "Spark (30m)");
        assert_eq!(r.notes, ["2 free rate limit reset(s) available"]);
    }

    #[test]
    fn codex_report_turns_an_rpc_error_into_a_failure() {
        let err = codex_report(&json!({"id": 2, "error": {"message": "not logged in"}}))
            .err()
            .unwrap();
        assert_eq!(err.code, "api.error");
        assert!(err.message.contains("not logged in"));
    }

    #[test]
    fn codex_window_names_every_length() {
        for (mins, name) in [
            (300, "5h"),
            (10080, "weekly"),
            (2880, "2d"),
            (120, "2h"),
            (30, "30m"),
            (90, "90m"),
            (0, "?"),
        ] {
            assert_eq!(codex_window(mins), name, "{mins} minutes");
        }
    }

    #[test]
    fn agy_report_reads_groups_and_ignores_unreported_resets() {
        let stdout = json!({"status": "SUCCESS", "command": {"data": {"groups": [
            {"name": "Gemini Models", "buckets": [
                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.0037,
                 "reset_time": "2026-12-13T20:25:35Z"},
                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 1.0,
                 "reset_time": "1970-01-01T00:00:00Z"}]},
            {"name": "Claude and GPT models", "buckets": [
                {"window": "weekly", "remaining_fraction": 0.443, "reset_time": ""}]},
        ]}}})
        .to_string();
        let r = agy_report(&out(true, &stdout, "")).unwrap();
        assert_eq!(
            kinds(&r.limits),
            ["gemini-weekly", "gemini-5h", "claude/gpt_weekly"]
        );
        assert_eq!(r.limits[2].label, "Claude/GPT (weekly)");
        assert!(r.limits[1].reset_at.is_none());
        assert!(r.limits[2].reset_at.is_none());
        assert!((r.limits[0].used_percent - 99.63).abs() < 0.01);
    }

    #[test]
    fn agy_report_reports_bad_output_and_api_errors() {
        let err = agy_report(&out(false, "not json", "please sign in\n"))
            .err()
            .unwrap();
        assert_eq!(err.code, "api.bad_response");
        assert!(err.message.contains("please sign in"));
        let failed = json!({"status": "ERROR", "response": "quota service down"}).to_string();
        let err = agy_report(&out(true, &failed, "")).err().unwrap();
        assert_eq!(err.code, "api.error");
        assert!(err.message.contains("quota service down"));
    }

    #[test]
    fn claude_source_prefers_the_file_and_skips_the_keychain() {
        let path = PathBuf::from("/x/.credentials.json");
        let src = claude_source(path.clone(), true, || panic!("keychain checked"));
        assert_eq!(src, Some(ClaudeCreds::File(path)));
    }

    #[test]
    fn claude_source_uses_the_keychain_when_the_file_is_missing() {
        let path = PathBuf::from("/x/.credentials.json");
        assert_eq!(
            claude_source(path.clone(), false, || true),
            Some(ClaudeCreds::Keychain)
        );
        assert_eq!(claude_source(path, false, || false), None);
    }

    #[test]
    fn keychain_secret_returns_the_trimmed_json() {
        let got = keychain_secret(out(true, "{\"claudeAiOauth\":{}}\n", "")).unwrap();
        assert_eq!(got, "{\"claudeAiOauth\":{}}");
    }

    #[test]
    fn keychain_secret_reports_a_denied_or_failed_read() {
        let err = keychain_secret(out(
            false,
            "",
            "security: The user canceled the operation.\n",
        ))
        .unwrap_err();
        assert_eq!(err.code, "auth.keychain_read");
        assert!(err.message.contains("user canceled"), "{}", err.message);
        let err = keychain_secret(out(true, "  \n", "")).unwrap_err();
        assert_eq!(err.code, "auth.keychain_read");
    }
}
