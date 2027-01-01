//! ChatGPT (`codex app-server --stdio`) JSON-RPC runner.

use super::*;
use std::collections::HashMap;

/// Computes Codex's effective auto-compaction threshold from the reported
/// `modelContextWindow` and an optional user `model_auto_compact_token_limit`.
///
/// Codex auto-compacts at 90% of the full model context window, while the
/// `modelContextWindow` it reports is already scaled to 95% of the full window
/// (`0.90 / 0.95 = 18/19`). For example, a reported `258,400` maps to `244,800`.
/// If the user configured a lower `model_auto_compact_token_limit`, use that.
pub(super) fn codex_compact_limit(window: u64, custom_limit: Option<u64>) -> u64 {
    let default_limit = (window.saturating_mul(18) / 19).max(1);
    match custom_limit.filter(|&n| n > 0) {
        Some(custom) => default_limit.min(custom).max(1),
        None => default_limit,
    }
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

/// Every file a Codex `fileChange` item writes, including rename targets.
fn codex_change_paths(item: &serde_json::Value) -> Vec<String> {
    item["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|c| [c["path"].as_str(), c["kind"]["move_path"].as_str()])
        .flatten()
        .map(str::to_string)
        .collect()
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
            let paths: Vec<String> = codex_change_paths(item)
                .iter()
                .map(|p| shorten_path(p))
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
pub(super) fn run_codex_app_server_loop(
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

    let is_yolo = matches!(
        spec.permission_policy,
        PermissionPolicy::Yolo | PermissionPolicy::YoloAll
    );
    let sandbox = if !spec.can_write {
        "read-only"
    } else if is_yolo {
        "danger-full-access"
    } else {
        "workspace-write"
    };
    let approval_policy = if !spec.can_write || is_yolo {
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
    // Files touched by each `fileChange` item, keyed by item ID.
    let mut file_changes: HashMap<String, Vec<String>> = HashMap::new();
    let mut denied_tool: Option<String> = None;
    let mut stop_reason: Option<String> = None;
    let mut emitted_text = false;
    let mut last_context_usage: Option<(u64, u64)> = None;
    let mut custom_auto_compact_limit: Option<u64> = None;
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
                                    spec.current_permission_policy(),
                                    "Bash",
                                    &input_val,
                                    &cwd,
                                    spec.always_allowed.covers(
                                        &spec.member,
                                        "Bash",
                                        &input_val,
                                        &cwd,
                                    ),
                                ) {
                                    PermissionOutcome::Deny(why) => {
                                        denied_tool = Some(format!("Bash ({why})"));
                                        "decline"
                                    }
                                    PermissionOutcome::Allow => "accept",
                                    PermissionOutcome::Prompt => {
                                        let (dec_tx, dec_rx) = mpsc::channel();
                                        let _ = tx.send(RunnerEvent::PermissionRequest(
                                            PermissionRequest {
                                                member: spec.member.clone(),
                                                thread_root: spec.thread_root,
                                                tool_name: "Bash".into(),
                                                summary: permission_detail(&input_val),
                                                reason,
                                                can_always: can_always_allow(
                                                    spec.can_write,
                                                    "Bash",
                                                    &input_val,
                                                    &cwd,
                                                ),
                                                can_write: spec.can_write,
                                                input: input_val.clone(),
                                                reply: dec_tx,
                                            },
                                        ));
                                        match dec_rx.recv().unwrap_or(PermissionDecision::Deny) {
                                            PermissionDecision::Allow
                                            | PermissionDecision::Always => "accept",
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
                                // Codex writes inside the workspace without asking, so
                                // this is an exception. The request itself names no file.
                                let params = &v["params"];
                                let mut paths = params["itemId"]
                                    .as_str()
                                    .and_then(|id| file_changes.get(id).cloned())
                                    .unwrap_or_default();
                                if let Some(root) = params["grantRoot"].as_str() {
                                    paths.push(root.to_string());
                                }
                                let reason = params["reason"].as_str().unwrap_or("").to_string();
                                let summary = if paths.is_empty() {
                                    "files not listed by the agent".to_string()
                                } else {
                                    paths.join(", ")
                                };
                                let input_val = serde_json::json!({ "paths": paths });
                                let decision = match evaluate_permission(
                                    spec.can_write,
                                    spec.thread_root.is_some(),
                                    spec.current_permission_policy(),
                                    "Edit",
                                    &input_val,
                                    &cwd,
                                    spec.always_allowed.covers(
                                        &spec.member,
                                        "Edit",
                                        &input_val,
                                        &cwd,
                                    ),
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
                                                summary,
                                                reason,
                                                can_always: can_always_allow(
                                                    spec.can_write,
                                                    "Edit",
                                                    &input_val,
                                                    &cwd,
                                                ),
                                                can_write: spec.can_write,
                                                input: input_val.clone(),
                                                reply: dec_tx,
                                            },
                                        ));
                                        match dec_rx.recv().unwrap_or(PermissionDecision::Deny) {
                                            PermissionDecision::Allow
                                            | PermissionDecision::Always => "accept",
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
                                if item["type"].as_str() == Some("fileChange") {
                                    file_changes.insert(id.clone(), codex_change_paths(item));
                                }
                                if matches!(
                                    item["type"].as_str(),
                                    Some("contextCompaction" | "context_compaction")
                                ) {
                                    let _ = tx.send(RunnerEvent::Compacting {
                                        member: spec.member.clone(),
                                        msg_id: spec.msg_id,
                                        active: true,
                                        summary: None,
                                    });
                                } else if let Some(t) = parse_codex_tool_item(item) {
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
                                if matches!(
                                    item["type"].as_str(),
                                    Some("contextCompaction" | "context_compaction")
                                ) {
                                    let _ = tx.send(RunnerEvent::Compacting {
                                        member: spec.member.clone(),
                                        msg_id: spec.msg_id,
                                        active: false,
                                        summary: None,
                                    });
                                } else if item["type"].as_str() == Some("agentMessage") {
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
                                        limit: codex_compact_limit(
                                            window,
                                            custom_auto_compact_limit,
                                        ),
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
                                let _ = tx.send(RunnerEvent::Compacting {
                                    member: spec.member.clone(),
                                    msg_id: spec.msg_id,
                                    active: false,
                                    summary: None,
                                });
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
                            let mut cfg_params = serde_json::Map::new();
                            if let Some(ref cwd) = spec.cwd {
                                cfg_params
                                    .insert("cwd".into(), serde_json::json!(cwd.to_string_lossy()));
                            }
                            write_req(&serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": 4,
                                "method": "config/read",
                                "params": serde_json::Value::Object(cfg_params)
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
                        Some(4) => {
                            if v.get("error").is_none() {
                                custom_auto_compact_limit =
                                    v["result"]["config"]["model_auto_compact_token_limit"]
                                        .as_u64()
                                        .filter(|&n| n > 0);
                                if let Some((used, window)) = last_context_usage {
                                    let _ = tx.send(RunnerEvent::ContextUsage {
                                        member: spec.member.clone(),
                                        thread_root: spec.thread_root,
                                        used,
                                        limit: codex_compact_limit(
                                            window,
                                            custom_auto_compact_limit,
                                        ),
                                    });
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
