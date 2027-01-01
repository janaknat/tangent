//! Agent-native options (`/opt`, `/effort`, `[channel.members.*] options`).
//!
//! Discovery reads what each CLI advertises instead of hard-coding it:
//! `claude --help`, `agy acp --help` / `agy --help`, and the `configOptions`
//! that `agy acp` returns from `session/new`. Stored values become launch
//! flags (`--key value`, or a bare `--key` for `"true"`) or ACP
//! `session/set_config_option` calls.

use crate::config::MemberKind;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A command-line flag, applied when the agent process launches.
    Flag,
    /// An ACP session config option, applied via `session/set_config_option`.
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionSpec {
    /// Flag name without `--`, or the ACP config id.
    pub key: String,
    /// Value placeholder from `--help` (e.g. `<level>`); empty when unknown.
    pub arg: String,
    /// Human name advertised over ACP (e.g. "Thinking Level").
    pub label: String,
    pub description: String,
    pub choices: Vec<String>,
    /// Agent-side current value (ACP only).
    pub current: Option<String>,
    pub source: Source,
}

/// A native CLI slash command advertised by an agent (e.g. `/compact`,
/// `/goal`, `/usage`), surfaced when typing `//` or `@agent //`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeCommand {
    /// Command name without leading `/`.
    pub name: String,
    pub description: String,
    pub arg_hint: String,
}

/// A model entry advertised by an agent CLI (e.g. Claude Code's `initialize`
/// `models` list), surfaced by `/model <member> `.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSpec {
    /// Value passed to `--model` (alias like `"opus"` or version like `"claude-opus-4-6"`).
    pub value: String,
    /// Resolved concrete model ID when `value` is an alias (empty if same as `value`).
    pub resolved: String,
    /// Human display name (e.g. `"Opus 5.5"`).
    pub display_name: String,
    pub description: String,
    /// True when this entry is the CLI's default model.
    pub is_default: bool,
}

/// ACP config id that `agy acp` uses for the CLI's `--effort`.
const AGY_SESSION_EFFORT: &str = "thought_level";

/// Option key that `/effort` writes for each agent.
pub fn effort_key(kind: MemberKind) -> &'static str {
    match kind {
        MemberKind::Claude | MemberKind::Chatgpt => "effort",
        MemberKind::Gemini => AGY_SESSION_EFFORT,
    }
}

/// The effort set for a member, if any (Gemini also takes the `effort` alias).
pub fn effort_value(kind: MemberKind, options: &BTreeMap<String, String>) -> Option<&str> {
    options
        .get(effort_key(kind))
        .or_else(|| {
            (kind == MemberKind::Gemini)
                .then(|| options.get("effort"))
                .flatten()
        })
        .map(String::as_str)
}

/// The effort levels an agent's CLI advertises, plus its own effective default
/// when known (e.g. Gemini ACP's `currentValue`, Claude's `settings.json`, or
/// ChatGPT/Codex's `model/list`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffortInfo {
    pub levels: Vec<String>,
    pub default: Option<String>,
}

/// The effort levels and effective CLI default an agent advertises, from the
/// discovery caches. `None` until discovered; empty `levels` when there are no
/// fixed levels.
pub fn effort_info(kind: MemberKind, command: &[String], model: &str) -> Option<EffortInfo> {
    if kind == MemberKind::Chatgpt {
        if let Some(entries) = cached_codex_efforts(command) {
            let picked = entries
                .iter()
                .find(|e| !model.trim().is_empty() && e.model_id.eq_ignore_ascii_case(model.trim()))
                .or_else(|| entries.iter().find(|e| e.is_default))
                .or_else(|| entries.first());
            let (levels, default) = picked
                .map(|e| {
                    let def = e.default_effort.clone().filter(|d| e.levels.contains(d));
                    (e.levels.clone(), def)
                })
                .unwrap_or_default();
            return Some(EffortInfo { levels, default });
        }
        return None;
    }
    let acp = kind == MemberKind::Gemini;
    let flags = cached_flags(&help_argv(kind, command, acp));
    let session = if acp { cached_session(command) } else { None };
    if flags.is_none() && session.is_none() {
        return None;
    }
    let find = |specs: &[OptionSpec], key: &str| {
        specs
            .iter()
            .find(|s| s.key == key && !s.choices.is_empty())
            .map(|s| (s.choices.clone(), s.current.clone()))
    };
    let (levels, mut default) = session
        .as_deref()
        .and_then(|s| find(s, AGY_SESSION_EFFORT))
        .or_else(|| flags.as_deref().and_then(|f| find(f, "effort")))
        .unwrap_or_default();
    if default.is_none() && kind == MemberKind::Claude {
        default = claude_default_effort(command, model);
    }
    let default = default.filter(|d| levels.contains(d));
    Some(EffortInfo { levels, default })
}

/// The effort an agent runs at, for display: the level set in tangent, else the
/// CLI's own default. Claude's default comes from its settings file, so it is
/// known before `/effort` or `/opt` has discovered the CLI's levels.
pub fn current_effort(
    kind: MemberKind,
    command: &[String],
    model: &str,
    options: &BTreeMap<String, String>,
) -> Option<String> {
    if let Some(level) = effort_value(kind, options) {
        return Some(level.to_string());
    }
    match effort_info(kind, command, model) {
        Some(info) => info.default,
        None if kind == MemberKind::Claude => claude_default_effort(command, model),
        None => None,
    }
}

fn is_claude_cli(command: &[String]) -> bool {
    command
        .first()
        .and_then(|p| std::path::Path::new(p).file_name())
        .and_then(|s| s.to_str())
        .is_some_and(|n| matches!(n, "claude" | "claude.exe"))
}

type SettingsCache = (
    std::path::PathBuf,
    Option<std::time::SystemTime>,
    Option<Value>,
);

fn cached_claude_settings(path: &std::path::Path) -> Option<Value> {
    static CACHE: OnceLock<Mutex<Option<SettingsCache>>> = OnceLock::new();
    let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
    let mut guard = CACHE.get_or_init(|| Mutex::new(None)).lock().ok()?;
    if let Some((ref cached_path, cached_mtime, ref cached_val)) = *guard
        && cached_path == path
        && cached_mtime == mtime
    {
        return cached_val.clone();
    }
    let parsed = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    *guard = Some((path.to_path_buf(), mtime, parsed.clone()));
    parsed
}

fn claude_default_effort(command: &[String], model: &str) -> Option<String> {
    if !is_claude_cli(command) {
        return None;
    }
    if let Ok(v) = std::env::var("CLAUDE_CODE_EFFORT_LEVEL") {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let val = cached_claude_settings(&claude_config_dir()?.join("settings.json"))?;
    claude_effort_from_settings(&val, model)
}

#[cfg(not(test))]
fn claude_config_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| std::path::PathBuf::from(h).join(".claude"))
        })
}

// Tests never read the developer's own Claude settings.
#[cfg(test)]
thread_local! {
    pub static TEST_CLAUDE_CONFIG_DIR: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn claude_config_dir() -> Option<std::path::PathBuf> {
    TEST_CLAUDE_CONFIG_DIR.with_borrow(Clone::clone)
}

/// Extracts Claude Code's configured default effort from `settings.json`:
/// prefers a `modelSettings` entry matching the active model (exact name or
/// family alias like `"opus"`), falling back to top-level `effortLevel`.
pub fn claude_effort_from_settings(settings: &Value, member_model: &str) -> Option<String> {
    let eff_model = if !member_model.trim().is_empty() {
        member_model.trim()
    } else {
        settings["model"].as_str().unwrap_or("").trim()
    };
    if let Some(ms) = settings["modelSettings"].as_object()
        && !eff_model.is_empty()
    {
        if let Some(level) = ms
            .get(eff_model)
            .and_then(|v| v["effortLevel"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(level.to_string());
        }
        if !eff_model.contains('-') {
            let alias = eff_model.to_ascii_lowercase();
            let mid = format!("-{alias}-");
            let end = format!("-{alias}");
            if let Some((_, entry)) = ms
                .iter()
                .filter(|(k, _)| {
                    let kl = k.to_ascii_lowercase();
                    kl.contains(&mid) || kl.ends_with(&end)
                })
                .max_by_key(|(k, _)| k.as_str())
                && let Some(level) = entry["effortLevel"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                return Some(level.to_string());
            }
        }
    }
    settings["effortLevel"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Normalizes user input (`--Effort`, `effort`) into a stored option key.
pub fn normalize_key(raw: &str) -> String {
    raw.trim().trim_start_matches('-').to_string()
}

/// Why tangent refuses an option it sets itself, or `None` when the user may
/// set it. Covers transport, permission and session flags for both CLIs.
pub fn reserved(kind: MemberKind, key: &str) -> Option<&'static str> {
    let k = key.replace('_', "-").to_ascii_lowercase();
    if k == "model" {
        return Some("use /model");
    }
    let owned: &[&str] = match kind {
        MemberKind::Claude => &[
            "print",
            "p",
            "input-format",
            "output-format",
            "verbose",
            "include-partial-messages",
            "replay-user-messages",
            "permission-mode",
            "permission-prompt-tool",
            "permission-prompts",
            "dangerously-skip-permissions",
            "allow-dangerously-skip-permissions",
            "resume",
            "r",
            "continue",
            "c",
            "fork-session",
            "session-id",
            "help",
            "h",
            "version",
            "v",
        ],
        MemberKind::Gemini => &[
            "print",
            "p",
            "prompt",
            "prompt-interactive",
            "i",
            "input-format",
            "output-format",
            "mode",
            "dangerously-skip-permissions",
            "resume",
            "conversation",
            "r",
            "continue",
            "c",
            "stdio",
            "login",
            "help",
            "h",
        ],
        MemberKind::Chatgpt => &[
            "json",
            "sandbox",
            "s",
            "dangerously-bypass-approvals-and-sandbox",
            "approve-for-me",
            "approvals-reviewer",
            "cd",
            "c",
            "ephemeral",
            "output-last-message",
            "o",
            "help",
            "h",
            "version",
            "v",
        ],
    };
    owned
        .contains(&k.as_str())
        .then_some("managed by tangent (permissions / sessions / transport)")
}

/// Parses a `--help` screen (commander-style `claude` or Go-flag-style `agy`)
/// into flag specs. Short-only flags are skipped; `a_b` duplicates of `a-b`
/// collapse into the first spelling.
pub fn parse_help(text: &str) -> Vec<OptionSpec> {
    let mut out: Vec<OptionSpec> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut cur: Option<OptionSpec> = None;
    let mut in_flags = false;
    let flush = |cur: &mut Option<OptionSpec>, out: &mut Vec<OptionSpec>| {
        if let Some(mut spec) = cur.take() {
            let desc = spec
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let (choices, span) = choices_in(&desc);
            spec.choices = choices;
            // The choices are listed separately; drop them from the prose.
            spec.description = match span {
                Some((a, b)) => format!("{} {}", desc[..a].trim_end(), desc[b..].trim_start())
                    .trim()
                    .trim_end_matches('.')
                    .trim_end()
                    .to_string(),
                None => desc,
            };
            out.push(spec);
        }
    };
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            flush(&mut cur, &mut out);
            let l = line.to_ascii_lowercase();
            in_flags =
                l.starts_with("options:") || l.starts_with("flags:") || l.starts_with("usage of");
            continue;
        }
        if !in_flags {
            continue;
        }
        let trimmed = line.trim_start();
        // Flags sit in the left column; deeper lines continue a description
        // (and may themselves start with `--other-flag`).
        if trimmed.starts_with('-') && line.len() - trimmed.len() <= 4 {
            flush(&mut cur, &mut out);
            let (head, desc) = match trimmed.find("  ") {
                Some(i) => (&trimmed[..i], trimmed[i..].trim()),
                None => (trimmed, ""),
            };
            let mut long = None;
            let mut arg = String::new();
            for tok in head.split_whitespace() {
                let tok = tok.trim_end_matches(',');
                if let Some(name) = tok.strip_prefix("--") {
                    long = Some(name.to_string());
                } else if tok.starts_with('<') || tok.starts_with('[') || !arg.is_empty() {
                    if !arg.is_empty() {
                        arg.push(' ');
                    }
                    arg.push_str(tok);
                }
            }
            let Some(key) = long.filter(|k| !k.is_empty()) else {
                continue;
            };
            if !seen.insert(key.replace('_', "-")) {
                continue;
            }
            cur = Some(OptionSpec {
                key,
                arg,
                label: String::new(),
                description: desc.to_string(),
                choices: Vec::new(),
                current: None,
                source: Source::Flag,
            });
        } else if let Some(spec) = cur.as_mut() {
            spec.description.push(' ');
            spec.description.push_str(trimmed);
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// Pulls a value list out of a help description: `(choices: "a", "b")`,
/// `(low, medium, high)` or `(none|low|high)`, with the byte span it covered.
fn choices_in(desc: &str) -> (Vec<String>, Option<(usize, usize)>) {
    if let Some(start) = desc.find("(choices:") {
        let body = start + "(choices:".len();
        let end = desc[body..].find(')').map_or(desc.len(), |i| body + i);
        let choices = desc[body..end]
            .split(',')
            .filter_map(|t| {
                let t = t.trim();
                (!t.contains(':')).then(|| t.trim_matches('"').to_string())
            })
            .filter(|t| !t.is_empty())
            .collect();
        // Keep trailing notes such as `default: "host"` in the prose.
        let span = (!desc[body..end].contains(':')).then_some((start, (end + 1).min(desc.len())));
        return (choices, span);
    }
    let simple = |t: &str| {
        !t.is_empty()
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    };
    let mut from = 0;
    while let Some(open) = desc[from..].find('(').map(|i| from + i) {
        let Some(close) = desc[open + 1..].find(')').map(|i| open + 1 + i) else {
            break;
        };
        let inner = &desc[open + 1..close];
        let parts: Vec<&str> = if inner.contains('|') {
            inner.split('|').map(str::trim).collect()
        } else {
            inner.split(", ").map(str::trim).collect()
        };
        if parts.len() >= 2 && parts.iter().all(|p| simple(p)) {
            let choices = parts.into_iter().map(str::to_string).collect();
            return (choices, Some((open, close + 1)));
        }
        from = close + 1;
    }
    (Vec::new(), None)
}

/// Parses ACP `configOptions` (from `session/new` / `session/resume`).
pub fn parse_acp_config_options(v: &Value) -> Vec<OptionSpec> {
    let Some(items) = v.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let key = item["id"].as_str().filter(|s| !s.is_empty())?.to_string();
            let mut choices = Vec::new();
            collect_acp_values(&item["options"], &mut choices);
            Some(OptionSpec {
                key,
                arg: String::new(),
                label: item["name"].as_str().unwrap_or("").to_string(),
                description: item["description"].as_str().unwrap_or("").to_string(),
                choices,
                current: item["currentValue"].as_str().map(str::to_string),
                source: Source::Session,
            })
        })
        .collect()
}

/// Flattens ACP select values, including grouped `{ group, options: [...] }`.
fn collect_acp_values(v: &Value, out: &mut Vec<String>) {
    for o in v.as_array().into_iter().flatten() {
        if let Some(val) = o["value"].as_str() {
            out.push(val.to_string());
        } else if o["options"].is_array() {
            collect_acp_values(&o["options"], out);
        }
    }
}

/// Parses ACP `availableCommands` from a `session/update`
/// (`sessionUpdate: "available_commands_update"`).
pub fn parse_acp_available_commands(v: &Value) -> Vec<NativeCommand> {
    let Some(items) = v.as_array() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    items
        .iter()
        .filter_map(|item| {
            let name = item["name"]
                .as_str()
                .map(|s| s.trim().trim_start_matches('/'))
                .filter(|s| !s.is_empty() && !s.starts_with("__"))?;
            if !seen.insert(name.to_ascii_lowercase()) {
                return None;
            }
            let description = item["description"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            let arg_hint = item["input"]["hint"]
                .as_str()
                .or_else(|| item["argumentHint"].as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            Some(NativeCommand {
                name: name.to_string(),
                description,
                arg_hint,
            })
        })
        .collect()
}

/// Parses Claude Code's `control_response` (`subtype: "initialize"`)
/// `response.response.commands` array.
pub fn parse_claude_init_commands(v: &Value) -> Vec<NativeCommand> {
    let Some(items) = v.as_array() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    items
        .iter()
        .filter_map(|item| {
            let name = item["name"]
                .as_str()
                .map(|s| s.trim().trim_start_matches('/'))
                .filter(|s| !s.is_empty() && !s.starts_with("__"))?;
            if !seen.insert(name.to_ascii_lowercase()) {
                return None;
            }
            let description = item["description"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            let arg_hint = item["argumentHint"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            Some(NativeCommand {
                name: name.to_string(),
                description,
                arg_hint,
            })
        })
        .collect()
}

/// Parses Claude Code's `control_response` (`subtype: "initialize"`)
/// `response.response.models` array into concrete selectable models.
pub fn parse_claude_init_models(v: &Value) -> Vec<ModelSpec> {
    let Some(items) = v.as_array() else {
        return Vec::new();
    };
    let default_resolved = items
        .iter()
        .find(|item| item["value"].as_str() == Some("default"))
        .and_then(|item| item["resolvedModel"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let Some(value) = item["value"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        else {
            continue;
        };
        if !seen.insert(value.to_ascii_lowercase()) {
            continue;
        }
        let resolved_raw = item["resolvedModel"].as_str().unwrap_or("").trim();
        let resolved = if !resolved_raw.is_empty() && resolved_raw != value {
            resolved_raw.to_string()
        } else {
            String::new()
        };
        let display_name = item["displayName"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        let description = item["description"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        let is_default = default_resolved.is_some_and(|def| resolved_raw == def || value == def);
        out.push(ModelSpec {
            value: value.to_string(),
            resolved,
            display_name,
            description,
            is_default,
        });
    }
    out
}

/// Parses Claude Code's `system/init` `slash_commands` array (names only),
/// excluding internal `__`-prefixed and TUI-only `terminal_slash_commands`.
pub fn parse_claude_system_slash_commands(v: &Value) -> Vec<NativeCommand> {
    let Some(items) = v["slash_commands"].as_array() else {
        return Vec::new();
    };
    let terminal_only: HashSet<&str> = v["terminal_slash_commands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str())
        .collect();
    let mut seen = HashSet::new();
    items
        .iter()
        .filter_map(|item| {
            let name = item
                .as_str()
                .map(|s| s.trim().trim_start_matches('/'))
                .filter(|s| !s.is_empty() && !s.starts_with("__") && !terminal_only.contains(*s))?;
            if !seen.insert(name.to_ascii_lowercase()) {
                return None;
            }
            Some(NativeCommand {
                name: name.to_string(),
                description: String::new(),
                arg_hint: String::new(),
            })
        })
        .collect()
}

type NativeCmdKey = (MemberKind, Vec<String>);

fn native_commands_cache() -> &'static Mutex<HashMap<NativeCmdKey, Vec<NativeCommand>>> {
    static CACHE: OnceLock<Mutex<HashMap<NativeCmdKey, Vec<NativeCommand>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn cached_native_commands(kind: MemberKind, command: &[String]) -> Option<Vec<NativeCommand>> {
    native_commands_cache()
        .lock()
        .ok()?
        .get(&(kind, command.to_vec()))
        .cloned()
}

/// Stores native slash commands advertised by `command`, preserving richer
/// descriptions/hints if a bare-name list arrives after a detailed probe.
pub fn store_native_commands(kind: MemberKind, command: &[String], mut cmds: Vec<NativeCommand>) {
    if cmds.is_empty() {
        return;
    }
    if let Ok(mut cache) = native_commands_cache().lock() {
        let key = (kind, command.to_vec());
        if let Some(prev) = cache.get(&key) {
            let prev_map: HashMap<&str, &NativeCommand> =
                prev.iter().map(|c| (c.name.as_str(), c)).collect();
            for cmd in &mut cmds {
                if let Some(old) = prev_map.get(cmd.name.as_str()) {
                    if cmd.description.is_empty() && !old.description.is_empty() {
                        cmd.description = old.description.clone();
                    }
                    if cmd.arg_hint.is_empty() && !old.arg_hint.is_empty() {
                        cmd.arg_hint = old.arg_hint.clone();
                    }
                }
            }
        }
        cache.insert(key, cmds);
    }
}

#[cfg(test)]
pub fn seed_native_commands(kind: MemberKind, command: &[String], cmds: Vec<NativeCommand>) {
    if let Ok(mut cache) = native_commands_cache().lock() {
        cache.insert((kind, command.to_vec()), cmds);
    }
}

fn models_cache() -> &'static Mutex<HashMap<NativeCmdKey, Vec<ModelSpec>>> {
    static CACHE: OnceLock<Mutex<HashMap<NativeCmdKey, Vec<ModelSpec>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn cached_models(kind: MemberKind, command: &[String]) -> Option<Vec<ModelSpec>> {
    models_cache()
        .lock()
        .ok()?
        .get(&(kind, command.to_vec()))
        .cloned()
}

pub fn store_models(kind: MemberKind, command: &[String], models: Vec<ModelSpec>) {
    if models.is_empty() {
        return;
    }
    if let Ok(mut cache) = models_cache().lock() {
        cache.insert((kind, command.to_vec()), models);
    }
}

#[cfg(test)]
pub fn seed_models(kind: MemberKind, command: &[String], models: Vec<ModelSpec>) {
    if let Ok(mut cache) = models_cache().lock() {
        cache.insert((kind, command.to_vec()), models);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum CacheKey {
    /// `argv --help`
    Help(Vec<String>),
    /// ACP `configOptions` for a base command.
    Session(Vec<String>),
}

fn cache() -> &'static Mutex<HashMap<CacheKey, Vec<OptionSpec>>> {
    static CACHE: OnceLock<Mutex<HashMap<CacheKey, Vec<OptionSpec>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_get(key: &CacheKey) -> Option<Vec<OptionSpec>> {
    cache().lock().ok()?.get(key).cloned()
}

fn cache_put(key: CacheKey, specs: Vec<OptionSpec>) {
    if let Ok(mut c) = cache().lock() {
        c.insert(key, specs);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexModelEffort {
    pub model_id: String,
    pub is_default: bool,
    pub levels: Vec<String>,
    pub default_effort: Option<String>,
}

fn codex_efforts_cache() -> &'static Mutex<HashMap<Vec<String>, Vec<CodexModelEffort>>> {
    static CACHE: OnceLock<Mutex<HashMap<Vec<String>, Vec<CodexModelEffort>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn cached_codex_efforts(command: &[String]) -> Option<Vec<CodexModelEffort>> {
    codex_efforts_cache().lock().ok()?.get(command).cloned()
}

pub fn store_codex_efforts(command: &[String], efforts: Vec<CodexModelEffort>) {
    if efforts.is_empty() {
        return;
    }
    if let Ok(mut cache) = codex_efforts_cache().lock() {
        cache.insert(command.to_vec(), efforts);
    }
}

/// Parses Codex `app-server` `model/list` response `result.data` into
/// selectable [`ModelSpec`]s and per-model effort scales.
pub fn parse_codex_models(v: &Value) -> (Vec<ModelSpec>, Vec<CodexModelEffort>) {
    let Some(items) = v.as_array() else {
        return (Vec::new(), Vec::new());
    };
    let mut models = Vec::new();
    let mut efforts = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let Some(id) = item["id"]
            .as_str()
            .or_else(|| item["model"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_ascii_lowercase()) {
            continue;
        }
        let display_name = item["displayName"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        let description = item["description"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        let is_default = item["isDefault"].as_bool().unwrap_or(false);
        let levels: Vec<String> = item["supportedReasoningEfforts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                e["reasoningEffort"]
                    .as_str()
                    .or_else(|| e.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .collect();
        let default_effort = item["defaultReasoningEffort"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        models.push(ModelSpec {
            value: id.to_string(),
            resolved: String::new(),
            display_name,
            description,
            is_default,
        });
        efforts.push(CodexModelEffort {
            model_id: id.to_string(),
            is_default,
            levels,
            default_effort,
        });
    }
    (models, efforts)
}

/// Parses Codex `app-server` `skills/list` response `result.data` into native
/// slash commands (plus the built-in `/compact` command).
pub fn parse_codex_skills(v: &Value) -> Vec<NativeCommand> {
    let mut out = vec![NativeCommand {
        name: "compact".into(),
        description: "Compact the conversation now".into(),
        arg_hint: String::new(),
    }];
    let mut seen: HashSet<String> = HashSet::from(["compact".to_string()]);
    for bucket in v.as_array().into_iter().flatten() {
        for sk in bucket["skills"].as_array().into_iter().flatten() {
            if sk["enabled"].as_bool() == Some(false) {
                continue;
            }
            let Some(name) = sk["name"]
                .as_str()
                .map(|s| s.trim().trim_start_matches('/'))
                .filter(|s| !s.is_empty() && !s.starts_with("__"))
            else {
                continue;
            };
            if !seen.insert(name.to_ascii_lowercase()) {
                continue;
            }
            let description = sk["shortDescription"]
                .as_str()
                .or_else(|| sk["description"].as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            out.push(NativeCommand {
                name: name.to_string(),
                description,
                arg_hint: String::new(),
            });
        }
    }
    out
}

/// The argv whose `--help` lists launch flags for this agent.
pub fn help_argv(kind: MemberKind, command: &[String], acp: bool) -> Vec<String> {
    let mut argv = command.to_vec();
    match kind {
        MemberKind::Gemini if acp => argv.push("acp".into()),
        MemberKind::Chatgpt => argv.push("exec".into()),
        _ => {}
    }
    argv
}

pub fn cached_flags(argv: &[String]) -> Option<Vec<OptionSpec>> {
    cache_get(&CacheKey::Help(argv.to_vec()))
}

/// Runs `argv --help` once per process (blocking) and caches the parsed
/// flags. A missing or failing binary caches an empty list.
pub fn flags(argv: &[String]) -> Vec<OptionSpec> {
    if let Some(hit) = cached_flags(argv) {
        return hit;
    }
    let specs = argv
        .split_first()
        .and_then(|(prog, rest)| {
            Command::new(prog)
                .args(rest)
                .arg("--help")
                .stdin(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .ok()
        })
        .map(|out| {
            // Go's `flag` package prints usage to stderr.
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push('\n');
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            parse_help(&text)
        })
        .unwrap_or_default();
    cache_put(CacheKey::Help(argv.to_vec()), specs.clone());
    specs
}

pub fn cached_session(command: &[String]) -> Option<Vec<OptionSpec>> {
    cache_get(&CacheKey::Session(command.to_vec()))
}

/// Returns `(flags, session)` from the discovery caches for a member.
pub fn codex_session_specs(command: &[String], model: &str) -> Vec<OptionSpec> {
    let info = effort_info(MemberKind::Chatgpt, command, model);
    let (choices, current) = match info {
        Some(i) => (i.levels, i.default),
        None => (Vec::new(), None),
    };
    vec![OptionSpec {
        key: "effort".into(),
        arg: "<level>".into(),
        label: "Reasoning Effort".into(),
        description: "Reasoning effort sent per turn via Codex app-server".into(),
        choices,
        current,
        source: Source::Session,
    }]
}

pub fn cached_specs(
    kind: MemberKind,
    command: &[String],
) -> (Vec<OptionSpec>, Option<Vec<OptionSpec>>) {
    let acp = kind == MemberKind::Gemini;
    let flags = cached_flags(&help_argv(kind, command, acp)).unwrap_or_default();
    let session = match kind {
        MemberKind::Gemini => cached_session(command),
        MemberKind::Chatgpt => Some(codex_session_specs(command, "")),
        MemberKind::Claude => None,
    };
    (flags, session)
}

/// Records the ACP `configOptions` an agent advertised for `command`.
pub fn store_session(command: &[String], specs: Vec<OptionSpec>) {
    if !specs.is_empty() {
        cache_put(CacheKey::Session(command.to_vec()), specs);
    }
}

#[cfg(test)]
pub fn seed_flags(argv: &[String], specs: Vec<OptionSpec>) {
    cache_put(CacheKey::Help(argv.to_vec()), specs);
}

/// Starts `command acp`, opens a throwaway session in `cwd` to read its
/// `configOptions`, then kills it. No prompt is sent.
pub fn probe_acp_session(command: &[String], cwd: &str) -> Result<Vec<OptionSpec>> {
    let (prog, rest) = command.split_first().context("empty agent command")?;
    let mut cmd = Command::new(prog);
    cmd.args(rest)
        .arg("acp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if !cwd.trim().is_empty() {
        cmd.current_dir(cwd);
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting `{prog} acp`"))?;
    let mut stdin = child.stdin.take().context("acp stdin")?;
    let stdout = child.stdout.take().context("acp stdout")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let send = |stdin: &mut std::process::ChildStdin, v: Value| -> Result<()> {
        writeln!(stdin, "{v}")?;
        stdin.flush()?;
        Ok(())
    };
    let result = (|| {
        send(
            &mut stdin,
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize",
                "params":{"protocolVersion":1,"clientCapabilities":{}}}),
        )?;
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut native_cmds: Vec<NativeCommand> = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = rx
                .recv_timeout(left)
                .context("timed out waiting for agy acp")?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v.get("method").and_then(|m| m.as_str()) == Some("session/update") {
                let u = &v["params"]["update"];
                if u["sessionUpdate"].as_str() == Some("available_commands_update") {
                    native_cmds = parse_acp_available_commands(&u["availableCommands"]);
                }
                continue;
            }
            if let Some(err) = v.get("error") {
                bail!("{}", err["message"].as_str().unwrap_or("agy acp error"));
            }
            match v["id"].as_u64() {
                Some(1) => send(
                    &mut stdin,
                    serde_json::json!({"jsonrpc":"2.0","id":2,"method":"session/new",
                        "params":{"cwd":cwd,"mcpServers":[]}}),
                )?,
                Some(2) => {
                    let specs = parse_acp_config_options(&v["result"]["configOptions"]);
                    // `available_commands_update` usually arrives a few ms after
                    // `session/new` returns; wait briefly to capture it too.
                    if native_cmds.is_empty() {
                        let cmd_deadline = Instant::now() + Duration::from_millis(350);
                        while let Some(rem) = cmd_deadline.checked_duration_since(Instant::now()) {
                            let Ok(line) = rx.recv_timeout(rem) else {
                                break;
                            };
                            let Ok(ev) = serde_json::from_str::<Value>(&line) else {
                                continue;
                            };
                            if ev.get("method").and_then(|m| m.as_str()) == Some("session/update") {
                                let u = &ev["params"]["update"];
                                if u["sessionUpdate"].as_str() == Some("available_commands_update")
                                {
                                    native_cmds =
                                        parse_acp_available_commands(&u["availableCommands"]);
                                    if !native_cmds.is_empty() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    return Ok((specs, native_cmds));
                }
                _ => {}
            }
        }
    })();
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let (specs, native_cmds) = result?;
    store_session(command, specs.clone());
    store_native_commands(MemberKind::Gemini, command, native_cmds);
    Ok(specs)
}

/// Starts `codex app-server --stdio`, queries `model/list` and `skills/list`
/// (no session created, zero tokens), caches models, effort scales, and native
/// commands, then kills it.
pub fn probe_codex_app_server(command: &[String], cwd: &str) -> Result<()> {
    let (prog, rest) = command.split_first().context("empty agent command")?;
    let mut cmd = Command::new(prog);
    cmd.args(rest)
        .args(["app-server", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if !cwd.trim().is_empty() {
        cmd.current_dir(cwd);
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting `{prog} app-server --stdio`"))?;
    let mut stdin = child.stdin.take().context("codex app-server stdin")?;
    let stdout = child.stdout.take().context("codex app-server stdout")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let send = |stdin: &mut std::process::ChildStdin, v: Value| -> Result<()> {
        writeln!(stdin, "{v}")?;
        stdin.flush()?;
        Ok(())
    };
    let result = (|| -> Result<(Vec<ModelSpec>, Vec<CodexModelEffort>, Vec<NativeCommand>)> {
        send(
            &mut stdin,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "clientInfo": { "name": "tangent", "version": env!("CARGO_PKG_VERSION") } }
            }),
        )?;
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut models = Vec::new();
        let mut efforts = Vec::new();
        let mut skills: Option<Vec<NativeCommand>> = None;
        let mut got_models = false;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = rx
                .recv_timeout(left)
                .context("timed out waiting for codex app-server")?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match v["id"].as_u64() {
                Some(1) => {
                    if let Some(err) = v.get("error") {
                        bail!("{}", err["message"].as_str().unwrap_or("codex init error"));
                    }
                    send(
                        &mut stdin,
                        serde_json::json!({"jsonrpc":"2.0","method":"initialized"}),
                    )?;
                    send(
                        &mut stdin,
                        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"model/list","params":{}}),
                    )?;
                    let cwds = if cwd.trim().is_empty() {
                        serde_json::json!([])
                    } else {
                        serde_json::json!([cwd])
                    };
                    send(
                        &mut stdin,
                        serde_json::json!({"jsonrpc":"2.0","id":3,"method":"skills/list","params":{"cwds": cwds}}),
                    )?;
                }
                Some(2) => {
                    if v.get("error").is_none() {
                        let (m, e) = parse_codex_models(&v["result"]["data"]);
                        models = m;
                        efforts = e;
                    }
                    got_models = true;
                    if skills.is_some() {
                        break;
                    }
                }
                Some(3) => {
                    skills = Some(if v.get("error").is_none() {
                        parse_codex_skills(&v["result"]["data"])
                    } else {
                        parse_codex_skills(&Value::Null)
                    });
                    if got_models {
                        break;
                    }
                }
                _ => {}
            }
        }
        Ok((
            models,
            efforts,
            skills.unwrap_or_else(|| parse_codex_skills(&Value::Null)),
        ))
    })();
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let (models, efforts, cmds) = result?;
    store_models(MemberKind::Chatgpt, command, models);
    store_codex_efforts(command, efforts);
    store_native_commands(MemberKind::Chatgpt, command, cmds);
    Ok(())
}

/// Starts `claude` in `--no-session-persistence` stream-json mode and sends a
/// single `initialize` control request (no prompt, zero tokens) to read its
/// advertised slash commands with descriptions and argument hints.
pub fn probe_claude_commands(command: &[String], cwd: &str) -> Result<Vec<NativeCommand>> {
    let (prog, rest) = command.split_first().context("empty agent command")?;
    let mut cmd = Command::new(prog);
    cmd.args(rest)
        .args([
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if !cwd.trim().is_empty() {
        cmd.current_dir(cwd);
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting `{prog}` for command discovery"))?;
    let mut stdin = child.stdin.take().context("claude stdin")?;
    let stdout = child.stdout.take().context("claude stdout")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let result = (|| -> Result<(Vec<NativeCommand>, Vec<ModelSpec>)> {
        let req = serde_json::json!({
            "type": "control_request",
            "request_id": "1",
            "request": { "subtype": "initialize" }
        });
        writeln!(stdin, "{req}")?;
        stdin.flush()?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = rx
                .recv_timeout(left)
                .context("timed out waiting for claude initialize")?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v["type"].as_str() == Some("control_response")
                && v["response"]["request_id"].as_str() == Some("1")
            {
                if v["response"]["subtype"].as_str() != Some("success") {
                    bail!(
                        "{}",
                        v["response"]["error"]
                            .as_str()
                            .unwrap_or("claude initialize failed")
                    );
                }
                let body = &v["response"]["response"];
                return Ok((
                    parse_claude_init_commands(&body["commands"]),
                    parse_claude_init_models(&body["models"]),
                ));
            }
        }
    })();
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let (cmds, models) = result?;
    store_native_commands(MemberKind::Claude, command, cmds.clone());
    store_models(MemberKind::Claude, command, models);
    Ok(cmds)
}

/// How stored options apply to one launch.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Launch {
    /// Extra argv for the agent process.
    pub flags: Vec<String>,
    /// `(configId, value)` pairs for ACP `session/set_config_option`.
    pub session: Vec<(String, String)>,
}

/// Splits stored options into launch flags and ACP session options. For
/// `agy acp`, keys listed by `agy acp --help` are flags and everything else
/// is a session option; `effort` and `thought_level` alias each other.
pub fn plan_launch(
    kind: MemberKind,
    command: &[String],
    acp: bool,
    options: &BTreeMap<String, String>,
) -> Launch {
    let mut launch = Launch::default();
    if options.is_empty() {
        return launch;
    }
    let acp_flags: HashSet<String> = if kind == MemberKind::Gemini && acp {
        flags(&help_argv(kind, command, true))
            .into_iter()
            .map(|s| s.key.replace('_', "-"))
            .collect()
    } else {
        HashSet::new()
    };
    for (key, value) in options {
        let key = normalize_key(key);
        if key.is_empty() || reserved(kind, &key).is_some() {
            continue;
        }
        let as_flag = match kind {
            MemberKind::Claude | MemberKind::Chatgpt => true,
            MemberKind::Gemini if !acp => true,
            MemberKind::Gemini => acp_flags.contains(&key.replace('_', "-")),
        };
        if as_flag {
            let key = if kind == MemberKind::Gemini && key == AGY_SESSION_EFFORT {
                "effort".to_string()
            } else {
                key
            };
            match (kind, value.as_str()) {
                (_, "true") => launch.flags.push(format!("--{key}")),
                (MemberKind::Claude | MemberKind::Chatgpt, "false") => {}
                // Go flags take `--k=v`, which also handles `=false`.
                (MemberKind::Gemini, v) => launch.flags.push(format!("--{key}={v}")),
                (MemberKind::Claude | MemberKind::Chatgpt, v) => {
                    launch.flags.push(format!("--{key}"));
                    launch.flags.push(v.to_string());
                }
            }
        } else {
            let id = if key == "effort" {
                AGY_SESSION_EFFORT.to_string()
            } else {
                key
            };
            launch.session.push((id, value.clone()));
        }
    }
    launch
}

/// Formats `/opt <member> [filter]`. `session` is `None` while it is unknown.
pub fn render_listing(
    member: &str,
    kind: MemberKind,
    model: &str,
    set: &BTreeMap<String, String>,
    flags: &[OptionSpec],
    session: Option<&[OptionSpec]>,
    filter: &str,
) -> String {
    let filter = normalize_key(filter).to_ascii_lowercase();
    let matches = |s: &OptionSpec| {
        filter.is_empty()
            || s.key.to_ascii_lowercase().contains(&filter)
            || s.label.to_ascii_lowercase().contains(&filter)
            || s.description.to_ascii_lowercase().contains(&filter)
    };
    let detailed = !filter.is_empty();
    let mut out = String::new();
    let provider = match kind {
        MemberKind::Claude => "claude",
        MemberKind::Gemini => "gemini",
        MemberKind::Chatgpt => "chatgpt",
    };
    out.push_str(&format!("**@{member}** options ({provider})"));
    if !set.is_empty() {
        let now: Vec<String> = set.iter().map(|(k, v)| format!("`{k}={v}`")).collect();
        out.push_str(&format!(" · set: {}", now.join(" ")));
    }
    out.push('\n');
    let line = |s: &OptionSpec, flag: bool| -> String {
        let name = if flag {
            let arg = if s.arg.is_empty() {
                String::new()
            } else {
                format!(" {}", s.arg)
            };
            format!("`--{}{arg}`", s.key)
        } else {
            format!("`{}`", s.key)
        };
        let stored = set
            .get(&s.key)
            .cloned()
            .or_else(|| (s.key == "model" && !model.is_empty()).then(|| model.to_string()));
        let value = match (&stored, &s.current) {
            (Some(v), _) => format!(" = **{v}**"),
            (None, Some(cur)) => format!(" = {cur} (agent default)"),
            _ => String::new(),
        };
        let choices = if s.choices.is_empty() {
            String::new()
        } else if !detailed && s.choices.len() > 6 {
            format!(
                " · {} | … ({} values)",
                s.choices[..5].join(" | "),
                s.choices.len()
            )
        } else {
            format!(" · {}", s.choices.join(" | "))
        };
        let mut about = if s.label.is_empty() {
            s.description.clone()
        } else if s.description.is_empty() {
            s.label.clone()
        } else {
            format!("{}: {}", s.label, s.description)
        };
        if !detailed && about.chars().count() > 72 {
            about = format!("{}…", about.chars().take(71).collect::<String>().trim_end());
        }
        let note = match reserved(kind, &s.key) {
            Some("use /model") => " (use /model)",
            Some(_) => " (managed by tangent)",
            None => "",
        };
        let about = if about.is_empty() {
            String::new()
        } else {
            format!(" — {about}")
        };
        format!("- {name}{value}{choices}{about}{note}\n")
    };
    let mut shown = 0;
    if matches!(kind, MemberKind::Gemini | MemberKind::Chatgpt) {
        let heading = if kind == MemberKind::Chatgpt {
            "Session options (applied over Codex app-server):\n"
        } else {
            "Session options (applied over ACP):\n"
        };
        match session {
            Some(specs) => {
                let rows: Vec<&OptionSpec> = specs
                    .iter()
                    .filter(|s| s.key != "mode" && matches(s))
                    .collect();
                if !rows.is_empty() {
                    out.push_str(heading);
                    for s in rows {
                        out.push_str(&line(s, false));
                        shown += 1;
                    }
                }
            }
            None => out.push_str("Session options: not discovered yet\n"),
        }
    }
    let rows: Vec<&OptionSpec> = flags
        .iter()
        .filter(|s| matches(s) && (detailed || reserved(kind, &s.key).is_none()))
        .collect();
    if !rows.is_empty() {
        out.push_str(if kind == MemberKind::Gemini {
            "Launch flags:\n"
        } else {
            "Flags:\n"
        });
        for s in rows {
            out.push_str(&line(s, true));
            shown += 1;
        }
    }
    let known: HashSet<&str> = flags
        .iter()
        .chain(session.into_iter().flatten())
        .map(|s| s.key.as_str())
        .collect();
    let unknown: Vec<String> = set
        .iter()
        .filter(|(k, _)| !known.contains(k.as_str()))
        .map(|(k, v)| format!("`{k}={v}`"))
        .collect();
    if !unknown.is_empty() && filter.is_empty() {
        out.push_str(&format!("Set but not advertised: {}\n", unknown.join(" ")));
    }
    if shown == 0 {
        if filter.is_empty() {
            out.push_str("No options discovered (is the CLI on PATH?)\n");
        } else {
            out.push_str(&format!("No option matches `{filter}`\n"));
        }
    }
    out.push_str(&format!(
        "Set with `/opt {member} <key> <value|default>` · `/effort {member} <level>` · filter with `/opt {member} <text>`"
    ));
    out
}

/// Checks `value` against advertised choices for `key`, if any are known.
pub fn validate(specs: &[OptionSpec], key: &str, value: &str) -> Result<()> {
    let norm = key.replace('_', "-");
    let Some(spec) = specs.iter().find(|s| s.key.replace('_', "-") == norm) else {
        return Ok(());
    };
    // Comma lists (`--setting-sources user,project`) check each part.
    let ok = |v: &str| spec.choices.iter().any(|c| c == v.trim());
    if spec.choices.is_empty() || ok(value) || value.split(',').all(ok) {
        return Ok(());
    }
    bail!(
        "`{value}` isn't a valid {key}: {}",
        spec.choices.join(" | ")
    )
}

/// True when `key` appears in any advertised spec list.
pub fn is_advertised(specs: &[OptionSpec], key: &str) -> bool {
    let norm = key.replace('_', "-");
    specs.iter().any(|s| s.key.replace('_', "-") == norm)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE_HELP: &str = r#"Usage: claude [options] [command] [prompt]

Claude Code - starts an interactive session by default

Arguments:
  prompt                                Your prompt

Options:
  --add-dir <directories...>            More directories Claude can access
  --allowedTools, --allowed-tools <tools...>
      Comma or space-separated list of tool names to allow (e.g. "Bash(git *)
      Edit")
  --bare                                Minimal mode: skip hooks
                                        and LSP. Provide context via:
                                        --system-prompt[-file], --add-dir.
  -c, --continue                        Continue the most recent conversation in
                                        the current directory
  --effort <level>                      Effort level for the current session
                                        (low, medium, high, xhigh, max)
  --exclude-dynamic-system-prompt-sections
      Move per-machine sections into the first user message. (default: false)
  --permission-mode <mode>              Permission mode to use for the session
                                        (choices: "acceptEdits", "auto",
                                        "plan")
  -d, --debug [filter]                  Enable debug mode with optional category
                                        filtering (e.g., --debug=hooks,mcp)

Commands:
  agents [options]                      List configured agents
"#;

    const AGY_HELP: &str = "Usage of agy:
  --add-dir                       Add a directory to the workspace (repeatable) (default [])
  -c                              Short alias for --continue
  --effort                        Reasoning effort for the current CLI session (none|low|medium|high|xhigh|max)
  --mode                          Set the agent execution mode for this session (accept-edits, auto, plan)
  --app-data-dir                  Path where application data is stored (default antigravity-cli)
  --app_data_dir                  Path where application data is stored (default antigravity-cli)

Available subcommands:
  acp             Start the Agent Client Protocol (ACP) stdio server
";

    fn spec<'a>(specs: &'a [OptionSpec], key: &str) -> &'a OptionSpec {
        specs
            .iter()
            .find(|s| s.key == key)
            .unwrap_or_else(|| panic!("no {key}"))
    }

    #[test]
    fn parses_claude_help_flags_args_and_choices() {
        let specs = parse_help(CLAUDE_HELP);
        let keys: Vec<&str> = specs.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "add-dir",
                "allowed-tools",
                "bare",
                "continue",
                "effort",
                "exclude-dynamic-system-prompt-sections",
                "permission-mode",
                "debug"
            ],
            "commands and positional args are not flags"
        );
        assert_eq!(spec(&specs, "add-dir").arg, "<directories...>");
        assert_eq!(spec(&specs, "bare").arg, "");
        assert_eq!(
            spec(&specs, "bare").description,
            "Minimal mode: skip hooks and LSP. Provide context via: --system-prompt[-file], --add-dir."
        );
        assert_eq!(
            spec(&specs, "effort").choices,
            ["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            spec(&specs, "permission-mode").choices,
            ["acceptEdits", "auto", "plan"]
        );
        assert!(spec(&specs, "debug").choices.is_empty());
        assert!(
            spec(&specs, "exclude-dynamic-system-prompt-sections")
                .choices
                .is_empty()
        );
        assert!(
            spec(&specs, "allowed-tools")
                .description
                .starts_with("Comma or space")
        );
        assert_eq!(
            spec(&specs, "effort").description,
            "Effort level for the current session"
        );
        assert_eq!(
            spec(&specs, "permission-mode").description,
            "Permission mode to use for the session"
        );
    }

    #[test]
    fn parses_go_style_agy_help() {
        let specs = parse_help(AGY_HELP);
        let keys: Vec<&str> = specs.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["add-dir", "effort", "mode", "app-data-dir"]);
        assert_eq!(
            spec(&specs, "effort").choices,
            ["none", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            spec(&specs, "mode").choices,
            ["accept-edits", "auto", "plan"]
        );
        assert!(spec(&specs, "add-dir").choices.is_empty());
        assert_eq!(
            spec(&specs, "add-dir").description,
            "Add a directory to the workspace (repeatable) (default [])"
        );
    }

    #[test]
    fn parses_acp_config_options_including_groups() {
        let v = serde_json::json!([
            {"id": "model", "name": "Model", "type": "select", "currentValue": "neon",
             "options": [{"value": "neon", "name": "Neon"}, {"group": "Other",
                "options": [{"value": "carbon", "name": "Carbon"}]}]},
            {"id": "thought_level", "name": "Thinking Level", "currentValue": "high",
             "options": [{"value": "low"}, {"value": "high"}]},
            {"name": "no id is skipped"}
        ]);
        let specs = parse_acp_config_options(&v);
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].choices, ["neon", "carbon"]);
        assert_eq!(specs[1].label, "Thinking Level");
        assert_eq!(specs[1].current.as_deref(), Some("high"));
        assert_eq!(specs[1].source, Source::Session);
    }

    fn opts(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn plans_claude_flags_and_skips_reserved() {
        let l = plan_launch(
            MemberKind::Claude,
            &["claude".into()],
            false,
            &opts(&[
                ("effort", "high"),
                ("bare", "true"),
                ("chrome", "false"),
                ("output-format", "text"),
                ("model", "opus"),
            ]),
        );
        assert_eq!(l.flags, ["--bare", "--effort", "high"]);
        assert!(l.session.is_empty());
    }

    #[test]
    fn plans_agy_print_and_acp_launches() {
        let o = opts(&[
            ("thought_level", "xhigh"),
            ("sandbox", "true"),
            ("mode", "plan"),
        ]);
        let print = plan_launch(MemberKind::Gemini, &["agy".into()], false, &o);
        assert_eq!(print.flags, ["--sandbox", "--effort=xhigh"]);
        let cmd = vec!["agy-opts-test".to_string()];
        seed_flags(
            &help_argv(MemberKind::Gemini, &cmd, true),
            parse_help("Flags:\n  --sandbox   Run in a sandbox\n  --add_dir   Add a dir\n"),
        );
        let o = opts(&[
            ("effort", "max"),
            ("sandbox", "true"),
            ("add-dir", "../x"),
            ("custom", "1"),
        ]);
        let acp = plan_launch(MemberKind::Gemini, &cmd, true, &o);
        assert_eq!(acp.flags, ["--add-dir=../x", "--sandbox"]);
        assert_eq!(
            acp.session,
            [
                ("custom".to_string(), "1".to_string()),
                ("thought_level".to_string(), "max".to_string())
            ]
        );
    }

    #[test]
    fn listing_shows_values_choices_and_filters() {
        let flags = parse_help(CLAUDE_HELP);
        let set = opts(&[("effort", "high"), ("ghost", "1")]);
        let all = render_listing("claude", MemberKind::Claude, "", &set, &flags, None, "");
        assert!(
            all.contains("- `--effort <level>` = **high** · low | medium | high | xhigh | max"),
            "{all}"
        );
        assert!(
            !all.contains("permission-mode"),
            "reserved flags hidden in the full list:\n{all}"
        );
        assert!(all.contains("Set but not advertised: `ghost=1`"), "{all}");
        let one = render_listing("claude", MemberKind::Claude, "", &set, &flags, None, "perm");
        assert!(one.contains("`--permission-mode <mode>`"), "{one}");
        assert!(one.contains("(managed by tangent)"), "{one}");
        let session = parse_acp_config_options(&serde_json::json!([
            {"id": "thought_level", "name": "Thinking Level", "currentValue": "high",
             "options": [{"value": "low"}, {"value": "high"}]},
            {"id": "mode", "name": "Mode", "currentValue": "default", "options": []}
        ]));
        let agy = render_listing(
            "gemini",
            MemberKind::Gemini,
            "",
            &BTreeMap::new(),
            &[],
            Some(&session),
            "",
        );
        assert!(
            agy.contains("- `thought_level` = high (agent default) · low | high — Thinking Level"),
            "{agy}"
        );
        assert!(!agy.contains("`mode`"), "{agy}");
        let pending = render_listing(
            "gemini",
            MemberKind::Gemini,
            "",
            &BTreeMap::new(),
            &[],
            None,
            "",
        );
        assert!(pending.contains("not discovered yet"), "{pending}");
    }

    #[test]
    fn validate_checks_known_choices_only() {
        let flags = parse_help(CLAUDE_HELP);
        assert!(validate(&flags, "effort", "max").is_ok());
        assert!(validate(&flags, "permission-mode", "auto,plan").is_ok());
        assert!(validate(&flags, "permission-mode", "auto,nope").is_err());
        let err = validate(&flags, "effort", "ludicrous")
            .unwrap_err()
            .to_string();
        assert!(err.contains("low | medium | high | xhigh | max"), "{err}");
        assert!(validate(&flags, "add-dir", "anything").is_ok());
        assert!(validate(&flags, "unknown", "x").is_ok());
        assert!(is_advertised(&flags, "add_dir"));
    }

    #[test]
    fn claude_settings_effort_prefers_model_override_then_top_level() {
        let settings = serde_json::json!({
            "model": "opus",
            "effortLevel": "medium",
            "modelSettings": {
                "claude-opus-5-5": { "effortLevel": "xhigh" },
                "claude-sonnet-5-5": { "effortLevel": "high" }
            }
        });
        assert_eq!(
            claude_effort_from_settings(&settings, "").as_deref(),
            Some("xhigh"),
            "default model alias `opus` matches `claude-opus-5-5`"
        );
        assert_eq!(
            claude_effort_from_settings(&settings, "sonnet").as_deref(),
            Some("high")
        );
        assert_eq!(
            claude_effort_from_settings(&settings, "claude-opus-5-5").as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            claude_effort_from_settings(&settings, "haiku").as_deref(),
            Some("medium"),
            "unmatched model falls back to top-level effortLevel"
        );
        assert_eq!(
            claude_effort_from_settings(&serde_json::json!({}), ""),
            None
        );
    }

    #[test]
    fn native_command_parsers_skip_internal_and_preserve_descriptions() {
        let acp = parse_acp_available_commands(&serde_json::json!([
            {"name": "compact", "description": "Compact history"},
            {"name": "__internal", "description": "Hidden"},
            {"name": "/swarm", "description": "Spawn swarm", "input": {"hint": "<goal>"}}
        ]));
        assert_eq!(acp.len(), 2);
        assert_eq!(acp[0].name, "compact");
        assert_eq!(acp[1].name, "swarm");
        assert_eq!(acp[1].arg_hint, "<goal>");

        let init = parse_claude_init_commands(&serde_json::json!([
            {"name": "compact", "description": "Free up context", "argumentHint": "[instructions]"},
            {"name": "__remote-workflow", "description": "Internal"}
        ]));
        assert_eq!(init.len(), 1);
        assert_eq!(init[0].description, "Free up context");
        assert_eq!(init[0].arg_hint, "[instructions]");

        let sys = parse_claude_system_slash_commands(&serde_json::json!({
            "slash_commands": ["compact", "doctor", "__internal", "usage"],
            "terminal_slash_commands": ["doctor"]
        }));
        let names: Vec<&str> = sys.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["compact", "usage"]);

        let cmd = vec!["fake-claude-merge-desc".to_string()];
        store_native_commands(MemberKind::Claude, &cmd, init);
        store_native_commands(MemberKind::Claude, &cmd, sys);
        let merged = cached_native_commands(MemberKind::Claude, &cmd).unwrap();
        let compact = merged.iter().find(|c| c.name == "compact").unwrap();
        assert_eq!(compact.description, "Free up context");
        assert_eq!(compact.arg_hint, "[instructions]");

        let models = parse_claude_init_models(&serde_json::json!([
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default"},
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5", "description": "Complex work"},
            {"value": "claude-opus-4-6", "resolvedModel": "claude-opus-4-6", "displayName": "Opus 4.6", "description": "Earlier version"}
        ]));
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].value, "opus");
        assert_eq!(models[0].resolved, "claude-opus-5-5");
        assert!(models[0].is_default);
        assert_eq!(models[1].value, "claude-opus-4-6");
        assert_eq!(models[1].resolved, "");
        assert!(!models[1].is_default);

        let (codex_models, codex_efforts) = parse_codex_models(&serde_json::json!([
            {
                "id": "gpt-6.3-astra",
                "displayName": "GPT-6.3-Astra",
                "isDefault": true,
                "defaultReasoningEffort": "high",
                "supportedReasoningEfforts": [
                    {"reasoningEffort": "low"},
                    {"reasoningEffort": "high"},
                    {"reasoningEffort": "persistent"}
                ]
            }
        ]));
        assert_eq!(codex_models.len(), 1);
        assert_eq!(codex_models[0].value, "gpt-6.3-astra");
        assert!(codex_models[0].is_default);
        assert_eq!(codex_efforts[0].levels, vec!["low", "high", "persistent"]);
        assert_eq!(codex_efforts[0].default_effort.as_deref(), Some("high"));

        let skills = parse_codex_skills(&serde_json::json!([
            {"skills": [
                {"name": "review", "shortDescription": "Review diff", "enabled": true},
                {"name": "disabled-one", "shortDescription": "Nope", "enabled": false}
            ]}
        ]));
        let sk_names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(sk_names, ["compact", "review"]);
    }
}
