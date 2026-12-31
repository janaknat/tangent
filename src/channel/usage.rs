//! Unified `/usage` modal: queries Claude, ChatGPT (Codex), and Gemini (`agy`)
//! subscription quotas in parallel without consuming model tokens, caches
//! results for 60 seconds, and renders a local popup outside channel history.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;

const USAGE_CACHE_TTL: Duration = Duration::from_secs(60);
const USAGE_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UsageBucket {
    pub(super) label: String,
    /// Remaining quota percentage (`0..=100`).
    pub(super) remaining_pct: u8,
    /// Reset timestamp as Unix epoch seconds (UTC), when reported.
    pub(super) resets_at: Option<u64>,
    pub(super) note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProviderUsage {
    pub(super) kind: MemberKind,
    pub(super) title: String,
    pub(super) account_id: Option<String>,
    pub(super) buckets: Vec<UsageBucket>,
    pub(super) note: Option<String>,
    pub(super) error: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct CachedUsage {
    pub(super) data: ProviderUsage,
    pub(super) fetched_at: Instant,
}

#[derive(Default)]
pub(super) struct UsageModal {
    pub(super) open: bool,
    pub(super) scroll: usize,
    /// Cached probe results keyed by `probe_key(kind, binary)`.
    pub(super) cache: BTreeMap<String, CachedUsage>,
    /// Probe keys currently fetching in the background.
    pub(super) pending: BTreeSet<String>,
    pub(super) rect: Option<Rect>,
    pub(super) refresh_hit: Option<Rect>,
    pub(super) close_hit: Option<Rect>,
}

pub(super) fn probe_key(kind: MemberKind, command: &[String]) -> String {
    format!("{}:{}", kind_tag(kind), command.join("\0"))
}

fn kind_tag(kind: MemberKind) -> &'static str {
    match kind {
        MemberKind::Claude => "claude",
        MemberKind::Gemini => "gemini",
        MemberKind::Chatgpt => "chatgpt",
    }
}

fn default_provider_title(kind: MemberKind) -> &'static str {
    match kind {
        MemberKind::Claude => "Claude",
        MemberKind::Gemini => "Gemini",
        MemberKind::Chatgpt => "ChatGPT",
    }
}

/// Parses an RFC 3339 / ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SS[.fff](Z|+HH:MM|-HH:MM)`)
/// into Unix epoch seconds (UTC) with zero external crate dependencies.
pub(super) fn parse_iso8601_utc_secs(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.len() < 19 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    if s.as_bytes().get(4) != Some(&b'-') {
        return None;
    }
    let month: u32 = s.get(5..7)?.parse().ok()?;
    if s.as_bytes().get(7) != Some(&b'-') {
        return None;
    }
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let sep = *s.as_bytes().get(10)?;
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    if s.as_bytes().get(13) != Some(&b':') {
        return None;
    }
    let min: u32 = s.get(14..16)?.parse().ok()?;
    if s.as_bytes().get(16) != Some(&b':') {
        return None;
    }
    let sec: u32 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        rest = &after_dot[digits..];
    }
    let tz_offset_secs: i64 = if rest.is_empty() || rest.eq_ignore_ascii_case("z") {
        0
    } else {
        let sign = match rest.as_bytes().first()? {
            b'+' => 1i64,
            b'-' => -1i64,
            _ => return None,
        };
        let tz = &rest[1..];
        let (tzh, tzm): (i64, i64) = if let Some((h, m)) = tz.split_once(':') {
            (h.parse().ok()?, m.parse().ok()?)
        } else if tz.len() == 4 {
            (tz[0..2].parse().ok()?, tz[2..4].parse().ok()?)
        } else if tz.len() == 2 {
            (tz.parse().ok()?, 0)
        } else {
            return None;
        };
        sign * (tzh * 3600 + tzm * 60)
    };
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + (hour as i64) * 3600 + (min as i64) * 60 + (sec as i64);
    let utc = secs - tz_offset_secs;
    u64::try_from(utc).ok()
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = month as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + (day as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(super) fn format_resets_in(resets_at: u64, now_s: u64) -> String {
    let rem = resets_at.saturating_sub(now_s);
    if rem == 0 {
        "now".into()
    } else if rem < 60 {
        "<1m".into()
    } else if rem < 3600 {
        format!("{}m", rem / 60)
    } else if rem < 86_400 {
        format!("{}h {:>2}m", rem / 3600, (rem % 3600) / 60)
    } else {
        format!("{}d {:>2}h", rem / 86_400, (rem % 86_400) / 3600)
    }
}

pub(super) fn format_refreshed_ago(secs: u64) -> String {
    if secs < 60 {
        "Refreshed <1m ago".into()
    } else if secs < 3600 {
        format!("Refreshed {}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("Refreshed {}h ago", secs / 3600)
    } else {
        format!("Refreshed {}d ago", secs / 86_400)
    }
}

fn bar_for_remaining(pct: u8) -> (String, Color) {
    let filled = ((pct as usize) * 10 + 50) / 100;
    let filled = filled.min(10);
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(10 - filled));
    let color = if pct >= 50 {
        Color::Green
    } else if pct >= 20 {
        Color::Indexed(208)
    } else {
        Color::Red
    };
    (bar, color)
}

fn used_to_remaining_pct(used: f64) -> u8 {
    (100.0 - used.clamp(0.0, 100.0)).round().clamp(0.0, 100.0) as u8
}

/// Identifies the logged-in account from Claude's `initialize` response, so
/// seats sharing one allowance can be grouped. `None` when no email is reported
/// (API key, Bedrock). Only compared in memory; never shown or saved.
fn claude_account_id(init: &serde_json::Value) -> Option<String> {
    let acct = &init["response"]["response"]["account"];
    let email = acct["email"].as_str().filter(|s| !s.is_empty())?;
    let org = acct["organization"].as_str().unwrap_or("");
    Some(format!("{}\0{org}", email.to_ascii_lowercase()))
}

/// Parses a `get_usage` response. It doesn't say whose quota it is, so the
/// caller fills in `account_id`.
pub(super) fn parse_claude_usage(v: &serde_json::Value) -> ProviderUsage {
    let resp = v
        .get("response")
        .and_then(|r| r.get("response"))
        .unwrap_or(v);
    let sub_type = resp["subscription_type"].as_str().filter(|s| !s.is_empty());
    let title = match sub_type {
        Some(s) => format!("Claude ({s})"),
        None => "Claude".into(),
    };
    let mut buckets = Vec::new();
    let available = resp["rate_limits_available"].as_bool().unwrap_or(true);
    if available && let Some(rl) = resp["rate_limits"].as_object() {
        let fields = [
            ("five_hour", "Session (5h)"),
            ("seven_day", "Weekly (7d)"),
            ("seven_day_opus", "Opus (7d)"),
            ("seven_day_sonnet", "Sonnet (7d)"),
            ("seven_day_oauth_apps", "OAuth (7d)"),
        ];
        for (key, label) in fields {
            let Some(obj) = rl.get(key).and_then(|x| x.as_object()) else {
                continue;
            };
            let Some(used) = obj
                .get("utilization_precise")
                .and_then(|x| x.as_f64())
                .or_else(|| obj.get("utilization").and_then(|x| x.as_f64()))
            else {
                continue;
            };
            let resets_at = obj
                .get("resets_at")
                .and_then(|x| x.as_str())
                .and_then(parse_iso8601_utc_secs);
            let note = obj
                .get("locked_reason")
                .and_then(|x| x.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            buckets.push(UsageBucket {
                label: label.into(),
                remaining_pct: used_to_remaining_pct(used),
                resets_at,
                note,
            });
        }
    }
    let note = if buckets.is_empty() {
        Some("Quota unavailable (API / Bedrock billing or plan does not report limits)".into())
    } else {
        None
    };
    ProviderUsage {
        kind: MemberKind::Claude,
        title,
        account_id: None,
        buckets,
        note,
        error: None,
    }
}

fn codex_window_label(mins: Option<u64>, fallback: &str) -> String {
    match mins {
        Some(300) => "Session (5h)".into(),
        Some(10_080) => "Weekly (7d)".into(),
        Some(m) if m >= 1440 && m % 1440 == 0 => format!("{}d window", m / 1440),
        Some(m) if m >= 60 && m % 60 == 0 => format!("{}h window", m / 60),
        Some(m) if m > 0 => format!("{m}m window"),
        _ => fallback.into(),
    }
}

fn parse_codex_rate_limit_group(
    rl: &serde_json::Value,
    prefix: Option<&str>,
    out: &mut Vec<UsageBucket>,
) {
    for (field, fallback) in [("primary", "Session"), ("secondary", "Weekly")] {
        let Some(obj) = rl.get(field).and_then(|x| x.as_object()) else {
            continue;
        };
        let Some(used) = obj.get("usedPercent").and_then(|x| x.as_f64()) else {
            continue;
        };
        let base_lbl = codex_window_label(
            obj.get("windowDurationMins").and_then(|x| x.as_u64()),
            fallback,
        );
        let label = match prefix {
            Some(p) if !p.is_empty() => format!("{p} · {base_lbl}"),
            _ => base_lbl,
        };
        let resets_at = obj.get("resetsAt").and_then(|x| x.as_u64());
        out.push(UsageBucket {
            label,
            remaining_pct: used_to_remaining_pct(used),
            resets_at,
            note: None,
        });
    }
}

pub(super) fn parse_codex_usage(v: &serde_json::Value) -> ProviderUsage {
    let res = v.get("result").unwrap_or(v);
    let account_id = res["accountId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let rl = &res["rateLimits"];
    let plan = rl["planType"].as_str().filter(|s| !s.is_empty());
    let title = match plan {
        Some(p) => format!("ChatGPT ({p})"),
        None => "ChatGPT".into(),
    };
    let mut buckets = Vec::new();
    let main_id = rl["limitId"].as_str().unwrap_or("");
    if rl.is_object() {
        parse_codex_rate_limit_group(rl, None, &mut buckets);
    }
    if let Some(by_id) = res["rateLimitsByLimitId"].as_object() {
        for (id, entry) in by_id {
            if id == main_id && !buckets.is_empty() {
                continue;
            }
            let pfx = entry["limitName"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(id.as_str());
            parse_codex_rate_limit_group(entry, Some(pfx), &mut buckets);
        }
    }
    let mut note = None;
    if let Some(credits) = rl.get("credits").and_then(|c| c.as_object()) {
        if credits.get("unlimited").and_then(|x| x.as_bool()) == Some(true) {
            note = Some("Unlimited credits".into());
        } else if credits.get("hasCredits").and_then(|x| x.as_bool()) == Some(true)
            && let Some(bal) = credits.get("balance").and_then(|x| x.as_str())
        {
            note = Some(format!("Credits balance: {bal}"));
        }
    }
    if buckets.is_empty() && note.is_none() {
        note =
            Some("Quota unavailable (API / Bedrock billing or plan does not report limits)".into());
    }
    ProviderUsage {
        kind: MemberKind::Chatgpt,
        title,
        account_id,
        buckets,
        note,
        error: None,
    }
}

pub(super) fn parse_agy_usage(v: &serde_json::Value) -> ProviderUsage {
    let mut buckets = Vec::new();
    let groups = v["command"]["data"]["groups"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let multi = groups.len() > 1;
    for group in groups {
        let gname = group["name"].as_str().unwrap_or("Gemini");
        let short_group = if gname.eq_ignore_ascii_case("Gemini Models") {
            "Gemini"
        } else if gname.to_ascii_lowercase().contains("claude") {
            "Claude/GPT"
        } else {
            gname
        };
        let mut raw_buckets: Vec<&serde_json::Value> = group["buckets"]
            .as_array()
            .map(|arr| arr.iter().collect())
            .unwrap_or_default();
        // Present shorter windows (5h) before weekly to match Claude & ChatGPT.
        raw_buckets.sort_by_key(|b| match b["window"].as_str() {
            Some("5h") => 0u8,
            Some("weekly") => 1u8,
            _ => 2u8,
        });
        for b in raw_buckets {
            let Some(frac) = b["remaining_fraction"].as_f64() else {
                continue;
            };
            let remaining_pct = (frac.clamp(0.0, 1.0) * 100.0).round().clamp(0.0, 100.0) as u8;
            let win = match b["window"].as_str() {
                Some("5h") => "5h",
                Some("weekly") => "Weekly",
                Some(w) if !w.is_empty() => w,
                _ => b["name"].as_str().unwrap_or("Quota"),
            };
            let label = if multi {
                format!("{short_group} · {win}")
            } else {
                win.to_string()
            };
            let resets_at = b["reset_time"].as_str().and_then(parse_iso8601_utc_secs);
            buckets.push(UsageBucket {
                label,
                remaining_pct,
                resets_at,
                note: None,
            });
        }
    }
    let note = if buckets.is_empty() {
        Some("No quota buckets returned by Antigravity CLI".into())
    } else {
        None
    };
    ProviderUsage {
        kind: MemberKind::Gemini,
        title: "Gemini".into(),
        account_id: None,
        buckets,
        note,
        error: None,
    }
}

fn error_usage(kind: MemberKind, msg: impl Into<String>) -> ProviderUsage {
    ProviderUsage {
        kind,
        title: default_provider_title(kind).into(),
        account_id: None,
        buckets: Vec::new(),
        note: None,
        error: Some(msg.into()),
    }
}

/// Where usage probes run. Never a shared directory like `/tmp`: the CLIs load
/// settings from their working directory, and Claude runs any hooks it finds.
fn probe_dir() -> PathBuf {
    crate::util::state_dir()
        .filter(|d| d.is_dir())
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Ends a probe without waiting for its output pipe to close: a helper process
/// the CLI left behind can hold the pipe open long after the CLI is gone.
fn stop_probe(mut child: std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn probe_claude(command: &[String]) -> ProviderUsage {
    let Some((prog, base_args)) = command.split_first() else {
        return error_usage(MemberKind::Claude, "no command configured");
    };
    let mut cmd = Command::new(prog);
    cmd.args(base_args)
        .args([
            "-p",
            "--output-format",
            "stream-json",
            "--input-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
        ])
        .current_dir(probe_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return error_usage(MemberKind::Claude, format!("couldn't run `{prog}`: {e}")),
    };
    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return error_usage(MemberKind::Claude, "couldn't open stdin");
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return error_usage(MemberKind::Claude, "couldn't open stdout");
    };

    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(std::result::Result::ok) {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });

    let init_req = serde_json::json!({
        "type": "control_request",
        "request_id": "u1",
        "request": { "subtype": "initialize" }
    });
    let _ = writeln!(stdin, "{init_req}");
    let _ = stdin.flush();

    let deadline = Instant::now() + USAGE_PROBE_TIMEOUT;
    let mut sent_usage = false;
    let mut account_id = None;
    let mut out = None;
    while Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(Instant::now());
        let Ok(line) = line_rx.recv_timeout(rem) else {
            break;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) != Some("control_response") {
            continue;
        }
        let req_id = v["response"]["request_id"].as_str().unwrap_or("");
        if req_id == "u1" && !sent_usage {
            sent_usage = true;
            account_id = claude_account_id(&v);
            let usage_req = serde_json::json!({
                "type": "control_request",
                "request_id": "u2",
                "request": { "subtype": "get_usage" }
            });
            let _ = writeln!(stdin, "{usage_req}");
            let _ = stdin.flush();
        } else if req_id == "u2" {
            if v["response"]["subtype"].as_str() == Some("error") {
                let err = v["response"]["error"]
                    .as_str()
                    .unwrap_or("usage query rejected");
                out = Some(error_usage(MemberKind::Claude, err));
            } else {
                out = Some(ProviderUsage {
                    account_id: account_id.take(),
                    ..parse_claude_usage(&v)
                });
            }
            break;
        }
    }
    drop(stdin);
    stop_probe(child);
    out.unwrap_or_else(|| {
        error_usage(
            MemberKind::Claude,
            "timed out or unauthenticated (check `claude` login)",
        )
    })
}

fn probe_codex(command: &[String]) -> ProviderUsage {
    let Some((prog, base_args)) = command.split_first() else {
        return error_usage(MemberKind::Chatgpt, "no command configured");
    };
    let mut cmd = Command::new(prog);
    cmd.args(base_args)
        .arg("app-server")
        .current_dir(probe_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return error_usage(MemberKind::Chatgpt, format!("couldn't run `{prog}`: {e}")),
    };
    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return error_usage(MemberKind::Chatgpt, "couldn't open stdin");
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return error_usage(MemberKind::Chatgpt, "couldn't open stdout");
    };

    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(std::result::Result::ok) {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });

    let init_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "clientInfo": { "name": "tangent-usage", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": {}
        }
    });
    let _ = writeln!(stdin, "{init_req}");
    let _ = stdin.flush();

    let deadline = Instant::now() + USAGE_PROBE_TIMEOUT;
    let mut sent_read = false;
    let mut out = None;
    while Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(Instant::now());
        let Ok(line) = line_rx.recv_timeout(rem) else {
            break;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        match v.get("id").and_then(|x| x.as_u64()) {
            Some(1) if !sent_read => {
                sent_read = true;
                let _ = writeln!(stdin, r#"{{"jsonrpc":"2.0","method":"initialized"}}"#);
                let _ = writeln!(
                    stdin,
                    r#"{{"jsonrpc":"2.0","id":2,"method":"account/rateLimits/read","params":{{}}}}"#
                );
                let _ = stdin.flush();
            }
            Some(2) => {
                if let Some(err) = v.get("error") {
                    let msg = err["message"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("rate limit query failed");
                    out = Some(error_usage(MemberKind::Chatgpt, msg));
                } else {
                    out = Some(parse_codex_usage(&v));
                }
                break;
            }
            _ => {}
        }
    }
    drop(stdin);
    stop_probe(child);
    out.unwrap_or_else(|| {
        error_usage(
            MemberKind::Chatgpt,
            "timed out or unauthenticated (check `codex` login)",
        )
    })
}

fn probe_agy(command: &[String]) -> ProviderUsage {
    let Some((prog, base_args)) = command.split_first() else {
        return error_usage(MemberKind::Gemini, "no command configured");
    };
    let mut cmd = Command::new(prog);
    cmd.args(base_args)
        .args(["usage", "--json"])
        .current_dir(probe_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return error_usage(MemberKind::Gemini, format!("couldn't run `{prog}`: {e}")),
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return error_usage(MemberKind::Gemini, "couldn't open stdout");
    };
    let (done_tx, done_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut buf = String::new();
        let mut r = BufReader::new(stdout);
        let _ = std::io::Read::read_to_string(&mut r, &mut buf);
        let _ = done_tx.send(buf);
    });
    let res = done_rx.recv_timeout(USAGE_PROBE_TIMEOUT);
    stop_probe(child);
    match res {
        Ok(raw) => {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw.trim()) {
                if v["status"].as_str() == Some("ERROR") {
                    let msg = v["error"]
                        .as_str()
                        .or_else(|| v["response"].as_str())
                        .unwrap_or("agy usage failed");
                    error_usage(MemberKind::Gemini, msg)
                } else {
                    parse_agy_usage(&v)
                }
            } else {
                error_usage(
                    MemberKind::Gemini,
                    "unexpected output from `agy usage --json` (check `agy` login)",
                )
            }
        }
        Err(_) => error_usage(MemberKind::Gemini, "timed out querying `agy usage --json`"),
    }
}

pub(super) fn probe_provider(kind: MemberKind, command: &[String]) -> ProviderUsage {
    match kind {
        MemberKind::Claude => probe_claude(command),
        MemberKind::Chatgpt => probe_codex(command),
        MemberKind::Gemini => probe_agy(command),
    }
}

struct UsageSection {
    kind: MemberKind,
    key: String,
    members: Vec<String>,
}

impl ChannelApp {
    fn active_usage_sections(&self) -> Vec<UsageSection> {
        let mut sections: Vec<UsageSection> = Vec::new();
        for m in self.state.active_members() {
            let key = probe_key(m.kind, &m.command);
            if let Some(sec) = sections.iter_mut().find(|s| s.key == key) {
                sec.members.push(m.name.clone());
            } else {
                sections.push(UsageSection {
                    kind: m.kind,
                    key,
                    members: vec![m.name.clone()],
                });
            }
        }
        // Order deterministically: Claude, ChatGPT, Gemini.
        sections.sort_by_key(|s| match s.kind {
            MemberKind::Claude => 0u8,
            MemberKind::Chatgpt => 1u8,
            MemberKind::Gemini => 2u8,
        });
        sections
    }

    pub(super) fn open_usage_modal(&mut self, force_refresh: bool) {
        self.mode_picker = None;
        self.target_picker = None;
        self.pane_filter_picker = None;
        self.msg_action_menu = None;
        self.effort.open = false;
        self.switcher.close();
        self.thread_switcher.close();
        self.usage.open = true;
        self.usage.scroll = 0;
        self.refresh_usage_providers(force_refresh);
    }

    pub(super) fn close_usage_modal(&mut self) {
        self.usage.open = false;
        self.usage.scroll = 0;
        self.usage.rect = None;
        self.usage.refresh_hit = None;
        self.usage.close_hit = None;
    }

    pub(super) fn refresh_usage_providers(&mut self, force: bool) {
        let mut to_spawn: Vec<(String, MemberKind, Vec<String>)> = Vec::new();
        for m in self.state.active_members() {
            let key = probe_key(m.kind, &m.command);
            if self.usage.pending.contains(&key) || to_spawn.iter().any(|(k, _, _)| k == &key) {
                continue;
            }
            let fresh = !force
                && self
                    .usage
                    .cache
                    .get(&key)
                    .is_some_and(|c| c.fetched_at.elapsed() < USAGE_CACHE_TTL);
            if fresh {
                continue;
            }
            to_spawn.push((key, m.kind, m.command.clone()));
        }
        for (key, kind, command) in to_spawn {
            self.usage.pending.insert(key.clone());
            let tx = self.usage_tx.clone();
            std::thread::spawn(move || {
                let data = probe_provider(kind, &command);
                let _ = tx.send((key, data));
            });
        }
    }

    pub(super) fn drain_usage_results(&mut self) -> bool {
        let mut changed = false;
        while let Ok((key, data)) = self.usage_rx.try_recv() {
            self.usage.pending.remove(&key);
            self.usage.cache.insert(
                key,
                CachedUsage {
                    data,
                    fetched_at: Instant::now(),
                },
            );
            changed = true;
        }
        changed
    }

    pub(super) fn on_key_usage(&mut self, k: KeyEvent) {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
            self.close_usage_modal();
            self.request_ctrl_q();
            return;
        }
        if k.modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        match k.code {
            KeyCode::Esc | KeyCode::Char('q' | 'Q') | KeyCode::Enter => {
                self.close_usage_modal();
            }
            KeyCode::Char('r' | 'R') => {
                self.refresh_usage_providers(true);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.usage.scroll = self.usage.scroll.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.usage.scroll = self.usage.scroll.saturating_add(1);
            }
            KeyCode::PageUp => {
                self.usage.scroll = self.usage.scroll.saturating_sub(6);
            }
            KeyCode::PageDown => {
                self.usage.scroll = self.usage.scroll.saturating_add(6);
            }
            _ => {}
        }
    }

    pub(super) fn on_click_usage(&mut self, pos: Position) {
        if self.usage.refresh_hit.is_some_and(|r| r.contains(pos)) {
            self.refresh_usage_providers(true);
            return;
        }
        if self.usage.close_hit.is_some_and(|r| r.contains(pos)) {
            self.close_usage_modal();
            return;
        }
        if self.usage.rect.is_some_and(|r| !r.contains(pos)) {
            self.close_usage_modal();
        }
    }

    pub(super) fn draw_usage_modal(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let spin = SPINNER[self.spinner_tick % SPINNER.len()];
        let now_s = now();
        let sections = self.active_usage_sections();

        // Deduplicate sections that report the same non-empty account_id so
        // multiple seats sharing one allowance appear once with all their handles.
        struct MergedUsage {
            kind: MemberKind,
            members: Vec<String>,
            pending: bool,
            cached: Option<CachedUsage>,
        }
        let mut merged: Vec<MergedUsage> = Vec::new();
        for sec in sections {
            let pending = self.usage.pending.contains(&sec.key);
            let cached = self.usage.cache.get(&sec.key).cloned();
            let acct = cached.as_ref().and_then(|c| c.data.account_id.clone());
            if let Some(ref aid) = acct
                && let Some(existing) = merged.iter_mut().find(|m| {
                    m.kind == sec.kind
                        && m.cached.as_ref().and_then(|x| x.data.account_id.as_deref())
                            == Some(aid.as_str())
                })
            {
                existing.members.extend(sec.members);
                existing.pending |= pending;
                let newest = |c: &Option<CachedUsage>| c.as_ref().map(|c| c.fetched_at);
                if newest(&cached) > newest(&existing.cached) {
                    existing.cached = cached;
                }
                continue;
            }
            merged.push(MergedUsage {
                kind: sec.kind,
                members: sec.members,
                pending,
                cached,
            });
        }

        let mut lines: Vec<Line<'static>> = Vec::new();
        lines.push(Line::from(vec![Span::styled(
            format!(" {:<22} {:<16} {}", "", "Remaining", "Resets in"),
            Style::default().fg(Color::DarkGray),
        )]));

        let mut newest_fetch: Option<Instant> = None;
        if merged.is_empty() {
            lines.push(Line::from(Span::styled(
                " No active agents in this channel.",
                Style::default().fg(Color::DarkGray),
            )));
        }
        for item in &merged {
            let kind = item.kind;
            let members = &item.members;
            let pending = item.pending;
            let cached = &item.cached;
            let accent = members
                .first()
                .map(|m| member_color(&self.state, m))
                .unwrap_or(Color::Cyan);
            let title = cached
                .as_ref()
                .map(|c| c.data.title.clone())
                .unwrap_or_else(|| default_provider_title(kind).into());
            // Name the seats when they share an entry, or when the provider has
            // several entries that would otherwise look alike.
            let several = merged.iter().filter(|m| m.kind == kind).count() > 1;
            let seats = if members.len() > 1 || several {
                format!(
                    "  ({})",
                    members
                        .iter()
                        .map(|m| format!("@{m}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            } else {
                String::new()
            };
            let mut hdr_spans = vec![Span::styled(
                format!(" {title}"),
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            )];
            if !seats.is_empty() {
                hdr_spans.push(Span::styled(seats, Style::default().fg(Color::DarkGray)));
            }
            if pending {
                hdr_spans.push(Span::styled(
                    format!("  {spin} refreshing…"),
                    Style::default().fg(accent),
                ));
            }
            lines.push(Line::from(hdr_spans));

            if let Some(c) = cached {
                newest_fetch = Some(match newest_fetch {
                    Some(prev) => prev.max(c.fetched_at),
                    None => c.fetched_at,
                });
                if let Some(err) = &c.data.error {
                    lines.push(Line::from(Span::styled(
                        format!("   ! {err}"),
                        Style::default().fg(Color::Red),
                    )));
                } else {
                    for b in &c.data.buckets {
                        let (bar, bcol) = bar_for_remaining(b.remaining_pct);
                        let reset = b
                            .resets_at
                            .map(|ts| format_resets_in(ts, now_s))
                            .unwrap_or_else(|| "—".into());
                        let mut spans = vec![
                            Span::styled(
                                format!("   {:<20}", truncate_chars(&b.label, 19)),
                                Style::default().fg(Color::Gray),
                            ),
                            Span::styled(bar, Style::default().fg(bcol)),
                            Span::styled(
                                format!(" {:>3}%  ", b.remaining_pct),
                                Style::default().fg(bcol).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(reset, Style::default().fg(Color::DarkGray)),
                        ];
                        if let Some(note) = &b.note {
                            spans.push(Span::styled(
                                format!("  ({note})"),
                                Style::default().fg(Color::Indexed(208)),
                            ));
                        }
                        lines.push(Line::from(spans));
                    }
                    if let Some(note) = &c.data.note {
                        lines.push(Line::from(Span::styled(
                            format!("   {note}"),
                            Style::default().fg(Color::DarkGray),
                        )));
                    }
                }
            } else if pending {
                lines.push(Line::from(Span::styled(
                    format!("   {spin} Fetching quota…"),
                    Style::default().fg(Color::DarkGray),
                )));
            }
        }

        let content_h = lines.len();
        let w = 62u16.min(area.width.saturating_sub(2)).max(34);
        let max_body_h = area.height.saturating_sub(6).max(4) as usize;
        let body_h = content_h.min(max_body_h);
        let h = (body_h as u16 + 4).min(area.height).max(6);
        let rx = area.x + area.width.saturating_sub(w) / 2;
        let ry = area.y + area.height.saturating_sub(h) / 2;
        let rect = Rect::new(rx, ry, w, h);
        self.usage.rect = Some(rect);

        let max_scroll = content_h.saturating_sub(body_h);
        self.usage.scroll = self.usage.scroll.min(max_scroll);

        f.render_widget(Clear, rect);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan))
            .title(" Usage ");
        let inner = block.inner(rect);
        f.render_widget(block, rect);

        let body_rect = Rect::new(
            inner.x,
            inner.y,
            inner.width,
            inner.height.saturating_sub(2),
        );
        let visible: Vec<Line<'static>> = lines
            .into_iter()
            .skip(self.usage.scroll)
            .take(body_rect.height as usize)
            .collect();
        f.render_widget(Paragraph::new(visible), body_rect);

        // Footer bar: "Refreshed <1m ago" on left, clickable [r] Refresh and [Esc] on right.
        if inner.height >= 2 {
            let fy = inner.bottom() - 1;
            let status_txt = if !self.usage.pending.is_empty() {
                format!(" {spin} Updating…")
            } else if let Some(t) = newest_fetch {
                format!(" {}", format_refreshed_ago(t.elapsed().as_secs()))
            } else {
                String::new()
            };
            let buf = f.buffer_mut();
            Paragraph::new(Line::from(Span::styled(
                status_txt,
                Style::default().fg(Color::DarkGray),
            )))
            .render_into(Rect::new(inner.x, fy, inner.width, 1), buf);

            let close_lbl = " [Esc] ";
            let refresh_lbl = " [r] Refresh ";
            let cw = UnicodeWidthStr::width(close_lbl) as u16;
            let rw = UnicodeWidthStr::width(refresh_lbl) as u16;
            if inner.width >= cw + rw + 2 {
                let crect = Rect::new(inner.right() - cw, fy, cw, 1);
                let rrect = Rect::new(crect.x.saturating_sub(rw + 1), fy, rw, 1);
                let r_hov = self.hover.is_some_and(|p| rrect.contains(p));
                let c_hov = self.hover.is_some_and(|p| crect.contains(p));
                let r_st = if r_hov {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Cyan)
                };
                let c_st = if c_hov {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::White)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Gray)
                };
                Paragraph::new(Span::styled(refresh_lbl, r_st)).render_into(rrect, buf);
                Paragraph::new(Span::styled(close_lbl, c_st)).render_into(crect, buf);
                self.usage.refresh_hit = Some(rrect);
                self.usage.close_hit = Some(crect);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn parses_iso8601_and_formats_resets_in() {
        // 1970-01-01T00:00:00Z -> 0
        assert_eq!(parse_iso8601_utc_secs("1970-01-01T00:00:00Z"), Some(0));
        // 2026-12-31T09:40:00+00:00 == 2026-12-31T03:40:00-06:00
        let t_utc = parse_iso8601_utc_secs("2026-12-31T09:40:00+00:00").unwrap();
        let t_cst = parse_iso8601_utc_secs("2026-12-31T03:40:00.500-06:00").unwrap();
        assert_eq!(t_utc, t_cst);
        assert_eq!(parse_iso8601_utc_secs("not-a-date"), None);

        assert_eq!(format_resets_in(100, 100), "now");
        assert_eq!(format_resets_in(130, 100), "<1m");
        assert_eq!(format_resets_in(100 + 25 * 60, 100), "25m");
        assert_eq!(format_resets_in(100 + 2 * 3600 + 14 * 60, 100), "2h 14m");
        assert_eq!(format_resets_in(100 + 3 * 86_400 + 6 * 3600, 100), "3d  6h");

        assert_eq!(format_refreshed_ago(0), "Refreshed <1m ago");
        assert_eq!(format_refreshed_ago(59), "Refreshed <1m ago");
        assert_eq!(format_refreshed_ago(60), "Refreshed 1m ago");
        assert_eq!(format_refreshed_ago(5 * 60 + 42), "Refreshed 5m ago");
        assert_eq!(format_refreshed_ago(3600), "Refreshed 1h ago");
        assert_eq!(format_refreshed_ago(2 * 86_400), "Refreshed 2d ago");
    }

    #[test]
    fn parses_claude_codex_and_agy_usage_payloads_with_correct_polarity() {
        // 1. Claude: `utilization` is USED %, converted to Remaining %.
        let claude_json = serde_json::json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": "u2",
                "response": {
                    "subscription_type": "pro",
                    "rate_limits_available": true,
                    "rate_limits": {
                        "five_hour": { "utilization": 30, "utilization_precise": 29.6, "resets_at": "2026-12-31T09:40:00+00:00" },
                        "seven_day": { "utilization": 60, "resets_at": "2027-01-03T15:31:16Z" },
                        "seven_day_opus": { "utilization": 15, "resets_at": "2027-01-03T15:31:16Z" }
                    }
                }
            }
        });
        let cu = parse_claude_usage(&claude_json);
        assert_eq!(cu.title, "Claude (pro)");
        assert_eq!(cu.buckets.len(), 3);
        assert_eq!(cu.buckets[0].label, "Session (5h)");
        assert_eq!(cu.buckets[0].remaining_pct, 70);
        assert_eq!(cu.buckets[1].label, "Weekly (7d)");
        assert_eq!(cu.buckets[1].remaining_pct, 40);
        assert_eq!(cu.buckets[2].label, "Opus (7d)");
        assert_eq!(cu.buckets[2].remaining_pct, 85);

        // Claude API/Bedrock billing (no rate limits): shows helpful note.
        let claude_api = serde_json::json!({
            "response": { "response": { "rate_limits_available": false, "rate_limits": null } }
        });
        let cu_api = parse_claude_usage(&claude_api);
        assert!(cu_api.buckets.is_empty());
        assert!(cu_api.note.as_deref().unwrap().contains("API / Bedrock"));

        // 2. Codex: `usedPercent` is USED %, converted to Remaining %, plus extra limitId.
        let codex_json = serde_json::json!({
            "id": 2,
            "result": {
                "accountId": "acct-123",
                "rateLimits": {
                    "limitId": "codex",
                    "planType": "plus",
                    "primary": { "usedPercent": 32, "windowDurationMins": 300, "resetsAt": 1798709093 },
                    "secondary": { "usedPercent": 18, "windowDurationMins": 10080, "resetsAt": 1799215119 },
                    "credits": { "hasCredits": true, "unlimited": false, "balance": "12.50" }
                },
                "rateLimitsByLimitId": {
                    "codex": { "limitId": "codex", "primary": { "usedPercent": 32, "windowDurationMins": 300 } },
                    "spark": { "limitId": "spark", "limitName": "Spark", "primary": { "usedPercent": 10, "windowDurationMins": 300 } }
                }
            }
        });
        let xu = parse_codex_usage(&codex_json);
        assert_eq!(xu.title, "ChatGPT (plus)");
        assert_eq!(xu.account_id.as_deref(), Some("acct-123"));
        assert_eq!(xu.buckets.len(), 3);
        assert_eq!(xu.buckets[0].remaining_pct, 68);
        assert_eq!(xu.buckets[1].remaining_pct, 82);
        assert_eq!(xu.buckets[2].label, "Spark · Session (5h)");
        assert_eq!(xu.buckets[2].remaining_pct, 90);
        assert_eq!(xu.note.as_deref(), Some("Credits balance: 12.50"));

        // 3. Antigravity: `remaining_fraction` is ALREADY remaining, 5h sorted before weekly.
        let agy_json = serde_json::json!({
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                { "window": "weekly", "remaining_fraction": 0.2689, "reset_time": "2027-01-03T15:31:16Z" },
                                { "window": "5h", "remaining_fraction": 0.8954, "reset_time": "2026-12-31T09:24:10Z" }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                { "window": "5h", "remaining_fraction": 1.0 }
                            ]
                        }
                    ]
                }
            }
        });
        let gu = parse_agy_usage(&agy_json);
        assert_eq!(gu.title, "Gemini");
        assert_eq!(gu.buckets.len(), 3);
        assert_eq!(gu.buckets[0].label, "Gemini · 5h");
        assert_eq!(gu.buckets[0].remaining_pct, 90);
        assert_eq!(gu.buckets[1].label, "Gemini · Weekly");
        assert_eq!(gu.buckets[1].remaining_pct, 27);
        assert_eq!(gu.buckets[2].label, "Claude/GPT · 5h");
        assert_eq!(gu.buckets[2].remaining_pct, 100);
    }

    #[test]
    fn usage_modal_probes_all_providers_deduplicates_caches_and_stays_local() {
        let dir = std::env::temp_dir().join(format!(
            "tangent-usage-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fake_claude = dir.join("fake_claude.py");
        std::fs::write(
            &fake_claude,
            r#"import json, sys
for line in sys.stdin:
    v = json.loads(line)
    req = v.get("request", {})
    rid = v.get("request_id")
    if req.get("subtype") == "initialize":
        print(json.dumps({"type":"control_response","response":{"subtype":"success","request_id":rid,"response":{}}}), flush=True)
    elif req.get("subtype") == "get_usage":
        print(json.dumps({"type":"control_response","response":{"subtype":"success","request_id":rid,"response":{"subscription_type":"pro","rate_limits_available":True,"rate_limits":{"five_hour":{"utilization":25,"resets_at":"2099-01-01T00:00:00Z"}}}}}), flush=True)
        break
"#,
        )
        .unwrap();
        let fake_codex = dir.join("fake_codex.py");
        std::fs::write(
            &fake_codex,
            r#"import json, sys
for line in sys.stdin:
    v = json.loads(line)
    m, rid = v.get("method"), v.get("id")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{}}), flush=True)
    elif m == "account/rateLimits/read":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"accountId":"acct-1","rateLimits":{"limitId":"codex","planType":"plus","primary":{"usedPercent":40,"windowDurationMins":300,"resetsAt":4070908800}}}}), flush=True)
        break
"#,
        )
        .unwrap();
        let fake_agy = dir.join("fake_agy.py");
        std::fs::write(
            &fake_agy,
            r#"import json
print(json.dumps({"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"5h","remaining_fraction":0.8,"reset_time":"2099-01-01T00:00:00Z"}]}]}}}))
"#,
        )
        .unwrap();

        let (tx, rx) = mpsc::channel();
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        st.members.get_mut("claude").unwrap().command = vec![
            "python3".into(),
            "-I".into(),
            fake_claude.display().to_string(),
        ];
        st.members.get_mut("chatgpt").unwrap().command = vec![
            "python3".into(),
            "-I".into(),
            fake_codex.display().to_string(),
        ];
        st.members.get_mut("gemini").unwrap().command = vec![
            "python3".into(),
            "-I".into(),
            fake_agy.display().to_string(),
        ];
        // Add a second Claude seat pointing at the same CLI — must deduplicate!
        st.add_member_with_opts("yukawa", MemberKind::Claude, String::new(), false)
            .unwrap();
        st.members.get_mut("yukawa").unwrap().command = st.members["claude"].command.clone();

        let mut app = ChannelApp::new(st, None, tx, rx);
        let msg_count_before = app.state.messages.len();

        // `/usage` opens modal, stays outside conversation history, and spawns 3 probes (not 4).
        app.run_slash("usage");
        assert!(app.usage.open);
        assert_eq!(app.state.messages.len(), msg_count_before);
        // Wait up to 5s for all 3 fake probes to complete.
        let start = Instant::now();
        while !app.usage.pending.is_empty() && start.elapsed() < Duration::from_secs(5) {
            app.drain_usage_results();
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(app.usage.pending.is_empty(), "all 3 probes should finish");

        // Render modal and verify all three providers + deduplicated Claude seats appear.
        let mut term = Terminal::new(TestBackend::new(80, 26)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer();
        let mut screen = String::new();
        for y in 0..26u16 {
            for x in 0..80u16 {
                screen.push_str(buf[(x, y)].symbol());
            }
            screen.push('\n');
        }
        assert!(screen.contains("Claude (pro)"), "{screen}");
        assert!(
            screen.contains("@claude") && screen.contains("@yukawa"),
            "shared Claude seats must be grouped: {screen}"
        );
        assert!(screen.contains("75%"), "{screen}");
        assert!(screen.contains("ChatGPT (plus)"), "{screen}");
        assert!(screen.contains("60%"), "{screen}");
        assert!(screen.contains("Gemini"), "{screen}");
        assert!(screen.contains("80%"), "{screen}");
        assert!(screen.contains("[r] Refresh"), "{screen}");

        // Re-opening within 60s uses cache (0 new probes).
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.usage.open);
        app.run_slash("usage");
        assert!(
            app.usage.pending.is_empty(),
            "60s cache should avoid re-probing"
        );

        // Missing binary reports an error gracefully without crashing.
        let err = probe_provider(MemberKind::Gemini, &["/nonexistent/tangent-no-agy".into()]);
        assert!(err.error.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_avoids_shared_dirs_and_ignores_leftover_helpers() {
        // Answers both requests, reporting its directory as the error text,
        // while a background child keeps stdout open.
        let script = r#"sleep 20 & while read -r l; do case "$l" in
            *initialize*) echo '{"type":"control_response","response":{"request_id":"u1"}}';;
            *get_usage*) echo '{"type":"control_response","response":{"request_id":"u2","subtype":"error","error":"'"$PWD"'"}}';;
        esac; done"#;
        let command: Vec<String> = ["sh", "-c", script, "sh"].map(String::from).to_vec();
        let started = Instant::now();
        let usage = probe_claude(&command);
        assert!(started.elapsed() < Duration::from_secs(5));
        let dir = PathBuf::from(usage.error.expect("reported directory"));
        assert!(!dir.starts_with(std::env::temp_dir()), "{dir:?}");
    }

    #[test]
    fn claude_accounts_on_the_same_plan_stay_separate() {
        let dir = std::env::temp_dir().join(format!(
            "tangent-usage-accounts-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // argv: account email ("" when logged in without one), used %.
        let fake = dir.join("fake_claude.py");
        std::fs::write(
            &fake,
            r#"import json, sys
email, used = sys.argv[1], int(sys.argv[2])
for line in sys.stdin:
    v = json.loads(line)
    sub = v["request"]["subtype"]
    if sub == "initialize":
        body = {"account": {"email": email, "organization": "Org"} if email else {}}
    else:
        body = {"subscription_type":"pro","rate_limits_available":True,"rate_limits":{"five_hour":{"utilization":used,"resets_at":"2099-01-01T00:00:00Z"}}}
    print(json.dumps({"type":"control_response","response":{"subtype":"success","request_id":v["request_id"],"response":body}}), flush=True)
    if sub == "get_usage":
        break
"#,
        )
        .unwrap();

        // `extra` makes the command differ, so each seat is probed separately.
        let screen_for = |seats: &[(&str, &str, &str, &str)]| {
            let mut st = ChannelState::from_config(&ChannelConfig::default());
            for name in ["gemini", "chatgpt"] {
                st.members.get_mut(name).unwrap().enabled = false;
            }
            for (name, email, used, extra) in seats {
                if !st.members.contains_key(*name) {
                    st.add_member(name, MemberKind::Claude, String::new())
                        .unwrap();
                }
                st.members.get_mut(*name).unwrap().command =
                    ["python3", "-I", fake.to_str().unwrap(), email, used, extra]
                        .map(String::from)
                        .to_vec();
            }
            let (tx, rx) = mpsc::channel();
            let mut app = ChannelApp::new(st, None, tx, rx);
            app.run_slash("usage");
            let start = Instant::now();
            while !app.usage.pending.is_empty() && start.elapsed() < Duration::from_secs(5) {
                app.drain_usage_results();
                std::thread::sleep(Duration::from_millis(15));
            }
            assert!(app.usage.pending.is_empty(), "probes should finish");
            let mut term = Terminal::new(TestBackend::new(80, 26)).unwrap();
            term.draw(|f| app.draw(f)).unwrap();
            let buf = term.backend().buffer();
            (0..26u16)
                .map(|y| (0..80u16).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
                .collect::<String>()
        };

        // Different accounts on the same plan: both quotas show, each named.
        let two = screen_for(&[
            ("claude", "a@x.test", "25", "1"),
            ("work", "b@x.test", "90", "2"),
        ]);
        assert_eq!(two.matches("Claude (pro)").count(), 2, "{two}");
        assert!(two.contains("Claude (pro)  (@claude)"), "{two}");
        assert!(two.contains("Claude (pro)  (@work)"), "{two}");
        assert!(two.contains("75%") && two.contains("10%"), "{two}");
        assert!(!two.contains("x.test"), "emails must stay hidden: {two}");

        // One account reached through two commands is still a single entry.
        let one = screen_for(&[
            ("claude", "a@x.test", "25", "1"),
            ("work", "A@x.test", "25", "2"),
        ]);
        assert_eq!(one.matches("Claude (pro)").count(), 1, "{one}");
        assert!(one.contains("(@claude, @work)"), "{one}");

        // Without an email there's no proof they match, so show both.
        let unknown = screen_for(&[("claude", "", "25", "1"), ("work", "", "90", "2")]);
        assert_eq!(unknown.matches("Claude (pro)").count(), 2, "{unknown}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
