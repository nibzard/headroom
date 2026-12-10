//! Human-readable text output. Renders from the same JSON data that
//! `--output json` prints, so both views always agree.
//!
//! The layout adapts to the terminal width. At `WIDE` columns and above,
//! each limit takes one line. Below that, each limit takes two lines: the
//! label and bar, then the details. Lines drop low-priority parts instead
//! of wrapping.

use crate::common::{arr, f, Fail};
use jiff::tz::TimeZone;
use jiff::Timestamp;
use serde_json::Value;

/// At this width and above, each limit fits on one line.
const WIDE: usize = 100;
const MIN_WIDTH: usize = 30;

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
        if pct >= 85.0 {
            self.red(s)
        } else if pct >= 60.0 {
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
            .map(|(i, p)| if i == 0 { p.text.clone() } else { format!("{}{}", p.glue, p.text) })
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
    let filled = ((pct.clamp(0.0, 100.0) / 100.0) * width as f64).round() as usize;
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

/// "17:00" within a day, "Sun 13 Dec 21:25" after that.
fn short_time(v: &Value, secs: i64, tz: &TimeZone) -> String {
    local(v, tz, if secs < 86_400 { "%H:%M" } else { "%a %d %b %H:%M" })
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

/// The full status view, one line per entry. Two lines per limit below
/// `WIDE` columns.
pub fn render_status(st: &Style, d: &Value, tz: &TimeZone) -> Vec<String> {
    let mut lines = vec![];
    let o = &mut lines;
    let full = format!(
        "· {} · {}",
        local(&d["now"], tz, "%Y-%m-%d %H:%M %Z"),
        d["timezone"]["name"].as_str().unwrap_or("?")
    );
    // Drop detail from the header until it fits.
    let meta = [
        full,
        format!("· {}", local(&d["now"], tz, "%a %d %b %H:%M %Z")),
        format!("· {}", local(&d["now"], tz, "%H:%M %Z")),
    ]
    .into_iter()
    .find(|m| 10 + m.chars().count() <= st.width)
    .unwrap_or_default();
    o.push(format!("{}  {}", st.bold("AI usage"), st.dim(&meta)));

    // One label column for all providers, so the bars line up.
    let longest = arr(&d["providers"])
        .flat_map(|p| arr(&p["limits"]))
        .map(|l| l["label"].as_str().unwrap_or("").chars().count())
        .max()
        .unwrap_or(10);
    let cap = if st.wide() { 24 } else { (st.width * 2 / 5).max(12) };
    let lw = longest.min(cap);

    for p in arr(&d["providers"]) {
        let name = p["name"].as_str().unwrap_or("?");
        o.push(String::new());
        match p["status"].as_str() {
            Some("skipped") => {
                let text = format!("skipped: {}", p["skip_reason"].as_str().unwrap_or(""));
                let first = format!("{}  ", st.dim(name));
                let rest = " ".repeat(2);
                for (i, line) in wrap(&text, st.width - cells(&first), "", "").iter().enumerate() {
                    o.push(format!("{}{}", if i == 0 { &first } else { &rest }, st.dim(line)));
                }
            }
            Some("error") => {
                let e = &p["error"];
                o.push(format!(
                    "{}  {}",
                    st.bold(name),
                    st.red(&format!("✗ {}", e["code"].as_str().unwrap_or("error")))
                ));
                print_wrapped(o, e["message"].as_str().unwrap_or(""), st.width - 2, "  ", "  ", |s| {
                    s.to_string()
                });
                let first = format!("  {} ", st.dim("hint:"));
                for line in wrap(e["hint"].as_str().unwrap_or(""), st.width, &first, "        ") {
                    o.push(line.to_string());
                }
            }
            _ => render_provider(o, st, p, tz, lw),
        }
    }
    o.push(String::new());
    lines
}

/// The short status view: one line per limit, no blank lines, and no
/// notes. For short terminals, such as a phone with the keyboard open.
pub fn render_status_short(st: &Style, d: &Value, tz: &TimeZone) -> Vec<String> {
    let mut o = vec![format!(
        "{}  {}",
        st.bold("AI usage"),
        st.dim(&format!("· {}", local(&d["now"], tz, "%H:%M %Z")))
    )];
    let longest = arr(&d["providers"])
        .flat_map(|p| arr(&p["limits"]))
        .map(|l| l["label"].as_str().unwrap_or("").chars().count())
        .max()
        .unwrap_or(10);
    let cap = if st.wide() { 24 } else { (st.width * 2 / 5).max(12) };
    let lw = longest.min(cap);
    // "  label bar 100% left  not started": 2 + lw + 1 + (bar + 1) + 9 + 2 + 11.
    let bar_w = st.width.saturating_sub(lw + 26).min(12);
    let bar_w = if bar_w >= 3 { bar_w } else { 0 };

    for p in arr(&d["providers"]) {
        let name = p["name"].as_str().unwrap_or("?");
        match p["status"].as_str() {
            Some("skipped") => o.push(st.dim(&format!("{name} · skipped"))),
            Some("error") => o.push(format!(
                "{}  {}",
                st.bold(name),
                st.red(&format!("✗ {}", p["error"]["code"].as_str().unwrap_or("error")))
            )),
            _ => {
                let plan = p["plan"].as_str().map(|s| s.to_uppercase()).unwrap_or_default();
                o.push(format!("{}  {}", st.bold(&st.cyan(name)), st.dim(&plan)));
                let limits: Vec<&Value> = arr(&p["limits"]).collect();
                for l in &limits {
                    let used = f(&l["used_percent"]);
                    let left = f(&l["remaining_percent"]);
                    let blocker = l["blocked_by"]
                        .as_str()
                        .and_then(|k| limits.iter().find(|x| x["kind"].as_str() == Some(k)));
                    let (amount, when) = match blocker {
                        Some(b) => (
                            st.red(&format!("{:>9}", "blocked")),
                            b["reset_in_seconds"].as_i64().map(fmt_duration).unwrap_or_default(),
                        ),
                        None => (
                            st.level(used, &format!("{left:>3.0}% left")),
                            if l["active"].as_bool() == Some(false) {
                                "not started".to_string()
                            } else {
                                l["reset_in_seconds"].as_i64().map(fmt_duration).unwrap_or_default()
                            },
                        ),
                    };
                    let bar = if bar_w > 0 {
                        format!("{} ", bar(st, used, bar_w))
                    } else {
                        String::new()
                    };
                    let label = truncate(l["label"].as_str().unwrap_or("?"), lw);
                    // Drop the bar first, then the timing, until the line fits.
                    let when = st.dim(&when);
                    let line = [
                        format!("  {label:<lw$} {bar}{amount}  {when}"),
                        format!("  {label:<lw$} {amount}  {when}"),
                    ]
                    .into_iter()
                    .find(|l| cells(l) <= st.width)
                    .unwrap_or_else(|| format!("  {label:<lw$} {amount}"));
                    o.push(line);
                }
            }
        }
    }
    o
}

fn render_provider(o: &mut Vec<String>, st: &Style, p: &Value, tz: &TimeZone, lw: usize) {
    let plan = p["plan"].as_str().map(|s| s.to_uppercase()).unwrap_or_default();
    o.push(format!(
        "{}  {}",
        st.bold(&st.cyan(p["name"].as_str().unwrap_or("?"))),
        st.dim(&plan)
    ));
    let limits: Vec<&Value> = arr(&p["limits"]).collect();
    for l in &limits {
        render_limit(o, st, l, &limits, tz, lw);
    }
    for n in arr(&p["notes"]) {
        print_wrapped(o, n.as_str().unwrap_or(""), st.width - 4, "  · ", "    ", |s| st.dim(s));
    }
    if let Some(d) = p.get("details").filter(|d| !d.is_null()) {
        render_zai_details(o, st, d, tz);
    }
}

fn render_limit(
    o: &mut Vec<String>,
    st: &Style,
    l: &Value,
    all: &[&Value],
    tz: &TimeZone,
    lw: usize,
) {
    let used = f(&l["used_percent"]);
    let left = f(&l["remaining_percent"]);
    let label = truncate(l["label"].as_str().unwrap_or("?"), lw);
    // "  label bar 100%": 2 + lw + 1 + bar + 1 + 4.
    let bar_w = if st.wide() {
        20
    } else {
        st.width.saturating_sub(lw + 8).clamp(6, 30)
    };
    let head = format!(
        "  {label:<lw$} {} {}",
        bar(st, used, bar_w),
        st.level(used, &format!("{used:>3.0}%"))
    );

    let blocker = l["blocked_by"]
        .as_str()
        .and_then(|k| all.iter().find(|x| x["kind"].as_str() == Some(k)));
    let mut parts = vec![];
    if let Some(b) = blocker {
        // What is "left" here cannot be used, so say why instead.
        let window = b["window"].as_str().unwrap_or("other");
        parts.push(part(9, "", st.red(&format!("blocked by {window}"))));
        if let Some(secs) = b["reset_in_seconds"].as_i64() {
            parts.push(part(8, " ", st.dim(&format!("until {}", short_time(&b["reset_at"], secs, tz)))));
        }
    } else {
        parts.push(part(9, "", st.bold(&format!("{left:.0}% left"))));
        if l["active"].as_bool() == Some(false) {
            // Nothing used yet: any reset time is only "now + window".
            parts.push(part(7, " · ", st.dim("not started")));
        } else if let Some(secs) = l["reset_in_seconds"].as_i64() {
            parts.push(part(7, " · ", st.dim(&format!("resets in {}", fmt_duration(secs)))));
            parts.push(part(3, " ", st.dim(&format!("({})", short_time(&l["reset_at"], secs, tz)))));
        }
    }
    if !l["used"].is_null() && !l["limit"].is_null() {
        parts.push(part(4, " · ", st.dim(&format!("{}/{}", f(&l["used"]), f(&l["limit"])))));
    }

    let breakdown: Vec<String> = arr(&l["breakdown"])
        .map(|b| format!("{} {}", b["name"].as_str().unwrap_or("?"), f(&b["used"])))
        .collect();
    if st.wide() {
        let room = st.width.saturating_sub(cells(&head) + 2);
        o.push(format!("{head}  {}", fit(parts, room)));
        if !breakdown.is_empty() {
            let indent = lw + 3;
            o.push(format!(
                "{}{}",
                " ".repeat(indent),
                st.dim(&truncate(&breakdown.join(" · "), st.width - indent))
            ));
        }
    } else {
        o.push(head.to_string());
        o.push(format!("    {}", fit(parts, st.width - 4)));
        if !breakdown.is_empty() {
            o.push(format!("    {}", st.dim(&truncate(&breakdown.join(" · "), st.width - 4))));
        }
    }
}

fn render_zai_details(o: &mut Vec<String>, st: &Style, d: &Value, tz: &TimeZone) {
    let hours = d["window"]["hours"].as_i64().unwrap_or(0);
    let md = &d["models"];
    let calls = format!("  {} calls {}", st.dim(&format!("last {hours}h:")), st.bold(&human(f(&md["calls"]))));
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
        let label = if per == 1 { "tokens/h".to_string() } else { format!("tokens/{per}h") };
        let spark = format!("  {label} {}", st.cyan(&line));
        let peak = st.dim(&format!("peak {}/h", human(peak)));
        if cells(&spark) + 2 + cells(&peak) <= st.width {
            o.push(format!("{spark}  {peak}"));
        } else {
            o.push(spark.to_string());
            o.push(format!("  {peak}"));
        }
        let fmt = if st.width >= 50 { "%Y-%m-%d %H:%M %Z" } else { "%d %b %H:%M" };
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
            format!("{}{} ", st.cyan(&"▇".repeat(filled)), " ".repeat(bar_w - filled))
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

pub fn render_doctor(st: &Style, d: &Value, errors: &[Fail]) {
    // Name column: the longest check name.
    let nw = arr(&d["checks"])
        .map(|c| c["name"].as_str().unwrap_or("").chars().count())
        .max()
        .unwrap_or(8);
    for c in arr(&d["checks"]) {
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
    for line in wrap(&hint, st.width, &format!("  {} ", st.dim("hint:")), "        ") {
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
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && path.starts_with(&home) => {
            format!("~{}", &path[home.len()..])
        }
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
        Entry { indent: usize, term: String, col: usize, desc: String },
        Line { indent: usize, text: String },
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
        items.push(Item::Line { indent, text: body.to_string() });
    }

    // A run is a block of entries that share a description column. Each
    // run gets one layout, so a section never mixes layouts:
    // - in a column, wrapped when needed, if the column has 32+ cells;
    // - otherwise stacked: term, then the description indented below.
    let run_stacks = |run: &[Item]| {
        run.iter().any(|it| match it {
            Item::Entry { col, desc, .. } => {
                col + desc.chars().count() > width && width < col + 32
            }
            _ => false,
        })
    };
    let mut out: Vec<String> = vec![];
    let mut i = 0;
    while i < items.len() {
        match &items[i] {
            Item::Blank => out.push(String::new()),
            Item::Para(p) => out.extend(wrap(p, width, "", "")),
            Item::Line { indent, text } => {
                out.extend(wrap(text, width, &" ".repeat(*indent), &" ".repeat(indent + 2)))
            }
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
                    let Item::Entry { indent, term, col, desc } = it else { continue };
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

pub fn render_warning(st: &Style, message: &str) {
    for line in wrap(message, st.width, &format!("{} ", st.yellow("warning:")), "  ") {
        eprintln!("{line}");
    }
}
