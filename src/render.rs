//! Human-readable text output. Renders from the same JSON data that
//! `--output json` prints, so both views always agree.
//!
//! Status rows keep reset times visible on narrow terminals and add detail
//! when there is room.

use crate::common::{Fail, arr, f};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use serde_json::Value;

/// At this width and above, the full view can include bars.
const WIDE: usize = 100;
const MIN_WIDTH: usize = 30;
/// At this width and above, status rows use the same columns for every
/// provider. Providers print as they finish, so the columns are fixed.
const TABLE: usize = 60;
/// Fits "Claude/GPT Weekly".
const LABEL_COL: usize = 17;
/// Fits "Exhausted" and "100% left".
const AMOUNT_COL: usize = 9;
const BAR_COL: usize = 12;
/// Fits "resets 23 Jan 13:09".
const TIMING_COL: usize = 19;

pub struct Style {
    pub color: bool,
    pub width: usize,
}

impl Style {
    pub fn new(color: bool, width: usize) -> Self {
        Style {
            color,
            width: width.max(MIN_WIDTH),
        }
    }
    fn wide(&self) -> bool {
        self.width >= WIDE
    }
    fn paint(&self, code: &str, s: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
    pub fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
    pub fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }
    pub fn cyan(&self, s: &str) -> String {
        self.paint("36", s)
    }
    pub fn red(&self, s: &str) -> String {
        self.paint("31", s)
    }
    pub fn yellow(&self, s: &str) -> String {
        self.paint("33", s)
    }
    pub fn green(&self, s: &str) -> String {
        self.paint("32", s)
    }
    fn level(&self, pct: f64, s: &str) -> String {
        if pct <= 15.0 {
            self.red(s)
        } else if pct <= 40.0 {
            self.yellow(s)
        } else {
            self.green(s)
        }
    }
}

// ------------------------------------------------------------ terminal

fn env_usize(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
}

/// The terminal width in columns: `COLUMNS`, then the terminal of stdout,
/// stderr, or stdin, then 80.
pub fn terminal_width() -> usize {
    env_usize("COLUMNS")
        .or_else(|| tty_size().map(|s| s.0))
        .unwrap_or(80)
}

/// The terminal height in rows when stdout is a terminal: `LINES`, then
/// the terminal size. None when stdout goes to a pipe or file.
pub fn terminal_rows() -> Option<usize> {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() {
        return None;
    }
    env_usize("LINES").or_else(|| tty_size().map(|s| s.1))
}

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
/// (columns, rows) of the terminal on stdout, stderr, or stdin.
fn tty_size() -> Option<(usize, usize)> {
    use std::ffi::{c_int, c_ulong};
    #[repr(C)]
    #[derive(Default)]
    struct WinSize {
        rows: u16,
        cols: u16,
        x_pixels: u16,
        y_pixels: u16,
    }
    unsafe extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const TIOCGWINSZ: c_ulong = 0x5413;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const TIOCGWINSZ: c_ulong = 0x4008_7468;

    [1, 2, 0].into_iter().find_map(|fd| {
        let mut ws = WinSize::default();
        // SAFETY: TIOCGWINSZ writes one `struct winsize` to the pointer.
        let rc = unsafe { ioctl(fd, TIOCGWINSZ, &mut ws as *mut WinSize) };
        (rc == 0 && ws.cols > 0).then_some((ws.cols as usize, ws.rows as usize))
    })
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
)))]
fn tty_size() -> Option<(usize, usize)> {
    None
}

// -------------------------------------------------------------- layout

/// Terminal cells that `s` takes, ignoring ANSI color codes. Every glyph
/// this module prints is one cell wide.
fn cells(s: &str) -> usize {
    let mut n = 0;
    let mut in_escape = false;
    for c in s.chars() {
        if in_escape {
            in_escape = c != 'm';
        } else if c == '\x1b' {
            in_escape = true;
        } else {
            n += 1;
        }
    }
    n
}

/// Shorten plain text to `max` cells, with an ellipsis.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else if max == 0 {
        String::new()
    } else {
        s.chars().take(max - 1).collect::<String>() + "…"
    }
}

/// Word-wrap plain text. The first line starts with `first`, the others
/// with `rest`. Both prefixes may contain color codes. Words longer than a
/// line, such as paths, are split.
fn wrap(text: &str, width: usize, first: &str, rest: &str) -> Vec<String> {
    let room = width.saturating_sub(cells(first).max(cells(rest))).max(8);
    let words = text.split_whitespace().flat_map(|w| {
        let chars: Vec<char> = w.chars().collect();
        chars
            .chunks(room)
            .map(|c| c.iter().collect::<String>())
            .collect::<Vec<_>>()
    });
    let mut lines = vec![];
    let mut cur = first.to_string();
    let mut empty = true;
    for word in words {
        let word = word.as_str();
        let need = cells(&cur) + usize::from(!empty) + word.chars().count();
        if !empty && need > width {
            lines.push(std::mem::replace(&mut cur, rest.to_string()));
            empty = true;
        }
        if !empty {
            cur.push(' ');
        }
        cur.push_str(word);
        empty = false;
    }
    if !empty || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

/// One piece of a detail line. Higher `prio` survives longer.
struct Part {
    prio: u8,
    glue: &'static str,
    text: String,
}

fn part(prio: u8, glue: &'static str, text: String) -> Part {
    Part { prio, glue, text }
}

/// Join parts, dropping the lowest-priority ones until the line fits.
fn fit(mut parts: Vec<Part>, width: usize) -> String {
    let join = |ps: &[Part]| {
        ps.iter()
            .enumerate()
            .map(|(i, p)| {
                if i == 0 {
                    p.text.clone()
                } else {
                    format!("{}{}", p.glue, p.text)
                }
            })
            .collect::<String>()
    };
    while parts.len() > 1 && cells(&join(&parts)) > width {
        let (i, _) = parts
            .iter()
            .enumerate()
            .min_by_key(|(i, p)| (p.prio, std::cmp::Reverse(*i)))
            .expect("parts is not empty");
        parts.remove(i);
    }
    join(&parts)
}

// ------------------------------------------------------------- helpers

fn fmt_duration(secs: i64) -> String {
    if secs <= 0 {
        return "now".into();
    }
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    match (d, h) {
        (0, 0) if m == 0 => "<1m".into(),
        (0, 0) => format!("{m}m"),
        (0, _) => format!("{h}h {m:02}m"),
        _ => format!("{d}d {h}h"),
    }
}

fn human(n: f64) -> String {
    let (v, suffix) = if n >= 1e9 {
        (n / 1e9, "B")
    } else if n >= 1e6 {
        (n / 1e6, "M")
    } else if n >= 1e3 {
        (n / 1e3, "K")
    } else {
        return format!("{n:.0}");
    };
    format!("{v:.2}{suffix}")
}

fn bar(st: &Style, pct: f64, width: usize) -> String {
    // Only 0% is empty and only 100% is full.
    let filled = match (pct.clamp(0.0, 100.0) / 100.0 * width as f64).round() as usize {
        0 if pct > 0.0 => 1,
        n if n == width && pct < 100.0 => width - 1,
        n => n,
    };
    format!(
        "{}{}",
        st.level(pct, &"█".repeat(filled)),
        st.dim(&"░".repeat(width - filled))
    )
}

/// Sparkline of at most `max` cells. Sums neighbors when there are more
/// values than cells. Returns the line and the hours per cell.
fn sparkline(values: &[f64], max: usize) -> (String, usize) {
    const TICKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let per = values.len().div_ceil(max.max(1)).max(1);
    let sums: Vec<f64> = values.chunks(per).map(|c| c.iter().sum()).collect();
    let top = sums.iter().cloned().fold(0.0, f64::max);
    let line = sums
        .iter()
        .map(|&v| {
            if top <= 0.0 || v <= 0.0 {
                ' '
            } else {
                TICKS[((v / top) * 7.0).round() as usize]
            }
        })
        .collect();
    (line, per)
}

fn parse_ts(v: &Value) -> Option<Timestamp> {
    v.as_str().and_then(|s| s.parse::<Timestamp>().ok())
}

fn local(v: &Value, tz: &TimeZone, fmt: &str) -> String {
    parse_ts(v)
        .map(|ts| ts.to_zoned_datetime(tz.clone()).strftime(fmt).to_string())
        .unwrap_or_default()
}

fn print_wrapped(
    o: &mut Vec<String>,
    text: &str,
    width: usize,
    first: &str,
    rest: &str,
    style: impl Fn(&str) -> String,
) {
    for (i, line) in wrap(text, width, "", "").iter().enumerate() {
        let prefix = if i == 0 { first } else { rest };
        o.push(format!("{prefix}{}", style(line)));
    }
}

// -------------------------------------------------------------- status

pub fn status_header(st: &Style, d: &Value, now: &ZonedDateTime, short: bool) -> String {
    let full = format!(
        "· {} · {}",
        now.strftime("%Y-%m-%d %H:%M %Z"),
        d["timezone"]["name"].as_str().unwrap_or("?")
    );
    let compact = format!("· {}", now.strftime("%H:%M %Z"));
    let dated = format!("· {}", now.strftime("%a %d %b %H:%M %Z"));
    let meta = if short {
        &compact
    } else {
        [&full, &dated, &compact]
            .into_iter()
            .find(|m| 10 + cells(m) <= st.width)
            .unwrap_or(&compact)
    };
    format!("{}  {}", st.bold("AI usage"), st.dim(meta))
}

pub fn status_provider(
    st: &Style,
    p: &Value,
    now: &ZonedDateTime,
    tz: &TimeZone,
    short: bool,
) -> Vec<String> {
    let lw = arr(&p["limits"])
        .map(|l| cells(&limit_label(l)))
        .max()
        .unwrap_or(0)
        .clamp(if st.width >= TABLE { LABEL_COL } else { 0 }, 24);
    let mut lines = Vec::new();
    if !short {
        lines.push(String::new());
    }
    let name = p["name"].as_str().unwrap_or("?");
    match p["status"].as_str() {
        Some("skipped") => {
            let reason = p["skip_reason"].as_str().unwrap_or("");
            let text = if short {
                format!("{name} · skipped")
            } else {
                format!("{name} · skipped ({reason})")
            };
            print_wrapped(&mut lines, &text, st.width, "", "  ", |s| st.dim(s));
        }
        Some("error") => {
            let e = &p["error"];
            let code = e["code"].as_str().unwrap_or("error");
            let heading = format!("{name} · {code}");
            print_wrapped(&mut lines, &heading, st.width, "", "  ", |s| st.red(s));
            if !short {
                let message = e["message"].as_str().unwrap_or("");
                print_wrapped(
                    &mut lines,
                    message,
                    st.width - 2,
                    "  ",
                    "  ",
                    str::to_string,
                );
                let first = format!("  {} ", st.dim("hint:"));
                lines.extend(wrap(
                    e["hint"].as_str().unwrap_or(""),
                    st.width,
                    &first,
                    "        ",
                ));
            }
        }
        _ => {
            let mut heading = st.bold(&st.cyan(name));
            if let Some(plan) = p["plan"].as_str() {
                heading.push_str(&format!(" · {}", st.dim(&plan.to_uppercase())));
            }
            lines.push(heading);
            let limits: Vec<_> = arr(&p["limits"]).collect();
            for l in &limits {
                render_limit(&mut lines, st, l, &limits, now, lw, short);
            }
            for n in arr(&p["notes"]).filter_map(Value::as_str) {
                print_wrapped(&mut lines, n, st.width - 4, "  · ", "    ", |s| st.dim(s));
            }
            if let Some(details) = p.get("details").filter(|d| !d.is_null()) {
                render_zai_details(&mut lines, st, details, tz);
            }
        }
    }
    lines
}

fn limit_label(l: &Value) -> String {
    let label = l["label"].as_str().unwrap_or("?");
    let window = l["window"].as_str().unwrap_or("");
    let title = match window {
        "weekly" => "Weekly",
        "monthly" => "Monthly",
        _ => window,
    };
    match l["kind"].as_str() {
        Some("session_5h" | "tokens_5h") => "5h".into(),
        Some("tokens_weekly") => "Weekly".into(),
        Some("mcp_calls_monthly") => "MCP Monthly".into(),
        Some("weekly") if label == "Weekly (all models)" => "Weekly".into(),
        _ => match label.strip_suffix(&format!(" ({window})")) {
            Some(group) => format!("{group} {title}"),
            None => label.into(),
        },
    }
}

fn reset_text(limit: &Value, now: &ZonedDateTime, blocked: bool) -> String {
    let Some(reset) = parse_ts(&limit["reset_at"]) else {
        return "reset unknown".into();
    };
    let reset = reset.to_zoned_datetime(now.time_zone().clone());
    let when = if reset.date() == now.date() {
        format!("today {}", reset.strftime("%H:%M"))
    } else if reset.date().duration_since(now.date()).as_secs().abs() < 7 * 86_400 {
        reset.strftime("%a %H:%M").to_string()
    } else {
        reset.strftime("%d %b %H:%M").to_string()
    };
    if reset.timestamp() <= now.timestamp() {
        format!("reset was {when}")
    } else if blocked {
        format!("until {when}")
    } else {
        format!("resets {when}")
    }
}

fn render_limit(
    lines: &mut Vec<String>,
    st: &Style,
    l: &Value,
    all: &[&Value],
    now: &ZonedDateTime,
    lw: usize,
    short: bool,
) {
    let label = limit_label(l);
    let blocker = l["blocked_by"].as_str().and_then(|kind| {
        all.iter()
            .find(|other| other["kind"].as_str() == Some(kind))
    });
    let left = f(&l["remaining_percent"]);
    let exhausted = l["exhausted"].as_bool() == Some(true);
    let idle = l["active"].as_bool() == Some(false);
    let table = st.width >= TABLE;
    let amount_w = if table { AMOUNT_COL } else { 0 };
    let (amount, timing) = if exhausted {
        (st.red("Exhausted"), reset_text(l, now, false))
    } else if let Some(b) = blocker {
        let window = b["window"].as_str().unwrap_or("other limit");
        (
            st.red(&format!("Blocked by {window}")),
            reset_text(b, now, true),
        )
    } else {
        let precision = usize::from(left > 0.0 && left <= 0.5);
        (
            st.level(
                left,
                &format!("{:>amount_w$}", format!("{left:.precision$}% left")),
            ),
            if idle {
                "window idle".into()
            } else {
                reset_text(l, now, false)
            },
        )
    };
    let required = format!("{amount}  {}", st.dim(&timing));

    // The amount and timing columns, with the bar between them.
    let mut status = required.clone();
    if !short && st.wide() {
        let gauge = if blocker.is_some() && !exhausted {
            let w = AMOUNT_COL + 2 + BAR_COL;
            format!("{amount}{}", " ".repeat(w.saturating_sub(cells(&amount))))
        } else {
            format!("{amount}  {}", bar(st, left, BAR_COL))
        };
        status = format!("{gauge}  {}", st.dim(&timing));
    }

    let mut optional = Vec::new();
    if !short {
        let reset = if exhausted {
            l
        } else {
            blocker.copied().unwrap_or(l)
        };
        if (!idle || blocker.is_some())
            && let Some(secs) = reset["reset_in_seconds"].as_i64().filter(|&s| s > 0)
        {
            optional.push(part(2, "  ", st.dim(&format!("in {}", fmt_duration(secs)))));
        }
        if !l["used"].is_null() && !l["limit"].is_null() {
            optional.push(part(
                3,
                "  ",
                st.dim(&format!("{}/{} used", f(&l["used"]), f(&l["limit"]))),
            ));
        }
        if table && let Some(first) = optional.first_mut() {
            let pad = TIMING_COL.saturating_sub(cells(&timing));
            first.text.insert_str(0, &" ".repeat(pad));
        }
    }

    let aligned = format!("  {label:<lw$}  ");
    let compact = format!("  {label}  ");
    let prefix = [aligned, compact]
        .into_iter()
        .find(|start| cells(start) + cells(&required) <= st.width)
        .unwrap_or_else(|| {
            print_wrapped(lines, &label, st.width - 2, "  ", "  ", str::to_string);
            "    ".into()
        });
    let room = st.width - cells(&prefix);
    if cells(&required) <= room {
        let status = if cells(&status) <= room {
            status
        } else {
            required
        };
        let mut parts = vec![part(4, "", status)];
        parts.extend(optional);
        lines.push(format!("{prefix}{}", fit(parts, room)));
    } else {
        lines.push(format!("{prefix}{amount}"));
        print_wrapped(lines, &timing, st.width - 4, "    ", "    ", |s| st.dim(s));
    }
    if !short {
        let breakdown = arr(&l["breakdown"])
            .map(|b| format!("{} {}", b["name"].as_str().unwrap_or(""), f(&b["used"])))
            .collect::<Vec<_>>()
            .join(" · ");
        if !breakdown.is_empty() {
            print_wrapped(lines, &breakdown, st.width - 4, "    ", "    ", |s| {
                st.dim(s)
            });
        }
    }
}

fn render_zai_details(o: &mut Vec<String>, st: &Style, d: &Value, tz: &TimeZone) {
    let hours = d["window"]["hours"].as_i64().unwrap_or(0);
    let md = &d["models"];
    let calls = format!(
        "  {} calls {}",
        st.dim(&format!("last {hours}h:")),
        st.bold(&human(f(&md["calls"])))
    );
    let tokens = format!("tokens {}", st.bold(&human(f(&md["tokens"]))));
    if cells(&calls) + 3 + cells(&tokens) <= st.width {
        o.push(format!("{calls}   {tokens}"));
    } else {
        o.push(calls.to_string());
        o.push(format!("  {tokens}"));
    }
    let hourly: Vec<&Value> = arr(&md["hourly"]).collect();
    if let (Some(first), Some(last)) = (hourly.first(), hourly.last()) {
        let tokens: Vec<f64> = hourly.iter().map(|h| f(&h["tokens"])).collect();
        let peak = tokens.iter().cloned().fold(0.0, f64::max);
        let (line, per) = sparkline(&tokens, st.width.saturating_sub(14).min(72));
        let label = if per == 1 {
            "tokens/h".to_string()
        } else {
            format!("tokens/{per}h")
        };
        let spark = format!("  {label} {}", st.cyan(&line));
        let peak = st.dim(&format!("peak {}/h", human(peak)));
        if cells(&spark) + 2 + cells(&peak) <= st.width {
            o.push(format!("{spark}  {peak}"));
        } else {
            o.push(spark.to_string());
            o.push(format!("  {peak}"));
        }
        let fmt = if st.width >= 50 {
            "%Y-%m-%d %H:%M %Z"
        } else {
            "%d %b %H:%M"
        };
        o.push(format!(
            "  {}",
            st.dim(&format!(
                "{} → {}",
                local(&first["start"], tz, fmt),
                local(&last["start"], tz, fmt)
            ))
        ));
    }
    // "  name tokens(9)  bar pct": 2 + nw + 1 + 9 + 2 + (bar + 1) + 4.
    // Below 45 columns, drop the bar and narrow the name.
    let (nw, bar_w) = if st.wide() {
        (16, 20)
    } else if st.width >= 45 {
        (16, st.width.saturating_sub(35).clamp(4, 20))
    } else {
        (st.width.saturating_sub(18).clamp(6, 16), 0)
    };
    for x in arr(&md["by_model"]) {
        let pct = f(&x["share_percent"]);
        let filled = ((pct / 100.0) * bar_w as f64).round() as usize;
        let bar = if bar_w == 0 {
            String::new()
        } else {
            format!(
                "{}{} ",
                st.cyan(&"▇".repeat(filled)),
                " ".repeat(bar_w - filled)
            )
        };
        o.push(format!(
            "  {:<nw$} {:>9}  {bar}{}",
            truncate(x["model"].as_str().unwrap_or("?"), nw),
            human(f(&x["tokens"])),
            st.dim(&format!("{pct:>3.0}%"))
        ));
    }
    let tools: Vec<&Value> = arr(&d["tools"]["by_tool"]).collect();
    if tools.is_empty() {
        o.push(format!("  {}", st.dim("no tool calls")));
    }
    for x in tools {
        o.push(format!(
            "  {:<nw$} {:>9}",
            truncate(x["name"].as_str().unwrap_or("?"), nw),
            f(&x["calls"])
        ));
    }
}

// --------------------------------------------------- doctor and errors

pub fn doctor_check(st: &Style, c: &Value, nw: usize) {
    let mark = match c["ok"].as_bool() {
        Some(true) => st.green("✓"),
        Some(false) => st.red("✗"),
        None => st.dim("-"),
    };
    let name = c["name"].as_str().unwrap_or("?");
    let detail = c["detail"].as_str().unwrap_or("");
    // Name and detail on one line when both fit. Otherwise wrap the
    // detail in its column, or below the name when the column is narrow.
    let first = format!("{mark} {name:<nw$} ");
    if nw + 3 + detail.chars().count() <= st.width {
        println!("{first}{detail}");
    } else if st.width >= nw + 3 + 24 {
        for line in wrap(detail, st.width, &first, &" ".repeat(nw + 3)) {
            println!("{line}");
        }
    } else {
        println!("{mark} {name}");
        for line in wrap(detail, st.width, "    ", "    ") {
            println!("{line}");
        }
    }
}

pub fn doctor_hints(st: &Style, errors: &[Fail]) {
    for e in errors {
        let first = format!("  {} ", st.dim(&format!("{}:", e.code)));
        for line in wrap(&e.hint, st.width, &first, "    ") {
            println!("{line}");
        }
    }
}

pub fn render_error(st: &Style, e: &Fail) {
    let who = e.provider.map(|p| format!("{p}: ")).unwrap_or_default();
    let first = format!("{} ", st.red(&format!("error[{}]:", e.code)));
    for line in wrap(&format!("{who}{}", e.message), st.width, &first, "  ") {
        eprintln!("{line}");
    }
    let hint = format!(
        "{}{}",
        e.hint,
        if e.retryable { " (retryable)" } else { "" }
    );
    for line in wrap(
        &hint,
        st.width,
        &format!("  {} ", st.dim("hint:")),
        "        ",
    ) {
        eprintln!("{line}");
    }
}

/// Print a plain message, wrapped to the width.
pub fn print_text(st: &Style, message: &str) {
    for line in wrap(message, st.width, "", "  ") {
        println!("{line}");
    }
}

/// Show a path under the home directory as `~/…`.
pub fn tilde(path: &str) -> String {
    tilde_in(path, &std::env::var("HOME").unwrap_or_default())
}

fn tilde_in(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    if home.is_empty() {
        return path.to_string();
    }
    match path.strip_prefix(home) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// Reflow help text to `width`. Returns the text unchanged when it fits.
///
/// Understands three shapes of line:
/// - paragraphs: unindented lines, joined until a line ends in ':' or '.';
/// - entries: indented "term  description" lines, where a deeper line at
///   the description column continues the description;
/// - other indented lines, wrapped with a hanging indent.
pub fn reflow_help(text: &str, width: usize) -> String {
    let width = width.max(MIN_WIDTH);
    if text.lines().all(|l| l.chars().count() <= width) {
        return text.to_string();
    }
    enum Item {
        Blank,
        Para(String),
        Entry {
            indent: usize,
            term: String,
            col: usize,
            desc: String,
        },
        Line {
            indent: usize,
            text: String,
        },
    }
    let mut items: Vec<Item> = vec![];
    for line in text.lines() {
        let body = line.trim_start();
        let indent = line.len() - body.len();
        if body.is_empty() {
            items.push(Item::Blank);
            continue;
        }
        if indent == 0 {
            // A line ending in ':' or '.' ends its paragraph.
            if let Some(Item::Para(p)) = items.last_mut()
                && !p.ends_with(':')
                && !p.ends_with('.')
            {
                p.push(' ');
                p.push_str(body);
                continue;
            }
            items.push(Item::Para(body.to_string()));
            continue;
        }
        if let Some(Item::Entry { col, desc, .. }) = items.last_mut()
            && indent == *col
        {
            desc.push(' ');
            desc.push_str(body);
            continue;
        }
        if let Some(gap) = body.find("  ") {
            let rest = &body[gap..];
            let desc = rest.trim_start();
            items.push(Item::Entry {
                indent,
                term: body[..gap].to_string(),
                col: indent + gap + (rest.len() - desc.len()),
                desc: desc.to_string(),
            });
            continue;
        }
        items.push(Item::Line {
            indent,
            text: body.to_string(),
        });
    }

    // A run is a block of entries that share a description column. Each
    // run gets one layout, so a section never mixes layouts:
    // - in a column, wrapped when needed, if the column has 32+ cells;
    // - otherwise stacked: term, then the description indented below.
    let run_stacks = |run: &[Item]| {
        run.iter().any(|it| match it {
            Item::Entry { col, desc, .. } => col + desc.chars().count() > width && width < col + 32,
            _ => false,
        })
    };
    let mut out: Vec<String> = vec![];
    let mut i = 0;
    while i < items.len() {
        match &items[i] {
            Item::Blank => out.push(String::new()),
            Item::Para(p) => out.extend(wrap(p, width, "", "")),
            Item::Line { indent, text } => out.extend(wrap(
                text,
                width,
                &" ".repeat(*indent),
                &" ".repeat(indent + 2),
            )),
            Item::Entry { col: run_col, .. } => {
                let run_col = *run_col;
                let len = items[i..]
                    .iter()
                    .take_while(|it| matches!(it, Item::Entry { col, .. } if *col == run_col))
                    .count();
                let run = &items[i..i + len];
                let stacked = run_stacks(run);
                let base = run
                    .iter()
                    .filter_map(|it| match it {
                        Item::Entry { indent, .. } => Some(*indent),
                        _ => None,
                    })
                    .min()
                    .unwrap_or(2);
                for it in run {
                    let Item::Entry {
                        indent,
                        term,
                        col,
                        desc,
                    } = it
                    else {
                        continue;
                    };
                    let pad = " ".repeat(*indent);
                    if stacked {
                        out.push(format!("{pad}{term}"));
                        let deeper = " ".repeat(base + 6);
                        out.extend(wrap(desc, width, &deeper, &deeper));
                    } else {
                        let first = format!("{pad}{term:<w$}", w = col - indent);
                        out.extend(wrap(desc, width, &first, &" ".repeat(*col)));
                    }
                }
                i += len;
                continue;
            }
        }
        i += 1;
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{Ctx, Limit, mark_blocked};
    use serde_json::json;

    #[test]
    fn tilde_shortens_only_paths_inside_home() {
        assert_eq!(tilde_in("/home/a/.config/x", "/home/a"), "~/.config/x");
        assert_eq!(tilde_in("/home/a", "/home/a/"), "~");
        assert_eq!(tilde_in("/home/ab/x", "/home/a"), "/home/ab/x");
        assert_eq!(tilde_in("/etc/x", ""), "/etc/x");
    }

    #[test]
    fn fmt_duration_uses_the_two_largest_units() {
        assert_eq!(fmt_duration(0), "now");
        assert_eq!(fmt_duration(59), "<1m");
        assert_eq!(fmt_duration(29 * 60), "29m");
        assert_eq!(fmt_duration(3 * 3600 + 5 * 60), "3h 05m");
        assert_eq!(fmt_duration(2 * 86_400 + 7 * 3600), "2d 7h");
    }

    #[test]
    fn wrap_keeps_lines_inside_the_width() {
        let text = "a long hint with /a/very/long/path/that/does/not/fit/on/one/line";
        for width in [20, 30, 49] {
            let lines = wrap(text, width, "  hint: ", "        ");
            assert!(lines.iter().all(|l| cells(l) <= width), "{lines:?}");
        }
    }

    #[test]
    fn status_keeps_blockers_resets_and_freshness_at_narrow_widths() {
        let tz = TimeZone::get("Europe/Zagreb").unwrap();
        let ctx = Ctx {
            tz: tz.clone(),
            now: "2026-12-10T23:59:00+01:00".parse().unwrap(),
            timeout_ms: 100,
            max_retries: 0,
            details: false,
            hours: 24,
        };
        let reset = |time: &str| Some(time.parse::<Timestamp>().unwrap());
        let mut limits = [
            Limit::new(
                "gemini_weekly",
                "Gemini (weekly)",
                "weekly",
                100.0,
                reset("2026-12-13T21:25:00+01:00"),
            )
            .in_group("Gemini"),
            Limit::new(
                "gemini_5h",
                "Gemini (5h)",
                "5h",
                0.0,
                reset("2026-12-11T04:59:00+01:00"),
            )
            .in_group("Gemini"),
            Limit::new(
                "session_5h",
                "Session (5h)",
                "5h",
                24.0,
                reset("2026-12-11T00:01:00+01:00"),
            ),
            Limit::new(
                "weekly",
                "Weekly",
                "weekly",
                0.0,
                reset("2026-12-17T23:59:00+01:00"),
            ),
        ];
        mark_blocked(&mut limits);
        let data = json!({
            "now": "2026-12-10T23:59:00+01:00",
            "providers": [{
                "name": "Fixture",
                "status": "ok",
                "notes": ["cached 25s ago"],
                "limits": limits.iter().map(|limit| limit.to_json(&ctx)).collect::<Vec<_>>(),
            }],
        });
        for width in [30, 49, 100] {
            for short in [false, true] {
                let style = Style::new(true, width);
                let now = ctx.now.to_zoned_datetime(tz.clone());
                let mut lines = vec![status_header(&style, &data, &now, short)];
                lines.extend(status_provider(
                    &style,
                    &data["providers"][0],
                    &now,
                    &tz,
                    short,
                ));
                assert!(lines.iter().all(|line| cells(line) <= width), "{lines:?}");
                let output = lines.join("\n");
                for expected in [
                    "Exhausted",
                    "Blocked by weekly",
                    "until Sun 21:25",
                    "76% left",
                    "resets Fri 00:01",
                    "window idle",
                    "cached 25s ago",
                ] {
                    assert!(
                        output.contains(expected),
                        "{expected} missing from {output}"
                    );
                }
                assert!(!output.contains("04:59"));
            }
        }
    }

    #[test]
    fn bar_is_full_or_empty_only_at_the_ends() {
        let st = Style::new(false, 100);
        assert_eq!(bar(&st, 0.0, 4), "░░░░");
        assert_eq!(bar(&st, 4.0, 4), "█░░░");
        assert_eq!(bar(&st, 97.0, 4), "███░");
        assert_eq!(bar(&st, 100.0, 4), "████");
    }

    #[test]
    fn status_rows_share_columns_across_providers() {
        let tz = TimeZone::get("Europe/Zagreb").unwrap();
        let now = "2026-12-24T13:10:00+01:00"
            .parse::<Timestamp>()
            .unwrap()
            .to_zoned_datetime(tz.clone());
        let row = |kind: &str, label: &str, window: &str, left: f64| {
            json!({
                "kind": kind, "label": label, "window": window,
                "remaining_percent": left, "exhausted": left == 0.0,
                "active": left < 100.0, "reset_at": "2026-12-24T14:28:00+01:00",
                "reset_in_seconds": 4680,
            })
        };
        let mut calls = row("mcp_calls_monthly", "MCP calls (monthly)", "monthly", 97.0);
        calls["used"] = json!(124.0);
        calls["limit"] = json!(4000.0);
        let mut blocked = row("gemini-5h", "Gemini (5h)", "5h", 100.0);
        blocked["blocked_by"] = json!("gemini-weekly");
        let providers = [
            json!({"name": "A", "status": "ok", "limits": [
                row("tokens_5h", "Tokens (5h)", "5h", 0.0),
                row("tokens_weekly", "Tokens (weekly)", "weekly", 20.0),
                calls,
            ]}),
            json!({"name": "B", "status": "ok", "limits": [
                blocked,
                row("gemini-weekly", "Gemini (weekly)", "weekly", 0.0),
                row("3p-5h", "Claude/GPT (5h)", "5h", 100.0),
            ]}),
        ];
        let render = |width| -> Vec<String> {
            providers
                .iter()
                .flat_map(|p| status_provider(&Style::new(false, width), p, &now, &tz, false))
                .filter(|line| line.starts_with("  "))
                .collect()
        };
        assert_eq!(
            render(100),
            [
                "  5h                 Exhausted  ░░░░░░░░░░░░  resets today 14:28   in 1h 18m",
                "  Weekly              20% left  ██░░░░░░░░░░  resets today 14:28   in 1h 18m",
                "  MCP Monthly         97% left  ███████████░  resets today 14:28   in 1h 18m  124/4000 used",
                "  Gemini 5h          Blocked by weekly        until today 14:28    in 1h 18m",
                "  Gemini Weekly      Exhausted  ░░░░░░░░░░░░  resets today 14:28   in 1h 18m",
                "  Claude/GPT 5h      100% left  ████████████  window idle",
            ]
        );
        assert_eq!(
            render(80)[..3],
            [
                "  5h                 Exhausted  resets today 14:28   in 1h 18m",
                "  Weekly              20% left  resets today 14:28   in 1h 18m",
                "  MCP Monthly         97% left  resets today 14:28   in 1h 18m  124/4000 used",
            ]
        );
    }
}
