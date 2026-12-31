//! Gemini (`agy acp`) JSON-RPC runner.

use super::*;

/// JSON-RPC ids at and above this are `session/set_config_option` calls for
/// `/opt` session options (one per option, in order).
const OPTION_RPC_BASE: u64 = 100;

pub(super) fn agy_acp_mode_id(can_write: bool, policy: PermissionPolicy) -> &'static str {
    if !can_write {
        "plan"
    } else {
        match policy {
            // In `agy acp`, mode choices are `default`, `accept-edits`, and `plan`;
            // `yolo` adds `--dangerously-skip-permissions` on the ACP process.
            PermissionPolicy::AcceptEdits
            | PermissionPolicy::Auto
            | PermissionPolicy::Yolo
            | PermissionPolicy::YoloAll => "accept-edits",
        }
    }
}

pub(super) fn acp_tool_args(tc: &serde_json::Value) -> &serde_json::Value {
    if tc["args"].is_object() {
        &tc["args"]
    } else {
        &tc["rawInput"]
    }
}

/// Runs one `agy` turn over ACP (`agy acp`), supporting `session/resume`,
/// `session/set_mode`, live streaming updates, and interactive
/// `session/request_permission` approval callbacks in `#tangent`.
pub(super) fn run_agy_acp_loop(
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
                            spec.current_permission_policy(),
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
                                        can_write: spec.can_write,
                                        input: tc_args.clone(),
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
                                    if let Some((prev_used, _)) = last_context_usage
                                        && prev_used >= 50_000
                                        && used.saturating_mul(2) < prev_used
                                    {
                                        let _ = tx.send(RunnerEvent::Compacting {
                                            member: spec.member.clone(),
                                            msg_id: spec.msg_id,
                                            active: false,
                                            summary: Some(format!(
                                                "{} → {}",
                                                format_compact_tokens(prev_used),
                                                format_compact_tokens(used)
                                            )),
                                        });
                                    }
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
