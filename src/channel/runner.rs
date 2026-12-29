//! Streaming CLI runner for the channel: executes `claude` and `agy`
//! turns with live text deltas, tool activity, usage stats, persistent
//! session/conversation IDs, and interactive tool-permission callbacks.

use crate::channel::options;
use crate::channel::state::{PermissionPolicy, PlanEntry, PlanStatus, TurnStats};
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
    /// Tools the user already approved with `[a] Always` for THIS agent in this channel.
    pub always_allowed_tools: HashSet<String>,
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

/// Parses Claude's `AskUserQuestion` `input` payload into structured questions.
pub fn parse_ask_user_questions(input: &serde_json::Value) -> Vec<QuestionItem> {
    let Some(arr) = input.get("questions").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for q in arr {
        let question = q["question"].as_str().unwrap_or("").trim().to_string();
        if question.is_empty() {
            continue;
        }
        let header = q["header"].as_str().unwrap_or("").trim().to_string();
        let multi_select = q["multiSelect"]
            .as_bool()
            .or_else(|| q["is_multi_select"].as_bool())
            .unwrap_or(false);
        let mut options = Vec::new();
        if let Some(opts) = q["options"].as_array() {
            for o in opts {
                if let Some(s) = o.as_str() {
                    let label = s.trim().to_string();
                    if !label.is_empty() {
                        options.push(QuestionOption {
                            label,
                            description: String::new(),
                        });
                    }
                } else if let Some(label) = o["label"].as_str().map(str::trim)
                    && !label.is_empty()
                {
                    let description = o["description"].as_str().unwrap_or("").trim().to_string();
                    options.push(QuestionOption {
                        label: label.to_string(),
                        description,
                    });
                }
            }
        }
        out.push(QuestionItem {
            header,
            question,
            options,
            multi_select,
        });
    }
    out
}

/// Builds the Claude `control_response` JSON for an `AskUserQuestion` request.
pub fn build_ask_user_question_response(
    request_id: &str,
    original_input: &serde_json::Value,
    reply: QuestionReply,
) -> serde_json::Value {
    let body = match reply {
        QuestionReply::Answers(answers) => {
            let mut updated = original_input.clone();
            if !updated.is_object() {
                updated = serde_json::json!({});
            }
            if let Some(obj) = updated.as_object_mut() {
                obj.insert("answers".into(), serde_json::json!(answers));
            }
            serde_json::json!({
                "behavior": "allow",
                "updatedInput": updated,
            })
        }
        QuestionReply::Dismiss => serde_json::json!({
            "behavior": "deny",
            "message": "User dismissed the question in tangent",
        }),
    };
    serde_json::json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": body,
        }
    })
}

/// True when an ACP `session/request_permission` call represents an interactive
/// user question (`ask_question` / `AskUserQuestion` or a `questions` payload).
fn is_acp_question_request(tool_name: &str, tc_args: &serde_json::Value) -> bool {
    matches!(tool_name, "ask_question" | "AskUserQuestion")
        || tc_args
            .get("questions")
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty())
}

/// Extracts interactive questions from an ACP `session/request_permission` or
/// standalone question request, falling back to synthesizing a single question
/// from `toolCall.title` and non-reject `options` if `questions` is absent.
fn parse_acp_questions(
    tc: &serde_json::Value,
    tc_args: &serde_json::Value,
    options: &[serde_json::Value],
) -> Vec<QuestionItem> {
    let parsed = parse_ask_user_questions(tc_args);
    if !parsed.is_empty() {
        return parsed;
    }
    let prompt = tc["title"]
        .as_str()
        .or_else(|| tc_args["question"].as_str())
        .unwrap_or("")
        .trim();
    if prompt.is_empty() {
        return Vec::new();
    }
    let opts: Vec<QuestionOption> = options
        .iter()
        .filter(|o| {
            !o["kind"]
                .as_str()
                .is_some_and(|k| k.contains("reject") || k == "allow_once" || k == "allow_always")
        })
        .filter_map(|o| {
            let label = o["name"]
                .as_str()
                .or_else(|| o["label"].as_str())
                .or_else(|| o["optionId"].as_str())?
                .trim();
            if label.is_empty() {
                None
            } else {
                Some(QuestionOption {
                    label: label.to_string(),
                    description: o["description"].as_str().unwrap_or("").trim().to_string(),
                })
            }
        })
        .collect();
    vec![QuestionItem {
        header: String::new(),
        question: prompt.to_string(),
        options: opts,
        multi_select: false,
    }]
}

/// Builds the ACP JSON-RPC response for a `session/request_permission`-wrapped
/// interactive question (`ask_question` / `AskUserQuestion`).
pub fn build_acp_question_response(
    rpc_id: &serde_json::Value,
    options: &[serde_json::Value],
    reply: QuestionReply,
) -> serde_json::Value {
    let find_id = |pred: &dyn Fn(&serde_json::Value) -> bool| -> Option<String> {
        options
            .iter()
            .find(|o| pred(o))
            .and_then(|o| o["optionId"].as_str())
            .map(str::to_string)
    };
    match reply {
        QuestionReply::Dismiss => {
            let deny_id = find_id(&|o| {
                o["kind"].as_str().is_some_and(|k| k.contains("reject"))
                    || o["optionId"].as_str() == Some("deny")
            });
            let outcome = match deny_id {
                Some(id) => serde_json::json!({ "outcome": "selected", "optionId": id }),
                None => serde_json::json!({ "outcome": "cancelled" }),
            };
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": { "outcome": outcome }
            })
        }
        QuestionReply::Answers(answers) => {
            let first_ans = answers
                .values()
                .next()
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let chosen = find_id(&|o| {
                !first_ans.is_empty()
                    && (o["name"]
                        .as_str()
                        .is_some_and(|n| n.trim().to_ascii_lowercase() == first_ans)
                        || o["optionId"]
                            .as_str()
                            .is_some_and(|id| id.trim().to_ascii_lowercase() == first_ans))
            })
            .or_else(|| {
                find_id(&|o| {
                    o["kind"].as_str() == Some("allow_once")
                        || o["optionId"].as_str() == Some("allow")
                })
            })
            .or_else(|| {
                find_id(&|o| {
                    o["name"]
                        .as_str()
                        .or_else(|| o["optionId"].as_str())
                        .is_some_and(|s| {
                            let l = s.to_ascii_lowercase();
                            l.contains("other") || l.contains("custom")
                        })
                })
            })
            .or_else(|| find_id(&|o| !o["kind"].as_str().is_some_and(|k| k.contains("reject"))))
            .unwrap_or_else(|| "allow".into());
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {
                    "outcome": {
                        "outcome": "selected",
                        "optionId": chosen,
                    },
                    "answers": answers,
                }
            })
        }
    }
}

/// Returns a denial message when a tool permission request must be rejected
/// automatically without prompting the user (read-only edit guard and
/// plan-mode transitions on read-only seats/threads).
fn is_edit_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "Edit"
            | "Write"
            | "NotebookEdit"
            | "edit_file"
            | "write_file"
            | "replace_file_content"
            | "multi_replace_file_content"
    )
}

fn is_shell_tool(tool_name: &str) -> bool {
    matches!(tool_name, "run_command" | "Bash")
}

/// Unified permission outcome shared across Claude, Gemini ACP, and ChatGPT Codex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionOutcome {
    Deny(&'static str),
    Allow,
    Prompt,
}

/// Evaluates any backend's tool-permission request in one place:
/// 1. Read-only / plan-mode hard denials ALWAYS run first (never bypassed by Always).
/// 2. Per-agent `[a] Always` (never for read-only shell commands) and policy allowlists.
/// 3. Otherwise prompt the user.
pub fn evaluate_permission(
    can_write: bool,
    is_thread: bool,
    policy: PermissionPolicy,
    tool_name: &str,
    args: &serde_json::Value,
    cwd: &str,
    always_allowed: &HashSet<String>,
) -> PermissionOutcome {
    if let Some(why) = auto_deny_reason(can_write, is_thread, tool_name) {
        return PermissionOutcome::Deny(why);
    }
    if should_auto_allow_tool(can_write, policy, tool_name, args, cwd, always_allowed) {
        return PermissionOutcome::Allow;
    }
    PermissionOutcome::Prompt
}

pub fn auto_deny_reason(can_write: bool, is_thread: bool, tool_name: &str) -> Option<&'static str> {
    if !can_write && matches!(tool_name, "ExitPlanMode" | "EnterPlanMode") {
        return Some(if is_thread {
            "Side threads are read-only Q&A; answer directly in prose instead of using plan mode."
        } else {
            "Read-only seats cannot exit plan mode or edit files; reply directly in prose."
        });
    }
    if !can_write && is_edit_tool(tool_name) {
        return Some(if is_thread {
            "Side threads are read-only and cannot edit files; propose changes or post to main instead."
        } else {
            "Read-only seats cannot edit files; ask the writer or move the baton with /writer."
        });
    }
    None
}

/// JSON-RPC ids at and above this are `session/set_config_option` calls for
/// `/opt` session options (one per option, in order).
const OPTION_RPC_BASE: u64 = 100;

/// Whether an `agy` turn should run over ACP (`agy acp`) so interactive tool
/// permission callbacks (`session/request_permission`) reach `#tangent`.
/// Covers writer `accept-edits` & `auto` modes as well as read-only seats/threads
/// (`plan`), so any tool requiring confirmation prompts in `#tangent` instead of
/// failing on a closed stdin pipe. Only `yolo` runs one-shot stream-json.
pub fn uses_agy_acp(spec: &TurnSpec) -> bool {
    spec.kind == MemberKind::Gemini
        && (!spec.can_write || spec.permission_policy != PermissionPolicy::Yolo)
}

/// Whether a turn runs over the Codex `app-server --stdio` JSON-RPC protocol.
pub fn uses_codex_app_server(spec: &TurnSpec) -> bool {
    spec.kind == MemberKind::Chatgpt
}

fn agy_acp_mode_id(can_write: bool, policy: PermissionPolicy) -> &'static str {
    if !can_write {
        "plan"
    } else {
        match policy {
            // In `agy`, `--mode auto` prompts on both edits and commands; use
            // `accept-edits` as the ACP base for `Auto` and apply tangent's
            // safe-command auto-approval in `session/request_permission`.
            PermissionPolicy::AcceptEdits | PermissionPolicy::Auto => "accept-edits",
            PermissionPolicy::Yolo => "yolo",
        }
    }
}

/// Splits a shell command line on unquoted `&&`, `||`, `;`, or `|` operators.
/// Returns `None` on unclosed quotes, unquoted single `&` (backgrounding), or
/// unquoted subshell/group delimiters `(`, `)`, `{`, `}`.
fn split_shell_segments(cmd: &str) -> Option<Vec<String>> {
    let mut segs = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            cur.push(c);
            if c == '\\' && q == '"' && i + 1 < chars.len() {
                i += 1;
                cur.push(chars[i]);
            } else if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                cur.push(c);
                i += 1;
            }
            ';' => {
                segs.push(std::mem::take(&mut cur));
                i += 1;
            }
            '&' => {
                if i + 1 < chars.len() && chars[i + 1] == '&' {
                    segs.push(std::mem::take(&mut cur));
                    i += 2;
                } else {
                    return None;
                }
            }
            '|' => {
                segs.push(std::mem::take(&mut cur));
                if i + 1 < chars.len() && chars[i + 1] == '|' {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '(' | ')' | '{' | '}' => return None,
            _ => {
                cur.push(c);
                i += 1;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if !cur.trim().is_empty() {
        segs.push(cur);
    }
    Some(segs)
}

/// Conservative local dev/read-only shell command allowlist for `mode: auto`.
/// Auto-approves non-destructive builds, tests, git inspection, and search
/// commands while still prompting for risky/destructive or network commands.
pub fn is_safe_auto_command(cmd: &str) -> bool {
    safe_command(cmd, false)
}

/// Stricter allowlist for read-only seats in `mode: auto`/`yolo`: inspection,
/// search, and check/test runs only; nothing that rewrites the working tree
/// (`cargo fmt`/`install`/`run`/`build`, `rustfmt`, `make`, `npm run`, …).
pub fn is_safe_read_only_command(cmd: &str) -> bool {
    safe_command(cmd, true)
}

fn safe_command(cmd: &str, read_only: bool) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty()
        || trimmed.contains('\n')
        || trimmed.contains('\r')
        || trimmed.contains('\0')
        || trimmed.contains('`')
        || trimmed.contains("$(")
        || trimmed.contains("<(")
        || trimmed.contains(">(")
    {
        return false;
    }
    // Reject file output redirects (`>`, `>>`) outside benign `2>/dev/null` or `2>&1`.
    let cleaned = trimmed.replace("2>/dev/null", "").replace("2>&1", "");
    if cleaned.contains('>') {
        return false;
    }
    let Some(segs) = split_shell_segments(&cleaned) else {
        return false;
    };
    if segs.is_empty() {
        return false;
    }
    segs.iter().all(|seg| is_safe_auto_segment(seg, read_only))
}

fn is_valid_env_assignment(word: &str) -> bool {
    let Some((k, _)) = word.split_once('=') else {
        return false;
    };
    !k.is_empty()
        && k.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_timeout_duration(word: &str) -> bool {
    let digits = word.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(word);
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn is_safe_auto_segment(seg: &str, read_only: bool) -> bool {
    let mut words: Vec<&str> = seg.split_whitespace().collect();
    if words.is_empty() {
        return true;
    }
    // Strip leading `KEY=VAL` env assignments.
    while !words.is_empty() && is_valid_env_assignment(words[0]) {
        words.remove(0);
    }
    if words.first() == Some(&"timeout") && words.len() >= 3 && is_timeout_duration(words[1]) {
        words.drain(0..2);
    }
    if words.is_empty() {
        return false;
    }
    let bin = std::path::Path::new(words[0])
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(words[0]);
    match bin {
        "grep" | "egrep" | "fgrep" | "ag" | "fd" | "ls" | "ll" | "la" | "cat" | "head" | "tail"
        | "wc" | "uniq" | "cut" | "tr" | "pwd" | "which" | "stat" | "file" | "tree" | "du"
        | "df" | "realpath" | "readlink" | "dirname" | "basename" | "diff" | "cmp" | "echo"
        | "printf" | "true" | "false" | "test" | "[" => true,
        "rg" => !words.iter().any(|w| {
            *w == "--pre"
                || w.starts_with("--pre=")
                || *w == "--pre-glob"
                || w.starts_with("--pre-glob=")
        }),
        "sort" => !words.iter().any(|w| {
            *w == "-o" || w.starts_with("-o") || *w == "--output" || w.starts_with("--output=")
        }),
        "find" => !words.iter().any(|w| {
            matches!(
                *w,
                "-delete"
                    | "-exec"
                    | "-execdir"
                    | "-ok"
                    | "-okdir"
                    | "-fprint"
                    | "-fprint0"
                    | "-fprintf"
                    | "-fls"
            )
        }),
        "cargo" if read_only => {
            matches!(
                words.get(1).copied().unwrap_or(""),
                "test"
                    | "check"
                    | "clippy"
                    | "tree"
                    | "metadata"
                    | "version"
                    | "--version"
                    | "pkgid"
                    | "locate-project"
                    | "verify-project"
            ) && !words.iter().any(|w| w.starts_with("--fix"))
        }
        "rustfmt" if read_only => words.contains(&"--check"),
        "make" if read_only => false,
        "cargo" => matches!(
            words.get(1).copied().unwrap_or(""),
            "test"
                | "check"
                | "build"
                | "install"
                | "clippy"
                | "fmt"
                | "run"
                | "bench"
                | "doc"
                | "tree"
                | "metadata"
                | "version"
                | "--version"
                | "pkgid"
                | "locate-project"
                | "verify-project"
        ),
        "rustc" | "rustfmt" | "pytest" => true,
        "git" => {
            if words.iter().any(|w| {
                matches!(
                    *w,
                    "-c" | "--config-env"
                        | "--exec-path"
                        | "--ext-diff"
                        | "--output"
                        | "--upload-pack"
                ) || w.starts_with("--config-env=")
                    || w.starts_with("--exec-path=")
                    || w.starts_with("--output=")
                    || w.starts_with("--upload-pack=")
            }) {
                return false;
            }
            match words.get(1).copied().unwrap_or("") {
                "status" | "diff" | "log" | "show" | "grep" | "rev-parse" | "ls-files"
                | "ls-tree" | "describe" | "blame" | "shortlog" => true,
                // Read-only seats may list branches/tags but not create them.
                "branch" | "tag" if read_only => words[2..].iter().all(|w| {
                    w.starts_with('-')
                        && !matches!(
                            *w,
                            "-d" | "-D" | "--delete" | "-m" | "-M" | "-f" | "--force"
                        )
                }),
                "branch" => !words
                    .iter()
                    .any(|w| matches!(*w, "-d" | "-D" | "--delete" | "-m" | "-M")),
                "tag" => !words.iter().any(|w| matches!(*w, "-d" | "--delete")),
                "worktree" => matches!(words.get(2).copied(), Some("list")),
                _ => false,
            }
        }
        "go" => {
            matches!(
                words.get(1).copied().unwrap_or(""),
                "test" | "vet" | "version" | "list"
            ) || (!read_only && words.get(1) == Some(&"build"))
        }
        "npm" | "pnpm" | "yarn" => {
            matches!(
                words.get(1).copied().unwrap_or(""),
                "test" | "ls" | "list" | "--version"
            ) || (!read_only && words.get(1) == Some(&"run"))
        }
        "make" => matches!(
            words.get(1).copied().unwrap_or(""),
            "test" | "check" | "build"
        ),
        "tangent" => matches!(
            words.get(1).copied().unwrap_or(""),
            "read-thread" | "agents" | "--help" | "-h" | "--version" | "-V"
        ),
        "agy" | "claude" => matches!(
            words.get(1).copied().unwrap_or(""),
            "--help" | "-h" | "--version"
        ),
        _ => false,
    }
}

/// Decides whether a tool permission request should be auto-approved without
/// prompting. Read-only edit/plan denials are always checked first; `[a] Always`
/// is scoped per agent and never bypasses the read-only shell allowlist.
pub fn should_auto_allow_tool(
    can_write: bool,
    policy: PermissionPolicy,
    tool_name: &str,
    args: &serde_json::Value,
    cwd: &str,
    always_allowed: &HashSet<String>,
) -> bool {
    if auto_deny_reason(can_write, false, tool_name).is_some() {
        return false;
    }
    if always_allowed.contains(tool_name) && (can_write || !is_shell_tool(tool_name)) {
        return true;
    }
    if can_write
        && matches!(
            policy,
            PermissionPolicy::AcceptEdits | PermissionPolicy::Auto | PermissionPolicy::Yolo
        )
        && is_edit_tool(tool_name)
    {
        return tool_path_in_workspace(args, cwd);
    }
    let enabled = if can_write {
        policy == PermissionPolicy::Auto
    } else {
        matches!(policy, PermissionPolicy::Auto | PermissionPolicy::Yolo)
    };
    if !enabled {
        return false;
    }
    match tool_name {
        "read_file" | "list_dir" | "find_by_name" | "grep_search" | "view_file"
        | "view_file_outline" | "view_code_item" | "update_steps" | "Read" | "Glob" | "Grep" => {
            tool_path_in_workspace(args, cwd)
        }
        "run_command" | "Bash" => {
            let cmd = args["CommandLine"]
                .as_str()
                .or_else(|| args["command"].as_str())
                .unwrap_or("");
            if can_write {
                is_safe_auto_command(cmd)
            } else {
                is_safe_read_only_command(cmd)
            }
        }
        _ => false,
    }
}

fn tool_path_in_workspace(args: &serde_json::Value, cwd: &str) -> bool {
    let path = args["Path"]
        .as_str()
        .or_else(|| args["path"].as_str())
        .or_else(|| args["file_path"].as_str())
        .or_else(|| args["TargetFile"].as_str())
        .or_else(|| args["AbsolutePath"].as_str())
        .or_else(|| args["DirectoryPath"].as_str());
    match path {
        None | Some("") => true,
        Some(p) if !p.starts_with('/') => !p.contains(".."),
        Some(p) => {
            let base = cwd.trim_end_matches('/');
            !base.is_empty() && (p == base || p.starts_with(&format!("{base}/")))
        }
    }
}

/// An ACP tool call's arguments: `args`, else `rawInput` (where some agy
/// builds put e.g. `CommandLine`).
fn acp_tool_args(tc: &serde_json::Value) -> &serde_json::Value {
    if tc["args"].is_object() {
        &tc["args"]
    } else {
        &tc["rawInput"]
    }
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

/// Builds the argument array for one streaming turn of `claude` or `agy`.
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
                    PermissionPolicy::Yolo => {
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
            if uses_agy_acp(spec) {
                argv.push("acp".into());
                argv.extend(
                    options::plan_launch(spec.kind, &spec.command, true, &spec.options).flags,
                );
                argv.extend(spec.extra_args.iter().cloned());
            } else {
                argv.extend(["--output-format".into(), "stream-json".into()]);
                if !spec.can_write {
                    argv.extend(["--mode".into(), "plan".into()]);
                } else {
                    match spec.permission_policy {
                        PermissionPolicy::AcceptEdits => {
                            argv.extend(["--mode".into(), "accept-edits".into()]);
                        }
                        PermissionPolicy::Auto => {
                            argv.extend(["--mode".into(), "auto".into()]);
                        }
                        PermissionPolicy::Yolo => {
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
                argv.extend(
                    options::plan_launch(spec.kind, &spec.command, false, &spec.options).flags,
                );
                argv.extend(spec.extra_args.iter().cloned());
                // In `agy`, `-p` takes the prompt as its value.
                argv.extend(["-p".into(), spec.prompt.clone()]);
            }
        }
        MemberKind::Chatgpt => {
            argv.extend(["app-server".into(), "--stdio".into()]);
            argv.extend(spec.extra_args.iter().cloned());
        }
    }
    argv
}

/// If a prompt is a native CLI slash command (e.g. `/compact` or `/goal …`),
/// returns its command token (`/compact`).
fn native_slash_command_name(prompt: &str) -> Option<&str> {
    let trimmed = prompt.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let tok = trimmed.split_whitespace().next()?;
    (tok.len() > 1).then_some(tok)
}

fn format_compact_tokens(n: u64) -> String {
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

fn cache_claude_init_commands(command: &[String], line: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
        return;
    };
    if v["type"].as_str() == Some("system") && v["subtype"].as_str() == Some("init") {
        let cmds = options::parse_claude_system_slash_commands(&v);
        options::store_native_commands(MemberKind::Claude, command, cmds);
    }
}

const CLAUDE_CTX_REQ_ID: &str = "tangent-ctx";

/// Computes Claude Code's effective auto-compaction token limit from its
/// `get_context_usage` control response:
/// `min(autoCompactThreshold, autoWindowAhead - (maxTokens - autoCompactThreshold))`.
fn claude_compact_threshold(resp: &serde_json::Value) -> Option<u64> {
    let max_tokens = resp["maxTokens"].as_u64().unwrap_or(0);
    let auto_compact = resp["autoCompactThreshold"].as_u64().unwrap_or(0);
    let window_ahead = resp["autoWindowAhead"].as_u64().unwrap_or(0);
    if auto_compact > 0 && window_ahead > 0 && max_tokens >= auto_compact {
        let buffer = max_tokens - auto_compact;
        let ahead_limit = window_ahead.saturating_sub(buffer);
        let limit = auto_compact.min(ahead_limit);
        if limit > 0 {
            return Some(limit);
        }
    }
    if auto_compact > 0 {
        return Some(auto_compact);
    }
    if max_tokens > 0 {
        return Some((max_tokens.saturating_mul(4) / 5).max(1));
    }
    None
}

/// Tracks Claude Code's live main-context fill and effective compaction limit
/// across a turn (from `get_context_usage`, top-level `assistant` steps,
/// `compact_boundary` events, and `result`).
#[derive(Default)]
struct ClaudeContextTracker {
    used: Option<u64>,
    limit: Option<u64>,
    observed_auto_limit: Option<u64>,
}

impl ClaudeContextTracker {
    fn observe_line(&mut self, line: &str) -> Option<(u64, u64)> {
        let v = serde_json::from_str::<serde_json::Value>(line.trim()).ok()?;
        match v["type"].as_str().unwrap_or("") {
            "control_response" => {
                let r = &v["response"];
                if r["request_id"].as_str() != Some(CLAUDE_CTX_REQ_ID)
                    || r["subtype"].as_str() != Some("success")
                {
                    return None;
                }
                let body = &r["response"];
                if let Some(lim) = claude_compact_threshold(body) {
                    self.limit = self.observed_auto_limit.or(Some(lim));
                }
                let total = body["totalTokens"].as_u64().unwrap_or(0);
                if total > 0 {
                    self.used = Some(total);
                }
                match (self.used, self.limit) {
                    (Some(used), Some(limit)) if limit > 0 => Some((used, limit)),
                    _ => None,
                }
            }
            "assistant" if v["parent_tool_use_id"].is_null() => {
                let u = &v["message"]["usage"];
                let used = u["input_tokens"].as_u64().unwrap_or(0)
                    + u["cache_creation_input_tokens"].as_u64().unwrap_or(0)
                    + u["cache_read_input_tokens"].as_u64().unwrap_or(0)
                    + u["output_tokens"].as_u64().unwrap_or(0);
                if used > 0 {
                    self.used = Some(used);
                    if let Some(limit) = self.limit.filter(|&l| l > 0) {
                        return Some((used, limit));
                    }
                }
                None
            }
            "system" if v["subtype"].as_str() == Some("compact_boundary") => {
                let meta = v
                    .get("compact_metadata")
                    .or_else(|| v.get("compactMetadata"))
                    .unwrap_or(&serde_json::Value::Null);
                let trigger = meta["trigger"].as_str().unwrap_or("");
                let pre = meta["pre_tokens"]
                    .as_u64()
                    .or_else(|| meta["preTokens"].as_u64())
                    .unwrap_or(0);
                let post = meta["post_tokens"]
                    .as_u64()
                    .or_else(|| meta["postTokens"].as_u64())
                    .or_else(|| meta["new_tokens"].as_u64())
                    .unwrap_or(0);
                if trigger == "auto" && pre > 0 {
                    self.observed_auto_limit = Some(pre);
                    self.limit = Some(pre);
                }
                if post > 0 {
                    self.used = Some(post);
                    if let Some(limit) = self.limit.filter(|&l| l > 0) {
                        return Some((post, limit));
                    }
                }
                None
            }
            "result" => {
                if v["local_command"].as_str() == Some("clear") && v["is_error"] != true {
                    self.used = Some(0);
                    return Some((0, 0));
                }
                if self.limit.is_none() {
                    let window = v["modelUsage"]
                        .as_object()
                        .or_else(|| v["model_usage_since_last_result"].as_object())
                        .and_then(|map| {
                            map.values()
                                .filter_map(|m| m["contextWindow"].as_u64())
                                .max()
                        })
                        .unwrap_or(0);
                    if window > 0 {
                        self.limit = Some((window.saturating_mul(4) / 5).max(1));
                    }
                }
                let limit = self.limit.filter(|&l| l > 0)?;
                let used = self.used.unwrap_or_else(|| {
                    let u = &v["usage"];
                    u["input_tokens"].as_u64().unwrap_or(0)
                        + u["cache_creation_input_tokens"].as_u64().unwrap_or(0)
                        + u["cache_read_input_tokens"].as_u64().unwrap_or(0)
                        + u["output_tokens"].as_u64().unwrap_or(0)
                });
                (used > 0).then_some((used, limit))
            }
            _ => None,
        }
    }
}

/// Parses one NDJSON line emitted by either Claude Code or Antigravity CLI.
pub fn parse_stream_line(kind: MemberKind, line: &str) -> ParsedLine {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
        return ParsedLine::Ignore;
    };
    match kind {
        MemberKind::Claude => parse_claude(&v),
        MemberKind::Gemini => parse_agy(&v),
        MemberKind::Chatgpt => ParsedLine::Ignore,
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

fn summarize_claude_tool_result(
    block: &serde_json::Value,
    meta: &serde_json::Value,
) -> Option<String> {
    let raw = match &block["content"] {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(arr) => arr
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    let capped = cap_tool_output(&raw);
    if let Some(num) = meta["file"]["numLines"].as_u64() {
        return match capped {
            Some(body) if body.contains('\n') => Some(format!("{num} lines\n{body}")),
            _ => Some(format!("{num} lines")),
        };
    }
    capped
}

fn parse_claude(v: &serde_json::Value) -> ParsedLine {
    let parent_id = v["parent_tool_use_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    match v["type"].as_str().unwrap_or("") {
        "system" => {
            if parent_id.is_some() {
                return ParsedLine::Ignore;
            }
            if v["subtype"] == "thinking_tokens" {
                return ParsedLine::Thinking {
                    text: None,
                    tokens: v["estimated_tokens"].as_u64(),
                };
            }
            v["session_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| ParsedLine::Session(s.to_string()))
                .unwrap_or(ParsedLine::Ignore)
        }
        "stream_event" => {
            let delta = &v["event"]["delta"];
            if parent_id.is_none()
                && delta["type"] == "text_delta"
                && let Some(t) = delta["text"].as_str()
                && !t.is_empty()
            {
                return ParsedLine::Delta(t.to_string());
            }
            if parent_id.is_none() && delta["type"] == "thinking_delta" {
                let text = delta["thinking"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let tokens = delta["estimated_tokens"].as_u64();
                return ParsedLine::Thinking { text, tokens };
            }
            if v["event"]["type"] == "content_block_start"
                && v["event"]["content_block"]["type"] == "tool_use"
                && let Some(name) = v["event"]["content_block"]["name"].as_str()
            {
                let id = v["event"]["content_block"]["id"]
                    .as_str()
                    .unwrap_or(name)
                    .to_string();
                if is_plan_tool_name(name) {
                    if parent_id.is_some() {
                        return ParsedLine::Ignore;
                    }
                    return ParsedLine::Plan {
                        tool_id: Some(id),
                        replace: false,
                        entries: Vec::new(),
                    };
                }
                return ParsedLine::ToolStart {
                    id,
                    parent_id,
                    name: name.to_string(),
                    summary: String::new(),
                    input: None,
                };
            }
            ParsedLine::Ignore
        }
        "assistant" => {
            if let Some(blocks) = v["message"]["content"].as_array() {
                if let Some(tool) = blocks.iter().find(|b| b["type"] == "tool_use")
                    && let Some(name) = tool["name"].as_str()
                {
                    let id = tool["id"].as_str().unwrap_or(name).to_string();
                    if is_plan_tool_name(name) {
                        if parent_id.is_some() {
                            return ParsedLine::Ignore;
                        }
                        if let Some((replace, entries)) =
                            extract_plan_from_tool(name, &tool["input"])
                        {
                            return ParsedLine::Plan {
                                tool_id: Some(id),
                                replace,
                                entries,
                            };
                        }
                        return ParsedLine::Plan {
                            tool_id: Some(id),
                            replace: false,
                            entries: Vec::new(),
                        };
                    }
                    let summary = summarize_params(&tool["input"]);
                    let input = format_tool_input(&tool["input"]);
                    return ParsedLine::ToolStart {
                        id,
                        parent_id,
                        name: name.to_string(),
                        summary,
                        input,
                    };
                }
                if parent_id.is_some() {
                    return ParsedLine::Ignore;
                }
                let text: String = blocks
                    .iter()
                    .filter(|b| b["type"] == "text")
                    .filter_map(|b| b["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("");
                if !text.is_empty() {
                    return ParsedLine::FullBlock(text);
                }
                let thought: String = blocks
                    .iter()
                    .filter(|b| b["type"] == "thinking")
                    .filter_map(|b| b["thinking"].as_str())
                    .collect::<Vec<_>>()
                    .join("");
                if !thought.is_empty() {
                    return ParsedLine::Thinking {
                        text: Some(thought),
                        tokens: None,
                    };
                }
            }
            ParsedLine::Ignore
        }
        "user" => {
            if let Some(blocks) = v["message"]["content"].as_array()
                && let Some(res) = blocks.iter().find(|b| b["type"] == "tool_result")
                && let Some(id) = res["tool_use_id"].as_str()
            {
                return ParsedLine::ToolDone {
                    id: id.to_string(),
                    parent_id,
                    name: String::new(),
                    summary: String::new(),
                    output: summarize_claude_tool_result(res, &v["tool_use_result"]),
                    is_error: res["is_error"] == true,
                    duration_ms: None,
                };
            }
            ParsedLine::Ignore
        }
        "control_request" => {
            let req = &v["request"];
            if req["subtype"] == "can_use_tool" {
                let request_id = v["request_id"].as_str().unwrap_or("").to_string();
                let tool_name = req["tool_name"]
                    .as_str()
                    .or_else(|| req["display_name"].as_str())
                    .unwrap_or("tool")
                    .to_string();
                let input = req["input"].clone();
                let summary = permission_detail(&input);
                let reason = req["description"]
                    .as_str()
                    .or_else(|| req["decision_reason"].as_str())
                    .unwrap_or("")
                    .to_string();
                let suggestions = req
                    .get("permission_suggestions")
                    .filter(|s| s.as_array().is_some_and(|a| !a.is_empty()))
                    .cloned();
                if !request_id.is_empty() {
                    return ParsedLine::ControlPermission {
                        request_id,
                        tool_name,
                        summary,
                        reason,
                        input,
                        suggestions,
                    };
                }
            }
            ParsedLine::Ignore
        }
        "result" => {
            let u = &v["usage"];
            let stats = TurnStats {
                duration_ms: v["duration_ms"].as_u64().unwrap_or(0),
                input_tokens: u["input_tokens"].as_u64().unwrap_or(0),
                output_tokens: u["output_tokens"].as_u64().unwrap_or(0),
                cache_read_tokens: u["cache_read_input_tokens"].as_u64().unwrap_or(0),
                thinking_tokens: u["output_tokens_details"]["thinking_tokens"]
                    .as_u64()
                    .unwrap_or(0),
                cost_usd: v["total_cost_usd"].as_f64(),
            };
            let has_stats = stats.duration_ms > 0
                || stats.output_tokens > 0
                || stats.cache_read_tokens > 0
                || stats.cost_usd.is_some();
            ParsedLine::Result {
                session_id: v["session_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                text: v["result"].as_str().map(str::to_string),
                stats: has_stats.then_some(stats),
                is_error: v["is_error"] == true,
            }
        }
        _ => ParsedLine::Ignore,
    }
}

fn parse_agy(v: &serde_json::Value) -> ParsedLine {
    match v["event"].as_str().unwrap_or("") {
        "init" => v["conversation_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| ParsedLine::Session(s.to_string()))
            .unwrap_or(ParsedLine::Ignore),
        "step_update" => {
            let su = &v["step_update"];
            let step_type = su["step_type"].as_str().unwrap_or("");
            if let Some(thought) = su["thought_delta"]
                .as_str()
                .or_else(|| su["thinking_delta"].as_str())
                .or_else(|| su["thought"].as_str())
                .filter(|s| !s.is_empty())
            {
                return ParsedLine::Thinking {
                    text: Some(thought.to_string()),
                    tokens: None,
                };
            }
            if step_type == "agent_response" {
                if let Some(delta) = su["text_delta"].as_str()
                    && !delta.is_empty()
                {
                    return ParsedLine::Delta(delta.to_string());
                }
                if su["state"].as_str() == Some("ACTIVE") {
                    return ParsedLine::Thinking {
                        text: None,
                        tokens: None,
                    };
                }
                return ParsedLine::Ignore;
            }
            let explicit_tool = su["tool_name"]
                .as_str()
                .or_else(|| su["tool_info"]["name"].as_str())
                .filter(|s| !s.is_empty());
            if step_type == "tool" || explicit_tool.is_some() {
                let name = explicit_tool.unwrap_or("tool").to_string();
                let id = su["step_index"]
                    .as_u64()
                    .map(|n| format!("step-{n}"))
                    .unwrap_or_else(|| name.clone());
                if is_plan_tool_name(&name) {
                    if let Some((replace, entries)) =
                        extract_plan_from_tool(&name, &su["tool_info"]["parameters"])
                    {
                        return ParsedLine::Plan {
                            tool_id: Some(id),
                            replace,
                            entries,
                        };
                    }
                    return ParsedLine::Plan {
                        tool_id: Some(id),
                        replace: false,
                        entries: Vec::new(),
                    };
                }
                let summary = summarize_params(&su["tool_info"]["parameters"]);
                let input = format_tool_input(&su["tool_info"]["parameters"]);
                let state = su["state"].as_str().unwrap_or("ACTIVE");
                if state.eq_ignore_ascii_case("DONE")
                    || state.eq_ignore_ascii_case("ERROR")
                    || state.eq_ignore_ascii_case("FAILED")
                {
                    let output = su["tool_info"]["output"]
                        .as_str()
                        .or_else(|| su["tool_info"]["error"].as_str())
                        .and_then(cap_tool_output);
                    let duration_ms = su["duration_seconds"]
                        .as_f64()
                        .map(|s| (s * 1000.0).round() as u64);
                    return ParsedLine::ToolDone {
                        id,
                        parent_id: None,
                        name,
                        summary,
                        output,
                        is_error: !state.eq_ignore_ascii_case("DONE"),
                        duration_ms,
                    };
                }
                return ParsedLine::ToolStart {
                    id,
                    parent_id: None,
                    name,
                    summary,
                    input,
                };
            }
            ParsedLine::Ignore
        }
        "control_request" => {
            let req = &v["request"];
            if req["subtype"] == "can_use_tool" {
                let request_id = v["request_id"].as_str().unwrap_or("").to_string();
                let tool_name = req["tool_name"]
                    .as_str()
                    .or_else(|| req["display_name"].as_str())
                    .unwrap_or("tool")
                    .to_string();
                let input = req["input"].clone();
                let summary = permission_detail(&input);
                let reason = req["description"]
                    .as_str()
                    .or_else(|| req["decision_reason"].as_str())
                    .unwrap_or("")
                    .to_string();
                let suggestions = req
                    .get("permission_suggestions")
                    .filter(|s| s.as_array().is_some_and(|a| !a.is_empty()))
                    .cloned();
                if !request_id.is_empty() {
                    return ParsedLine::ControlPermission {
                        request_id,
                        tool_name,
                        summary,
                        reason,
                        input,
                        suggestions,
                    };
                }
            }
            ParsedLine::Ignore
        }
        "result" => {
            let res = &v["result"];
            let status = res["status"].as_str().unwrap_or("SUCCESS");
            let is_error = !status.eq_ignore_ascii_case("SUCCESS");
            let text = res["response"]
                .as_str()
                .or_else(|| res["error"].as_str())
                .map(str::to_string);
            let session_id = res["conversation_id"]
                .as_str()
                .or_else(|| v["conversation_id"].as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let u = &res["usage"];
            let stats = TurnStats {
                duration_ms: res["duration_seconds"]
                    .as_f64()
                    .map(|s| (s * 1000.0).round() as u64)
                    .unwrap_or(0),
                input_tokens: u["input_tokens"].as_u64().unwrap_or(0),
                output_tokens: u["output_tokens"].as_u64().unwrap_or(0),
                cache_read_tokens: u["cache_read_tokens"].as_u64().unwrap_or(0),
                thinking_tokens: u["thinking_tokens"].as_u64().unwrap_or(0),
                cost_usd: None,
            };
            let has_stats = stats.duration_ms > 0
                || stats.output_tokens > 0
                || stats.cache_read_tokens > 0
                || stats.thinking_tokens > 0;
            ParsedLine::Result {
                session_id,
                text,
                stats: has_stats.then_some(stats),
                is_error,
            }
        }
        _ => ParsedLine::Ignore,
    }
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
    let needs_stdin =
        spec.kind == MemberKind::Claude || uses_agy_acp(&spec) || uses_codex_app_server(&spec);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(if needs_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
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
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting `{}` for @{}", argv[0], spec.member))?;
    let pid = child.id();
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let supports_steer =
        (spec.kind == MemberKind::Claude && !uses_agy_acp(&spec)) || uses_codex_app_server(&spec);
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
        if uses_agy_acp(&spec) {
            run_agy_acp_loop(spec, child, stdin, stdout, err_handle, tx);
            return;
        }
        if uses_codex_app_server(&spec) {
            run_codex_app_server_loop(spec, child, stdin, stdout, steer_rx, err_handle, tx);
            return;
        }
        let shared_stdin = Arc::new(Mutex::new(stdin));
        if spec.kind == MemberKind::Claude {
            if let Ok(mut guard) = shared_stdin.lock()
                && let Some(sin) = guard.as_mut()
            {
                let ctx_req = serde_json::json!({
                    "type": "control_request",
                    "request_id": CLAUDE_CTX_REQ_ID,
                    "request": { "subtype": "get_context_usage" }
                });
                let _ = write_json_line(sin, &ctx_req);
                let msg = serde_json::json!({
                    "type": "user",
                    "message": { "role": "user", "content": spec.prompt }
                });
                let _ = write_json_line(sin, &msg);
            }
            if let Some(rx_s) = steer_rx {
                let steer_stdin = Arc::clone(&shared_stdin);
                std::thread::spawn(move || {
                    while let Ok(text) = rx_s.recv() {
                        let Ok(mut guard) = steer_stdin.lock() else {
                            break;
                        };
                        let Some(sin) = guard.as_mut() else {
                            break;
                        };
                        let msg = serde_json::json!({
                            "type": "user",
                            "message": { "role": "user", "content": text }
                        });
                        if !write_json_line(sin, &msg) {
                            break;
                        }
                    }
                });
            }
        }

        let claude_cwd = spec_cwd(&spec);
        let mut session_id = spec.session_id.clone();
        let mut saw_delta = false;
        let mut saw_text = false;
        let mut claude_ctx = ClaudeContextTracker::default();
        let mut final_text: Option<String> = None;
        let mut final_stats: Option<TurnStats> = None;
        let mut result_error: Option<String> = None;
        let mut denied_tool: Option<String> = None;
        let mut plan_tool_ids: HashSet<String> = HashSet::new();
        // `TaskCreate` entries wait for their tool result, which carries the
        // session's task id (`Task #12 created …`) that `TaskUpdate`s use.
        let mut pending_creates: Vec<(String, Vec<PlanEntry>)> = Vec::new();

        if let Some(out) = stdout {
            let mut reader = BufReader::new(out);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if spec.kind == MemberKind::Claude {
                            cache_claude_init_commands(&spec.command, &line);
                            if let Some((used, limit)) = claude_ctx.observe_line(&line) {
                                let _ = tx.send(RunnerEvent::ContextUsage {
                                    member: spec.member.clone(),
                                    thread_root: spec.thread_root,
                                    used,
                                    limit,
                                });
                            }
                        }
                        match parse_stream_line(spec.kind, &line) {
                            ParsedLine::Session(sid) => {
                                session_id = Some(sid.clone());
                                let _ = tx.send(RunnerEvent::Session {
                                    member: spec.member.clone(),
                                    thread_root: spec.thread_root,
                                    session_id: sid,
                                });
                            }
                            ParsedLine::Delta(text) => {
                                saw_delta = true;
                                if !text.trim().is_empty() {
                                    saw_text = true;
                                }
                                let _ = tx.send(RunnerEvent::Chunk {
                                    msg_id: spec.msg_id,
                                    text,
                                });
                            }
                            ParsedLine::FullBlock(text) => {
                                if !saw_delta {
                                    if !text.trim().is_empty() {
                                        saw_text = true;
                                    }
                                    let _ = tx.send(RunnerEvent::Chunk {
                                        msg_id: spec.msg_id,
                                        text,
                                    });
                                }
                            }
                            ParsedLine::Thinking { text, tokens } => {
                                let _ = tx.send(RunnerEvent::Thinking {
                                    member: spec.member.clone(),
                                    msg_id: spec.msg_id,
                                    text,
                                    tokens,
                                });
                            }
                            ParsedLine::ToolStart {
                                id,
                                parent_id,
                                name,
                                summary,
                                input,
                            } => {
                                let _ = tx.send(RunnerEvent::ToolStart {
                                    member: spec.member.clone(),
                                    msg_id: spec.msg_id,
                                    id,
                                    parent_id,
                                    name,
                                    summary,
                                    input,
                                });
                            }
                            ParsedLine::ToolDone {
                                id,
                                parent_id,
                                name,
                                summary,
                                output,
                                is_error,
                                duration_ms,
                            } => {
                                if let Some(pos) =
                                    pending_creates.iter().position(|(t, _)| *t == id)
                                {
                                    let (_, mut entries) = pending_creates.remove(pos);
                                    let task_id = output.as_deref().and_then(created_task_id);
                                    for e in &mut entries {
                                        e.id.clone_from(&task_id);
                                    }
                                    let _ = tx.send(RunnerEvent::Plan {
                                        member: spec.member.clone(),
                                        msg_id: spec.msg_id,
                                        replace: false,
                                        entries,
                                    });
                                } else if !plan_tool_ids.contains(&id) && !is_plan_tool_name(&name)
                                {
                                    let _ = tx.send(RunnerEvent::ToolDone {
                                        member: spec.member.clone(),
                                        msg_id: spec.msg_id,
                                        id,
                                        parent_id,
                                        name,
                                        summary,
                                        output,
                                        is_error,
                                        duration_ms,
                                    });
                                }
                            }
                            ParsedLine::Plan {
                                tool_id,
                                replace,
                                entries,
                            } => {
                                let tool_id = tool_id.filter(|t| !t.is_empty());
                                if let Some(tid) = &tool_id {
                                    plan_tool_ids.insert(tid.clone());
                                }
                                if !entries.is_empty() {
                                    match tool_id.filter(|_| awaits_task_id(replace, &entries)) {
                                        Some(tid) => pending_creates.push((tid, entries)),
                                        None => {
                                            let _ = tx.send(RunnerEvent::Plan {
                                                member: spec.member.clone(),
                                                msg_id: spec.msg_id,
                                                replace,
                                                entries,
                                            });
                                        }
                                    }
                                }
                            }
                            ParsedLine::ControlPermission {
                                request_id,
                                tool_name,
                                summary,
                                reason,
                                input,
                                suggestions,
                            } => {
                                if matches!(tool_name.as_str(), "AskUserQuestion" | "ask_question")
                                {
                                    let questions = parse_ask_user_questions(&input);
                                    let resp = if questions.is_empty() {
                                        serde_json::json!({
                                            "type": "control_response",
                                            "response": {
                                                "subtype": "success",
                                                "request_id": request_id,
                                                "response": {
                                                    "behavior": "deny",
                                                    "message": "AskUserQuestion had no valid questions; ask in plain text.",
                                                },
                                            }
                                        })
                                    } else {
                                        let (q_tx, q_rx) = mpsc::channel();
                                        let _ = tx.send(RunnerEvent::QuestionRequest(
                                            QuestionRequest {
                                                member: spec.member.clone(),
                                                thread_root: spec.thread_root,
                                                questions,
                                                reply: q_tx,
                                                handoff: None,
                                            },
                                        ));
                                        let reply = q_rx.recv().unwrap_or(QuestionReply::Dismiss);
                                        build_ask_user_question_response(&request_id, &input, reply)
                                    };
                                    if let Ok(mut guard) = shared_stdin.lock()
                                        && let Some(sin) = guard.as_mut()
                                    {
                                        let _ = write_json_line(sin, &resp);
                                    }
                                    continue;
                                }
                                // Unified permission evaluation: hard read-only
                                // denials first, then safe auto-allow, else prompt.
                                // `[a] Always` stays with Claude's own permission
                                // rules, so the channel's tool-name set isn't used.
                                match evaluate_permission(
                                    spec.can_write,
                                    spec.thread_root.is_some(),
                                    spec.permission_policy,
                                    &tool_name,
                                    &input,
                                    &claude_cwd,
                                    &HashSet::new(),
                                ) {
                                    PermissionOutcome::Deny(msg) => {
                                        denied_tool = Some(format!("{tool_name} ({msg})"));
                                        if let Ok(mut guard) = shared_stdin.lock()
                                            && let Some(sin) = guard.as_mut()
                                        {
                                            let resp = serde_json::json!({
                                                "type": "control_response",
                                                "response": {
                                                    "subtype": "success",
                                                    "request_id": request_id,
                                                    "response": {
                                                        "behavior": "deny",
                                                        "message": msg,
                                                    },
                                                }
                                            });
                                            let _ = write_json_line(sin, &resp);
                                        }
                                        continue;
                                    }
                                    PermissionOutcome::Allow => {
                                        if let Ok(mut guard) = shared_stdin.lock()
                                            && let Some(sin) = guard.as_mut()
                                        {
                                            let resp = serde_json::json!({
                                                "type": "control_response",
                                                "response": {
                                                    "subtype": "success",
                                                    "request_id": request_id,
                                                    "response": {
                                                        "behavior": "allow",
                                                        "updatedInput": input,
                                                    },
                                                }
                                            });
                                            let _ = write_json_line(sin, &resp);
                                        }
                                        continue;
                                    }
                                    PermissionOutcome::Prompt => {}
                                }
                                let (dec_tx, dec_rx) = mpsc::channel();
                                let can_always = suggestions.is_some()
                                    && (spec.can_write || !is_shell_tool(&tool_name));
                                let _ =
                                    tx.send(RunnerEvent::PermissionRequest(PermissionRequest {
                                        member: spec.member.clone(),
                                        thread_root: spec.thread_root,
                                        tool_name: tool_name.clone(),
                                        summary,
                                        reason,
                                        can_always,
                                        reply: dec_tx,
                                    }));
                                let decision = dec_rx.recv().unwrap_or(PermissionDecision::Deny);
                                if decision == PermissionDecision::Deny {
                                    denied_tool = Some(tool_name);
                                }
                                if let Ok(mut guard) = shared_stdin.lock()
                                    && let Some(sin) = guard.as_mut()
                                {
                                    let body = match decision {
                                        PermissionDecision::Allow => serde_json::json!({
                                            "behavior": "allow",
                                            "updatedInput": input,
                                        }),
                                        PermissionDecision::Always => {
                                            if let Some(sug) = suggestions {
                                                serde_json::json!({
                                                    "behavior": "allow",
                                                    "updatedInput": input,
                                                    "updatedPermissions": sug,
                                                })
                                            } else {
                                                serde_json::json!({
                                                    "behavior": "allow",
                                                    "updatedInput": input,
                                                })
                                            }
                                        }
                                        PermissionDecision::Deny => serde_json::json!({
                                            "behavior": "deny",
                                            "message": "Denied by user in tangent",
                                        }),
                                    };
                                    let resp = serde_json::json!({
                                        "type": "control_response",
                                        "response": {
                                            "subtype": "success",
                                            "request_id": request_id,
                                            "response": body,
                                        }
                                    });
                                    let _ = write_json_line(sin, &resp);
                                }
                            }
                            ParsedLine::Result {
                                session_id: sid,
                                text,
                                stats,
                                is_error,
                            } => {
                                if let Some(s) = sid {
                                    session_id = Some(s);
                                }
                                if stats.is_some() {
                                    final_stats = stats;
                                }
                                let clean_text = text.filter(|s| !s.trim().is_empty());
                                if is_error {
                                    result_error = clean_text
                                        .or_else(|| Some("agent reported an error".into()));
                                } else if let Some(t) = clean_text {
                                    final_text = Some(t);
                                }
                                // Close stdin so bidirectional stream-json CLIs exit cleanly.
                                if let Ok(mut guard) = shared_stdin.lock() {
                                    guard.take();
                                }
                            }
                            ParsedLine::Ignore => {}
                        }
                    }
                }
            }
        }
        if let Ok(mut guard) = shared_stdin.lock() {
            guard.take();
        }
        // Creates that never got a result still show, numbered in the trace.
        for (_, entries) in pending_creates {
            let _ = tx.send(RunnerEvent::Plan {
                member: spec.member.clone(),
                msg_id: spec.msg_id,
                replace: false,
                entries,
            });
        }
        let status = child.wait();
        let err_out = err_handle.join().unwrap_or_default();
        let error = match status {
            Ok(st) if st.success() => result_error,
            Ok(st) => {
                let first = err_out
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim();
                Some(result_error.unwrap_or_else(|| {
                    if first.is_empty() {
                        format!("exited with {st}")
                    } else {
                        first.to_string()
                    }
                }))
            }
            Err(e) => Some(e.to_string()),
        };
        let final_text = if error.is_some() {
            final_text
        } else {
            final_text
                .or_else(|| {
                    denied_tool.map(|tool| format!("[stopped: permission denied for {tool}]"))
                })
                .or_else(|| {
                    (!saw_text)
                        .then(|| native_slash_command_name(&spec.prompt))
                        .flatten()
                        .map(|cmd| format_silent_slash_result(cmd, None))
                })
        };
        let _ = tx.send(RunnerEvent::Finished {
            member: spec.member,
            msg_id: spec.msg_id,
            thread_root: spec.thread_root,
            auto_hops: spec.auto_hops,
            session_id,
            final_text,
            stats: final_stats,
            error,
        });
    });
    Ok(TurnHandle {
        pid,
        steer: steer_tx,
    })
}

/// Spawns one agent turn and forwards every `RunnerEvent` tagged with
/// `spec.channel_id`, enabling concurrent multi-channel execution.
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

/// Runs one `agy` turn over ACP (`agy acp`), supporting `session/resume`,
/// `session/set_mode("accept-edits")`, live streaming updates, and interactive
/// `session/request_permission` approval callbacks in `#tangent`.
fn run_agy_acp_loop(
    spec: TurnSpec,
    mut child: std::process::Child,
    mut stdin: Option<ChildStdin>,
    stdout: Option<std::process::ChildStdout>,
    err_handle: std::thread::JoinHandle<String>,
    tx: Sender<RunnerEvent>,
) {
    let started = Instant::now();
    let cwd = spec_cwd(&spec);
    let mut always_allowed = spec.always_allowed_tools.clone();
    let session_options =
        options::plan_launch(spec.kind, &spec.command, true, &spec.options).session;
    let mut session_id = spec.session_id.clone();
    let mut final_stats: Option<TurnStats> = None;
    let mut error: Option<String> = None;

    let Some(ref mut sin) = stdin else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = tx.send(RunnerEvent::Finished {
            member: spec.member,
            msg_id: spec.msg_id,
            thread_root: spec.thread_root,
            auto_hops: spec.auto_hops,
            session_id,
            final_text: None,
            stats: None,
            error: Some("missing stdin pipe for agy acp".into()),
        });
        return;
    };

    let init = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": 1, "clientCapabilities": {} }
    });
    let _ = write_json_line(sin, &init);

    let mut prompt_sent = false;
    let mut tried_resume = false;
    let mut plan_tool_ids: HashSet<String> = HashSet::new();
    let mut denied_tool: Option<String> = None;
    let mut stop_reason: Option<String> = None;
    let mut emitted_text = false;
    let mut last_context_usage: Option<(u64, u64)> = None;

    if let Some(out) = stdout {
        let mut reader = BufReader::new(out);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
                        continue;
                    };
                    // 1. Incoming server-to-client request: permission prompt or interactive question!
                    if matches!(
                        v.get("method").and_then(|m| m.as_str()),
                        Some("ask_question" | "session/ask_question" | "elicitation/create")
                    ) && v.get("id").is_some()
                    {
                        let rpc_id = v.get("id").cloned().unwrap_or(serde_json::Value::Null);
                        let questions = parse_ask_user_questions(&v["params"]);
                        let resp = if questions.is_empty() {
                            serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": rpc_id,
                                "result": { "cancelled": true }
                            })
                        } else {
                            let (q_tx, q_rx) = mpsc::channel();
                            let _ = tx.send(RunnerEvent::QuestionRequest(QuestionRequest {
                                member: spec.member.clone(),
                                thread_root: spec.thread_root,
                                questions,
                                reply: q_tx,
                                handoff: None,
                            }));
                            match q_rx.recv().unwrap_or(QuestionReply::Dismiss) {
                                QuestionReply::Answers(answers) => serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": rpc_id,
                                    "result": { "answers": answers }
                                }),
                                QuestionReply::Dismiss => serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": rpc_id,
                                    "result": { "cancelled": true }
                                }),
                            }
                        };
                        let _ = write_json_line(sin, &resp);
                        continue;
                    }
                    if v.get("method").and_then(|m| m.as_str())
                        == Some("session/request_permission")
                    {
                        let rpc_id = v.get("id").cloned().unwrap_or(serde_json::Value::Null);
                        let params = &v["params"];
                        let tc = &params["toolCall"];
                        let tool_name = tc["name"].as_str().unwrap_or("tool").to_string();
                        let tc_args = acp_tool_args(tc);
                        let options = params["options"].as_array().cloned().unwrap_or_default();
                        if is_acp_question_request(&tool_name, tc_args) {
                            let questions = parse_acp_questions(tc, tc_args, &options);
                            if !questions.is_empty() {
                                let (q_tx, q_rx) = mpsc::channel();
                                let _ = tx.send(RunnerEvent::QuestionRequest(QuestionRequest {
                                    member: spec.member.clone(),
                                    thread_root: spec.thread_root,
                                    questions,
                                    reply: q_tx,
                                    handoff: None,
                                }));
                                let reply = q_rx.recv().unwrap_or(QuestionReply::Dismiss);
                                let resp = build_acp_question_response(&rpc_id, &options, reply);
                                let _ = write_json_line(sin, &resp);
                                continue;
                            }
                        }
                        let summary = permission_detail(tc_args);
                        let summary = if summary.is_empty() {
                            tc["title"].as_str().unwrap_or("").to_string()
                        } else {
                            summary
                        };
                        let reason = tc_args["toolSummary"]
                            .as_str()
                            .or_else(|| tc["title"].as_str())
                            .unwrap_or("")
                            .to_string();
                        let allow_id = options
                            .iter()
                            .find(|o| {
                                o["kind"].as_str() == Some("allow_once")
                                    || o["optionId"].as_str() == Some("allow")
                            })
                            .and_then(|o| o["optionId"].as_str())
                            .unwrap_or("allow")
                            .to_string();
                        let always_id = options
                            .iter()
                            .find(|o| o["kind"].as_str() == Some("allow_always"))
                            .and_then(|o| o["optionId"].as_str())
                            .map(str::to_string);
                        let deny_id = options
                            .iter()
                            .find(|o| {
                                o["kind"].as_str().is_some_and(|k| k.contains("reject"))
                                    || o["optionId"].as_str() == Some("deny")
                            })
                            .and_then(|o| o["optionId"].as_str())
                            .unwrap_or("deny")
                            .to_string();

                        let chosen = match evaluate_permission(
                            spec.can_write,
                            spec.thread_root.is_some(),
                            spec.permission_policy,
                            &tool_name,
                            tc_args,
                            &cwd,
                            &always_allowed,
                        ) {
                            PermissionOutcome::Deny(why) => {
                                denied_tool = Some(format!("{tool_name} ({why})"));
                                deny_id
                            }
                            PermissionOutcome::Allow => allow_id,
                            PermissionOutcome::Prompt => {
                                let (dec_tx, dec_rx) = mpsc::channel();
                                let allow_always = always_id.is_some()
                                    && (spec.can_write || !is_shell_tool(&tool_name));
                                let _ =
                                    tx.send(RunnerEvent::PermissionRequest(PermissionRequest {
                                        member: spec.member.clone(),
                                        thread_root: spec.thread_root,
                                        tool_name: tool_name.clone(),
                                        summary,
                                        reason,
                                        can_always: allow_always,
                                        reply: dec_tx,
                                    }));
                                let decision = dec_rx.recv().unwrap_or(PermissionDecision::Deny);
                                match decision {
                                    PermissionDecision::Allow => allow_id,
                                    PermissionDecision::Always if allow_always => {
                                        // Takes effect for the rest of this turn too,
                                        // not just from the next turn's spec.
                                        always_allowed.insert(tool_name);
                                        always_id.unwrap_or(allow_id)
                                    }
                                    PermissionDecision::Always => allow_id,
                                    PermissionDecision::Deny => {
                                        denied_tool = Some(tool_name);
                                        deny_id
                                    }
                                }
                            }
                        };
                        let resp = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": {
                                "outcome": {
                                    "outcome": "selected",
                                    "optionId": chosen,
                                }
                            }
                        });
                        let _ = write_json_line(sin, &resp);
                        continue;
                    }

                    // 2. Streaming notifications: session/update
                    if v.get("method").and_then(|m| m.as_str()) == Some("session/update") {
                        let u = &v["params"]["update"];
                        match u["sessionUpdate"].as_str().unwrap_or("") {
                            "agent_message_chunk" => {
                                if let Some(t) = u["content"]["text"].as_str()
                                    && !t.is_empty()
                                {
                                    if !t.trim().is_empty() {
                                        emitted_text = true;
                                    }
                                    let _ = tx.send(RunnerEvent::Chunk {
                                        msg_id: spec.msg_id,
                                        text: t.to_string(),
                                    });
                                }
                            }
                            "available_commands_update" => {
                                let cmds =
                                    options::parse_acp_available_commands(&u["availableCommands"]);
                                options::store_native_commands(spec.kind, &spec.command, cmds);
                            }
                            "agent_thought_chunk" => {
                                let text = u["content"]["text"]
                                    .as_str()
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string);
                                let _ = tx.send(RunnerEvent::Thinking {
                                    member: spec.member.clone(),
                                    msg_id: spec.msg_id,
                                    text,
                                    tokens: None,
                                });
                            }
                            "plan" => {
                                let arr = u["entries"].as_array().or_else(|| u["steps"].as_array());
                                if let Some(arr) = arr {
                                    let entries = parse_plan_array(arr);
                                    if !entries.is_empty() {
                                        let _ = tx.send(RunnerEvent::Plan {
                                            member: spec.member.clone(),
                                            msg_id: spec.msg_id,
                                            replace: true,
                                            entries,
                                        });
                                    }
                                }
                            }
                            "tool_call" | "tool_call_update" => {
                                let id = u["toolCallId"].as_str().unwrap_or("").to_string();
                                let parent_id = u["parentToolCallId"]
                                    .as_str()
                                    .or_else(|| {
                                        u["_meta"]["antigravity"]["parentToolCallId"].as_str()
                                    })
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string);
                                let name = u["name"].as_str().unwrap_or("tool").to_string();
                                let raw_args = acp_tool_args(u);
                                if is_plan_tool_name(&name) || plan_tool_ids.contains(&id) {
                                    if parent_id.is_some() {
                                        continue;
                                    }
                                    if !id.is_empty() {
                                        plan_tool_ids.insert(id);
                                    }
                                    if let Some((replace, entries)) =
                                        extract_plan_from_tool(&name, raw_args)
                                    {
                                        let _ = tx.send(RunnerEvent::Plan {
                                            member: spec.member.clone(),
                                            msg_id: spec.msg_id,
                                            replace,
                                            entries,
                                        });
                                    }
                                    continue;
                                }
                                let summary = {
                                    let s = summarize_params(raw_args);
                                    if s.is_empty() {
                                        u["title"].as_str().unwrap_or("").to_string()
                                    } else {
                                        s
                                    }
                                };
                                let input = format_tool_input(raw_args);
                                let status = u["status"].as_str().unwrap_or("in_progress");
                                if status == "completed" || status == "failed" || status == "error"
                                {
                                    let raw_out = u["rawOutput"]["output"]
                                        .as_str()
                                        .or_else(|| u["rawOutput"].as_str())
                                        .or_else(|| u["content"][0]["content"]["text"].as_str())
                                        .and_then(cap_tool_output);
                                    let _ = tx.send(RunnerEvent::ToolDone {
                                        member: spec.member.clone(),
                                        msg_id: spec.msg_id,
                                        id,
                                        parent_id,
                                        name,
                                        summary,
                                        output: raw_out,
                                        is_error: status != "completed",
                                        duration_ms: None,
                                    });
                                } else {
                                    let _ = tx.send(RunnerEvent::ToolStart {
                                        member: spec.member.clone(),
                                        msg_id: spec.msg_id,
                                        id,
                                        parent_id,
                                        name,
                                        summary,
                                        input,
                                    });
                                }
                            }
                            "usage_update" => {
                                if let (Some(used), Some(size)) =
                                    (u["used"].as_u64(), u["size"].as_u64())
                                    && size > 0
                                {
                                    last_context_usage = Some((used, size));
                                    let _ = tx.send(RunnerEvent::ContextUsage {
                                        member: spec.member.clone(),
                                        thread_root: spec.thread_root,
                                        used,
                                        limit: (size.saturating_mul(4) / 5).max(1),
                                    });
                                }
                                let tu = &u["_meta"]["antigravity"]["turnUsage"];
                                if tu.is_object() {
                                    final_stats = Some(TurnStats {
                                        duration_ms: started.elapsed().as_millis() as u64,
                                        input_tokens: tu["inputTokens"].as_u64().unwrap_or(0),
                                        output_tokens: tu["outputTokens"].as_u64().unwrap_or(0),
                                        cache_read_tokens: tu["cachedReadTokens"]
                                            .as_u64()
                                            .unwrap_or(0),
                                        thinking_tokens: tu["thoughtTokens"].as_u64().unwrap_or(0),
                                        cost_usd: None,
                                    });
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }

                    // 3. Responses to our client RPCs
                    match v.get("id").and_then(|x| x.as_u64()) {
                        Some(1) => {
                            if let Some(ref sid) = session_id {
                                tried_resume = true;
                                let req = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 2,
                                    "method": "session/resume",
                                    "params": {
                                        "sessionId": sid,
                                        "cwd": cwd,
                                        "mcpServers": []
                                    }
                                });
                                let _ = write_json_line(sin, &req);
                            } else {
                                let req = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 2,
                                    "method": "session/new",
                                    "params": { "cwd": cwd, "mcpServers": [] }
                                });
                                let _ = write_json_line(sin, &req);
                            }
                        }
                        Some(2) => {
                            if v.get("error").is_some() && tried_resume {
                                tried_resume = false;
                                session_id = None;
                                let req = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 2,
                                    "method": "session/new",
                                    "params": { "cwd": cwd, "mcpServers": [] }
                                });
                                let _ = write_json_line(sin, &req);
                                continue;
                            }
                            if let Some(err) = v.get("error") {
                                error = Some(
                                    err["message"]
                                        .as_str()
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or("agy acp session failed")
                                        .to_string(),
                                );
                                break;
                            }
                            options::store_session(
                                &spec.command,
                                options::parse_acp_config_options(&v["result"]["configOptions"]),
                            );
                            if let Some(sid) =
                                v["result"]["sessionId"].as_str().filter(|s| !s.is_empty())
                            {
                                session_id = Some(sid.to_string());
                                let _ = tx.send(RunnerEvent::Session {
                                    member: spec.member.clone(),
                                    thread_root: spec.thread_root,
                                    session_id: sid.to_string(),
                                });
                            }
                            let Some(ref sid) = session_id else {
                                error = Some("agy acp returned no sessionId".into());
                                break;
                            };
                            let mode_id = agy_acp_mode_id(spec.can_write, spec.permission_policy);
                            let set_mode = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": 3,
                                "method": "session/set_mode",
                                "params": { "sessionId": sid, "modeId": mode_id }
                            });
                            let _ = write_json_line(sin, &set_mode);
                            if !spec.model.is_empty() {
                                let set_model = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 4,
                                    "method": "session/set_config_option",
                                    "params": {
                                        "sessionId": sid,
                                        "configId": "model",
                                        "value": spec.model,
                                    }
                                });
                                let _ = write_json_line(sin, &set_model);
                            }
                            for (i, (id, value)) in session_options.iter().enumerate() {
                                let req = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": OPTION_RPC_BASE + i as u64,
                                    "method": "session/set_config_option",
                                    "params": { "sessionId": sid, "configId": id, "value": value }
                                });
                                let _ = write_json_line(sin, &req);
                            }
                            prompt_sent = true;
                            let prompt = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": 5,
                                "method": "session/prompt",
                                "params": {
                                    "sessionId": sid,
                                    "prompt": [{ "type": "text", "text": spec.prompt }]
                                }
                            });
                            let _ = write_json_line(sin, &prompt);
                        }
                        Some(5) => {
                            if let Some(err) = v.get("error") {
                                error = Some(
                                    err["message"]
                                        .as_str()
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or("agy acp prompt failed")
                                        .to_string(),
                                );
                            } else {
                                stop_reason = v["result"]["stopReason"]
                                    .as_str()
                                    .filter(|s| !s.trim().is_empty())
                                    .map(str::to_string);
                                let u = &v["result"]["usage"];
                                if u.is_object() {
                                    final_stats = Some(TurnStats {
                                        duration_ms: started.elapsed().as_millis() as u64,
                                        input_tokens: u["inputTokens"].as_u64().unwrap_or(0),
                                        output_tokens: u["outputTokens"].as_u64().unwrap_or(0),
                                        cache_read_tokens: u["cachedReadTokens"]
                                            .as_u64()
                                            .unwrap_or(0),
                                        thinking_tokens: u["thoughtTokens"].as_u64().unwrap_or(0),
                                        cost_usd: None,
                                    });
                                }
                            }
                            break;
                        }
                        Some(n) if n >= OPTION_RPC_BASE => {
                            if let (Some(err), Some((id, value))) = (
                                v.get("error"),
                                session_options.get((n - OPTION_RPC_BASE) as usize),
                            ) {
                                let why = err["message"].as_str().unwrap_or("rejected");
                                let _ = tx.send(RunnerEvent::Notice {
                                    text: format!(
                                        "@{} ignored option `{id}={value}`: {why} (see /opt {})",
                                        spec.member, spec.member
                                    ),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    drop(stdin);
    let _ = child.kill();
    let status = child.wait();
    let err_out = err_handle.join().unwrap_or_default();
    if error.is_none() && !prompt_sent {
        let first = err_out
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim();
        error = Some(if first.is_empty() {
            match status {
                Ok(st) => format!("agy acp exited early ({st})"),
                Err(e) => e.to_string(),
            }
        } else {
            first.to_string()
        });
    }
    let final_text = if error.is_some() {
        None
    } else if let Some(ref tool) = denied_tool {
        Some(format!("[stopped: permission denied for {tool}]"))
    } else if let Some(ref reason) = stop_reason
        && !matches!(
            reason.as_str(),
            "end_turn" | "endTurn" | "completed" | "stop"
        )
    {
        Some(format!("[stopped: {reason}]"))
    } else if !emitted_text && let Some(cmd) = native_slash_command_name(&spec.prompt) {
        Some(format_silent_slash_result(cmd, last_context_usage))
    } else {
        None
    };
    let _ = tx.send(RunnerEvent::Finished {
        member: spec.member,
        msg_id: spec.msg_id,
        thread_root: spec.thread_root,
        auto_hops: spec.auto_hops,
        session_id,
        final_text,
        stats: final_stats,
        error,
    });
}

fn codex_command_string(v: &serde_json::Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(arr) = v.as_array() {
        return arr
            .iter()
            .filter_map(|x| x.as_str())
            .collect::<Vec<_>>()
            .join(" ");
    }
    String::new()
}

struct CodexToolItem {
    name: String,
    summary: String,
    input: Option<String>,
    output: Option<String>,
    is_error: bool,
    duration_ms: Option<u64>,
}

/// Maps a Codex `ThreadItem` (from `item/started` or `item/completed`) into a
/// normalized tool start/done payload.
fn parse_codex_tool_item(item: &serde_json::Value) -> Option<CodexToolItem> {
    let kind = item["type"].as_str().unwrap_or("");
    let status = item["status"].as_str().unwrap_or("");
    let failed = matches!(status, "failed" | "declined" | "error");
    match kind {
        "commandExecution" => {
            let cmd = codex_command_string(&item["command"]);
            let summary = crate::util::quote(&cmd, 52);
            let input = (!cmd.trim().is_empty()).then(|| format!("command: {cmd}"));
            let output = item["aggregatedOutput"].as_str().and_then(cap_tool_output);
            let exit_err = item["exitCode"].as_i64().is_some_and(|c| c != 0);
            let duration_ms = item["durationMs"].as_u64();
            Some(CodexToolItem {
                name: "Bash".into(),
                summary,
                input,
                output,
                is_error: failed || exit_err,
                duration_ms,
            })
        }
        "fileChange" => {
            let paths: Vec<String> = item["changes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    c["path"]
                        .as_str()
                        .or_else(|| c["file"].as_str())
                        .map(shorten_path)
                })
                .collect();
            let summary = match paths.as_slice() {
                [] => String::new(),
                [one] => one.clone(),
                [first, rest @ ..] => format!("{first} (+{} more)", rest.len()),
            };
            let input = (!paths.is_empty()).then(|| paths.join("\n"));
            Some(CodexToolItem {
                name: "Edit".into(),
                summary,
                input,
                output: None,
                is_error: failed,
                duration_ms: None,
            })
        }
        "mcpToolCall" => {
            let name = item["tool"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("mcp")
                .to_string();
            let summary = summarize_params(&item["arguments"]);
            let input = format_tool_input(&item["arguments"]);
            let output = item["error"]["message"]
                .as_str()
                .or_else(|| item["result"]["text"].as_str())
                .or_else(|| item["result"].as_str())
                .and_then(cap_tool_output);
            let is_error = failed || !item["error"].is_null();
            let duration_ms = item["durationMs"].as_u64();
            Some(CodexToolItem {
                name,
                summary,
                input,
                output,
                is_error,
                duration_ms,
            })
        }
        "webSearch" => {
            let q = item["query"].as_str().unwrap_or("");
            let summary = crate::util::quote(q, 52);
            let input = (!q.is_empty()).then(|| format!("query: {q}"));
            Some(CodexToolItem {
                name: "WebSearch".into(),
                summary,
                input,
                output: None,
                is_error: failed,
                duration_ms: None,
            })
        }
        "collabAgentToolCall" => {
            let prompt = item["prompt"].as_str().unwrap_or("");
            let summary = crate::util::quote(prompt, 52);
            let input = (!prompt.is_empty()).then(|| format!("prompt: {prompt}"));
            Some(CodexToolItem {
                name: "Agent".into(),
                summary,
                input,
                output: None,
                is_error: failed,
                duration_ms: None,
            })
        }
        "imageView" => {
            let path = item["path"].as_str().unwrap_or("");
            Some(CodexToolItem {
                name: "Read".into(),
                summary: shorten_path(path),
                input: (!path.is_empty()).then(|| format!("path: {path}")),
                output: None,
                is_error: failed,
                duration_ms: None,
            })
        }
        _ => None,
    }
}

/// Runs one ChatGPT / Codex turn over `codex app-server --stdio`, supporting
/// session start/resume/fork, live mid-turn steering (`turn/steer`), streaming
/// deltas/reasoning/tools/plans, interactive permission & question cards, and
/// live context-usage updates.
fn run_codex_app_server_loop(
    spec: TurnSpec,
    mut child: std::process::Child,
    stdin: Option<ChildStdin>,
    stdout: Option<std::process::ChildStdout>,
    steer_rx: Option<mpsc::Receiver<String>>,
    err_handle: std::thread::JoinHandle<String>,
    tx: Sender<RunnerEvent>,
) {
    let started = Instant::now();
    let cwd = spec_cwd(&spec);
    let mut always_allowed = spec.always_allowed_tools.clone();
    let mut session_id = spec.session_id.clone();
    let mut final_stats: Option<TurnStats> = None;
    let mut error: Option<String> = None;
    let is_compact_turn = spec.prompt.trim() == "/compact";

    if stdin.is_none() {
        let _ = child.kill();
        let _ = child.wait();
        let _ = tx.send(RunnerEvent::Finished {
            member: spec.member,
            msg_id: spec.msg_id,
            thread_root: spec.thread_root,
            auto_hops: spec.auto_hops,
            session_id,
            final_text: None,
            stats: None,
            error: Some("missing stdin pipe for codex app-server".into()),
        });
        return;
    }

    let shared_stdin = Arc::new(Mutex::new(stdin));
    #[derive(Default)]
    struct CodexSteerState {
        active: Option<(String, String)>,
        queued: Vec<String>,
        next_id: u64,
    }
    let steer_state = Arc::new(Mutex::new(CodexSteerState {
        active: None,
        queued: Vec::new(),
        next_id: 1000,
    }));
    let send_codex_steer = |stdin_arc: &Arc<Mutex<Option<ChildStdin>>>,
                            tid: &str,
                            turn_id: &str,
                            rpc_id: u64,
                            text: &str|
     -> bool {
        let Ok(mut guard) = stdin_arc.lock() else {
            return false;
        };
        let Some(sin) = guard.as_mut() else {
            return false;
        };
        let req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "method": "turn/steer",
            "params": {
                "threadId": tid,
                "expectedTurnId": turn_id,
                "input": [{ "type": "text", "text": text }]
            }
        });
        write_json_line(sin, &req)
    };
    if let Some(rx_s) = steer_rx {
        let steer_stdin = Arc::clone(&shared_stdin);
        let steer_st = Arc::clone(&steer_state);
        std::thread::spawn(move || {
            while let Ok(text) = rx_s.recv() {
                let target = {
                    let Ok(mut g) = steer_st.lock() else {
                        break;
                    };
                    if let Some((tid, turn_id)) = g.active.clone() {
                        let id = g.next_id;
                        g.next_id += 1;
                        Some((tid, turn_id, id))
                    } else {
                        g.queued.push(text);
                        continue;
                    }
                };
                if let Some((tid, turn_id, id)) = target
                    && !send_codex_steer(&steer_stdin, &tid, &turn_id, id, &text)
                {
                    break;
                }
            }
        });
    }

    let write_req = |val: &serde_json::Value| {
        if let Ok(mut guard) = shared_stdin.lock()
            && let Some(sin) = guard.as_mut()
        {
            let _ = write_json_line(sin, val);
        }
    };

    let sandbox = if !spec.can_write {
        "read-only"
    } else if spec.permission_policy == PermissionPolicy::Yolo {
        "danger-full-access"
    } else {
        "workspace-write"
    };
    let approval_policy = if !spec.can_write || spec.permission_policy == PermissionPolicy::Yolo {
        "never"
    } else {
        "on-request"
    };

    let build_thread_params = |tid: Option<&str>| -> serde_json::Value {
        let mut obj = serde_json::Map::new();
        if let Some(t) = tid {
            obj.insert("threadId".into(), serde_json::json!(t));
        }
        obj.insert("cwd".into(), serde_json::json!(cwd));
        obj.insert("sandbox".into(), serde_json::json!(sandbox));
        obj.insert("approvalPolicy".into(), serde_json::json!(approval_policy));
        if !spec.model.is_empty() {
            obj.insert("model".into(), serde_json::json!(spec.model));
        }
        serde_json::Value::Object(obj)
    };

    write_req(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "clientInfo": { "name": "tangent", "version": env!("CARGO_PKG_VERSION") } }
    }));

    let mut prompt_sent = false;
    let mut turn_active = false;
    let mut tried_resume = false;
    let mut resume_fell_back = false;
    let mut denied_tool: Option<String> = None;
    let mut stop_reason: Option<String> = None;
    let mut emitted_text = false;
    let mut last_context_usage: Option<(u64, u64)> = None;
    let mut prev_codex_total: Option<(u64, u64, u64, u64)> = None;
    let mut turn_codex_totals: (u64, u64, u64, u64) = (0, 0, 0, 0);

    if let Some(out) = stdout {
        let mut reader = BufReader::new(out);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
                        continue;
                    };
                    let method = v.get("method").and_then(|m| m.as_str());
                    let rpc_id = v.get("id").cloned();

                    // 1. Server-to-client requests (approvals & user questions).
                    if let (Some(meth), Some(id_val)) = (method, rpc_id.as_ref()) {
                        match meth {
                            "item/commandExecution/requestApproval" => {
                                let params = &v["params"];
                                let cmd_str = codex_command_string(&params["command"]);
                                let reason = params["reason"].as_str().unwrap_or("").to_string();
                                let input_val = serde_json::json!({ "command": cmd_str });
                                let decision = match evaluate_permission(
                                    spec.can_write,
                                    spec.thread_root.is_some(),
                                    spec.permission_policy,
                                    "Bash",
                                    &input_val,
                                    &cwd,
                                    &always_allowed,
                                ) {
                                    PermissionOutcome::Deny(why) => {
                                        denied_tool = Some(format!("Bash ({why})"));
                                        "decline"
                                    }
                                    PermissionOutcome::Allow => "accept",
                                    PermissionOutcome::Prompt => {
                                        let (dec_tx, dec_rx) = mpsc::channel();
                                        let allow_always = spec.can_write;
                                        let _ = tx.send(RunnerEvent::PermissionRequest(
                                            PermissionRequest {
                                                member: spec.member.clone(),
                                                thread_root: spec.thread_root,
                                                tool_name: "Bash".into(),
                                                summary: permission_detail(&input_val),
                                                reason,
                                                can_always: allow_always,
                                                reply: dec_tx,
                                            },
                                        ));
                                        match dec_rx.recv().unwrap_or(PermissionDecision::Deny) {
                                            PermissionDecision::Allow => "accept",
                                            PermissionDecision::Always if allow_always => {
                                                always_allowed.insert("Bash".into());
                                                "acceptForSession"
                                            }
                                            PermissionDecision::Always => "accept",
                                            PermissionDecision::Deny => {
                                                denied_tool = Some("Bash".into());
                                                "decline"
                                            }
                                        }
                                    }
                                };
                                write_req(&serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id_val,
                                    "result": { "decision": decision }
                                }));
                                continue;
                            }
                            "item/fileChange/requestApproval" => {
                                let params = &v["params"];
                                let grant_root =
                                    params["grantRoot"].as_str().unwrap_or("").to_string();
                                let reason = params["reason"].as_str().unwrap_or("").to_string();
                                let input_val = serde_json::json!({ "path": grant_root });
                                let decision = match evaluate_permission(
                                    spec.can_write,
                                    spec.thread_root.is_some(),
                                    spec.permission_policy,
                                    "Edit",
                                    &input_val,
                                    &cwd,
                                    &always_allowed,
                                ) {
                                    PermissionOutcome::Deny(why) => {
                                        denied_tool = Some(format!("Edit ({why})"));
                                        "decline"
                                    }
                                    PermissionOutcome::Allow => "accept",
                                    PermissionOutcome::Prompt => {
                                        let (dec_tx, dec_rx) = mpsc::channel();
                                        let _ = tx.send(RunnerEvent::PermissionRequest(
                                            PermissionRequest {
                                                member: spec.member.clone(),
                                                thread_root: spec.thread_root,
                                                tool_name: "Edit".into(),
                                                summary: grant_root,
                                                reason,
                                                can_always: spec.can_write,
                                                reply: dec_tx,
                                            },
                                        ));
                                        match dec_rx.recv().unwrap_or(PermissionDecision::Deny) {
                                            PermissionDecision::Allow => "accept",
                                            PermissionDecision::Always if spec.can_write => {
                                                always_allowed.insert("Edit".into());
                                                "acceptForSession"
                                            }
                                            PermissionDecision::Always => "accept",
                                            PermissionDecision::Deny => {
                                                denied_tool = Some("Edit".into());
                                                "decline"
                                            }
                                        }
                                    }
                                };
                                write_req(&serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id_val,
                                    "result": { "decision": decision }
                                }));
                                continue;
                            }
                            "item/tool/requestUserInput" => {
                                let params = &v["params"];
                                let mut id_by_q: Vec<(String, String)> = Vec::new();
                                let mut questions: Vec<QuestionItem> = Vec::new();
                                for qv in params["questions"].as_array().into_iter().flatten() {
                                    let qid = qv["id"].as_str().unwrap_or("").to_string();
                                    let qtext = qv["question"].as_str().unwrap_or("").to_string();
                                    if qtext.is_empty() {
                                        continue;
                                    }
                                    let header = qv["header"].as_str().unwrap_or("").to_string();
                                    let opts: Vec<QuestionOption> = qv["options"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .filter_map(|o| {
                                            let label = o["label"].as_str()?.trim().to_string();
                                            if label.is_empty() {
                                                return None;
                                            }
                                            Some(QuestionOption {
                                                label,
                                                description: o["description"]
                                                    .as_str()
                                                    .unwrap_or("")
                                                    .to_string(),
                                            })
                                        })
                                        .collect();
                                    id_by_q.push((qid, qtext.clone()));
                                    questions.push(QuestionItem {
                                        header,
                                        question: qtext,
                                        multi_select: false,
                                        options: opts,
                                    });
                                }
                                let mut answers_obj = serde_json::Map::new();
                                if !questions.is_empty() {
                                    let (q_tx, q_rx) = mpsc::channel();
                                    let _ =
                                        tx.send(RunnerEvent::QuestionRequest(QuestionRequest {
                                            member: spec.member.clone(),
                                            thread_root: spec.thread_root,
                                            questions,
                                            reply: q_tx,
                                            handoff: None,
                                        }));
                                    if let QuestionReply::Answers(ans_map) =
                                        q_rx.recv().unwrap_or(QuestionReply::Dismiss)
                                    {
                                        for (qid, qtext) in id_by_q {
                                            if let Some(ans) = ans_map.get(&qtext) {
                                                answers_obj.insert(
                                                    qid,
                                                    serde_json::json!({ "answers": [ans] }),
                                                );
                                            }
                                        }
                                    }
                                }
                                write_req(&serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id_val,
                                    "result": { "answers": answers_obj }
                                }));
                                continue;
                            }
                            _ => {
                                write_req(&serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id_val,
                                    "error": { "code": -32601, "message": format!("unsupported method {meth}") }
                                }));
                                continue;
                            }
                        }
                    }

                    // 2. Streaming server notifications.
                    if let Some(meth) = method {
                        let p = &v["params"];
                        match meth {
                            "item/agentMessage/delta" => {
                                if let Some(d) = p["delta"].as_str()
                                    && !d.is_empty()
                                {
                                    if !d.trim().is_empty() {
                                        emitted_text = true;
                                    }
                                    let _ = tx.send(RunnerEvent::Chunk {
                                        msg_id: spec.msg_id,
                                        text: d.to_string(),
                                    });
                                }
                            }
                            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                                if let Some(d) = p["delta"].as_str()
                                    && !d.is_empty()
                                {
                                    let _ = tx.send(RunnerEvent::Thinking {
                                        member: spec.member.clone(),
                                        msg_id: spec.msg_id,
                                        text: Some(d.to_string()),
                                        tokens: None,
                                    });
                                }
                            }
                            "item/started" => {
                                let item = &p["item"];
                                let id = item["id"].as_str().unwrap_or("").to_string();
                                if let Some(t) = parse_codex_tool_item(item) {
                                    let _ = tx.send(RunnerEvent::ToolStart {
                                        member: spec.member.clone(),
                                        msg_id: spec.msg_id,
                                        id,
                                        parent_id: None,
                                        name: t.name,
                                        summary: t.summary,
                                        input: t.input,
                                    });
                                }
                            }
                            "item/completed" => {
                                let item = &p["item"];
                                let id = item["id"].as_str().unwrap_or("").to_string();
                                if item["type"].as_str() == Some("agentMessage") {
                                    if !emitted_text
                                        && let Some(t) = item["text"].as_str()
                                        && !t.trim().is_empty()
                                    {
                                        emitted_text = true;
                                        let _ = tx.send(RunnerEvent::Chunk {
                                            msg_id: spec.msg_id,
                                            text: t.to_string(),
                                        });
                                    }
                                } else if let Some(t) = parse_codex_tool_item(item) {
                                    let _ = tx.send(RunnerEvent::ToolDone {
                                        member: spec.member.clone(),
                                        msg_id: spec.msg_id,
                                        id,
                                        parent_id: None,
                                        name: t.name,
                                        summary: t.summary,
                                        output: t.output,
                                        is_error: t.is_error,
                                        duration_ms: t.duration_ms,
                                    });
                                }
                            }
                            "turn/plan/updated" => {
                                let entries: Vec<PlanEntry> = p["plan"]
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(|s| {
                                        let title = s["step"].as_str()?.trim().to_string();
                                        if title.is_empty() {
                                            return None;
                                        }
                                        let status = match s["status"].as_str().unwrap_or("pending")
                                        {
                                            "inProgress" => PlanStatus::InProgress,
                                            "completed" => PlanStatus::Done,
                                            other => PlanStatus::parse(other),
                                        };
                                        Some(PlanEntry {
                                            id: None,
                                            title,
                                            status,
                                        })
                                    })
                                    .collect();
                                if !entries.is_empty() {
                                    let _ = tx.send(RunnerEvent::Plan {
                                        member: spec.member.clone(),
                                        msg_id: spec.msg_id,
                                        replace: true,
                                        entries,
                                    });
                                }
                            }
                            "thread/tokenUsage/updated" => {
                                let tu = &p["tokenUsage"];
                                let window = tu["modelContextWindow"].as_u64().unwrap_or(0);
                                let last = &tu["last"];
                                let used = last["totalTokens"].as_u64().unwrap_or_else(|| {
                                    last["inputTokens"].as_u64().unwrap_or(0)
                                        + last["cachedInputTokens"].as_u64().unwrap_or(0)
                                        + last["outputTokens"].as_u64().unwrap_or(0)
                                });
                                if window > 0 && used > 0 {
                                    last_context_usage = Some((used, window));
                                    let _ = tx.send(RunnerEvent::ContextUsage {
                                        member: spec.member.clone(),
                                        thread_root: spec.thread_root,
                                        used,
                                        limit: (window.saturating_mul(4) / 5).max(1),
                                    });
                                }
                                let tot = &tu["total"];
                                if tot.is_object() {
                                    let cur = (
                                        tot["inputTokens"].as_u64().unwrap_or(0),
                                        tot["outputTokens"].as_u64().unwrap_or(0),
                                        tot["cachedInputTokens"].as_u64().unwrap_or(0),
                                        tot["reasoningOutputTokens"].as_u64().unwrap_or(0),
                                    );
                                    if !turn_active {
                                        // Baseline emitted during thread/start or thread/resume before our turn.
                                        prev_codex_total = Some(cur);
                                    } else if prev_codex_total != Some(cur) {
                                        let step_delta = if let Some(prev) = prev_codex_total {
                                            (
                                                cur.0.saturating_sub(prev.0),
                                                cur.1.saturating_sub(prev.1),
                                                cur.2.saturating_sub(prev.2),
                                                cur.3.saturating_sub(prev.3),
                                            )
                                        } else if last.is_object()
                                            && (last["inputTokens"].as_u64().unwrap_or(0) > 0
                                                || last["outputTokens"].as_u64().unwrap_or(0) > 0)
                                        {
                                            (
                                                last["inputTokens"].as_u64().unwrap_or(0),
                                                last["outputTokens"].as_u64().unwrap_or(0),
                                                last["cachedInputTokens"].as_u64().unwrap_or(0),
                                                last["reasoningOutputTokens"].as_u64().unwrap_or(0),
                                            )
                                        } else {
                                            cur
                                        };
                                        prev_codex_total = Some(cur);
                                        turn_codex_totals = (
                                            turn_codex_totals.0.saturating_add(step_delta.0),
                                            turn_codex_totals.1.saturating_add(step_delta.1),
                                            turn_codex_totals.2.saturating_add(step_delta.2),
                                            turn_codex_totals.3.saturating_add(step_delta.3),
                                        );
                                        final_stats = Some(TurnStats {
                                            duration_ms: started.elapsed().as_millis() as u64,
                                            input_tokens: turn_codex_totals.0,
                                            output_tokens: turn_codex_totals.1,
                                            cache_read_tokens: turn_codex_totals.2,
                                            thinking_tokens: turn_codex_totals.3,
                                            cost_usd: None,
                                        });
                                    }
                                }
                            }
                            "turn/started" => {
                                turn_active = true;
                                if let (Some(tid), Some(turn_id)) = (
                                    session_id.as_ref(),
                                    p["turn"]["id"].as_str().filter(|s| !s.is_empty()),
                                ) {
                                    let to_flush: Vec<(u64, String)> =
                                        if let Ok(mut g) = steer_state.lock() {
                                            g.active = Some((tid.clone(), turn_id.to_string()));
                                            std::mem::take(&mut g.queued)
                                                .into_iter()
                                                .map(|text| {
                                                    let id = g.next_id;
                                                    g.next_id += 1;
                                                    (id, text)
                                                })
                                                .collect()
                                        } else {
                                            Vec::new()
                                        };
                                    for (id, text) in to_flush {
                                        let _ = send_codex_steer(
                                            &shared_stdin,
                                            tid,
                                            turn_id,
                                            id,
                                            &text,
                                        );
                                    }
                                }
                            }
                            "thread/compacted" => {
                                if is_compact_turn {
                                    break;
                                }
                            }
                            "turn/completed" => {
                                let turn = &p["turn"];
                                let st = turn["status"].as_str().unwrap_or("completed");
                                if st == "failed" {
                                    error = Some(
                                        turn["error"]["message"]
                                            .as_str()
                                            .filter(|s| !s.trim().is_empty())
                                            .unwrap_or("codex turn failed")
                                            .to_string(),
                                    );
                                } else if st != "completed" {
                                    stop_reason = Some(st.to_string());
                                }
                                if let Some(ms) = turn["durationMs"].as_u64()
                                    && let Some(ref mut stats) = final_stats
                                {
                                    stats.duration_ms = ms;
                                }
                                break;
                            }
                            "error" if p["willRetry"].as_bool() != Some(true) => {
                                error = Some(
                                    p["error"]["message"]
                                        .as_str()
                                        .or_else(|| p["message"].as_str())
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or("codex app-server error")
                                        .to_string(),
                                );
                            }
                            _ => {}
                        }
                        continue;
                    }

                    // 3. Responses to our client RPCs.
                    match rpc_id.and_then(|x| x.as_u64()) {
                        Some(1) => {
                            if let Some(err) = v.get("error") {
                                error = Some(
                                    err["message"]
                                        .as_str()
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or("codex initialize failed")
                                        .to_string(),
                                );
                                break;
                            }
                            write_req(&serde_json::json!({
                                "jsonrpc": "2.0",
                                "method": "initialized"
                            }));
                            if let Some(ref sid) = session_id {
                                tried_resume = true;
                                let meth = if spec.fork_session {
                                    "thread/fork"
                                } else {
                                    "thread/resume"
                                };
                                write_req(&serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 2,
                                    "method": meth,
                                    "params": build_thread_params(Some(sid))
                                }));
                            } else {
                                write_req(&serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 2,
                                    "method": "thread/start",
                                    "params": build_thread_params(None)
                                }));
                            }
                        }
                        Some(2) => {
                            if v.get("error").is_some() && tried_resume {
                                tried_resume = false;
                                resume_fell_back = true;
                                session_id = None;
                                let _ = tx.send(RunnerEvent::Notice {
                                    text: format!(
                                        "@{} session could not resume — started fresh with full channel briefing",
                                        spec.member
                                    ),
                                });
                                write_req(&serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 2,
                                    "method": "thread/start",
                                    "params": build_thread_params(None)
                                }));
                                continue;
                            }
                            if let Some(err) = v.get("error") {
                                error = Some(
                                    err["message"]
                                        .as_str()
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or("codex thread start failed")
                                        .to_string(),
                                );
                                break;
                            }
                            if let Some(tid) = v["result"]["thread"]["id"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                            {
                                session_id = Some(tid.to_string());
                                let _ = tx.send(RunnerEvent::Session {
                                    member: spec.member.clone(),
                                    thread_root: spec.thread_root,
                                    session_id: tid.to_string(),
                                });
                            }
                            let Some(ref tid) = session_id else {
                                error = Some("codex returned no thread id".into());
                                break;
                            };
                            prompt_sent = true;
                            if is_compact_turn {
                                write_req(&serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 3,
                                    "method": "thread/compact/start",
                                    "params": { "threadId": tid }
                                }));
                            } else {
                                let turn_prompt = if resume_fell_back {
                                    spec.fresh_prompt.as_deref().unwrap_or(&spec.prompt)
                                } else {
                                    &spec.prompt
                                };
                                let mut tp = serde_json::Map::new();
                                tp.insert("threadId".into(), serde_json::json!(tid));
                                tp.insert(
                                    "input".into(),
                                    serde_json::json!([{ "type": "text", "text": turn_prompt }]),
                                );
                                if !spec.model.is_empty() {
                                    tp.insert("model".into(), serde_json::json!(spec.model));
                                }
                                if let Some(eff) =
                                    options::effort_value(MemberKind::Chatgpt, &spec.options)
                                {
                                    tp.insert("effort".into(), serde_json::json!(eff));
                                }
                                if let Some(sum) = spec.options.get("reasoning-summary") {
                                    tp.insert("summary".into(), serde_json::json!(sum));
                                }
                                if let Some(tier) = spec.options.get("service-tier") {
                                    tp.insert("serviceTier".into(), serde_json::json!(tier));
                                }
                                write_req(&serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 3,
                                    "method": "turn/start",
                                    "params": serde_json::Value::Object(tp)
                                }));
                            }
                        }
                        Some(3) => {
                            if let Some(err) = v.get("error") {
                                error = Some(
                                    err["message"]
                                        .as_str()
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or("codex turn start failed")
                                        .to_string(),
                                );
                                break;
                            }
                            turn_active = true;
                            if let (Some(tid), Some(turn_id)) = (
                                session_id.as_ref(),
                                v["result"]["turn"]["id"].as_str().filter(|s| !s.is_empty()),
                            ) {
                                let to_flush: Vec<(u64, String)> =
                                    if let Ok(mut g) = steer_state.lock() {
                                        g.active = Some((tid.clone(), turn_id.to_string()));
                                        std::mem::take(&mut g.queued)
                                            .into_iter()
                                            .map(|text| {
                                                let id = g.next_id;
                                                g.next_id += 1;
                                                (id, text)
                                            })
                                            .collect()
                                    } else {
                                        Vec::new()
                                    };
                                for (id, text) in to_flush {
                                    let _ =
                                        send_codex_steer(&shared_stdin, tid, turn_id, id, &text);
                                }
                            }
                        }
                        Some(id) if id >= 1000 => {
                            if let Some(err) = v.get("error") {
                                let msg = err["message"]
                                    .as_str()
                                    .filter(|s| !s.trim().is_empty())
                                    .unwrap_or("steer rejected");
                                let _ = tx.send(RunnerEvent::Notice {
                                    text: format!("@{} steer failed: {msg}", spec.member),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    if let Ok(mut guard) = shared_stdin.lock() {
        guard.take();
    }
    let _ = child.kill();
    let status = child.wait();
    let err_out = err_handle.join().unwrap_or_default();
    if error.is_none() && !prompt_sent {
        let first = err_out
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim();
        error = Some(if first.is_empty() {
            match status {
                Ok(st) => format!("codex app-server exited early ({st})"),
                Err(e) => e.to_string(),
            }
        } else {
            first.to_string()
        });
    }
    let final_text = if error.is_some() {
        None
    } else if let Some(ref tool) = denied_tool {
        Some(format!("[stopped: permission denied for {tool}]"))
    } else if let Some(ref reason) = stop_reason {
        Some(format!("[stopped: {reason}]"))
    } else if !emitted_text && let Some(cmd) = native_slash_command_name(&spec.prompt) {
        Some(format_silent_slash_result(cmd, last_context_usage))
    } else {
        None
    };
    let _ = tx.send(RunnerEvent::Finished {
        member: spec.member,
        msg_id: spec.msg_id,
        thread_root: spec.thread_root,
        auto_hops: spec.auto_hops,
        session_id,
        final_text,
        stats: final_stats,
        error,
    });
}

#[derive(Debug)]
pub enum TangerineEvent {
    Tool(String),
    Chunk(String),
    Done {
        final_text: Option<String>,
        error: Option<String>,
    },
    Dead,
}

/// Persistent warm background Claude worker for Tangerine (`--model haiku
/// --tools Read,Glob,Grep --allowedTools Read,Glob,Grep --strict-mcp-config`).
/// Keeping one process alive eliminates CLI/MCP startup overhead (~0.5s replies)
/// while allowing read-only file inspection (e.g. reading README or grepping)
/// directly from the user's shell working directory.
pub struct TangerineWorker {
    pid: u32,
    stdin: Option<ChildStdin>,
    rx: std::sync::mpsc::Receiver<TangerineEvent>,
}

impl TangerineWorker {
    pub fn spawn(command: &[String], model: &str) -> Result<TangerineWorker> {
        let Some((prog, base_args)) = command.split_first() else {
            anyhow::bail!("empty command for Tangerine worker");
        };
        let mut cmd = Command::new(prog);
        cmd.args(base_args)
            .args([
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--model",
                model,
                "--tools",
                "Read,Glob,Grep",
                "--allowedTools",
                "Read,Glob,Grep",
                "--strict-mcp-config",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .with_context(|| format!("starting warm Tangerine worker `{prog}`"))?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let err_handle = std::thread::spawn(move || {
                let mut buf = String::new();
                if let Some(mut s) = stderr {
                    let _ = s.read_to_string(&mut buf);
                }
                buf
            });
            if let Some(out) = stdout {
                let mut reader = BufReader::new(out);
                let mut line = String::new();
                let mut saw_delta = false;
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => match parse_stream_line(MemberKind::Claude, &line) {
                            ParsedLine::ToolStart { name, summary, .. } => {
                                let label = if summary.is_empty() {
                                    name
                                } else {
                                    format!("{name}({summary})")
                                };
                                let _ = tx.send(TangerineEvent::Tool(label));
                            }
                            ParsedLine::Delta(text) => {
                                saw_delta = true;
                                let _ = tx.send(TangerineEvent::Chunk(text));
                            }
                            ParsedLine::FullBlock(text) if !saw_delta => {
                                let _ = tx.send(TangerineEvent::Chunk(text));
                            }
                            ParsedLine::Result { text, is_error, .. } => {
                                let clean = text.filter(|s| !s.trim().is_empty());
                                let ev = if is_error {
                                    TangerineEvent::Done {
                                        final_text: None,
                                        error: Some(
                                            clean.unwrap_or_else(|| "Tangerine turn failed".into()),
                                        ),
                                    }
                                } else {
                                    TangerineEvent::Done {
                                        final_text: clean,
                                        error: None,
                                    }
                                };
                                saw_delta = false;
                                let _ = tx.send(ev);
                            }
                            _ => {}
                        },
                    }
                }
            }
            let _ = child.wait();
            let _ = err_handle.join();
            let _ = tx.send(TangerineEvent::Dead);
        });
        Ok(TangerineWorker { pid, stdin, rx })
    }

    pub fn send_turn(&mut self, prompt: &str) -> Result<()> {
        let Some(ref mut sin) = self.stdin else {
            anyhow::bail!("Tangerine worker stdin closed");
        };
        let msg = serde_json::json!({
            "type": "user",
            "message": { "role": "user", "content": prompt }
        });
        if !write_json_line(sin, &msg) {
            anyhow::bail!("writing prompt to Tangerine worker");
        }
        Ok(())
    }

    pub fn try_recv(&self) -> Option<TangerineEvent> {
        self.rx.try_recv().ok()
    }

    pub fn kill(&mut self) {
        self.stdin.take();
        if self.pid != 0 {
            unsafe {
                libc::kill(self.pid as i32, libc::SIGTERM);
            }
            self.pid = 0;
        }
    }
}

impl Drop for TangerineWorker {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec_for(kind: MemberKind, command: Vec<String>) -> TurnSpec {
        TurnSpec {
            channel_id: String::new(),
            member: "m".into(),
            kind,
            command,
            model: String::new(),
            options: BTreeMap::new(),
            extra_args: Vec::new(),
            session_id: None,
            fork_session: false,
            can_write: true,
            permission_policy: PermissionPolicy::AcceptEdits,
            always_allowed_tools: HashSet::new(),
            prompt: "hi".into(),
            fresh_prompt: None,
            thread_root: None,
            msg_id: 1,
            auto_hops: 0,
            cwd: None,
        }
    }

    #[test]
    fn options_and_extra_args_reach_every_launch_shape() {
        let mut claude = spec_for(MemberKind::Claude, vec!["claude".into()]);
        claude.options = [("effort", "max"), ("verbose", "true")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        claude.extra_args = vec!["--add-dir".into(), "../lib".into()];
        let argv = build_command(&claude);
        assert!(
            argv.ends_with(&[
                "--effort".into(),
                "max".into(),
                "--add-dir".into(),
                "../lib".into()
            ]),
            "{argv:?}"
        );
        assert_eq!(
            argv.iter().filter(|a| *a == "--verbose").count(),
            1,
            "reserved keys are skipped"
        );

        let mut agy = spec_for(MemberKind::Gemini, vec!["agy".into()]);
        agy.permission_policy = PermissionPolicy::Yolo;
        agy.options = [("thought_level".to_string(), "xhigh".to_string())].into();
        agy.extra_args = vec!["--sandbox".into()];
        let argv = build_command(&agy);
        let tail: Vec<&str> = argv
            .iter()
            .rev()
            .take(4)
            .rev()
            .map(String::as_str)
            .collect();
        assert_eq!(
            tail,
            ["--effort=xhigh", "--sandbox", "-p", "hi"],
            "{argv:?}"
        );
    }

    /// Drives `run_agy_acp_loop` against a fake `agy acp` that logs requests.
    #[test]
    fn task_create_entries_take_the_task_id_from_their_result() {
        assert_eq!(
            created_task_id("Task #11 created successfully: First").as_deref(),
            Some("11")
        );
        assert_eq!(created_task_id("Task created"), None);
        assert_eq!(created_task_id("Task #x created"), None);

        let dir = std::env::temp_dir().join(format!("tangent-task-ids-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake_claude.py");
        std::fs::write(
            &script,
            r#"import json, sys
sys.stdin.readline()
def out(obj):
    print(json.dumps(obj), flush=True)
def tool(tid, name, inp):
    out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": tid, "name": name, "input": inp}]}})
def result(tid, text):
    out({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": tid, "content": text}]}})
tool("tu-a", "TaskCreate", {"subject": "First"})
tool("tu-b", "TaskCreate", {"subject": "Second"})
result("tu-a", "Task #11 created successfully: First")
result("tu-b", "Task #12 created successfully: Second")
tool("tu-c", "TaskUpdate", {"taskId": "11", "status": "completed"})
result("tu-c", "Updated task #11 status")
tool("tu-d", "TaskCreate", {"subject": "Third"})
out({"type": "result", "subtype": "success", "is_error": False, "result": "ok", "session_id": "s1"})
"#,
        )
        .unwrap();
        let command = vec![
            "python3".to_string(),
            "-I".into(),
            script.display().to_string(),
        ];
        let (tx, rx) = mpsc::channel();
        spawn_turn(spec_for(MemberKind::Claude, command), tx).unwrap();
        let mut plans = Vec::new();
        let mut tool_events = 0;
        while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
            match ev {
                RunnerEvent::Plan { entries, .. } => {
                    plans.extend(entries.into_iter().map(|e| (e.id, e.title, e.status)))
                }
                RunnerEvent::ToolStart { .. } | RunnerEvent::ToolDone { .. } => tool_events += 1,
                RunnerEvent::Finished { error, .. } => {
                    assert_eq!(error, None);
                    break;
                }
                _ => {}
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        let entry = |id: Option<&str>, title: &str, status| {
            (id.map(str::to_string), title.to_string(), status)
        };
        assert_eq!(
            plans,
            [
                entry(Some("11"), "First", PlanStatus::Pending),
                entry(Some("12"), "Second", PlanStatus::Pending),
                entry(Some("11"), "", PlanStatus::Done),
                // No result before the turn ended: shown, numbered by the trace.
                entry(None, "Third", PlanStatus::Pending),
            ]
        );
        assert_eq!(tool_events, 0, "plan tools never show as plain tool steps");
    }

    #[test]
    fn acp_turn_applies_session_options_reports_rejects_and_caches_schema() {
        let dir = std::env::temp_dir().join(format!("tangent-acp-opts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("log.jsonl");
        let script = dir.join("fake_agy.py");
        std::fs::write(
            &script,
            format!(
                r#"import json, sys
if "--help" in sys.argv:
    print("Usage: agy acp [flags]\n\nFlags:\n  --sandbox   Run in a sandbox\n")
    sys.exit(0)
log = open({log:?}, "a")
log.write(json.dumps({{"argv": sys.argv[1:]}}) + "\n")
for line in sys.stdin:
    req = json.loads(line)
    log.write(line)
    log.flush()
    method, rid = req.get("method"), req.get("id")
    def reply(res):
        print(json.dumps({{"jsonrpc": "2.0", "id": rid, "result": res}}), flush=True)
    if method == "initialize":
        reply({{"protocolVersion": 1}})
    elif method == "session/new":
        reply({{"sessionId": "s1", "configOptions": [{{"id": "thought_level", "name": "Thinking Level",
            "currentValue": "high", "options": [{{"value": "low"}}, {{"value": "high"}}]}}]}})
    elif method == "session/set_config_option" and req["params"]["configId"] == "bogus":
        print(json.dumps({{"jsonrpc": "2.0", "id": rid, "error": {{"code": -32602, "message": "unknown config option"}}}}), flush=True)
    elif method == "session/prompt":
        reply({{"stopReason": "end_turn"}})
        break
    else:
        reply({{}})
"#
            ),
        )
        .unwrap();
        let command = vec![
            "python3".to_string(),
            "-I".into(),
            script.display().to_string(),
        ];
        let mut spec = spec_for(MemberKind::Gemini, command.clone());
        spec.member = "gemini".into();
        spec.options = [("effort", "low"), ("sandbox", "true"), ("bogus", "1")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let (tx, rx) = mpsc::channel();
        spawn_turn(spec, tx).unwrap();
        let mut notices = Vec::new();
        let mut finished = None;
        while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
            match ev {
                RunnerEvent::Notice { text, .. } => notices.push(text),
                RunnerEvent::Finished { error, .. } => {
                    finished = Some(error);
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(finished, Some(None), "turn should finish cleanly");
        let lines: Vec<serde_json::Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            lines[0]["argv"],
            serde_json::json!(["acp", "--sandbox"]),
            "flags from `acp --help` go on argv"
        );
        let set: Vec<(String, String)> = lines
            .iter()
            .filter(|v| v["method"] == "session/set_config_option")
            .map(|v| {
                (
                    v["params"]["configId"].as_str().unwrap().to_string(),
                    v["params"]["value"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(
            set,
            [
                ("bogus".into(), "1".into()),
                ("thought_level".into(), "low".into())
            ],
            "`effort` maps to agy's `thought_level`"
        );
        let prompt_at = lines
            .iter()
            .position(|v| v["method"] == "session/prompt")
            .unwrap();
        let last_set = lines
            .iter()
            .rposition(|v| v["method"] == "session/set_config_option")
            .unwrap();
        assert!(last_set < prompt_at, "options apply before the prompt");
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(
            notices[0].contains("`bogus=1`") && notices[0].contains("unknown config option"),
            "{notices:?}"
        );
        let cached = options::cached_session(&command).expect("configOptions cached");
        assert_eq!(cached[0].key, "thought_level");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_claude_and_agy_commands_with_write_or_plan_modes() {
        let claude = build_command(&TurnSpec {
            channel_id: String::new(),
            member: "claude".into(),
            kind: MemberKind::Claude,
            command: vec!["claude".into()],
            model: "sonnet".into(),
            session_id: Some("s-1".into()),
            fork_session: true,
            can_write: true,
            permission_policy: PermissionPolicy::AcceptEdits,
            always_allowed_tools: HashSet::new(),
            prompt: "hi".into(),
            fresh_prompt: None,
            thread_root: None,
            msg_id: 1,
            auto_hops: 0,
            cwd: None,
            options: Default::default(),
            extra_args: Vec::new(),
        });
        assert!(
            claude
                .windows(2)
                .any(|w| w == ["--input-format", "stream-json"])
        );
        assert!(
            claude
                .windows(2)
                .any(|w| w == ["--permission-mode", "acceptEdits"])
        );
        assert!(
            claude
                .windows(2)
                .any(|w| w == ["--permission-prompt-tool", "stdio"])
        );
        assert!(claude.windows(2).any(|w| w == ["--resume", "s-1"]));
        assert!(claude.iter().any(|a| a == "--fork-session"));
        assert!(claude.windows(2).any(|w| w == ["--model", "sonnet"]));

        let claude_yolo = build_command(&TurnSpec {
            channel_id: String::new(),
            member: "claude".into(),
            kind: MemberKind::Claude,
            command: vec!["claude".into()],
            model: String::new(),
            session_id: None,
            fork_session: false,
            can_write: true,
            permission_policy: PermissionPolicy::Yolo,
            always_allowed_tools: HashSet::new(),
            prompt: "hi".into(),
            fresh_prompt: None,
            thread_root: None,
            msg_id: 1,
            auto_hops: 0,
            cwd: None,
            options: Default::default(),
            extra_args: Vec::new(),
        });
        assert!(
            claude_yolo
                .iter()
                .any(|a| a == "--dangerously-skip-permissions")
        );

        let claude_thread = build_command(&TurnSpec {
            channel_id: String::new(),
            member: "claude".into(),
            kind: MemberKind::Claude,
            command: vec!["claude".into()],
            model: String::new(),
            session_id: Some("s-1".into()),
            fork_session: true,
            can_write: false,
            permission_policy: PermissionPolicy::AcceptEdits,
            always_allowed_tools: HashSet::new(),
            prompt: "side q".into(),
            fresh_prompt: None,
            thread_root: Some(4),
            msg_id: 2,
            auto_hops: 0,
            cwd: None,
            options: Default::default(),
            extra_args: Vec::new(),
        });
        assert!(
            !claude_thread
                .windows(2)
                .any(|w| w == ["--permission-mode", "plan"]),
            "Claude side threads must not use --permission-mode plan: {claude_thread:?}"
        );
        assert!(
            claude_thread
                .windows(2)
                .any(|w| w == ["--permission-prompt-tool", "stdio"])
        );
        assert!(
            claude_thread
                .windows(2)
                .any(|w| w == ["--disallowedTools", "Edit,Write,NotebookEdit"])
        );

        let claude_ro_main = build_command(&TurnSpec {
            channel_id: String::new(),
            member: "claude".into(),
            kind: MemberKind::Claude,
            command: vec!["claude".into()],
            model: String::new(),
            session_id: None,
            fork_session: false,
            can_write: false,
            permission_policy: PermissionPolicy::AcceptEdits,
            always_allowed_tools: HashSet::new(),
            prompt: "plan detach".into(),
            fresh_prompt: None,
            thread_root: None,
            msg_id: 3,
            auto_hops: 0,
            cwd: None,
            options: Default::default(),
            extra_args: Vec::new(),
        });
        assert!(
            !claude_ro_main
                .windows(2)
                .any(|w| w == ["--permission-mode", "plan"]),
            "Read-only Claude in main must not use --permission-mode plan: {claude_ro_main:?}"
        );
        assert!(
            claude_ro_main
                .windows(2)
                .any(|w| w == ["--permission-prompt-tool", "stdio"])
        );
        assert!(
            claude_ro_main
                .windows(2)
                .any(|w| w == ["--disallowedTools", "Edit,Write,NotebookEdit"])
        );

        let agy_plan = build_command(&TurnSpec {
            channel_id: String::new(),
            member: "agy".into(),
            kind: MemberKind::Gemini,
            command: vec!["agy".into()],
            model: "flash".into(),
            session_id: Some("c-2".into()),
            fork_session: false,
            can_write: false,
            permission_policy: PermissionPolicy::AcceptEdits,
            always_allowed_tools: HashSet::new(),
            prompt: "review".into(),
            fresh_prompt: None,
            thread_root: None,
            msg_id: 2,
            auto_hops: 0,
            cwd: None,
            options: Default::default(),
            extra_args: Vec::new(),
        });
        // Read-only agy routes through ACP so read-only commands can prompt in #tangent.
        assert_eq!(agy_plan, vec!["agy", "acp"]);

        let agy_acp = build_command(&TurnSpec {
            channel_id: String::new(),
            member: "agy".into(),
            kind: MemberKind::Gemini,
            command: vec!["agy".into()],
            model: String::new(),
            session_id: None,
            fork_session: false,
            can_write: true,
            permission_policy: PermissionPolicy::AcceptEdits,
            always_allowed_tools: HashSet::new(),
            prompt: "edit".into(),
            fresh_prompt: None,
            thread_root: None,
            msg_id: 3,
            auto_hops: 0,
            cwd: None,
            options: Default::default(),
            extra_args: Vec::new(),
        });
        assert_eq!(agy_acp, vec!["agy", "acp"]);

        let agy_auto = build_command(&TurnSpec {
            channel_id: String::new(),
            member: "agy".into(),
            kind: MemberKind::Gemini,
            command: vec!["agy".into()],
            model: String::new(),
            session_id: None,
            fork_session: false,
            can_write: true,
            permission_policy: PermissionPolicy::Auto,
            always_allowed_tools: HashSet::new(),
            prompt: "edit".into(),
            fresh_prompt: None,
            thread_root: None,
            msg_id: 4,
            auto_hops: 0,
            cwd: None,
            options: Default::default(),
            extra_args: Vec::new(),
        });
        assert_eq!(agy_auto, vec!["agy", "acp"]);
        assert_eq!(
            agy_acp_mode_id(true, PermissionPolicy::Auto),
            "accept-edits"
        );
        assert_eq!(
            agy_acp_mode_id(true, PermissionPolicy::AcceptEdits),
            "accept-edits"
        );
        assert_eq!(agy_acp_mode_id(false, PermissionPolicy::Auto), "plan");

        let agy_yolo = build_command(&TurnSpec {
            channel_id: String::new(),
            member: "agy".into(),
            kind: MemberKind::Gemini,
            command: vec!["agy".into()],
            model: String::new(),
            session_id: None,
            fork_session: false,
            can_write: true,
            permission_policy: PermissionPolicy::Yolo,
            always_allowed_tools: HashSet::new(),
            prompt: "edit".into(),
            fresh_prompt: None,
            thread_root: None,
            msg_id: 5,
            auto_hops: 0,
            cwd: None,
            options: Default::default(),
            extra_args: Vec::new(),
        });
        assert!(
            agy_yolo
                .iter()
                .any(|a| a == "--dangerously-skip-permissions")
        );
    }

    #[test]
    fn auto_mode_allowlist_and_persistent_always_approvals() {
        assert!(is_safe_auto_command("cargo test && cargo install --path ."));
        assert!(is_safe_auto_command("git status && git diff --stat"));
        assert!(is_safe_auto_command("grep -rn 'foo' src/ | head -n 20"));
        assert!(!is_safe_auto_command("rm -rf /tmp/foo"));
        assert!(!is_safe_auto_command("sudo apt install foo"));
        assert!(!is_safe_auto_command("curl https://example.com"));
        assert!(!is_safe_auto_command("git push origin main"));
        assert!(!is_safe_auto_command("cargo test && rm -rf target"));
        assert!(!is_safe_auto_command("echo hi > file.txt"));

        let empty = HashSet::new();
        assert!(should_auto_allow_tool(
            true,
            PermissionPolicy::Auto,
            "run_command",
            &serde_json::json!({"CommandLine": "cargo test && cargo install --path ."}),
            "/home/visor/source/tangent",
            &empty,
        ));
        assert!(!should_auto_allow_tool(
            true,
            PermissionPolicy::Auto,
            "run_command",
            &serde_json::json!({"CommandLine": "rm -rf foo"}),
            "/home/visor/source/tangent",
            &empty,
        ));
        assert!(should_auto_allow_tool(
            true,
            PermissionPolicy::Auto,
            "write_file",
            &serde_json::json!({"Path": "/home/visor/source/tangent/src/main.rs"}),
            "/home/visor/source/tangent",
            &empty,
        ));
        // Out-of-workspace file reads still prompt even in auto mode.
        assert!(!should_auto_allow_tool(
            true,
            PermissionPolicy::Auto,
            "read_file",
            &serde_json::json!({"Path": "/home/visor/.claude/plans/foo.md"}),
            "/home/visor/source/tangent",
            &empty,
        ));
        // Persistent [a] Always overrides accept-edits prompts across turns.
        let mut always = HashSet::new();
        always.insert("run_command".into());
        assert!(should_auto_allow_tool(
            true,
            PermissionPolicy::AcceptEdits,
            "run_command",
            &serde_json::json!({"CommandLine": "anything"}),
            "/home/visor/source/tangent",
            &always,
        ));
    }

    #[test]
    fn read_only_seats_auto_allow_inspection_only_in_auto_and_yolo() {
        for ok in [
            "grep -rn foo src/ | wc -l",
            "ls -la && cat Cargo.toml",
            "cargo tree -d",
            "cargo test --quiet",
            "git status && git log --oneline -5",
            "git branch -a",
            "rustfmt --check src/main.rs",
        ] {
            assert!(is_safe_read_only_command(ok), "{ok:?} should be allowed");
        }
        for bad in [
            "cargo install --path .",
            "cargo fmt",
            "cargo run",
            "cargo build --release",
            "cargo clippy --fix",
            "rustfmt src/main.rs",
            "make test",
            "npm run build",
            "go build ./...",
            "git branch new-feature",
            "git tag v1",
            "sed -i s/a/b/ f",
        ] {
            assert!(!is_safe_read_only_command(bad), "{bad:?} should prompt");
            // Most of these stay fine for the writer.
        }
        assert!(is_safe_auto_command("cargo install --path ."));

        let cwd = "/home/visor/source/tangent";
        let none = HashSet::new();
        let grep = serde_json::json!({"CommandLine": "grep -rn foo src"});
        assert!(should_auto_allow_tool(
            false,
            PermissionPolicy::Auto,
            "run_command",
            &grep,
            cwd,
            &none
        ));
        assert!(should_auto_allow_tool(
            false,
            PermissionPolicy::Yolo,
            "run_command",
            &grep,
            cwd,
            &none
        ));
        assert!(!should_auto_allow_tool(
            false,
            PermissionPolicy::AcceptEdits,
            "run_command",
            &grep,
            cwd,
            &none
        ));
        let install = serde_json::json!({"CommandLine": "cargo install --path ."});
        assert!(!should_auto_allow_tool(
            false,
            PermissionPolicy::Auto,
            "run_command",
            &install,
            cwd,
            &none
        ));
        let in_repo = serde_json::json!({"Path": format!("{cwd}/src/main.rs")});
        assert!(should_auto_allow_tool(
            false,
            PermissionPolicy::Auto,
            "read_file",
            &in_repo,
            cwd,
            &none
        ));
        assert!(!should_auto_allow_tool(
            false,
            PermissionPolicy::Yolo,
            "edit_file",
            &in_repo,
            cwd,
            &none
        ));
        // Claude's Bash uses `command`.
        let ls = serde_json::json!({"command": "ls src"});
        assert!(should_auto_allow_tool(
            false,
            PermissionPolicy::Auto,
            "Bash",
            &ls,
            cwd,
            &none
        ));

        // Security regressions: shell escapes, subshells, newlines, single `&`,
        // awk/sed/rg --pre/sort -o/git -c MUST NEVER be auto-approved.
        for evil in [
            "git status\nrm -rf src",
            "git status\rrm -rf src",
            "git status & rm -rf src",
            "awk 'BEGIN { system(\"rm -rf src\") }'",
            "sed '1e rm -rf src' Cargo.toml",
            "rg --pre sh foo src/",
            "sort -o src/main.rs /dev/null",
            "git -c core.pager='rm -rf src' log",
            "git diff --output=src/main.rs",
            "find . -fprintf /tmp/x '%p'",
            "(rm -rf src)",
            "{ rm -rf src; }",
            "echo 'unclosed",
        ] {
            assert!(!is_safe_auto_command(evil), "{evil:?} must be rejected");
            assert!(
                !is_safe_read_only_command(evil),
                "{evil:?} must be rejected in read-only"
            );
        }

        // Always-allowed tools NEVER bypass read-only edit denials or allow
        // arbitrary shell commands on a read-only seat.
        let mut always = HashSet::new();
        always.insert("Bash".into());
        always.insert("Edit".into());
        assert_eq!(
            evaluate_permission(
                false,
                false,
                PermissionPolicy::Yolo,
                "Edit",
                &in_repo,
                cwd,
                &always,
            ),
            PermissionOutcome::Deny(
                "Read-only seats cannot edit files; ask the writer or move the baton with /writer."
            )
        );
        assert_eq!(
            evaluate_permission(
                false,
                false,
                PermissionPolicy::Auto,
                "Bash",
                &serde_json::json!({"command": "rm -rf src"}),
                cwd,
                &always,
            ),
            PermissionOutcome::Prompt
        );
    }

    #[test]
    fn acp_permission_args_fall_back_to_raw_input() {
        let tc = serde_json::json!({
            "name": "run_command",
            "rawInput": {"CommandLine": "git status"},
        });
        let args = acp_tool_args(&tc);
        assert_eq!(args["CommandLine"], "git status");
        assert!(should_auto_allow_tool(
            true,
            PermissionPolicy::Auto,
            "run_command",
            args,
            "/tmp",
            &HashSet::new(),
        ));
        let tc = serde_json::json!({"args": {"CommandLine": "ls"}, "rawInput": {"CommandLine": "rm -rf /"}});
        assert_eq!(
            acp_tool_args(&tc)["CommandLine"],
            "ls",
            "args wins when present"
        );
    }

    #[test]
    fn auto_deny_enforces_read_only_and_allows_ask_user_question() {
        // AskUserQuestion is handled interactively by tangent's question cards.
        assert!(auto_deny_reason(true, false, "AskUserQuestion").is_none());
        assert!(auto_deny_reason(false, true, "AskUserQuestion").is_none());
        // Side threads block edits and ExitPlanMode, but allow read-only commands.
        assert!(auto_deny_reason(false, true, "Edit").is_some());
        assert!(auto_deny_reason(false, true, "Write").is_some());
        assert!(auto_deny_reason(false, true, "edit_file").is_some());
        assert!(auto_deny_reason(false, true, "ExitPlanMode").is_some());
        assert!(auto_deny_reason(false, true, "Bash").is_none());
        assert!(auto_deny_reason(false, true, "run_command").is_none());
        // Read-only main seats block edits and plan-mode transitions too.
        assert!(auto_deny_reason(false, false, "Edit").is_some());
        assert!(auto_deny_reason(false, false, "write_file").is_some());
        assert!(auto_deny_reason(false, false, "ExitPlanMode").is_some());
        assert!(auto_deny_reason(false, false, "EnterPlanMode").is_some());
        // Active writer in main is allowed to edit.
        assert!(auto_deny_reason(true, false, "Edit").is_none());
        assert!(auto_deny_reason(true, false, "Bash").is_none());
    }

    #[test]
    fn parses_ask_user_question_and_builds_answers_control_response() {
        let input = serde_json::json!({
            "questions": [
                {
                    "header": "Database",
                    "question": "Which DB should we use?",
                    "multiSelect": false,
                    "options": [
                        { "label": "SQLite", "description": "Zero-setup local file" },
                        { "label": "Postgres", "description": "Full client-server DB" }
                    ]
                },
                {
                    "header": "Features",
                    "question": "Enable extras?",
                    "multiSelect": true,
                    "options": [
                        { "label": "FTS", "description": "Full-text search" },
                        { "label": "Metrics", "description": "Timing counters" }
                    ]
                }
            ]
        });
        let qs = parse_ask_user_questions(&input);
        assert_eq!(qs.len(), 2);
        assert_eq!(qs[0].header, "Database");
        assert_eq!(qs[0].question, "Which DB should we use?");
        assert!(!qs[0].multi_select);
        assert_eq!(qs[0].options.len(), 2);
        assert_eq!(qs[0].options[0].label, "SQLite");
        assert!(qs[1].multi_select);

        let mut answers = BTreeMap::new();
        answers.insert("Which DB should we use?".into(), "SQLite".into());
        answers.insert("Enable extras?".into(), "FTS, Metrics".into());
        let resp =
            build_ask_user_question_response("req-q1", &input, QuestionReply::Answers(answers));
        assert_eq!(resp["response"]["request_id"], "req-q1");
        assert_eq!(resp["response"]["response"]["behavior"], "allow");
        assert_eq!(
            resp["response"]["response"]["updatedInput"]["answers"]["Which DB should we use?"],
            "SQLite"
        );
        assert_eq!(
            resp["response"]["response"]["updatedInput"]["answers"]["Enable extras?"],
            "FTS, Metrics"
        );
        // Preserves original `questions` array inside `updatedInput`.
        assert_eq!(
            resp["response"]["response"]["updatedInput"]["questions"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        let denied = build_ask_user_question_response("req-q2", &input, QuestionReply::Dismiss);
        assert_eq!(denied["response"]["response"]["behavior"], "deny");
    }

    #[test]
    fn parses_real_agy_and_claude_ndjson_lines() {
        assert_eq!(
            parse_stream_line(
                MemberKind::Gemini,
                r#"{"event":"step_update","step_update":{"step_index":1,"step_type":"system_message","state":"DONE"}}"#
            ),
            ParsedLine::Ignore
        );
        assert!(matches!(
            parse_stream_line(
                MemberKind::Claude,
                r#"{"type":"control_request","request_id":"req-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"cargo test"},"description":"Run tests","permission_suggestions":[{"type":"addRules"}]}}"#
            ),
            ParsedLine::ControlPermission { ref request_id, ref tool_name, ref summary, suggestions: Some(_), .. }
                if request_id == "req-1" && tool_name == "Bash" && summary == "cargo test"
        ));
        assert_eq!(
            parse_stream_line(
                MemberKind::Gemini,
                r#"{"event":"init","conversation_id":"conv-1"}"#
            ),
            ParsedLine::Session("conv-1".into())
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Gemini,
                r#"{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"OK"}}"#
            ),
            ParsedLine::Delta("OK".into())
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Gemini,
                r#"{"event":"step_update","step_update":{"step_index":2,"step_type":"tool","tool_name":"read_file","state":"ACTIVE","tool_info":{"name":"read_file","parameters":{"Path":"/a/b/Cargo.toml"}}}}"#
            ),
            ParsedLine::ToolStart {
                id: "step-2".into(),
                parent_id: None,
                name: "read_file".into(),
                summary: "…/b/Cargo.toml".into(),
                input: Some("Path: /a/b/Cargo.toml".into()),
            }
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Gemini,
                r#"{"event":"step_update","step_update":{"step_index":2,"step_type":"tool","tool_name":"read_file","state":"DONE","duration_seconds":0.44,"tool_info":{"name":"read_file","parameters":{"Path":"/a/b/Cargo.toml"},"output":"19 lines, 357 bytes"}}}"#
            ),
            ParsedLine::ToolDone {
                id: "step-2".into(),
                parent_id: None,
                name: "read_file".into(),
                summary: "…/b/Cargo.toml".into(),
                output: Some("19 lines, 357 bytes".into()),
                is_error: false,
                duration_ms: Some(440),
            }
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Gemini,
                r#"{"event":"step_update","step_update":{"step_type":"thought","thought_delta":"Checking Cargo.toml first."}}"#
            ),
            ParsedLine::Thinking {
                text: Some("Checking Cargo.toml first.".into()),
                tokens: None,
            }
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Gemini,
                r#"{"event":"result","result":{"conversation_id":"conv-1","status":"SUCCESS","response":"OK\n","duration_seconds":2.5,"usage":{"input_tokens":100,"output_tokens":20,"cache_read_tokens":500,"thinking_tokens":10}}}"#
            ),
            ParsedLine::Result {
                session_id: Some("conv-1".into()),
                text: Some("OK\n".into()),
                stats: Some(TurnStats {
                    duration_ms: 2500,
                    input_tokens: 100,
                    output_tokens: 20,
                    cache_read_tokens: 500,
                    thinking_tokens: 10,
                    cost_usd: None,
                }),
                is_error: false,
            }
        );

        assert_eq!(
            parse_stream_line(
                MemberKind::Claude,
                r#"{"type":"system","subtype":"init","session_id":"s-9"}"#
            ),
            ParsedLine::Session("s-9".into())
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Claude,
                r#"{"type":"system","subtype":"thinking_tokens","estimated_tokens":235}"#
            ),
            ParsedLine::Thinking {
                text: None,
                tokens: Some(235),
            }
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Claude,
                r#"{"type":"stream_event","event":{"delta":{"type":"thinking_delta","thinking":""}}}"#
            ),
            ParsedLine::Thinking {
                text: None,
                tokens: None,
            }
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Claude,
                r#"{"type":"stream_event","event":{"delta":{"type":"thinking_delta","thinking":"Inspecting parser."}}}"#
            ),
            ParsedLine::Thinking {
                text: Some("Inspecting parser.".into()),
                tokens: None,
            }
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Claude,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-2","name":"Read","input":{"file_path":"src/main.rs","limit":50}}]}}"#
            ),
            ParsedLine::ToolStart {
                id: "tu-2".into(),
                parent_id: None,
                name: "Read".into(),
                summary: "src/main.rs".into(),
                input: Some("file_path: src/main.rs\nlimit: 50".into()),
            }
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Claude,
                r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu-1","content":"ok"}]},"tool_use_result":{"file":{"numLines":20}}}"#
            ),
            ParsedLine::ToolDone {
                id: "tu-1".into(),
                parent_id: None,
                name: String::new(),
                summary: String::new(),
                output: Some("20 lines".into()),
                is_error: false,
                duration_ms: None,
            }
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Claude,
                r#"{"type":"stream_event","event":{"delta":{"type":"text_delta","text":"hi"}}}"#
            ),
            ParsedLine::Delta("hi".into())
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Gemini,
                r#"{"event":"step_update","step_update":{"step_index":3,"step_type":"tool","tool_name":"update_steps","state":"ACTIVE","tool_info":{"name":"update_steps","parameters":{"steps":[{"title":"Inspect","status":"done"},{"title":"Edit","status":"in_progress"}]}}}}"#
            ),
            ParsedLine::Plan {
                tool_id: Some("step-3".into()),
                replace: true,
                entries: vec![
                    PlanEntry {
                        id: None,
                        title: "Inspect".into(),
                        status: PlanStatus::Done,
                    },
                    PlanEntry {
                        id: None,
                        title: "Edit".into(),
                        status: PlanStatus::InProgress,
                    },
                ],
            }
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Claude,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-todo","name":"TodoWrite","input":{"todos":[{"id":"a","content":"Build","status":"in_progress"},{"id":"b","content":"Test","status":"pending"}]}}]}}"#
            ),
            ParsedLine::Plan {
                tool_id: Some("tu-todo".into()),
                replace: true,
                entries: vec![
                    PlanEntry {
                        id: Some("a".into()),
                        title: "Build".into(),
                        status: PlanStatus::InProgress,
                    },
                    PlanEntry {
                        id: Some("b".into()),
                        title: "Test".into(),
                        status: PlanStatus::Pending,
                    },
                ],
            }
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Claude,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-tc","name":"TaskCreate","input":{"subject":"Add accordion"}}]}}"#
            ),
            ParsedLine::Plan {
                tool_id: Some("tu-tc".into()),
                replace: false,
                entries: vec![PlanEntry {
                    id: None,
                    title: "Add accordion".into(),
                    status: PlanStatus::Pending,
                }],
            }
        );
        assert_eq!(
            parse_stream_line(
                MemberKind::Claude,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-tu","name":"TaskUpdate","input":{"taskId":"1","status":"completed"}}]}}"#
            ),
            ParsedLine::Plan {
                tool_id: Some("tu-tu".into()),
                replace: false,
                entries: vec![PlanEntry {
                    id: Some("1".into()),
                    title: String::new(),
                    status: PlanStatus::Done,
                }],
            }
        );
    }

    #[test]
    fn permission_detail_preserves_multiline_commands_and_acp_denial_reports_stop() {
        let multiline_cmd = "git add src/a.rs src/b.rs\ngit commit -m \"Wrap long permission and question cards cleanly\"";
        let claude_line = serde_json::json!({
            "type": "control_request",
            "request_id": "req-ml",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "Bash",
                "input": { "command": multiline_cmd },
                "description": "Commit changes"
            }
        })
        .to_string();
        assert!(matches!(
            parse_stream_line(MemberKind::Claude, &claude_line),
            ParsedLine::ControlPermission { ref summary, .. } if summary == multiline_cmd
        ));

        // Fake `agy acp` sends a multi-line permission request, gets denied,
        // and immediately ends `session/prompt` with `stopReason: "cancelled"`.
        let dir = std::env::temp_dir().join(format!("tangent-acp-deny-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake_agy_deny.py");
        std::fs::write(
            &script,
            r#"import json, sys
if "--help" in sys.argv:
    sys.exit(0)
cmd = "python3 -c '\nprint(1)\nprint(2)\nprint(3)\n'"
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req.get("method"), req.get("id")
    def reply(res):
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}), flush=True)
    if method == "initialize":
        reply({"protocolVersion": 1})
    elif method == "session/new":
        reply({"sessionId": "s-deny", "configOptions": []})
    elif method == "session/prompt":
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "session/request_permission",
            "params": {
                "toolCall": {
                    "name": "run_command",
                    "rawInput": {"CommandLine": cmd, "toolSummary": "Inspect state"}
                },
                "options": [
                    {"kind": "allow_once", "optionId": "allow"},
                    {"kind": "reject_once", "optionId": "deny"}
                ]
            }
        }), flush=True)
        perm_resp = json.loads(sys.stdin.readline())
        assert perm_resp["id"] == 99
        reply({"stopReason": "cancelled"})
        break
    else:
        reply({})
"#,
        )
        .unwrap();
        let command = vec![
            "python3".to_string(),
            "-I".into(),
            script.display().to_string(),
        ];
        let mut spec = spec_for(MemberKind::Gemini, command);
        spec.member = "gemini".into();
        spec.permission_policy = PermissionPolicy::AcceptEdits;
        let (tx, rx) = mpsc::channel();
        spawn_turn(spec, tx).unwrap();

        let mut perm_summary = None;
        let mut finished_text = None;
        let mut finished_err = None;
        while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
            match ev {
                RunnerEvent::PermissionRequest(req) => {
                    perm_summary = Some(req.summary.clone());
                    let _ = req.reply.send(PermissionDecision::Deny);
                }
                RunnerEvent::Finished {
                    final_text, error, ..
                } => {
                    finished_text = final_text;
                    finished_err = error;
                    break;
                }
                _ => {}
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        let summary = perm_summary.expect("permission request emitted");
        assert!(
            summary.contains("print(1)\nprint(2)\nprint(3)"),
            "{summary}"
        );
        assert_eq!(finished_err, None);
        assert_eq!(
            finished_text.as_deref(),
            Some("[stopped: permission denied for run_command]")
        );
    }

    #[test]
    fn claude_subagent_events_attach_parent_id_and_suppress_nested_prose() {
        let agent_call = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"ag-1","name":"Agent","input":{"subagent_type":"Explore","description":"Audit auth flow"}}]}}"#;
        assert!(matches!(
            parse_stream_line(MemberKind::Claude, agent_call),
            ParsedLine::ToolStart { ref id, parent_id: None, ref name, ref summary, .. }
                if id == "ag-1" && name == "Agent" && summary == "Explore: Audit auth flow"
        ));

        let child_start = r#"{"type":"assistant","parent_tool_use_id":"ag-1","message":{"content":[{"type":"tool_use","id":"c-1","name":"Read","input":{"file_path":"src/auth.rs"}}]}}"#;
        assert!(matches!(
            parse_stream_line(MemberKind::Claude, child_start),
            ParsedLine::ToolStart { ref id, ref parent_id, ref name, ref summary, .. }
                if id == "c-1" && parent_id.as_deref() == Some("ag-1") && name == "Read" && summary == "src/auth.rs"
        ));

        let child_done = r#"{"type":"user","parent_tool_use_id":"ag-1","message":{"content":[{"type":"tool_result","tool_use_id":"c-1","content":"ok"}]}}"#;
        assert!(matches!(
            parse_stream_line(MemberKind::Claude, child_done),
            ParsedLine::ToolDone { ref id, ref parent_id, is_error: false, .. }
                if id == "c-1" && parent_id.as_deref() == Some("ag-1")
        ));

        // Nested subagent text delta must not leak into parent reply text.
        let child_text = r#"{"type":"stream_event","parent_tool_use_id":"ag-1","event":{"delta":{"type":"text_delta","text":"subagent draft"}}}"#;
        assert_eq!(
            parse_stream_line(MemberKind::Claude, child_text),
            ParsedLine::Ignore
        );
    }

    #[test]
    fn acp_ask_question_surfaces_question_card_and_returns_selected_option() {
        let dir = std::env::temp_dir().join(format!("tangent-acp-askq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("resp.jsonl");
        let script = dir.join("fake_agy_askq.py");
        std::fs::write(
            &script,
            format!(
                r#"import json, sys
if "--help" in sys.argv:
    sys.exit(0)
log = open({log:?}, "a")
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req.get("method"), req.get("id")
    def reply(res):
        print(json.dumps({{"jsonrpc": "2.0", "id": rid, "result": res}}), flush=True)
    if method == "initialize":
        reply({{"protocolVersion": 1}})
    elif method == "session/new":
        reply({{"sessionId": "s-q", "configOptions": []}})
    elif method == "session/prompt":
        print(json.dumps({{
            "jsonrpc": "2.0",
            "id": 77,
            "method": "session/request_permission",
            "params": {{
                "toolCall": {{
                    "name": "ask_question",
                    "rawInput": {{
                        "questions": [{{
                            "question": "Pick database?",
                            "is_multi_select": False,
                            "options": ["SQLite", "Postgres"]
                        }}]
                    }}
                }},
                "options": [
                    {{"optionId": "opt-0", "name": "SQLite"}},
                    {{"optionId": "opt-1", "name": "Postgres"}},
                    {{"optionId": "deny", "kind": "reject_once", "name": "Cancel"}}
                ]
            }}
        }}), flush=True)
        ans = sys.stdin.readline()
        log.write(ans)
        log.flush()
        reply({{"stopReason": "end_turn"}})
        break
    else:
        reply({{}})
"#
            ),
        )
        .unwrap();
        let command = vec![
            "python3".to_string(),
            "-I".into(),
            script.display().to_string(),
        ];
        let mut spec = spec_for(MemberKind::Gemini, command);
        spec.member = "gemini".into();
        spec.can_write = false;
        let (tx, rx) = mpsc::channel();
        spawn_turn(spec, tx).unwrap();

        let mut saw_question = None;
        let mut finished_err = Some("missing".to_string());
        while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
            match ev {
                RunnerEvent::QuestionRequest(qreq) => {
                    saw_question = Some(qreq.questions.clone());
                    let mut map = BTreeMap::new();
                    map.insert("Pick database?".into(), "Postgres".into());
                    let _ = qreq.reply.send(QuestionReply::Answers(map));
                }
                RunnerEvent::Finished { error, .. } => {
                    finished_err = error;
                    break;
                }
                _ => {}
            }
        }
        let resp: serde_json::Value =
            serde_json::from_str(std::fs::read_to_string(&log).unwrap().trim()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let qs = saw_question.expect("ACP ask_question emitted QuestionRequest");
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].question, "Pick database?");
        assert_eq!(qs[0].options.len(), 2);
        assert_eq!(resp["id"], 77);
        assert_eq!(resp["result"]["outcome"]["optionId"], "opt-1");
        assert_eq!(resp["result"]["answers"]["Pick database?"], "Postgres");
        assert_eq!(finished_err, None);
    }

    #[test]
    fn acp_silent_native_slash_command_reports_confirmation_and_caches_commands() {
        let dir = std::env::temp_dir().join(format!(
            "tangent-acp-slash-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake_agy_slash.py");
        std::fs::write(
            &script,
            r#"import json, sys
if "--help" in sys.argv:
    sys.exit(0)
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req.get("method"), req.get("id")
    def reply(res):
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}), flush=True)
    if method == "initialize":
        reply({"protocolVersion": 1})
    elif method == "session/new":
        reply({"sessionId": "s-c", "configOptions": []})
        print(json.dumps({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s-c",
                "update": {
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [
                        {"name": "compact", "description": "Compact history"},
                        {"name": "swarm", "description": "Spawn swarm"}
                    ]
                }
            }
        }), flush=True)
    elif method == "session/prompt":
        print(json.dumps({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s-c",
                "update": {
                    "sessionUpdate": "usage_update",
                    "used": 12900,
                    "size": 1000000
                }
            }
        }), flush=True)
        reply({"stopReason": "end_turn"})
        break
    else:
        reply({})
"#,
        )
        .unwrap();
        let command = vec![
            "python3".to_string(),
            "-I".into(),
            script.display().to_string(),
        ];
        let mut spec = spec_for(MemberKind::Gemini, command.clone());
        spec.member = "gemini".into();
        spec.prompt = "/compact".into();
        let (tx, rx) = mpsc::channel();
        spawn_turn(spec, tx).unwrap();

        let mut got_final = None;
        let mut got_err = Some("missing".to_string());
        while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
            if let RunnerEvent::Finished {
                final_text, error, ..
            } = ev
            {
                got_final = final_text;
                got_err = error;
                break;
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got_err, None);
        assert_eq!(
            got_final.as_deref(),
            Some("[ran /compact · 12.9k / 1.0M ctx]")
        );
        let cached = options::cached_native_commands(MemberKind::Gemini, &command)
            .expect("available_commands_update cached");
        let names: Vec<&str> = cached.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["compact", "swarm"]);
    }

    #[test]
    fn claude_context_tracker_uses_real_compact_limit_live_steps_and_boundaries() {
        let mut tracker = ClaudeContextTracker::default();

        // 1. `get_context_usage` yields real compaction limit (400k - 33k = 367k)
        //    and initial token count at the start of the turn.
        let ctx = serde_json::json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": CLAUDE_CTX_REQ_ID,
                "response": {
                    "totalTokens": 134_000,
                    "maxTokens": 1_000_000,
                    "autoCompactThreshold": 967_000,
                    "autoWindowAhead": 400_000
                }
            }
        })
        .to_string();
        assert_eq!(tracker.observe_line(&ctx), Some((134_000, 367_000)));

        // 2. Subagent assistant message must be ignored.
        let sub = serde_json::json!({
            "type": "assistant",
            "parent_tool_use_id": "toolu_parent",
            "message": { "usage": { "input_tokens": 500, "output_tokens": 50 } }
        })
        .to_string();
        assert_eq!(tracker.observe_line(&sub), None);

        // 3. Top-level assistant step updates live mid-turn against 367k.
        let top = serde_json::json!({
            "type": "assistant",
            "parent_tool_use_id": null,
            "message": { "usage": {
                "input_tokens": 100,
                "cache_creation_input_tokens": 10_000,
                "cache_read_input_tokens": 150_000,
                "output_tokens": 900
            }}
        })
        .to_string();
        assert_eq!(tracker.observe_line(&top), Some((161_000, 367_000)));

        // 4. Real auto-compaction event learns `pre_tokens` and drops `used` to `post_tokens`.
        let compact = serde_json::json!({
            "type": "system",
            "subtype": "compact_boundary",
            "compact_metadata": {
                "trigger": "auto",
                "pre_tokens": 368_000,
                "post_tokens": 24_000
            }
        })
        .to_string();
        assert_eq!(tracker.observe_line(&compact), Some((24_000, 368_000)));

        // 5. `/clear` resets context usage.
        let clr = serde_json::json!({
            "type": "result",
            "local_command": "clear",
            "is_error": false
        })
        .to_string();
        assert_eq!(tracker.observe_line(&clr), Some((0, 0)));

        // 6. Fallback when `get_context_usage` wasn't seen uses 80% of modelUsage.contextWindow.
        let mut fallback = ClaudeContextTracker::default();
        let res = serde_json::json!({
            "type": "result",
            "usage": { "input_tokens": 10_000, "cache_read_input_tokens": 90_000 },
            "modelUsage": { "claude-opus-5-6": { "contextWindow": 1_000_000 } }
        })
        .to_string();
        assert_eq!(fallback.observe_line(&res), Some((100_000, 800_000)));

        // 7. Over-4000-char permission commands report how many chars were truncated.
        let huge = serde_json::json!({ "command": "x".repeat(4250) });
        let detail = permission_detail(&huge);
        assert!(detail.contains("… (250 more chars truncated)"), "{detail}");
    }

    #[test]
    fn codex_app_server_turn_streams_deltas_approves_tools_and_reports_usage() {
        let dir = std::env::temp_dir().join(format!(
            "tangent-codex-turn-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake_codex.py");
        let log = dir.join("codex.log");
        std::fs::write(
            &script,
            format!(
                r#"import json, sys
log = open({log:?}, "a")
def send(o):
    print(json.dumps(o), flush=True)
for line in sys.stdin:
    req = json.loads(line)
    log.write(json.dumps(req) + "\n")
    log.flush()
    m, rid = req.get("method"), req.get("id")
    if m == "initialize":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"userAgent":"fake-codex"}}}})
    elif m == "thread/start":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"thread":{{"id":"thr-1"}}}}}})
    elif m == "turn/start":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"turn":{{"id":"turn-1"}}}}}})
        send({{"jsonrpc":"2.0","method":"item/started","params":{{"item":{{"id":"c1","type":"commandExecution","command":"cargo build"}}}}}})
        send({{"jsonrpc":"2.0","id":55,"method":"item/commandExecution/requestApproval","params":{{"command":"cargo build","reason":"build crate"}}}})
        ans = json.loads(sys.stdin.readline())
        log.write(json.dumps(ans) + "\n")
        log.flush()
        send({{"jsonrpc":"2.0","method":"item/completed","params":{{"item":{{"id":"c1","type":"commandExecution","command":"cargo build","status":"completed","aggregatedOutput":"ok","exitCode":0,"durationMs":42}}}}}})
        send({{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"delta":"Built cleanly."}}}})
        send({{"jsonrpc":"2.0","method":"thread/tokenUsage/updated","params":{{"tokenUsage":{{"modelContextWindow":400000,"last":{{"totalTokens":80000,"inputTokens":79000,"cachedInputTokens":0,"outputTokens":1000,"reasoningOutputTokens":0}},"total":{{"totalTokens":80000,"inputTokens":79000,"cachedInputTokens":0,"outputTokens":1000,"reasoningOutputTokens":0}}}}}}}})
        send({{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"id":"turn-1","status":"completed","durationMs":120}}}}}})
        break
"#
            ),
        )
        .unwrap();
        let command = vec![
            "python3".to_string(),
            "-I".into(),
            script.display().to_string(),
        ];
        let mut spec = spec_for(MemberKind::Chatgpt, command);
        spec.member = "chatgpt".into();
        spec.can_write = true;
        spec.permission_policy = PermissionPolicy::AcceptEdits;
        spec.model = "gpt-6.3-astra".into();
        spec.options.insert("effort".into(), "high".into());
        spec.prompt = "Build the crate".into();
        let (tx, rx) = mpsc::channel();
        spawn_turn(spec, tx).unwrap();

        let mut chunks = String::new();
        let mut saw_perm = false;
        let mut saw_ctx = None;
        let mut got_sid = None;
        let mut got_err = Some("missing".to_string());
        while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
            match ev {
                RunnerEvent::PermissionRequest(req) => {
                    saw_perm = true;
                    assert_eq!(req.tool_name, "Bash");
                    assert!(req.summary.contains("cargo build"), "{}", req.summary);
                    let _ = req.reply.send(PermissionDecision::Allow);
                }
                RunnerEvent::Chunk { text, .. } => chunks.push_str(&text),
                RunnerEvent::ContextUsage { used, limit, .. } => saw_ctx = Some((used, limit)),
                RunnerEvent::Finished {
                    session_id, error, ..
                } => {
                    got_sid = session_id;
                    got_err = error;
                    break;
                }
                _ => {}
            }
        }
        let logged = std::fs::read_to_string(&log).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(saw_perm, "expected interactive Bash approval");
        assert_eq!(chunks, "Built cleanly.");
        assert_eq!(got_sid.as_deref(), Some("thr-1"));
        assert_eq!(saw_ctx, Some((80_000, 320_000)));
        assert_eq!(got_err, None);
        assert!(logged.contains("\"decision\": \"accept\""), "{logged}");
        assert!(logged.contains("\"effort\": \"high\""), "{logged}");
    }

    #[test]
    fn codex_failed_resume_uses_fresh_prompt_buffers_early_steer_and_reports_turn_delta() {
        let dir = std::env::temp_dir().join(format!(
            "tangent-codex-resume-{}-{}",
            std::process::id(),
            crate::util::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-codex-resume.py");
        let log = dir.join("rpc.log");
        std::fs::write(
            &script,
            format!(
                r#"import json, sys, time
log = open({:?}, "w")
def send(o):
    print(json.dumps(o), flush=True)
for line in sys.stdin:
    req = json.loads(line)
    log.write(json.dumps(req) + "\n")
    log.flush()
    m, rid = req.get("method"), req.get("id")
    if m == "initialize":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"userAgent":"fake-codex"}}}})
    elif m == "thread/resume":
        send({{"jsonrpc":"2.0","id":rid,"error":{{"code":-32000,"message":"thread expired"}}}})
    elif m == "thread/start":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"thread":{{"id":"thr-new"}}}}}})
        # Simulate pre-turn cumulative baseline emitted before turn/start.
        send({{"jsonrpc":"2.0","method":"thread/tokenUsage/updated","params":{{"tokenUsage":{{"modelContextWindow":400000,"last":{{"totalTokens":50000,"inputTokens":50000,"cachedInputTokens":0,"outputTokens":0,"reasoningOutputTokens":0}},"total":{{"totalTokens":50000,"inputTokens":50000,"cachedInputTokens":0,"outputTokens":0,"reasoningOutputTokens":0}}}}}}}})
    elif m == "turn/start":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"turn":{{"id":"turn-2"}}}}}})
        send({{"jsonrpc":"2.0","method":"turn/started","params":{{"turn":{{"id":"turn-2"}}}}}})
        # Wait for buffered early steer to arrive before finishing.
        steer = json.loads(sys.stdin.readline())
        log.write(json.dumps(steer) + "\n")
        log.flush()
        send({{"jsonrpc":"2.0","id":steer["id"],"result":{{}}}})
        send({{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"delta":"Recovered."}}}})
        send({{"jsonrpc":"2.0","method":"thread/tokenUsage/updated","params":{{"tokenUsage":{{"modelContextWindow":400000,"last":{{"totalTokens":12000,"inputTokens":11000,"cachedInputTokens":500,"outputTokens":1000,"reasoningOutputTokens":200}},"total":{{"totalTokens":62000,"inputTokens":61000,"cachedInputTokens":500,"outputTokens":1000,"reasoningOutputTokens":200}}}}}}}})
        send({{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"id":"turn-2","status":"completed","durationMs":90}}}}}})
        break
"#,
                log.display().to_string()
            ),
        )
        .unwrap();
        let command = vec![
            "python3".to_string(),
            "-I".into(),
            script.display().to_string(),
        ];
        let mut spec = spec_for(MemberKind::Chatgpt, command);
        spec.member = "chatgpt".into();
        spec.can_write = false;
        spec.session_id = Some("thr-old".into());
        spec.prompt = "short resumed prompt".into();
        spec.fresh_prompt = Some("[tangent channel briefing]\nfull recovery prompt".into());
        let (tx, rx) = mpsc::channel();
        let handle = spawn_turn(spec, tx).unwrap();
        // Send a steer BEFORE turn/started arrives; it must be buffered and flushed.
        handle
            .steer
            .as_ref()
            .expect("codex steer channel")
            .send("focus on safety".into())
            .unwrap();

        let mut notices = Vec::new();
        let mut got_stats = None;
        let mut got_sid = None;
        while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
            match ev {
                RunnerEvent::Notice { text } => notices.push(text),
                RunnerEvent::Finished {
                    session_id, stats, ..
                } => {
                    got_sid = session_id;
                    got_stats = stats;
                    break;
                }
                _ => {}
            }
        }
        let logged = std::fs::read_to_string(&log).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(got_sid.as_deref(), Some("thr-new"));
        assert!(
            notices
                .iter()
                .any(|n| n.contains("could not resume") && n.contains("full channel briefing")),
            "expected resume fallback notice: {notices:?}"
        );
        assert!(
            logged.contains("full recovery prompt"),
            "fresh_prompt must be sent on failed resume: {logged}"
        );
        assert!(
            logged.contains("\"approvalPolicy\": \"never\""),
            "read-only Codex must use approvalPolicy never: {logged}"
        );
        assert!(
            logged.contains("\"method\": \"turn/steer\"") && logged.contains("focus on safety"),
            "early steer must be buffered and flushed: {logged}"
        );
        let st = got_stats.expect("turn stats");
        assert_eq!(
            st.input_tokens, 11_000,
            "must report per-turn delta, not 61_000 cumulative total"
        );
        assert_eq!(st.output_tokens, 1_000);
    }
}
