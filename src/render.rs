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

/// The terminal width in columns: `COLUMNS`, then the terminal of stdout,
/// stderr, or stdin, then 80.
pub fn terminal_width() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|w| *w > 0)
        .or_else(tty_width)
        .unwrap_or(80)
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
fn tty_width() -> Option<usize> {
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
        (rc == 0 && ws.cols > 0).then_some(ws.cols as usize)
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
fn tty_width() -> Option<usize> {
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

fn print_wrapped(text: &str, width: usize, first: &str, rest: &str, style: impl Fn(&str) -> String) {
    for (i, line) in wrap(text, width, "", "").iter().enumerate() {
        let prefix = if i == 0 { first } else { rest };
        println!("{prefix}{}", style(line));
    }
}

// -------------------------------------------------------------- status

pub fn render_status(st: &Style, d: &Value, tz: &TimeZone) {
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
    println!("{}  {}", st.bold("AI usage"), st.dim(&meta));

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
        println!();
        match p["status"].as_str() {
            Some("skipped") => {
                let text = format!("skipped: {}", p["skip_reason"].as_str().unwrap_or(""));
                let first = format!("{}  ", st.dim(name));
                let rest = " ".repeat(2);
                for (i, line) in wrap(&text, st.width - cells(&first), "", "").iter().enumerate() {
                    println!("{}{}", if i == 0 { &first } else { &rest }, st.dim(line));
                }
            }
            Some("error") => {
                let e = &p["error"];
                println!(
                    "{}  {}",
                    st.bold(name),
                    st.red(&format!("✗ {}", e["code"].as_str().unwrap_or("error")))
                );
                print_wrapped(e["message"].as_str().unwrap_or(""), st.width - 2, "  ", "  ", |s| {
                    s.to_string()
                });
                let hint = format!("hint: {}", e["hint"].as_str().unwrap_or(""));
                print_wrapped(&hint, st.width - 2, "  ", "  ", |s| st.dim(s));
            }
            _ => render_provider(st, p, tz, lw),
        }
    }
    println!();
}

fn render_provider(st: &Style, p: &Value, tz: &TimeZone, lw: usize) {
    let plan = p["plan"].as_str().map(|s| s.to_uppercase()).unwrap_or_default();
    println!(
        "{}  {}",
        st.bold(&st.cyan(p["name"].as_str().unwrap_or("?"))),
        st.dim(&plan)
    );
    let limits: Vec<&Value> = arr(&p["limits"]).collect();
    for l in &limits {
        render_limit(st, l, &limits, tz, lw);
    }
    for n in arr(&p["notes"]) {
        print_wrapped(n.as_str().unwrap_or(""), st.width - 4, "  · ", "    ", |s| st.dim(s));
    }
    if let Some(d) = p.get("details").filter(|d| !d.is_null()) {
        render_zai_details(st, d, tz);
    }
}

fn render_limit(st: &Style, l: &Value, all: &[&Value], tz: &TimeZone, lw: usize) {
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
        println!("{head}  {}", fit(parts, room));
        if !breakdown.is_empty() {
            let indent = lw + 3;
            println!(
                "{}{}",
                " ".repeat(indent),
                st.dim(&truncate(&breakdown.join(" · "), st.width - indent))
            );
        }
    } else {
        println!("{head}");
        println!("    {}", fit(parts, st.width - 4));
        if !breakdown.is_empty() {
            println!("    {}", st.dim(&truncate(&breakdown.join(" · "), st.width - 4)));
        }
    }
}

fn render_zai_details(st: &Style, d: &Value, tz: &TimeZone) {
    let hours = d["window"]["hours"].as_i64().unwrap_or(0);
    let md = &d["models"];
    let calls = format!("  {} calls {}", st.dim(&format!("last {hours}h:")), st.bold(&human(f(&md["calls"]))));
    let tokens = format!("tokens {}", st.bold(&human(f(&md["tokens"]))));
    if cells(&calls) + 3 + cells(&tokens) <= st.width {
        println!("{calls}   {tokens}");
    } else {
        println!("{calls}");
        println!("  {tokens}");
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
            println!("{spark}  {peak}");
        } else {
            println!("{spark}");
            println!("  {peak}");
        }
        let fmt = if st.width >= 50 { "%Y-%m-%d %H:%M %Z" } else { "%d %b %H:%M" };
        println!(
            "  {}",
            st.dim(&format!(
                "{} → {}",
                local(&first["start"], tz, fmt),
                local(&last["start"], tz, fmt)
            ))
        );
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
        println!(
            "  {:<nw$} {:>9}  {bar}{}",
            truncate(x["model"].as_str().unwrap_or("?"), nw),
            human(f(&x["tokens"])),
            st.dim(&format!("{pct:>3.0}%"))
        );
    }
    let tools: Vec<&Value> = arr(&d["tools"]["by_tool"]).collect();
    if tools.is_empty() {
        println!("  {}", st.dim("no tool calls"));
    }
    for x in tools {
        println!(
            "  {:<nw$} {:>9}",
            truncate(x["name"].as_str().unwrap_or("?"), nw),
            f(&x["calls"])
        );
    }
}

// --------------------------------------------------- doctor and errors

pub fn render_doctor(st: &Style, d: &Value, errors: &[Fail]) {
    let nw = 16;
    for c in arr(&d["checks"]) {
        let mark = match c["ok"].as_bool() {
            Some(true) => st.green("✓"),
            Some(false) => st.red("✗"),
            None => st.dim("-"),
        };
        let name = c["name"].as_str().unwrap_or("?");
        let detail = c["detail"].as_str().unwrap_or("");
        // Name and detail on one line when both fit; otherwise the detail
        // goes on its own lines below the name.
        if name.chars().count() <= nw && nw + 3 + detail.chars().count() <= st.width {
            println!("{mark} {name:<nw$} {detail}");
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

pub fn render_warning(st: &Style, message: &str) {
    for line in wrap(message, st.width, &format!("{} ", st.yellow("warning:")), "  ") {
        eprintln!("{line}");
    }
}
