//! Claude Code bidirectional `stream-json` runner, context tracker, and parser.

use super::*;

/// Detects Claude Code's live compaction status and completion boundary events.
pub(super) fn parse_claude_compaction_event(
    line: &str,
    was_compacting: bool,
) -> Option<(bool, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    if v["type"].as_str() != Some("system") {
        return None;
    }
    match v["subtype"].as_str() {
        Some("status") => {
            if v["status"].as_str() == Some("compacting") {
                Some((true, None))
            } else if was_compacting {
                Some((false, None))
            } else {
                None
            }
        }
        Some("compact_boundary") => {
            let meta = v
                .get("compact_metadata")
                .or_else(|| v.get("compactMetadata"))
                .unwrap_or(&serde_json::Value::Null);
            let pre = meta["pre_tokens"]
                .as_u64()
                .or_else(|| meta["preTokens"].as_u64())
                .unwrap_or(0);
            let post = meta["post_tokens"]
                .as_u64()
                .or_else(|| meta["postTokens"].as_u64())
                .or_else(|| meta["new_tokens"].as_u64())
                .unwrap_or(0);
            let summary = match (pre, post) {
                (p, q) if p > 0 && q > 0 => Some(format!(
                    "{} → {}",
                    format_compact_tokens(p),
                    format_compact_tokens(q)
                )),
                (p, _) if p > 0 => Some(format!("from {}", format_compact_tokens(p))),
                (_, q) if q > 0 => Some(format!("to {}", format_compact_tokens(q))),
                _ => None,
            };
            Some((false, summary))
        }
        _ => None,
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

pub(super) const CLAUDE_CTX_REQ_ID: &str = "tangent-ctx";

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
pub(super) struct ClaudeContextTracker {
    used: Option<u64>,
    limit: Option<u64>,
    observed_auto_limit: Option<u64>,
}

impl ClaudeContextTracker {
    pub(super) fn observe_line(&mut self, line: &str) -> Option<(u64, u64)> {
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

/// Parses one NDJSON line from Claude Code's `stream-json` output.
pub fn parse_stream_line(kind: MemberKind, line: &str) -> ParsedLine {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return ParsedLine::Ignore;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return ParsedLine::Ignore;
    };
    match kind {
        MemberKind::Claude => parse_claude(&v),
        MemberKind::Gemini | MemberKind::Chatgpt => ParsedLine::Ignore,
    }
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

pub(super) fn run_claude_loop(
    spec: TurnSpec,
    mut child: std::process::Child,
    stdin: Option<ChildStdin>,
    stdout: Option<std::process::ChildStdout>,
    steer_rx: Option<mpsc::Receiver<String>>,
    err_handle: std::thread::JoinHandle<String>,
    tx: Sender<RunnerEvent>,
) {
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
    let mut is_compacting = false;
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
                        if let Some((active, summary)) =
                            parse_claude_compaction_event(&line, is_compacting)
                        {
                            is_compacting = active;
                            let _ = tx.send(RunnerEvent::Compacting {
                                member: spec.member.clone(),
                                msg_id: spec.msg_id,
                                active,
                                summary,
                            });
                        }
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
                            if let Some(pos) = pending_creates.iter().position(|(t, _)| *t == id) {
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
                            } else if !plan_tool_ids.contains(&id) && !is_plan_tool_name(&name) {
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
                            if matches!(tool_name.as_str(), "AskUserQuestion" | "ask_question") {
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
                                    let _ =
                                        tx.send(RunnerEvent::QuestionRequest(QuestionRequest {
                                            member: spec.member.clone(),
                                            thread_root: spec.thread_root,
                                            questions,
                                            reply: q_tx,
                                            handoff: None,
                                        }));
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
                                spec.current_permission_policy(),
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
                            let _ = tx.send(RunnerEvent::PermissionRequest(PermissionRequest {
                                member: spec.member.clone(),
                                thread_root: spec.thread_root,
                                tool_name: tool_name.clone(),
                                summary,
                                reason,
                                can_always,
                                can_write: spec.can_write,
                                input: input.clone(),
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
                                result_error =
                                    clean_text.or_else(|| Some("agent reported an error".into()));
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
            .or_else(|| denied_tool.map(|tool| format!("[stopped: permission denied for {tool}]")))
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
}
