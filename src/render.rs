//! Human-readable text output. Renders from the same JSON data that
//! `--output json` prints, so both views always agree.

use crate::common::{arr, f, Fail};
use jiff::tz::TimeZone;
use jiff::Timestamp;
use serde_json::Value;

const BAR_WIDTH: usize = 20;

pub struct Style {
    pub color: bool,
}

impl Style {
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

fn sparkline(values: &[f64]) -> String {
    const TICKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let max = values.iter().cloned().fold(0.0, f64::max);
    values
        .iter()
        .map(|&v| {
            if max <= 0.0 || v <= 0.0 {
                ' '
            } else {
                TICKS[((v / max) * 7.0).round() as usize]
            }
        })
        .collect()
}

fn parse_ts(v: &Value) -> Option<Timestamp> {
    v.as_str().and_then(|s| s.parse::<Timestamp>().ok())
}

/// "2026-12-10 15:14 CET"
fn long_time(v: &Value, tz: &TimeZone) -> String {
    parse_ts(v)
        .map(|ts| ts.to_zoned_datetime(tz.clone()).strftime("%Y-%m-%d %H:%M %Z").to_string())
        .unwrap_or_default()
}

/// "17:00" within a day, "Sun 13 Dec 21:25" after that.
fn short_time(v: &Value, secs: i64, tz: &TimeZone) -> String {
    let fmt = if secs < 86_400 { "%H:%M" } else { "%a %d %b %H:%M" };
    parse_ts(v)
        .map(|ts| ts.to_zoned_datetime(tz.clone()).strftime(fmt).to_string())
        .unwrap_or_default()
}

pub fn render_status(st: &Style, d: &Value, tz: &TimeZone) {
    println!(
        "{}  {}",
        st.bold("AI usage"),
        st.dim(&format!(
            "· {} · {}",
            long_time(&d["now"], tz),
            d["timezone"]["name"].as_str().unwrap_or("?")
        ))
    );
    for p in arr(&d["providers"]) {
        let name = p["name"].as_str().unwrap_or("?");
        match p["status"].as_str() {
            Some("skipped") => {
                println!(
                    "\n{}  {}",
                    st.dim(name),
                    st.dim(&format!("skipped: {}", p["skip_reason"].as_str().unwrap_or("")))
                );
            }
            Some("error") => {
                let e = &p["error"];
                println!(
                    "\n{}  {} {}",
                    st.bold(name),
                    st.red(&format!("✗ {}", e["code"].as_str().unwrap_or("error"))),
                    e["message"].as_str().unwrap_or("")
                );
                println!(
                    "  {} {}",
                    st.dim("hint:"),
                    e["hint"].as_str().unwrap_or("")
                );
            }
            _ => render_provider(st, p, tz),
        }
    }
    println!();
}

fn render_provider(st: &Style, p: &Value, tz: &TimeZone) {
    let plan = p["plan"].as_str().map(|s| s.to_uppercase()).unwrap_or_default();
    println!(
        "\n{}  {}",
        st.bold(&st.cyan(p["name"].as_str().unwrap_or("?"))),
        st.dim(&plan)
    );
    for l in arr(&p["limits"]) {
        let used = f(&l["used_percent"]);
        let left = f(&l["remaining_percent"]);
        let mut extra = vec![];
        if !l["used"].is_null() && !l["limit"].is_null() {
            extra.push(format!("{}/{}", f(&l["used"]), f(&l["limit"])));
        }
        if let Some(secs) = l["reset_in_seconds"].as_i64() {
            extra.push(format!(
                "resets in {} ({})",
                fmt_duration(secs),
                short_time(&l["reset_at"], secs, tz)
            ));
        }
        println!(
            "  {:<24} {} {}  {}  {}",
            l["label"].as_str().unwrap_or("?"),
            bar(st, used, BAR_WIDTH),
            st.level(used, &format!("{used:>3.0}%")),
            st.bold(&format!("{left:>3.0}% left")),
            st.dim(&extra.join(" · "))
        );
        let parts: Vec<String> = arr(&l["breakdown"])
            .map(|b| format!("{} {}", b["name"].as_str().unwrap_or("?"), f(&b["used"])))
            .collect();
        if !parts.is_empty() {
            println!("  {:<24} {}", "", st.dim(&parts.join(" · ")));
        }
    }
    for n in arr(&p["notes"]) {
        println!("  {}", st.dim(&format!("· {}", n.as_str().unwrap_or(""))));
    }
    if let Some(d) = p.get("details").filter(|d| !d.is_null()) {
        render_zai_details(st, d, tz);
    }
}

fn render_zai_details(st: &Style, d: &Value, tz: &TimeZone) {
    let hours = d["window"]["hours"].as_i64().unwrap_or(0);
    let md = &d["models"];
    println!(
        "  {} calls {}   tokens {}",
        st.dim(&format!("last {hours}h:")),
        st.bold(&human(f(&md["calls"]))),
        st.bold(&human(f(&md["tokens"])))
    );
    let hourly: Vec<&Value> = arr(&md["hourly"]).collect();
    if let (Some(first), Some(last)) = (hourly.first(), hourly.last()) {
        let tokens: Vec<f64> = hourly.iter().map(|h| f(&h["tokens"])).collect();
        let peak = tokens.iter().cloned().fold(0.0, f64::max);
        println!(
            "  tokens/h {}  {}",
            st.cyan(&sparkline(&tokens)),
            st.dim(&format!("peak {}", human(peak)))
        );
        println!(
            "  {}",
            st.dim(&format!(
                "{} → {}",
                long_time(&first["start"], tz),
                long_time(&last["start"], tz)
            ))
        );
    }
    for x in arr(&md["by_model"]) {
        let pct = f(&x["share_percent"]);
        let filled = ((pct / 100.0) * 20.0).round() as usize;
        println!(
            "  {:<16} {:>9}  {}{} {}",
            x["model"].as_str().unwrap_or("?"),
            human(f(&x["tokens"])),
            st.cyan(&"▇".repeat(filled)),
            " ".repeat(20 - filled),
            st.dim(&format!("{pct:>3.0}%"))
        );
    }
    let tools: Vec<&Value> = arr(&d["tools"]["by_tool"]).collect();
    if tools.is_empty() {
        println!("  {}", st.dim("no tool calls"));
    }
    for x in tools {
        println!(
            "  {:<16} {:>9}",
            x["name"].as_str().unwrap_or("?"),
            f(&x["calls"])
        );
    }
}

pub fn render_doctor(st: &Style, d: &Value, errors: &[Fail]) {
    for c in arr(&d["checks"]) {
        let mark = match c["ok"].as_bool() {
            Some(true) => st.green("✓"),
            Some(false) => st.red("✗"),
            None => st.dim("-"),
        };
        println!(
            "{mark} {:<16} {}",
            c["name"].as_str().unwrap_or("?"),
            c["detail"].as_str().unwrap_or("")
        );
    }
    for e in errors {
        println!("  {} {}", st.dim(&format!("{}:", e.code)), e.hint);
    }
}

pub fn render_error(st: &Style, e: &Fail) {
    let who = e.provider.map(|p| format!("{p}: ")).unwrap_or_default();
    eprintln!(
        "{} {who}{}",
        st.red(&format!("error[{}]:", e.code)),
        e.message
    );
    eprintln!(
        "  {} {}{}",
        st.dim("hint:"),
        e.hint,
        if e.retryable { " (retryable)" } else { "" }
    );
}
