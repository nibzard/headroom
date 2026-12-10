//! headroom (command: `room`): show subscription usage for z.ai, Claude Code, Codex, and
//! Antigravity in one place.
//!
//! Designed for both humans (colored text) and agents (a stable JSON
//! envelope, typed errors, and documented exit codes).

mod common;
mod providers;
mod render;

use common::*;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use render::Style;
use serde_json::{json, Value};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Instant;

const SCHEMA_VERSION: &str = "2";
const NEAR_LIMIT_PERCENT: f64 = 90.0;

const HELP: &str = "\
room (headroom): show subscription usage and what is left for z.ai,
Claude Code, Codex, and Antigravity (agy).

Usage:
  room [status] [OPTIONS]   show usage of all providers (default)
  room doctor [OPTIONS]     check config, time zone, and each provider
  room set-tz NAME          save a time zone; NAME=system clears it

Options:
  -p, --provider LIST  providers to show, comma-separated: zai,claude,codex,agy
                       (default: all; providers that are not set up are skipped)
  -s, --short          one line per limit (default when the full view is
                       taller than the terminal)
      --full           always use the full view
  -d, --details        add z.ai model and tool usage for the --hours window
                       (implies --full)
  -H, --hours N        window for --details in hours, 1-744 (default 24)
      --tz NAME        IANA time zone for this run, for example Europe/Zagreb
  -o, --output FORMAT  text or json (default: text on a TTY, json otherwise)
      --json           same as --output json
      --timeout-ms N   timeout for each request or subprocess (default 15000)
      --max-retries N  HTTP retries for retryable errors, 0-10 (default 2)
      --width N        text width in columns (default: COLUMNS, then the
                       terminal width, then 80); under 100, each limit
                       takes two lines
      --no-color       disable ANSI colors (NO_COLOR also works)
  -V, --version        print the version
  -h, --help           print this help

Providers and their sources (read-only; credential files are never written):
  zai     z.ai monitor API with ZAI_API_KEY
  claude  Claude Code login (~/.claude/.credentials.json) and the usage API
          behind /usage. Expired token: run `claude` once to refresh it.
  codex   `codex app-server`, method account/rateLimits/read
  agy     `agy usage --json`

Environment:
  ZAI_API_KEY         z.ai API key
  HEADROOM_TZ         time zone; overrides the config file
  HEADROOM_OUTPUT     default output format (text or json)
  HEADROOM_PROVIDERS  default provider list; overrides the config file

Config file: $XDG_CONFIG_HOME/headroom/config (default
~/.config/headroom/config), with lines of `key = value`:
  tz = Europe/Zagreb
  providers = claude,codex
Order: flag, then environment, then config file, then default.

JSON output (schema_version \"2\"): one object on stdout, also on error.
  envelope  schema_version, command, status (ok, partial, or error),
            data, errors[], warnings[], metrics{duration_ms,
            http_requests, retries, subprocesses}
  error     class, code, message, retryable, hint, provider?
  warning   code, message, provider?
  status    data.timezone{name, source}, data.now, data.providers[]
  provider  id, name, status (ok, error, or skipped), plan, limits[],
            notes[], skip_reason, error, duration_ms, details?
  limit     kind, label, window, used_percent, remaining_percent, used,
            limit, remaining, reset_at, reset_in_seconds, group,
            active, blocked_by, breakdown?
  details   z.ai with --details: window, models{calls, tokens,
            by_model[], hourly[]}, tools{calls, by_tool[]}
  doctor    data.checks[{name, ok, detail}]; ok is null when skipped
Times are RFC 3339 in the display time zone. null means not reported.
active is false when nothing is used yet: the window has not started,
and reset_at may only be an estimate. blocked_by names a used-up limit
in the same group, for example a weekly limit that blocks the 5h limit.

Exit codes: 0 ok, 1 internal, 2 input, 3 auth, 4 network, 5 api, 6 io,
7 setup, 8 partial (some providers worked, some failed).
Retryable: network.*, except network.request; api.rate_limited,
api.server_error, api.bad_response.";

// ------------------------------------------------------------- arguments

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    /// Short when the full view is taller than the terminal.
    Auto,
    Short,
    Full,
}

#[derive(Clone, Copy, PartialEq)]
enum Output {
    Text,
    Json,
}

enum Cmd {
    Status,
    Doctor,
    SetTz(String),
    Help,
    Version,
}

impl Cmd {
    fn name(&self) -> &'static str {
        match self {
            Cmd::Status => "status",
            Cmd::Doctor => "doctor",
            Cmd::SetTz(_) => "set-tz",
            Cmd::Help => "help",
            Cmd::Version => "version",
        }
    }
}

struct Args {
    cmd: Cmd,
    hours: i64,
    tz: Option<String>,
    providers: Option<String>,
    details: bool,
    layout: Layout,
    output: Output,
    color: bool,
    width: Option<usize>,
    timeout_ms: u64,
    max_retries: u32,
}

fn parse_output(v: &str) -> Option<Output> {
    match v {
        "text" => Some(Output::Text),
        "json" => Some(Output::Json),
        _ => None,
    }
}

/// Decide the output format before full parsing, so that argument errors
/// are reported in the format the caller asked for.
fn detect_output(argv: &[String]) -> Output {
    let mut found = None;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => found = Some(Output::Json),
            "-o" | "--output" => found = it.next().and_then(|v| parse_output(v)).or(found),
            s => {
                if let Some(v) = s.strip_prefix("--output=") {
                    found = parse_output(v).or(found);
                }
            }
        }
    }
    found
        .or_else(|| std::env::var("HEADROOM_OUTPUT").ok().and_then(|v| parse_output(&v)))
        .unwrap_or(if std::io::stdout().is_terminal() {
            Output::Text
        } else {
            Output::Json
        })
}

fn parse_num<T: std::str::FromStr + PartialOrd>(
    flag: &str,
    v: &str,
    min: T,
    max: T,
) -> Result<T, Fail> {
    v.parse::<T>()
        .ok()
        .filter(|n| *n >= min && *n <= max)
        .ok_or_else(|| bad_arg(format!("{flag}: '{v}' is not a number in the allowed range")))
}

fn parse_args(argv: &[String], output: Output) -> Result<Args, Fail> {
    let mut args = Args {
        cmd: Cmd::Status,
        hours: 24,
        tz: None,
        providers: None,
        details: false,
        layout: Layout::Auto,
        output,
        color: std::env::var_os("NO_COLOR").is_none(),
        width: None,
        timeout_ms: 15_000,
        max_retries: 2,
    };
    let mut cmd: Option<Cmd> = None;
    let mut i = 0;
    while i < argv.len() {
        let raw = argv[i].as_str();
        i += 1;
        let (flag, inline) = match raw.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (raw, None),
        };
        let mut value = || -> Result<String, Fail> {
            if let Some(v) = &inline {
                return Ok(v.clone());
            }
            let v = argv
                .get(i)
                .cloned()
                .ok_or_else(|| bad_arg(format!("{flag} needs a value")))?;
            i += 1;
            Ok(v)
        };
        match flag {
            "-p" | "--provider" | "--providers" => {
                let v = value()?;
                args.providers = Some(match args.providers.take() {
                    Some(prev) => format!("{prev},{v}"),
                    None => v,
                });
            }
            "-d" | "--details" => args.details = true,
            "-s" | "--short" => args.layout = Layout::Short,
            "--full" => args.layout = Layout::Full,
            "-H" | "--hours" => args.hours = parse_num(flag, &value()?, 1, 744)?,
            "--tz" => args.tz = Some(value()?),
            "-o" | "--output" => {
                let v = value()?;
                args.output = parse_output(&v)
                    .ok_or_else(|| bad_arg(format!("{flag}: '{v}' must be text or json")))?;
            }
            "--json" => args.output = Output::Json,
            "--timeout-ms" => args.timeout_ms = parse_num(flag, &value()?, 100, 600_000)?,
            "--max-retries" => args.max_retries = parse_num(flag, &value()?, 0, 10)?,
            "--no-color" => args.color = false,
            "--width" => args.width = Some(parse_num(flag, &value()?, 20, 1000)?),
            "--set-tz" => cmd = Some(Cmd::SetTz(value()?)),
            "-h" | "--help" => cmd = Some(Cmd::Help),
            "-V" | "--version" => cmd = Some(Cmd::Version),
            "status" if cmd.is_none() => cmd = Some(Cmd::Status),
            "doctor" if cmd.is_none() => cmd = Some(Cmd::Doctor),
            "set-tz" if cmd.is_none() => {
                let name = argv
                    .get(i)
                    .cloned()
                    .ok_or_else(|| bad_arg("set-tz needs a time zone name or 'system'"))?;
                i += 1;
                cmd = Some(Cmd::SetTz(name));
            }
            other => return Err(bad_arg(format!("unknown argument '{other}'"))),
        }
    }
    args.cmd = cmd.unwrap_or(Cmd::Status);
    if args.details && args.layout == Layout::Auto {
        args.layout = Layout::Full;
    }
    if args.output == Output::Text && !std::io::stdout().is_terminal() {
        args.color = false;
    }
    Ok(args)
}

// ---------------------------------------------------------------- config

fn config_path() -> Result<PathBuf, Fail> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|base| base.join("headroom").join("config"))
        .ok_or_else(|| {
            Fail::new(
                "io.config_path",
                "cannot find the config directory",
                false,
                "set HOME or XDG_CONFIG_HOME",
            )
        })
}

/// Read the config file. Returns None when the file does not exist.
fn read_config() -> Result<Option<String>, Fail> {
    let path = config_path()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Fail::new(
            "io.config_read",
            format!("cannot read {}: {e}", path.display()),
            false,
            "check the file permissions",
        )),
    }
}

fn config_get(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        let v = v.trim().trim_matches('"');
        (k.trim() == key && !v.is_empty()).then(|| v.to_string())
    })
}

/// Flag, then environment variable, then config file. Returns the value
/// and its source.
fn setting(
    flag: Option<&str>,
    env: &str,
    key: &str,
) -> Result<Option<(String, &'static str)>, Fail> {
    if let Some(v) = flag {
        return Ok(Some((v.to_string(), "flag")));
    }
    if let Some(v) = std::env::var(env).ok().filter(|v| !v.is_empty()) {
        return Ok(Some((v, "env")));
    }
    Ok(read_config()?
        .as_deref()
        .and_then(|t| config_get(t, key))
        .map(|v| (v, "config")))
}

fn load_tz(name: &str, source: &str) -> Result<TimeZone, Fail> {
    TimeZone::get(name).map_err(|e| {
        Fail::new(
            "input.unknown_timezone",
            format!("unknown time zone '{name}' (from {source}): {e}"),
            false,
            "use an IANA name such as Europe/Zagreb; `room set-tz system` clears the saved one",
        )
    })
}

fn resolve_tz(flag: Option<&str>) -> Result<(TimeZone, &'static str), Fail> {
    match setting(flag, "HEADROOM_TZ", "tz")? {
        Some((name, src)) => Ok((load_tz(&name, src)?, src)),
        None => Ok((TimeZone::system(), "system")),
    }
}

/// Returns the provider ids to query and whether the user chose them.
fn resolve_providers(flag: Option<&str>) -> Result<(Vec<&'static str>, bool), Fail> {
    let Some((list, src)) = setting(flag, "HEADROOM_PROVIDERS", "providers")? else {
        return Ok((providers::ALL.to_vec(), false));
    };
    let mut ids = vec![];
    for name in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let id = match name {
            "all" => {
                ids = providers::ALL.to_vec();
                continue;
            }
            "z.ai" => "zai",
            "antigravity" => "agy",
            n => n,
        };
        let id = providers::ALL.iter().find(|p| **p == id).ok_or_else(|| {
            Fail::new(
                "input.unknown_provider",
                format!("unknown provider '{name}' (from {src})"),
                false,
                "use zai, claude, codex, agy, or all",
            )
        })?;
        if !ids.contains(id) {
            ids.push(*id);
        }
    }
    let explicit = !list.split(',').any(|s| s.trim() == "all");
    Ok((ids, explicit))
}

// -------------------------------------------------------------- commands

struct Outcome {
    data: Value,
    errors: Vec<Fail>,
    warnings: Vec<Value>,
    /// Some providers failed and some worked.
    partial: bool,
    tz: Option<TimeZone>,
}

impl Outcome {
    fn data(data: Value) -> Self {
        Outcome {
            data,
            errors: vec![],
            warnings: vec![],
            partial: false,
            tz: None,
        }
    }
}

enum ProviderResult {
    Ok(Report),
    Skipped(String),
    Err(Fail),
}

/// Query providers in parallel. A provider that is not set up is skipped,
/// unless the user named it, in which case it is an error.
fn query(
    ids: &[&'static str],
    explicit: bool,
    ctx: &Ctx,
    m: &mut Metrics,
) -> Vec<(&'static str, ProviderResult, u64)> {
    let results = std::thread::scope(|s| {
        let handles: Vec<_> = ids
            .iter()
            .map(|&id| {
                s.spawn(move || {
                    let started = Instant::now();
                    let mut pm = Metrics::default();
                    let r = match providers::unavailable(id) {
                        Some(why) if explicit => ProviderResult::Err(providers::not_set_up(id, why)),
                        Some(why) => ProviderResult::Skipped(why),
                        None => match providers::fetch(id, ctx, &mut pm) {
                            Ok(rep) => ProviderResult::Ok(rep),
                            Err(e) => ProviderResult::Err(e),
                        },
                    };
                    (id, r, started.elapsed().as_millis() as u64, pm)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("provider thread panicked"))
            .collect::<Vec<_>>()
    });
    results
        .into_iter()
        .map(|(id, r, ms, pm)| {
            m.add(&pm);
            (id, r, ms)
        })
        .collect()
}

fn make_ctx(args: &Args, tz: TimeZone) -> Ctx {
    Ctx {
        tz,
        now: Timestamp::now(),
        timeout_ms: args.timeout_ms,
        max_retries: args.max_retries,
        details: args.details,
        hours: args.hours,
    }
}

fn run_status(args: &Args, m: &mut Metrics) -> Result<Outcome, Fail> {
    let (tz, tz_source) = resolve_tz(args.tz.as_deref())?;
    let (ids, explicit) = resolve_providers(args.providers.as_deref())?;
    let ctx = make_ctx(args, tz.clone());

    let mut providers_json = vec![];
    let mut errors = vec![];
    let mut warnings = vec![];
    let mut ok_count = 0;
    for (id, r, ms) in query(&ids, explicit, &ctx, m) {
        let mut p = json!({
            "id": id,
            "name": providers::display_name(id),
            "status": "ok",
            "plan": null,
            "limits": [],
            "notes": [],
            "skip_reason": null,
            "error": null,
            "duration_ms": ms,
        });
        match r {
            ProviderResult::Ok(rep) => {
                ok_count += 1;
                for l in &rep.limits {
                    if l.used_percent >= NEAR_LIMIT_PERCENT {
                        warnings.push(json!({
                            "code": "quota.near_limit",
                            "provider": id,
                            "message": format!(
                                "{} {}: {:.0}% used",
                                providers::display_name(id), l.label, l.used_percent
                            ),
                        }));
                    }
                }
                p["plan"] = json!(rep.plan);
                p["limits"] = rep.limits.iter().map(|l| l.to_json(&ctx)).collect();
                p["notes"] = json!(rep.notes);
                if let Some(d) = rep.details {
                    p["details"] = d;
                }
            }
            ProviderResult::Skipped(why) => {
                p["status"] = json!("skipped");
                p["skip_reason"] = json!(why);
            }
            ProviderResult::Err(e) => {
                p["status"] = json!("error");
                p["error"] = e.to_json();
                errors.push(e);
            }
        }
        providers_json.push(p);
    }
    if ok_count == 0 && errors.is_empty() {
        return Err(Fail::new(
            "setup.no_providers",
            "no provider is set up",
            false,
            "run `room doctor` to see what each provider needs",
        ));
    }

    Ok(Outcome {
        data: json!({
            "timezone": { "name": tz_name(&tz), "source": tz_source },
            "now": rfc3339(&ctx.now.to_zoned_datetime(tz.clone())),
            "providers": providers_json,
        }),
        partial: ok_count > 0 && !errors.is_empty(),
        errors,
        warnings,
        tz: Some(tz),
    })
}

fn run_doctor(args: &Args, m: &mut Metrics) -> Result<Outcome, Fail> {
    let mut checks = vec![];
    let mut errors = vec![];
    // ok: Some(true) passed, Some(false) failed, None skipped.
    let mut check = |name: String, r: Result<Result<String, Fail>, String>| match r {
        Ok(Ok(detail)) => checks.push(json!({ "name": name, "ok": true, "detail": detail })),
        Ok(Err(e)) => {
            checks.push(json!({ "name": name, "ok": false, "detail": e.message }));
            errors.push(e);
        }
        Err(why) => checks.push(json!({ "name": name, "ok": null, "detail": format!("skipped: {why}") })),
    };

    check(
        "config".into(),
        Ok(config_path().and_then(|p| {
            Ok(match read_config()? {
                None => format!("{} (none; optional)", render::tilde(&p.display().to_string())),
                Some(_) => format!("{} (found)", render::tilde(&p.display().to_string())),
            })
        })),
    );
    let tz = resolve_tz(args.tz.as_deref());
    check(
        "timezone".into(),
        Ok(tz
            .as_ref()
            .map(|(tz, src)| format!("{} (from {src})", tz_name(tz)))
            .map_err(Clone::clone)),
    );
    let providers_sel = resolve_providers(args.providers.as_deref());
    check(
        "providers".into(),
        Ok(providers_sel
            .as_ref()
            .map(|(ids, explicit)| {
                format!("{} ({})", ids.join(","), if *explicit { "chosen" } else { "all" })
            })
            .map_err(Clone::clone)),
    );

    let tz = tz.map(|x| x.0).unwrap_or_else(|_| TimeZone::system());
    let ctx = make_ctx(args, tz);
    let (ids, explicit) = providers_sel.unwrap_or((providers::ALL.to_vec(), false));
    for (id, r, ms) in query(&ids, explicit, &ctx, m) {
        let name = format!("provider:{id}");
        match r {
            ProviderResult::Ok(rep) => check(
                name,
                Ok(Ok(format!(
                    "plan {} · {} limits · {:.1}s",
                    rep.plan.as_deref().unwrap_or("n/a"),
                    rep.limits.len(),
                    ms as f64 / 1000.0
                ))),
            ),
            ProviderResult::Skipped(why) => check(name, Err(why)),
            ProviderResult::Err(e) => check(name, Ok(Err(e))),
        }
    }
    Ok(Outcome {
        errors,
        ..Outcome::data(json!({ "checks": checks }))
    })
}

fn run_set_tz(name: &str) -> Result<Outcome, Fail> {
    let path = config_path()?;
    let old = read_config()?.unwrap_or_default();
    let mut lines: Vec<String> = old
        .lines()
        .filter(|l| l.split_once('=').map(|(k, _)| k.trim()) != Some("tz"))
        .map(String::from)
        .collect();
    let saved = if name == "system" {
        None
    } else {
        load_tz(name, "argument")?;
        lines.push(format!("tz = {name}"));
        Some(name)
    };
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    let io_fail = |what: String, e: std::io::Error| {
        Fail::new(
            "io.config_write",
            format!("cannot write {what}: {e}"),
            false,
            "check the permissions of the config directory",
        )
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_fail(dir.display().to_string(), e))?;
    }
    std::fs::write(&path, out).map_err(|e| io_fail(path.display().to_string(), e))?;
    Ok(Outcome::data(json!({
        "action": if saved.is_some() { "saved" } else { "cleared" },
        "timezone": saved,
        "config_path": path.display().to_string(),
    })))
}

// ------------------------------------------------------------------ main

#[cfg(unix)]
fn reset_sigpipe() {
    // Rust ignores SIGPIPE, so printing to a closed pipe (for example
    // `room | head`) panics. Restore the default: exit quietly.
    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    const SIGPIPE: i32 = 13;
    const SIG_DFL: usize = 0;
    unsafe {
        signal(SIGPIPE, SIG_DFL);
    }
}

#[cfg(not(unix))]
fn reset_sigpipe() {}

fn main() {
    reset_sigpipe();
    let started = Instant::now();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut m = Metrics::default();
    let detected = detect_output(&argv);

    let (command, output, color, width, layout, result) = match parse_args(&argv, detected) {
        Err(e) => ("unknown", detected, false, None, Layout::Auto, Err(e)),
        Ok(args) => {
            let result = match &args.cmd {
                Cmd::Help => {
                    let width = args.width.unwrap_or_else(render::terminal_width);
                    println!("{}", render::reflow_help(HELP, width));
                    return;
                }
                Cmd::Version => Ok(Outcome::data(json!({ "version": VERSION }))),
                Cmd::Status => run_status(&args, &mut m),
                Cmd::Doctor => run_doctor(&args, &mut m),
                Cmd::SetTz(name) => run_set_tz(name),
            };
            (args.cmd.name(), args.output, args.color, args.width, args.layout, result)
        }
    };

    // A fatal error becomes an outcome with no data and one error.
    let (data, errors, warnings, partial, tz) = match result {
        Ok(o) => (Some(o.data), o.errors, o.warnings, o.partial, o.tz),
        Err(e) => (None, vec![e], vec![], false, None),
    };
    let (status, exit) = match errors.first() {
        None => ("ok", 0),
        Some(_) if partial => ("partial", 8),
        Some(e) => ("error", e.exit_code()),
    };

    match output {
        Output::Json => {
            let envelope = json!({
                "schema_version": SCHEMA_VERSION,
                "command": command,
                "status": status,
                "data": data,
                "errors": errors.iter().map(Fail::to_json).collect::<Vec<_>>(),
                "warnings": warnings,
                "metrics": {
                    "duration_ms": started.elapsed().as_millis() as u64,
                    "http_requests": m.http_requests,
                    "retries": m.retries,
                    "subprocesses": m.subprocesses,
                },
            });
            let text = if std::io::stdout().is_terminal() {
                serde_json::to_string_pretty(&envelope)
            } else {
                serde_json::to_string(&envelope)
            };
            println!("{}", text.unwrap_or_default());
        }
        Output::Text => {
            let st = Style::new(color, width.unwrap_or_else(render::terminal_width));
            match (command, &data, &tz) {
                ("status", Some(d), Some(tz)) => {
                    let full = render::render_status(&st, d, tz);
                    // Warnings and the next prompt also take a row each.
                    let short = match layout {
                        Layout::Short => true,
                        Layout::Full => false,
                        Layout::Auto => render::terminal_rows()
                            .is_some_and(|rows| full.len() + warnings.len() + 1 > rows),
                    };
                    let lines = if short { render::render_status_short(&st, d, tz) } else { full };
                    for line in lines {
                        println!("{line}");
                    }
                }
                ("doctor", Some(d), _) => render::render_doctor(&st, d, &errors),
                ("set-tz", Some(d), _) => {
                    let path = render::tilde(d["config_path"].as_str().unwrap_or("?"));
                    let msg = match d["timezone"].as_str() {
                        Some(name) => format!("Saved time zone {name} to {path}"),
                        None => format!("Cleared the saved time zone in {path}. Using the system time zone."),
                    };
                    render::print_text(&st, &msg);
                }
                ("version", Some(d), _) => {
                    println!("room (headroom) {}", d["version"].as_str().unwrap_or("?"))
                }
                _ => {}
            }
            // Provider errors already show inside the status view.
            if data.is_none() {
                for e in &errors {
                    render::render_error(&st, e);
                }
            }
            for w in &warnings {
                render::render_warning(&st, w["message"].as_str().unwrap_or(""));
            }
        }
    }
    std::process::exit(exit);
}
