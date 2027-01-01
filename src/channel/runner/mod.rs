//! Streaming CLI runner for the channel: executes `claude`, `agy acp`, and
//! `codex app-server` turns with live text deltas, tool activity, usage stats,
//! persistent session IDs, and interactive tool-permission callbacks.

mod claude;
mod codex;
mod gemini;
mod permissions;
#[cfg(test)]
mod tests;

#[cfg(test)]
use claude::parse_stream_line;
pub(crate) use permissions::always_label;
#[cfg(test)]
pub(crate) use permissions::should_auto_allow_tool;
pub use permissions::{AlwaysAllowed, PermissionOutcome, evaluate_permission};
#[cfg(test)]
use permissions::{auto_deny_reason, is_safe_auto_command, is_safe_read_only_command};
use permissions::{
    build_acp_question_response, build_ask_user_question_response, can_always_allow,
    is_acp_question_request, parse_acp_questions, parse_ask_user_questions,
};

use crate::channel::options;
use crate::channel::state::{LivePolicy, PermissionPolicy, PlanEntry, PlanStatus, TurnStats};
use crate::config::MemberKind;
use anyhow::{Context, Result};
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{
    Arc, Mutex,
    mpsc::{self, Sender},
};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct TurnSpec {
    /// Exported as `TANGENT_CHANNEL` so the agent's `tangent read-thread`
    /// reads this channel.
    pub channel_id: String,
    pub member: String,
    pub kind: MemberKind,
    pub command: Vec<String>,
    pub model: String,
    /// Agent-native options (`/opt`), applied as flags or ACP session config.
    pub options: BTreeMap<String, String>,
    /// Raw launch arguments from `config.toml`.
    pub extra_args: Vec<String>,
    pub session_id: Option<String>,
    /// True when forking a Claude session into a new isolated thread session.
    pub fork_session: bool,
    pub can_write: bool,
    pub permission_policy: PermissionPolicy,
    /// Optional shared atomic handle updated live when the user switches modes
    /// mid-turn (`Shift-Tab` / `/permissions`). Falls back to `permission_policy`.
    pub live_policy: Option<LivePolicy>,
    /// The channel's `[a] Always` choices.
    pub always_allowed: AlwaysAllowed,
    pub prompt: String,
    /// Full channel-briefing fallback prompt used if resuming an existing
    /// session fails and the runner must start a brand-new session.
    pub fresh_prompt: Option<String>,
    pub thread_root: Option<u64>,
    pub msg_id: u64,
    pub auto_hops: u8,
    /// Optional working directory (repo or git worktree) for this channel.
    pub cwd: Option<PathBuf>,
}

impl TurnSpec {
    pub fn current_permission_policy(&self) -> PermissionPolicy {
        self.live_policy
            .as_ref()
            .map_or(self.permission_policy, LivePolicy::get)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionDecision {
    Allow,
    Always,
    Deny,
}

pub struct PermissionRequest {
    pub member: String,
    pub thread_root: Option<u64>,
    pub tool_name: String,
    pub summary: String,
    pub reason: String,
    pub can_always: bool,
    /// Whether the requesting turn holds the write baton (`false` for read-only
    /// seats and all side threads).
    pub can_write: bool,
    /// Raw tool input parameters, kept so queued prompts can be re-evaluated
    /// cleanly if the user switches permission mode while the card is open.
    pub input: serde_json::Value,
    pub reply: Sender<PermissionDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionItem {
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionReply {
    /// Map of `question` text -> chosen option label(s) or custom text.
    Answers(BTreeMap<String, String>),
    /// User cancelled / dismissed the prompt.
    Dismiss,
}

pub struct QuestionRequest {
    pub member: String,
    pub thread_root: Option<u64>,
    pub questions: Vec<QuestionItem>,
    pub reply: Sender<QuestionReply>,
    /// Set when the channel itself is asking (an auto-hop handoff paused at
    /// `max_auto_hops`) rather than an agent's `AskUserQuestion`; the answer
    /// is applied by the channel and `reply` is unused.
    pub handoff: Option<PausedHandoff>,
}

/// An agent→agent `@mention` handoff held back by `max_auto_hops`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PausedHandoff {
    /// Agent whose reply contained the handoff mentions.
    pub from: String,
    pub targets: Vec<String>,
    pub thread_root: Option<u64>,
    /// The handing-off reply; targets are briefed up to here.
    pub up_to_msg_id: u64,
    pub also_main: bool,
    pub max_auto_hops: u8,
}

pub enum RunnerEvent {
    Session {
        member: String,
        thread_root: Option<u64>,
        session_id: String,
    },
    /// Latest context fill (`used` tokens out of compaction threshold `limit`).
    ContextUsage {
        member: String,
        thread_root: Option<u64>,
        used: u64,
        limit: u64,
    },
    /// Live compaction status (`active: true` while compacting, `active: false`
    /// with optional token summary like `"367k → 24k"` when finished).
    Compacting {
        member: String,
        msg_id: u64,
        active: bool,
        summary: Option<String>,
    },
    Chunk {
        msg_id: u64,
        text: String,
    },
    Thinking {
        member: String,
        msg_id: u64,
        text: Option<String>,
        tokens: Option<u64>,
    },
    ToolStart {
        member: String,
        msg_id: u64,
        id: String,
        parent_id: Option<String>,
        name: String,
        summary: String,
        input: Option<String>,
    },
    ToolDone {
        member: String,
        msg_id: u64,
        id: String,
        parent_id: Option<String>,
        name: String,
        summary: String,
        output: Option<String>,
        is_error: bool,
        duration_ms: Option<u64>,
    },
    Plan {
        member: String,
        msg_id: u64,
        replace: bool,
        entries: Vec<PlanEntry>,
    },
    PermissionRequest(PermissionRequest),
    QuestionRequest(QuestionRequest),
    /// Something the user should see outside the reply (e.g. a rejected option).
    Notice {
        text: String,
    },
    /// Background option discovery finished; the catalog is in `options`'
    /// cache. `listing` is the `/opt` filter to post, `None` for the picker.
    OptionsReady {
        member: String,
        listing: Option<String>,
        error: Option<String>,
    },
    Finished {
        member: String,
        msg_id: u64,
        thread_root: Option<u64>,
        auto_hops: u8,
        session_id: Option<String>,
        final_text: Option<String>,
        stats: Option<TurnStats>,
        error: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParsedLine {
    Session(String),
    Delta(String),
    FullBlock(String),
    Thinking {
        text: Option<String>,
        tokens: Option<u64>,
    },
    ToolStart {
        id: String,
        parent_id: Option<String>,
        name: String,
        summary: String,
        input: Option<String>,
    },
    ToolDone {
        id: String,
        parent_id: Option<String>,
        name: String,
        summary: String,
        output: Option<String>,
        is_error: bool,
        duration_ms: Option<u64>,
    },
    Plan {
        tool_id: Option<String>,
        replace: bool,
        entries: Vec<PlanEntry>,
    },
    Result {
        session_id: Option<String>,
        text: Option<String>,
        stats: Option<TurnStats>,
        is_error: bool,
    },
    ControlPermission {
        request_id: String,
        tool_name: String,
        summary: String,
        reason: String,
        input: serde_json::Value,
        suggestions: Option<serde_json::Value>,
    },
    Ignore,
}

/// The turn's working directory as a string (channel cwd, else process cwd).
fn spec_cwd(spec: &TurnSpec) -> String {
    spec.cwd
        .as_ref()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_string_lossy().into_owned())
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| ".".into())
}

/// Builds the argument array for one streaming turn of `claude`, `agy acp`, or `codex app-server`.
pub fn build_command(spec: &TurnSpec) -> Vec<String> {
    let mut argv = spec.command.clone();
    match spec.kind {
        MemberKind::Claude => {
            argv.extend([
                "-p".into(),
                "--input-format".into(),
                "stream-json".into(),
                "--output-format".into(),
                "stream-json".into(),
                "--verbose".into(),
                "--include-partial-messages".into(),
            ]);
            if !spec.can_write || spec.thread_root.is_some() {
                // Read-only seats and side threads stay conversational (no
                // `--permission-mode plan` plan-file ceremony), disable edit
                // tools in Claude itself (so user settings cannot allow writes),
                // and enforce `evaluate_permission` over stdio permissions.
                argv.extend([
                    "--permission-prompt-tool".into(),
                    "stdio".into(),
                    "--disallowedTools".into(),
                    "Edit,Write,NotebookEdit".into(),
                ]);
            } else {
                match spec.permission_policy {
                    PermissionPolicy::AcceptEdits => {
                        argv.extend([
                            "--permission-mode".into(),
                            "acceptEdits".into(),
                            "--permission-prompt-tool".into(),
                            "stdio".into(),
                        ]);
                    }
                    PermissionPolicy::Auto => {
                        argv.extend([
                            "--permission-mode".into(),
                            "auto".into(),
                            "--permission-prompt-tool".into(),
                            "stdio".into(),
                        ]);
                    }
                    PermissionPolicy::Yolo | PermissionPolicy::YoloAll => {
                        argv.push("--dangerously-skip-permissions".into());
                    }
                }
            }
            if let Some(sid) = &spec.session_id {
                argv.extend(["--resume".into(), sid.clone()]);
                if spec.fork_session {
                    argv.push("--fork-session".into());
                }
            }
            if !spec.model.is_empty() {
                argv.extend(["--model".into(), spec.model.clone()]);
            }
            argv.extend(options::plan_launch(spec.kind, &spec.command, false, &spec.options).flags);
            argv.extend(spec.extra_args.iter().cloned());
        }
        MemberKind::Gemini => {
            argv.push("acp".into());
            if spec.can_write
                && matches!(
                    spec.permission_policy,
                    PermissionPolicy::Yolo | PermissionPolicy::YoloAll
                )
            {
                argv.push("--dangerously-skip-permissions".into());
            }
            argv.extend(options::plan_launch(spec.kind, &spec.command, true, &spec.options).flags);
            argv.extend(spec.extra_args.iter().cloned());
        }
        MemberKind::Chatgpt => {
            argv.extend(["app-server".into(), "--stdio".into()]);
            argv.extend(spec.extra_args.iter().cloned());
        }
    }
    argv
}

fn native_slash_command_name(prompt: &str) -> Option<&str> {
    let trimmed = prompt.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let tok = trimmed.split_whitespace().next()?;
    (tok.len() > 1).then_some(tok)
}

pub(super) fn format_compact_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// Fallback message when a native CLI slash command succeeds with zero text
/// output (e.g. `agy acp` `/compact`).
fn format_silent_slash_result(cmd: &str, ctx: Option<(u64, u64)>) -> String {
    match ctx {
        Some((used, size)) if size > 0 => format!(
            "[ran {cmd} · {} / {} ctx]",
            format_compact_tokens(used),
            format_compact_tokens(size)
        ),
        _ => format!("[ran {cmd}]"),
    }
}

fn is_plan_tool_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "update_steps" | "todowrite" | "taskcreate" | "taskupdate"
    )
}

/// Only `TaskCreate` yields incremental entries without ids; its id comes
/// back in the tool result.
fn awaits_task_id(replace: bool, entries: &[PlanEntry]) -> bool {
    !replace && entries.iter().all(|e| e.id.is_none())
}

/// The task id in a `TaskCreate` result, e.g. `Task #12 created successfully: …`.
fn created_task_id(output: &str) -> Option<String> {
    let rest = &output[output.find("Task #")? + "Task #".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    (!digits.is_empty()).then_some(digits)
}

fn parse_plan_array(arr: &[serde_json::Value]) -> Vec<PlanEntry> {
    let mut entries = Vec::new();
    for item in arr {
        let title = item["title"]
            .as_str()
            .or_else(|| item["content"].as_str())
            .or_else(|| item["subject"].as_str())
            .or_else(|| item["activeForm"].as_str())
            .unwrap_or("")
            .trim();
        if title.is_empty() {
            continue;
        }
        let id = item["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| item["id"].as_u64().map(|n| n.to_string()));
        let status = item["status"]
            .as_str()
            .map(PlanStatus::parse)
            .unwrap_or(PlanStatus::Pending);
        entries.push(PlanEntry {
            id,
            title: title.to_string(),
            status,
        });
    }
    entries
}

/// Extracts stage-plan updates from `update_steps` (agy), `TodoWrite` (claude),
/// or `TaskCreate`/`TaskUpdate` (claude). Returns `(replace, entries)`.
fn extract_plan_from_tool(
    name: &str,
    params: &serde_json::Value,
) -> Option<(bool, Vec<PlanEntry>)> {
    let obj = params.as_object()?;
    match name.to_ascii_lowercase().as_str() {
        "update_steps" | "todowrite" => {
            let arr = obj
                .get("steps")
                .or_else(|| obj.get("todos"))
                .or_else(|| obj.get("entries"))
                .and_then(|v| v.as_array())?;
            let entries = parse_plan_array(arr);
            (!entries.is_empty()).then_some((true, entries))
        }
        "taskcreate" => {
            let title = obj
                .get("subject")
                .or_else(|| obj.get("title"))
                .or_else(|| obj.get("content"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if title.is_empty() {
                return None;
            }
            let status = obj
                .get("status")
                .and_then(|v| v.as_str())
                .map(PlanStatus::parse)
                .unwrap_or(PlanStatus::Pending);
            Some((
                false,
                vec![PlanEntry {
                    id: None,
                    title: title.to_string(),
                    status,
                }],
            ))
        }
        "taskupdate" => {
            let id = obj.get("taskId").or_else(|| obj.get("id")).and_then(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })?;
            let title = obj
                .get("subject")
                .or_else(|| obj.get("title"))
                .or_else(|| obj.get("content"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let status = obj
                .get("status")
                .and_then(|v| v.as_str())
                .map(PlanStatus::parse)
                .unwrap_or(PlanStatus::InProgress);
            Some((
                false,
                vec![PlanEntry {
                    id: Some(id),
                    title,
                    status,
                }],
            ))
        }
        _ => None,
    }
}

fn summarize_params(params: &serde_json::Value) -> String {
    let Some(obj) = params.as_object() else {
        return String::new();
    };
    if let Some(arr) = obj
        .get("steps")
        .or_else(|| obj.get("todos"))
        .and_then(|v| v.as_array())
        && !arr.is_empty()
    {
        let total = arr.len();
        let done = arr
            .iter()
            .filter(|s| matches!(s["status"].as_str(), Some("done" | "completed")))
            .count();
        let active = arr.iter().find_map(|s| {
            (s["status"].as_str() == Some("in_progress")).then(|| {
                s["title"]
                    .as_str()
                    .or_else(|| s["content"].as_str())
                    .unwrap_or("")
            })
        });
        return match active.filter(|s| !s.is_empty()) {
            Some(title) => format!("{done}/{total} · {}", crate::util::quote(title, 44)),
            None => format!("{done}/{total} done"),
        };
    }
    // Format subagent invocations cleanly (`Explore: Audit auth`, `Researcher (research)`).
    if let Some(desc) = obj
        .get("description")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Some(kind) = obj
            .get("subagent_type")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return crate::util::quote(&format!("{kind}: {desc}"), 52);
    }
    if let Some(role) = obj
        .get("Role")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let label = match obj
            .get("TypeName")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(role))
        {
            Some(ty) => format!("{role} ({ty})"),
            None => role.to_string(),
        };
        return crate::util::quote(&label, 52);
    }
    for key in [
        "file_path",
        "Path",
        "path",
        "command",
        "CommandLine",
        "pattern",
        "Pattern",
        "query",
        "Query",
        "url",
        "Url",
        "Role",
        "description",
    ] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str())
            && !s.trim().is_empty()
        {
            let compact = if matches!(key, "file_path" | "Path" | "path") {
                shorten_path(s)
            } else {
                crate::util::quote(s, 52)
            };
            return compact;
        }
    }
    obj.values()
        .find_map(|v| v.as_str())
        .map(|s| crate::util::quote(s, 48))
        .unwrap_or_default()
}

/// Full, multi-line-preserving detail for permission prompts so long commands
/// and file paths aren't pre-truncated to 52 chars before the wrapping card renders.
fn permission_detail(params: &serde_json::Value) -> String {
    const MAX_CHARS: usize = 4000;
    let Some(obj) = params.as_object() else {
        return String::new();
    };
    let cap = |s: &str| {
        let trimmed = s.trim();
        let mut chars = trimmed.chars();
        let head: String = chars.by_ref().take(MAX_CHARS).collect();
        let rem = chars.count();
        if rem > 0 {
            format!("{head}\n… ({rem} more chars truncated)")
        } else {
            head
        }
    };
    for key in [
        "command",
        "CommandLine",
        "file_path",
        "Path",
        "path",
        "url",
        "Url",
        "pattern",
        "Pattern",
        "query",
        "Query",
        "description",
    ] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str())
            && !s.trim().is_empty()
        {
            return cap(s);
        }
    }
    obj.values()
        .find_map(|v| v.as_str().filter(|s| !s.trim().is_empty()))
        .map(cap)
        .unwrap_or_default()
}

fn format_tool_input(params: &serde_json::Value) -> Option<String> {
    let obj = params.as_object()?;
    if obj.is_empty() {
        return None;
    }
    if let Some(arr) = obj
        .get("steps")
        .or_else(|| obj.get("todos"))
        .and_then(|v| v.as_array())
        && !arr.is_empty()
    {
        let mut lines = Vec::new();
        for item in arr {
            let title = item["title"]
                .as_str()
                .or_else(|| item["content"].as_str())
                .unwrap_or("")
                .trim();
            if title.is_empty() {
                continue;
            }
            let mark = match item["status"].as_str().unwrap_or("pending") {
                "done" | "completed" => "✓",
                "in_progress" => "◉",
                "failed" => "✗",
                "skipped" => "–",
                _ => "○",
            };
            lines.push(format!("{mark} {title}"));
        }
        if !lines.is_empty() {
            return cap_tool_output(&lines.join("\n"));
        }
    }
    let mut lines = Vec::new();
    for (k, v) in obj {
        let val_str = match v {
            serde_json::Value::String(s) => {
                if s.trim().is_empty() {
                    continue;
                }
                s.clone()
            }
            serde_json::Value::Null => continue,
            other => other.to_string(),
        };
        let mut iter = val_str.lines();
        if let Some(first) = iter.next() {
            lines.push(format!("{k}: {first}"));
            for extra in iter.take(6) {
                lines.push(format!("  {extra}"));
            }
        }
    }
    if lines.is_empty() {
        None
    } else {
        cap_tool_output(&lines.join("\n"))
    }
}

fn shorten_path(path: &str) -> String {
    if let Ok(cwd) = std::env::current_dir()
        && let Some(cwd_s) = cwd.to_str()
        && let Some(rel) = path.strip_prefix(cwd_s)
    {
        let rel = rel.trim_start_matches('/');
        if !rel.is_empty() {
            return rel.to_string();
        }
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() > 2 {
        format!("…/{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        path.to_string()
    }
}

fn cap_tool_output(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::new();
    for (i, line) in trimmed.lines().enumerate() {
        if i >= 24 || out.len() >= 1600 {
            let rem = trimmed.lines().count().saturating_sub(i);
            if rem > 0 {
                out.push_str(&format!("\n… (+{rem} more lines)"));
            }
            break;
        }
        if i > 0 {
            out.push('\n');
        }
        let mut chars = line.chars();
        let head: String = chars.by_ref().take(200).collect();
        out.push_str(&head);
        if chars.next().is_some() {
            out.push('…');
        }
    }
    Some(out)
}

fn write_json_line(stdin: &mut ChildStdin, val: &serde_json::Value) -> bool {
    let Ok(line) = serde_json::to_string(val) else {
        return false;
    };
    stdin.write_all(line.as_bytes()).is_ok()
        && stdin.write_all(b"\n").is_ok()
        && stdin.flush().is_ok()
}

/// Handle returned by [`spawn_turn`] / [`spawn_turn_tagged`].
pub struct TurnHandle {
    pub pid: u32,
    /// Optional live mid-turn steer channel for bidirectional CLIs
    /// (`claude --input-format stream-json`). Sending a string writes a new
    /// user JSON line on the child's open stdin pipe.
    pub steer: Option<Sender<String>>,
}

/// Spawns one agent turn in the background, streaming chunks and interactive
/// permission requests to `tx` and returning a [`TurnHandle`].
pub fn spawn_turn(spec: TurnSpec, tx: Sender<RunnerEvent>) -> Result<TurnHandle> {
    let argv = build_command(&spec);
    if argv.is_empty() {
        anyhow::bail!("member `{}` has an empty command", spec.member);
    }
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if !spec.channel_id.is_empty() {
        cmd.env("TANGENT_CHANNEL", &spec.channel_id);
    }
    if spec.kind == MemberKind::Claude {
        cmd.env("CLAUDE_CODE_ENABLE_TODO_TOOLS", "1");
    }
    if let Some(dir) = &spec.cwd
        && !dir.as_os_str().is_empty()
    {
        cmd.current_dir(dir);
    }
    let child = cmd
        .spawn()
        .with_context(|| format!("starting `{}` for @{}", argv[0], spec.member))?;
    let pid = child.id();
    let mut child = child;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let supports_steer = matches!(spec.kind, MemberKind::Claude | MemberKind::Chatgpt);
    let (steer_tx, steer_rx) = if supports_steer {
        let (tx_s, rx_s) = mpsc::channel::<String>();
        (Some(tx_s), Some(rx_s))
    } else {
        (None, None)
    };
    std::thread::spawn(move || {
        let err_handle = std::thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut s) = stderr {
                let _ = s.read_to_string(&mut buf);
            }
            buf
        });
        match spec.kind {
            MemberKind::Claude => {
                claude::run_claude_loop(spec, child, stdin, stdout, steer_rx, err_handle, tx);
            }
            MemberKind::Gemini => {
                gemini::run_agy_acp_loop(spec, child, stdin, stdout, err_handle, tx);
            }
            MemberKind::Chatgpt => {
                codex::run_codex_app_server_loop(
                    spec, child, stdin, stdout, steer_rx, err_handle, tx,
                );
            }
        }
    });
    Ok(TurnHandle {
        pid,
        steer: steer_tx,
    })
}

pub fn spawn_turn_tagged(spec: TurnSpec, tx: Sender<(String, RunnerEvent)>) -> Result<TurnHandle> {
    let channel_id = spec.channel_id.clone();
    let (inner_tx, inner_rx) = mpsc::channel();
    let handle = spawn_turn(spec, inner_tx)?;
    std::thread::spawn(move || {
        while let Ok(ev) = inner_rx.recv() {
            if tx.send((channel_id.clone(), ev)).is_err() {
                break;
            }
        }
    });
    Ok(handle)
}
