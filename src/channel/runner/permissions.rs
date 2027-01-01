//! Tool permission evaluation, safe-command allowlist, and interactive question codecs.

use super::*;
use std::path::{Path, PathBuf};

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
pub(super) fn is_acp_question_request(tool_name: &str, tc_args: &serde_json::Value) -> bool {
    matches!(tool_name, "ask_question" | "AskUserQuestion")
        || tc_args
            .get("questions")
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty())
}

/// Extracts interactive questions from an ACP `session/request_permission` or
/// standalone question request, falling back to synthesizing a single question
/// from `toolCall.title` and non-reject `options` if `questions` is absent.
pub(super) fn parse_acp_questions(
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
pub(super) fn is_edit_tool(tool_name: &str) -> bool {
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

pub(super) fn is_shell_tool(tool_name: &str) -> bool {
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
/// 2. `[a] Always` for this exact action (`always`, see [`AlwaysAllowed`]; never
///    for read-only shell commands) and policy allowlists.
/// 3. Otherwise prompt the user.
pub fn evaluate_permission(
    can_write: bool,
    is_thread: bool,
    policy: PermissionPolicy,
    tool_name: &str,
    args: &serde_json::Value,
    cwd: &str,
    always: bool,
) -> PermissionOutcome {
    if let Some(why) = auto_deny_reason(can_write, is_thread, tool_name) {
        return PermissionOutcome::Deny(why);
    }
    // Side threads stay strictly read-only even under `yolo-all`.
    let effective_policy = if is_thread && policy == PermissionPolicy::YoloAll {
        PermissionPolicy::Yolo
    } else {
        policy
    };
    if should_auto_allow_tool(can_write, effective_policy, tool_name, args, cwd, always) {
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

/// Splits a shell command line on unquoted `&&`, `||`, `;`, or `|` operators.
/// Returns `None` on unclosed quotes, unquoted single `&` (backgrounding), or
/// unquoted subshell/group delimiters `(`, `)`, `{`, `}`.
pub(super) fn split_shell_segments(cmd: &str) -> Option<Vec<String>> {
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
            "read-thread" | "read-history" | "agents" | "--help" | "-h" | "--version" | "-V"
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
/// never bypasses the read-only shell allowlist.
pub fn should_auto_allow_tool(
    can_write: bool,
    policy: PermissionPolicy,
    tool_name: &str,
    args: &serde_json::Value,
    cwd: &str,
    always: bool,
) -> bool {
    if auto_deny_reason(can_write, false, tool_name).is_some() {
        return false;
    }
    if policy == PermissionPolicy::YoloAll {
        return true;
    }
    if always && (can_write || !is_shell_tool(tool_name)) {
        return true;
    }
    if can_write && policy == PermissionPolicy::Yolo {
        return true;
    }
    if can_write
        && matches!(
            policy,
            PermissionPolicy::AcceptEdits | PermissionPolicy::Auto
        )
        && is_edit_tool(tool_name)
    {
        return tool_paths_in_workspace(tool_name, args, cwd);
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
            tool_paths_in_workspace(tool_name, args, cwd)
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

/// Argument names agents use for the file or directory a tool touches.
const PATH_ARGS: [&str; 9] = [
    "Path",
    "path",
    "file_path",
    "notebook_path",
    "TargetFile",
    "AbsolutePath",
    "DirectoryPath",
    "SearchPath",
    "SearchDirectory",
];

fn tool_paths(args: &serde_json::Value) -> Vec<&str> {
    let single = PATH_ARGS.iter().filter_map(|k| args[k].as_str());
    let many = args["paths"].as_array().into_iter().flatten();
    single
        .chain(many.map(|p| p.as_str().unwrap_or("")))
        .collect()
}

/// What `[a] Always` covers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum AlwaysScope {
    /// Exactly this shell command.
    Command(String),
    /// Edits to exactly this file, with symlinks resolved.
    EditFile(PathBuf),
    /// This tool on exactly this path, with symlinks resolved.
    ToolPath(String, PathBuf),
    /// A tool that takes neither a command nor a path, such as a web search.
    Tool(String),
}

/// The scopes one request needs, or `None` when it can't be pinned down and so
/// can only be allowed once.
fn always_scopes(tool_name: &str, args: &serde_json::Value, cwd: &str) -> Option<Vec<AlwaysScope>> {
    let command = args["CommandLine"]
        .as_str()
        .or_else(|| args["command"].as_str());
    if is_shell_tool(tool_name) || command.is_some() {
        let command = command.map(str::trim).filter(|c| !c.is_empty())?;
        return Some(vec![AlwaysScope::Command(command.to_string())]);
    }
    let paths = tool_paths(args);
    if paths.is_empty() {
        return (!is_edit_tool(tool_name)).then(|| vec![AlwaysScope::Tool(tool_name.to_string())]);
    }
    paths
        .iter()
        .map(|p| {
            if p.is_empty() || p.starts_with('~') || p.split('/').any(|part| part == "..") {
                return None;
            }
            let real = real_destination(&Path::new(cwd).join(p))?;
            Some(if is_edit_tool(tool_name) {
                AlwaysScope::EditFile(real)
            } else {
                AlwaysScope::ToolPath(tool_name.to_string(), real)
            })
        })
        .collect()
}

/// Whether the permission card can offer `[a] Always`.
pub(super) fn can_always_allow(
    can_write: bool,
    tool_name: &str,
    args: &serde_json::Value,
    cwd: &str,
) -> bool {
    (can_write || !is_shell_tool(tool_name)) && always_scopes(tool_name, args, cwd).is_some()
}

/// The `[a]` choice's label: says exactly what it will cover.
pub(crate) fn always_label(tool_name: &str, args: &serde_json::Value) -> &'static str {
    if is_shell_tool(tool_name) || args["command"].is_string() || args["CommandLine"].is_string() {
        return "[a] Always allow this exact command";
    }
    match (tool_paths(args).len(), is_edit_tool(tool_name)) {
        (0, _) => "[a] Always allow this tool",
        (1, true) => "[a] Always allow edits to this file",
        (_, true) => "[a] Always allow edits to these files",
        (_, false) => "[a] Always allow this tool on this path",
    }
}

/// A channel's `[a] Always` choices. Running turns share it, so a new choice or
/// `/permissions reset` takes effect at once. Never saved to disk.
#[derive(Debug, Clone, Default)]
pub struct AlwaysAllowed(Arc<Mutex<HashSet<(String, AlwaysScope)>>>);

impl AlwaysAllowed {
    fn set(&self) -> std::sync::MutexGuard<'_, HashSet<(String, AlwaysScope)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn allow(&self, member: &str, tool_name: &str, args: &serde_json::Value, cwd: &str) {
        let scopes = always_scopes(tool_name, args, cwd).unwrap_or_default();
        let mut set = self.set();
        set.extend(scopes.into_iter().map(|s| (member.to_string(), s)));
    }

    /// Whether `member` may do everything this request asks for.
    pub fn covers(
        &self,
        member: &str,
        tool_name: &str,
        args: &serde_json::Value,
        cwd: &str,
    ) -> bool {
        let set = self.set();
        !set.is_empty()
            && always_scopes(tool_name, args, cwd).is_some_and(|scopes| {
                scopes
                    .into_iter()
                    .all(|s| set.contains(&(member.to_string(), s)))
            })
    }

    pub fn len(&self) -> usize {
        self.set().len()
    }

    /// Forgets every choice and returns how many there were.
    pub fn clear(&self) -> usize {
        self.set().drain().count()
    }
}

/// Whether every path in `args` is inside `cwd`. A read without a path searches
/// `cwd`; an edit without one has an unknown destination, so it must ask.
fn tool_paths_in_workspace(tool_name: &str, args: &serde_json::Value, cwd: &str) -> bool {
    let paths = tool_paths(args);
    if is_edit_tool(tool_name) && (paths.is_empty() || paths.contains(&"")) {
        return false;
    }
    paths
        .iter()
        .all(|p| p.is_empty() || path_in_workspace(p, cwd))
}

fn path_in_workspace(path: &str, cwd: &str) -> bool {
    // `..` can climb out even after a matching prefix; `~` is the home dir.
    if path.starts_with('~') || path.split('/').any(|part| part == "..") {
        return false;
    }
    let base = Path::new(cwd);
    if !base.is_absolute() {
        return false;
    }
    match (real_destination(&base.join(path)), real_destination(base)) {
        (Some(p), Some(base)) => p.starts_with(base),
        _ => false,
    }
}

/// `path` with symlinks resolved, allowing for parts that don't exist yet.
/// `None` when a link leads somewhere that can't be checked.
fn real_destination(path: &Path) -> Option<PathBuf> {
    for existing in path.ancestors() {
        if let Ok(real) = existing.canonicalize() {
            let missing = path.strip_prefix(existing).ok()?;
            return Some(real.join(missing));
        }
        if existing.symlink_metadata().is_ok() {
            return None;
        }
    }
    None
}
