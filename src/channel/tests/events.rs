use super::*;

#[test]
fn drain_runner_records_chronological_steps_and_separates_chunks() {
    let mut app = app();
    let msg_id = app.state.push_message("claude", "✎", "", None, false, true);
    app.running.insert(
        "claude".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id,
            can_write: true,
            bypass_launched: false,
            tool: None,
            thinking: false,
            compacting: false,
            had_session: false,
            after_step: false,
            started: Instant::now(),
            thread_root: None,
            also_main: false,
            barrier_id: None,
        },
    );
    let _ = app.tx.send(RunnerEvent::Thinking {
        member: "claude".into(),
        msg_id,
        text: Some("Inspecting ".into()),
        tokens: None,
    });
    let _ = app.tx.send(RunnerEvent::Thinking {
        member: "claude".into(),
        msg_id,
        text: Some("Cargo.toml".into()),
        tokens: Some(88),
    });
    let _ = app.tx.send(RunnerEvent::Chunk {
        msg_id,
        text: "Checking manifest.".into(),
    });
    let _ = app.tx.send(RunnerEvent::ToolStart {
        member: "claude".into(),
        msg_id,
        id: "tu-1".into(),
        parent_id: None,
        name: "Read".into(),
        summary: "Cargo.toml".into(),
        input: Some("file_path: Cargo.toml".into()),
    });
    let _ = app.tx.send(RunnerEvent::ToolDone {
        member: "claude".into(),
        msg_id,
        id: "tu-1".into(),
        parent_id: None,
        name: "Read".into(),
        summary: "Cargo.toml".into(),
        output: Some("[package]".into()),
        is_error: false,
        duration_ms: Some(90),
    });
    let _ = app.tx.send(RunnerEvent::Chunk {
        msg_id,
        text: "Looks clean.".into(),
    });
    app.drain_runner();

    let msg = app.state.get_msg(msg_id).unwrap();
    assert_eq!(msg.text, "Looks clean.");
    assert_eq!(msg.steps.len(), 3);
    assert!(matches!(
        &msg.steps[0],
        TraceStep::Thinking { text, tokens } if text == "Inspecting Cargo.toml" && *tokens == 88
    ));
    assert!(matches!(
        &msg.steps[1],
        TraceStep::Note { text } if text == "Checking manifest."
    ));
    assert!(matches!(
        &msg.steps[2],
        TraceStep::Tool(t) if t.name == "Read" && t.input.as_deref() == Some("file_path: Cargo.toml") && t.output.as_deref() == Some("[package]")
    ));
}

#[test]
fn paused_handoff_is_a_persistent_question_in_active_channel() {
    let mut app = app();
    // Keep claude busy so resolving never spawns a real CLI turn.
    app.running.insert("claude".into(), idle_turn(0));

    // Continue: fresh hop budget.
    let (msg_id, ev) = gemini_handoff_at_cap(&mut app);
    app.tx.send(ev).unwrap();
    app.drain_runner();
    let h = app.question_queue.front().and_then(|q| q.handoff.clone());
    assert_eq!(
        h.as_ref().map(|h| h.targets.clone()),
        Some(vec!["claude".into()])
    );
    assert_eq!(h.as_ref().map(|h| h.from.as_str()), Some("gemini"));
    assert!(app.pending.is_empty(), "handoff must wait for the user");
    assert!(app.notice.is_none(), "no fading toast");

    let (w, hgt) = (160u16, 30u16);
    let mut term = Terminal::new(TestBackend::new(w, hgt)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = render_rows(term.backend().buffer(), w, hgt)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(s.contains("hit the 2-hop limit"), "{s}");
    assert!(s.contains("One more hop"), "{s}");

    app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    assert!(app.question_queue.is_empty());
    let t = app.pending.iter().find(|t| t.member == "claude").unwrap();
    assert_eq!((t.auto_hops, t.up_to_msg_id), (0, msg_id));

    // One more hop: target runs at the cap, so its next handoff asks again.
    app.pending.clear();
    let (_, ev) = gemini_handoff_at_cap(&mut app);
    app.tx.send(ev).unwrap();
    app.drain_runner();
    app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
    let t = app.pending.iter().find(|t| t.member == "claude").unwrap();
    assert_eq!(t.auto_hops, 2);

    // Esc / Stop: nothing queued.
    app.pending.clear();
    let (_, ev) = gemini_handoff_at_cap(&mut app);
    app.tx.send(ev).unwrap();
    app.drain_runner();
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.question_queue.is_empty());
    assert!(app.pending.is_empty());
    assert!(
        app.notice
            .as_ref()
            .is_some_and(|(n, _)| n.starts_with("Stopped"))
    );
}

#[test]
fn paused_handoff_in_background_channel_goes_to_hud_and_custom_reply_routes() {
    let mut app = app();
    let main_id = app.state.id.clone();
    app.create_new_channel("auth");
    let auth_id = app.state.id.clone();
    app.running.insert("claude".into(), idle_turn(0));
    let (_, ev) = gemini_handoff_at_cap(&mut app);
    app.switch_channel(&main_id);

    app.bg_tx.send((auth_id.clone(), ev)).unwrap();
    app.drain_runner();
    let d = app
        .dispatches
        .iter()
        .find(|d| d.channel_id == auth_id)
        .expect("background handoff is surfaced in the HUD");
    let DispatchKind::Question(q) = &d.kind else {
        panic!("expected question dispatch");
    };
    assert!(q.handoff.is_some());
    let (did, qtext) = (d.id, q.questions[0].question.clone());

    // `o: other` reply is posted to that channel and handed to the target.
    let mut answers = BTreeMap::new();
    answers.insert(qtext, "just fix the tests".to_string());
    app.resolve_dispatch_question(did, QuestionReply::Answers(answers));
    assert!(app.dispatches.iter().all(|d| d.id != did));
    let slot = &app.bg_channels[&auth_id];
    let reply = slot.state.messages.last().unwrap();
    assert_eq!(
        (reply.author.as_str(), reply.text.as_str()),
        ("you", "just fix the tests")
    );
    let t = slot.pending.iter().find(|t| t.member == "claude").unwrap();
    assert_eq!((t.auto_hops, t.up_to_msg_id), (0, reply.id));
    assert!(
        app.state
            .messages
            .iter()
            .all(|m| m.text != "just fix the tests")
    );
}

#[test]
fn interim_prose_folds_into_note_and_promotes_if_no_trailing_text() {
    let mut app = app();
    let msg_id = app.state.push_message("claude", "✎", "", None, false, true);
    app.running.insert(
        "claude".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id,
            can_write: true,
            bypass_launched: false,
            tool: None,
            thinking: false,
            compacting: false,
            had_session: false,
            after_step: false,
            started: Instant::now(),
            thread_root: None,
            also_main: false,
            barrier_id: None,
        },
    );
    let _ = app.tx.send(RunnerEvent::Chunk {
        msg_id,
        text: "Checking status.".into(),
    });
    let _ = app.tx.send(RunnerEvent::ToolStart {
        member: "claude".into(),
        msg_id,
        id: "t1".into(),
        parent_id: None,
        name: "Read".into(),
        summary: "lib.rs".into(),
        input: None,
    });
    let _ = app.tx.send(RunnerEvent::Finished {
        member: "claude".into(),
        msg_id,
        thread_root: None,
        auto_hops: 0,
        session_id: None,
        final_text: None,
        stats: None,
        error: None,
    });
    app.drain_runner();
    // When a tool ran after the prose and there was no follow-up text,
    // the last note is NOT lost if it was the last step, or if tool came
    // after it we still keep the tool trace cleanly.
    let m = app.state.get_msg(msg_id).unwrap();
    assert!(!m.streaming);
    assert_eq!(m.text, "Checking status.");
    assert!(
        m.steps
            .iter()
            .any(|s| matches!(s, TraceStep::Tool(t) if t.name == "Read"))
    );
}

#[test]
fn subagent_child_tools_nest_under_parent_and_render_live_and_expanded() {
    let mut app = app();
    let msg_id = app.state.push_message("claude", "✎", "", None, false, true);
    app.running.insert("claude".into(), idle_turn(msg_id));

    let _ = app.tx.send(RunnerEvent::ToolStart {
        member: "claude".into(),
        msg_id,
        id: "ag-1".into(),
        parent_id: None,
        name: "Agent".into(),
        summary: "Explore: Audit auth".into(),
        input: None,
    });
    let _ = app.tx.send(RunnerEvent::ToolStart {
        member: "claude".into(),
        msg_id,
        id: "c-1".into(),
        parent_id: Some("ag-1".into()),
        name: "Read".into(),
        summary: "src/auth.rs".into(),
        input: None,
    });
    let _ = app.tx.send(RunnerEvent::ToolDone {
        member: "claude".into(),
        msg_id,
        id: "c-1".into(),
        parent_id: Some("ag-1".into()),
        name: "Read".into(),
        summary: "src/auth.rs".into(),
        output: Some("ok".into()),
        is_error: false,
        duration_ms: None,
    });
    let _ = app.tx.send(RunnerEvent::ToolStart {
        member: "claude".into(),
        msg_id,
        id: "c-2".into(),
        parent_id: Some("ag-1".into()),
        name: "Grep".into(),
        summary: "verify_token".into(),
        input: None,
    });
    app.drain_runner();

    let msg = app.state.get_msg(msg_id).unwrap();
    assert_eq!(msg.steps.len(), 1, "child steps must nest under Agent");
    let TraceStep::Tool(parent) = &msg.steps[0] else {
        panic!("expected Agent tool step");
    };
    assert_eq!(parent.children.len(), 2);
    assert!(parent.children[0].done);
    assert!(!parent.children[1].done);

    // Live compact view shows step count + currently active nested child step.
    let live: String = render_trace_lines(&msg.steps, false, true, "⠋", 90, "", Color::Cyan)
        .iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        live.contains("Running agent Explore: Audit auth · 2 steps"),
        "{live}"
    );
    assert!(live.contains("└─ ▸ Searching verify_token"), "{live}");

    // Expanded view shows the full nested child tree.
    let full: String = render_trace_lines(&msg.steps, true, true, "⠋", 90, "", Color::Cyan)
        .iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(full.contains("├─ ✓ Read src/auth.rs"), "{full}");
    assert!(full.contains("└─ ▸ Searching verify_token"), "{full}");
}

#[test]
fn claude_per_turn_cost_delta_and_detached_unread_and_compacting_status() {
    let mut app = app();

    // 1. Fresh Claude session: first turn keeps its exact cost; second turn subtracts it.
    let m1 = app.state.push_message("claude", "✎", "", None, false, true);
    app.running.insert("claude".into(), idle_turn(m1));
    let _ = app.tx.send(RunnerEvent::Compacting {
        member: "claude".into(),
        msg_id: m1,
        active: true,
        summary: None,
    });
    app.drain_runner();
    assert!(app.running["claude"].compacting);
    let live_trace: String = render_trace_lines(
        &app.state.get_msg(m1).unwrap().steps,
        false,
        true,
        "⠋",
        90,
        "",
        Color::Yellow,
    )
    .iter()
    .map(row_text)
    .collect::<Vec<_>>()
    .join("\n");
    assert!(live_trace.contains("Compacting context"), "{live_trace}");

    let _ = app.tx.send(RunnerEvent::Compacting {
        member: "claude".into(),
        msg_id: m1,
        active: false,
        summary: Some("367k → 24k".into()),
    });
    let _ = app.tx.send(RunnerEvent::Finished {
        member: "claude".into(),
        msg_id: m1,
        thread_root: None,
        auto_hops: 0,
        session_id: Some("sess-1".into()),
        final_text: Some("first reply".into()),
        stats: Some(state::TurnStats {
            duration_ms: 500,
            input_tokens: 100,
            output_tokens: 50,
            cache_read_tokens: 0,
            thinking_tokens: 0,
            cost_usd: Some(1.25),
        }),
        error: None,
    });
    app.drain_runner();
    let msg1 = app.state.get_msg(m1).unwrap();
    let c1 = msg1.stats.as_ref().unwrap().cost_usd.unwrap();
    assert!((c1 - 1.25).abs() < 1e-6, "got {c1}");
    let done_trace: String =
        render_trace_lines(&msg1.steps, true, false, "⠋", 90, "", Color::Yellow)
            .iter()
            .map(row_text)
            .collect::<Vec<_>>()
            .join("\n");
    assert!(
        done_trace.contains("✓ Compacted context (367k → 24k)"),
        "{done_trace}"
    );

    // 2. Second turn on same session while DETACHED: cost is delta (0.50), and
    //    active channel is NOT marked read until a client attaches.
    app.client_attached = false;
    let prev_read = app.state.last_read_msg_id;
    let m2 = app.state.push_message("claude", "✎", "", None, false, true);
    let mut t2 = idle_turn(m2);
    t2.had_session = true;
    app.running.insert("claude".into(), t2);
    let _ = app.tx.send(RunnerEvent::Finished {
        member: "claude".into(),
        msg_id: m2,
        thread_root: None,
        auto_hops: 0,
        session_id: Some("sess-1".into()),
        final_text: Some("second reply".into()),
        stats: Some(state::TurnStats {
            duration_ms: 400,
            input_tokens: 100,
            output_tokens: 50,
            cache_read_tokens: 0,
            thinking_tokens: 0,
            cost_usd: Some(1.75),
        }),
        error: None,
    });
    app.drain_runner();
    let c2 = app
        .state
        .get_msg(m2)
        .unwrap()
        .stats
        .as_ref()
        .unwrap()
        .cost_usd
        .unwrap();
    assert!((c2 - 0.50).abs() < 1e-6, "expected delta 0.50, got {c2}");
    assert_eq!(
        app.state.last_read_msg_id, prev_read,
        "detached finished turns must not mark messages read"
    );
    assert!(app.state.has_unread());

    // 3. Legacy resumed session without prior baseline seeds baseline and omits bogus total.
    app.state
        .members
        .get_mut("claude")
        .unwrap()
        .last_session_cost_micros = None;
    let m3 = app.state.push_message("claude", "✎", "", None, false, true);
    let mut t3 = idle_turn(m3);
    t3.had_session = true;
    app.running.insert("claude".into(), t3);
    let _ = app.tx.send(RunnerEvent::Finished {
        member: "claude".into(),
        msg_id: m3,
        thread_root: None,
        auto_hops: 0,
        session_id: Some("sess-1".into()),
        final_text: Some("legacy reply".into()),
        stats: Some(state::TurnStats {
            duration_ms: 300,
            input_tokens: 10,
            output_tokens: 10,
            cache_read_tokens: 0,
            thinking_tokens: 0,
            cost_usd: Some(62.0),
        }),
        error: None,
    });
    app.drain_runner();
    assert_eq!(
        app.state
            .get_msg(m3)
            .unwrap()
            .stats
            .as_ref()
            .unwrap()
            .cost_usd,
        None,
        "legacy resumed session must not report cumulative $62 as a single turn"
    );
}

#[test]
fn multi_agent_fanout_barrier_waits_for_all_peers_before_waking_coordinator() {
    let mut app = app();
    // Ensure all 3 default seats (claude, gemini, chatgpt) are active.
    assert!(app.state.members.contains_key("claude"));
    assert!(app.state.members.contains_key("gemini"));
    assert!(app.state.members.contains_key("chatgpt"));

    // 1. Gemini fans out to both @claude and @chatgpt.
    let g_msg = app.state.push_message("gemini", "✎", "", None, false, true);
    app.running.insert("gemini".into(), idle_turn(g_msg));
    let _ = app.tx.send(RunnerEvent::Finished {
        member: "gemini".into(),
        msg_id: g_msg,
        thread_root: None,
        auto_hops: 0,
        session_id: None,
        final_text: Some("@claude @chatgpt please review independently.".into()),
        stats: None,
        error: None,
    });
    // Use apply_runner_event directly so pump_all_queues doesn't spawn real CLIs.
    let ev = app.rx.try_recv().unwrap();
    apply_runner_event(&mut app.state, &mut app.running, &mut app.pending, ev);
    assert_eq!(app.state.barriers.len(), 1);
    let bid = app.state.barriers[0].id;
    assert_eq!(app.state.barriers[0].synthesizer.as_deref(), Some("gemini"));
    assert_eq!(app.pending.len(), 2);
    assert!(app.pending.iter().all(|p| p.barrier_id == Some(bid)));
    app.pending.clear();

    // 1b. An unrelated busy turn from Claude (barrier_id: None) MUST NOT count
    //     toward the new fan-out barrier!
    let unrelated = app.state.push_message("claude", "", "", None, false, true);
    app.running.insert("claude".into(), idle_turn(unrelated));
    apply_runner_event(
        &mut app.state,
        &mut app.running,
        &mut app.pending,
        RunnerEvent::Finished {
            member: "claude".into(),
            msg_id: unrelated,
            thread_root: None,
            auto_hops: 0,
            session_id: None,
            final_text: Some("Unrelated earlier reply.".into()),
            stats: None,
            error: None,
        },
    );
    assert!(
        app.state.barriers[0].completed.is_empty(),
        "unrelated turn must not satisfy barrier"
    );

    // 2. Claude's actual barrier turn finishes first and mentions @gemini —
    //    barrier must HOLD @gemini because @chatgpt hasn't finished yet!
    let c_msg = app.state.push_message("claude", "", "", None, false, true);
    let mut c_turn = idle_turn(c_msg);
    c_turn.barrier_id = Some(bid);
    app.running.insert("claude".into(), c_turn);
    apply_runner_event(
        &mut app.state,
        &mut app.running,
        &mut app.pending,
        RunnerEvent::Finished {
            member: "claude".into(),
            msg_id: c_msg,
            thread_root: None,
            auto_hops: 1,
            session_id: None,
            final_text: Some("Looks mostly good. Over to @gemini.".into()),
            stats: None,
            error: None,
        },
    );
    assert_eq!(app.state.barriers.len(), 1);
    assert_eq!(app.state.barriers[0].completed, vec!["claude"]);
    assert!(
        !app.pending.iter().any(|p| p.member == "gemini"),
        "synthesizer must not wake before all expected peers finish"
    );

    // 3. Stopping the remaining reviewer (@chatgpt) settles the barrier and
    //    STILL wakes @gemini with Claude's findings, authored by `tangent` (not `you`)!
    let o_msg = app.state.push_message("chatgpt", "", "", None, false, true);
    let mut o_turn = idle_turn(o_msg);
    o_turn.barrier_id = Some(bid);
    app.running.insert("chatgpt".into(), o_turn);
    app.cancel_member_with_tag("chatgpt", "[cancelled]");
    assert!(
        app.state.barriers.is_empty(),
        "stopping last reviewer must settle barrier"
    );
    assert!(
        app.pending.iter().any(|p| p.member == "gemini"),
        "synthesizer must wake with partial findings when remaining reviewer is stopped"
    );
    let trigger = app.state.messages.last().unwrap();
    assert_eq!(trigger.author, "tangent");
    assert_eq!(trigger.role_tag, "coordinator");
    assert!(trigger.text.contains("@claude ✓") && trigger.text.contains("@chatgpt ✗"));
}

#[test]
fn duplicate_compaction_done_events_deduplicate_in_trace() {
    let mut app = app();
    let msg_id = app.state.push_message("chatgpt", "", "", None, false, true);
    app.running.insert("chatgpt".into(), idle_turn(msg_id));
    let _ = app.tx.send(RunnerEvent::Compacting {
        member: "chatgpt".into(),
        msg_id,
        active: true,
        summary: None,
    });
    let _ = app.tx.send(RunnerEvent::Compacting {
        member: "chatgpt".into(),
        msg_id,
        active: false,
        summary: None,
    });
    let _ = app.tx.send(RunnerEvent::Compacting {
        member: "chatgpt".into(),
        msg_id,
        active: false,
        summary: None,
    });
    app.drain_runner();
    let compact_steps = app
        .state
        .get_msg(msg_id)
        .unwrap()
        .steps
        .iter()
        .filter(|s| matches!(s, TraceStep::Tool(t) if t.name == "compact"))
        .count();
    assert_eq!(
        compact_steps, 1,
        "duplicate compaction completion events must not create two trace steps"
    );
}

#[test]
fn away_summary_and_terminal_notifications_respect_detach_and_dnd() {
    let mut app = app();
    // Detach, finish a turn, and enqueue a permission request while detached.
    app.on_client_detached();
    assert!(!app.client_attached);
    let m1 = app.state.push_message("claude", "✎", "", None, false, true);
    app.running.insert("claude".into(), idle_turn(m1));
    let _ = app.tx.send(RunnerEvent::Finished {
        member: "claude".into(),
        msg_id: m1,
        thread_root: None,
        auto_hops: 0,
        session_id: None,
        final_text: Some("Finished refactor cleanly.".into()),
        stats: None,
        error: None,
    });
    app.drain_runner();
    assert!(app.state.has_unread(), "detached turn stays unread");

    // Reattach: builds AwaySummary modal and renders it cleanly.
    app.on_client_attached();
    assert!(app.away_summary.is_some());
    let (w, h) = (100u16, 24u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let screen: String = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("While you were away"), "{screen}");
    assert!(screen.contains("Finished refactor cleanly."), "{screen}");

    // Away modal owns keyboard, paste, and mouse input (never leaks typing behind it).
    for ch in "fix the parser".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.on_paste("pasted text");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 5,
        row: 5,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.away_summary.is_some());
    assert!(
        app.main_input.text.is_empty(),
        "typing/pasting while away modal is open must not leak to prompt"
    );
    assert_eq!(
        app.main_scroll_up, 0,
        "mouse scroll must not leak behind modal"
    );

    // Ctrl-Q keeps its normal leave behavior while away modal is open.
    app.daemon_mode = true;
    app.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
    assert_eq!(app.leave_prompt, Some(LeavePrompt::QuitOrDetach));
    app.leave_prompt = None;

    // Re-open away modal and verify Esc dismisses it and marks active channel read.
    app.away_summary = Some(AwaySummary {
        elapsed_secs: 10,
        events: Vec::new(),
        pending_prompts: 0,
        unread_channels: 1,
    });
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.away_summary.is_none());
    assert!(!app.state.has_unread());

    // Terminal OSC 9 notification sanitizes control characters in all fields
    // and is suppressed under DND.
    app.pending_raw_ansi.clear();
    app.notify_user("done", "tan\x1bgent", "clau\x07de", "all\x1b tests passed");
    assert_eq!(app.pending_raw_ansi.len(), 1);
    let seq = String::from_utf8(app.pending_raw_ansi.pop().unwrap()).unwrap();
    assert_eq!(
        seq,
        "\x1b]9;tangent (tangent): @claude all tests passed\x07"
    );

    app.dnd = true;
    app.notify_user("done", "tangent", "claude", "suppressed");
    assert!(app.pending_raw_ansi.is_empty());
}

#[test]
fn streaming_batch_coalesces_to_one_checkpoint_without_rewriting_traces() {
    use std::sync::atomic::Ordering;

    let dir = std::env::temp_dir().join(format!(
        "tangent-stream-save-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = ChannelStore::at(dir.clone());
    let save_calls = store.save_calls.clone();
    let trace_save_calls = store.trace_save_calls.clone();
    let (tx, rx) = mpsc::channel();
    let mut app = ChannelApp::new(
        ChannelState::from_config(&ChannelConfig::default()),
        Some(store),
        tx,
        rx,
    );
    let mid = app.state.push_message("chatgpt", "", "", None, false, true);
    app.running.insert("chatgpt".into(), idle_turn(mid));
    // Force stream checkpoint to be due before draining a burst of ToolDone,
    // Plan, Thinking, and Chunk events (all coalesced into 1 lightweight checkpoint).
    app.last_stream_save_by_channel.insert(
        app.state.id.clone(),
        Instant::now() - Duration::from_secs(10),
    );
    let _ = app.tx.send(RunnerEvent::ToolDone {
        member: "chatgpt".into(),
        msg_id: mid,
        id: "t1".into(),
        parent_id: None,
        name: "Read".into(),
        summary: "src/main.rs".into(),
        output: Some("ok".into()),
        is_error: false,
        duration_ms: Some(12),
    });
    let _ = app.tx.send(RunnerEvent::Plan {
        member: "chatgpt".into(),
        msg_id: mid,
        replace: true,
        entries: vec![PlanEntry {
            id: None,
            title: "Check persistence".into(),
            status: PlanStatus::InProgress,
        }],
    });
    for i in 0..20 {
        let _ = app.tx.send(RunnerEvent::Thinking {
            member: "chatgpt".into(),
            msg_id: mid,
            text: Some(format!("step {i} ")),
            tokens: Some(i as u64 + 1),
        });
    }
    for i in 0..20 {
        let _ = app.tx.send(RunnerEvent::Chunk {
            msg_id: mid,
            text: format!("tok{i} "),
        });
    }
    assert!(app.drain_runner());
    app.flush_persistence();
    assert_eq!(
        save_calls.load(Ordering::Relaxed),
        1,
        "burst of streaming + ToolDone + Plan events must coalesce to a single checkpoint write"
    );
    assert_eq!(
        trace_save_calls.load(Ordering::Relaxed),
        0,
        "mid-stream checkpoint must not rewrite the multi-MB .traces.json file"
    );

    // Next immediate burst inside the 2s window does 0 disk writes.
    let _ = app.tx.send(RunnerEvent::Chunk {
        msg_id: mid,
        text: "more".into(),
    });
    assert!(app.drain_runner());
    app.flush_persistence();
    assert_eq!(save_calls.load(Ordering::Relaxed), 1);

    // Finishing the turn triggers an immediate full save including `.traces.json`.
    let _ = app.tx.send(RunnerEvent::Finished {
        member: "chatgpt".into(),
        msg_id: mid,
        thread_root: None,
        auto_hops: 0,
        session_id: Some("codex-1".into()),
        final_text: None,
        stats: None,
        error: None,
    });
    assert!(app.drain_runner());
    app.flush_persistence();
    assert_eq!(save_calls.load(Ordering::Relaxed), 2);
    assert_eq!(trace_save_calls.load(Ordering::Relaxed), 1);

    let reloaded = ChannelStore::at(dir.clone()).load(&app.state.id).unwrap();
    let msg = reloaded.get_msg(mid).unwrap();
    assert!(msg.text.contains("tok19") && msg.text.contains("more"));
    assert!(!msg.steps.is_empty(), "traces persisted cleanly on finish");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn background_persistence_keeps_typing_latency_under_50ms_on_4mb_channel_with_slow_disk() {
    use std::sync::atomic::Ordering;

    let dir = std::env::temp_dir().join(format!(
        "tangent-perf-4mb-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = ChannelStore::at(dir.clone());
    let write_delay_ms = store.write_delay_ms.clone();
    let (tx, rx) = mpsc::channel();
    let mut app = ChannelApp::new(
        ChannelState::from_config(&ChannelConfig::default()),
        Some(store),
        tx,
        rx,
    );

    // Populate synthetic channel matching real scale: 625 messages (~730 KB text, ~4 MB traces).
    let msg_body =
        "This is a realistic engineering discussion line with context and code. ".repeat(16);
    let tool_out = "output line from command or file read with realistic payload.\n".repeat(100);
    for i in 0..625usize {
        let author = match i % 3 {
            0 => "you",
            1 => "gemini",
            _ => "chatgpt",
        };
        let mid =
            app.state
                .push_message(author, "", format!("#{i}: {msg_body}"), None, false, false);
        if author != "you" {
            app.state
                .get_msg_mut(mid)
                .unwrap()
                .steps
                .push(TraceStep::Tool(ToolCall {
                    id: format!("t-{i}"),
                    name: "Read".into(),
                    summary: format!("src/mod_{i}.rs"),
                    input: Some(format!("{{\"path\":\"src/mod_{i}.rs\"}}")),
                    output: Some(tool_out.clone()),
                    done: true,
                    is_error: false,
                    duration_ms: Some(15),
                    children: Vec::new(),
                }));
        }
    }
    app.state.bump_trace_rev();
    app.save();
    app.flush_persistence();

    // Verify synthetic files match the ~730 KB + ~4 MB realistic scale.
    let main_bytes = std::fs::metadata(dir.join(format!("{}.json", app.state.id)))
        .unwrap()
        .len();
    let trace_bytes = std::fs::metadata(dir.join(format!("{}.traces.json", app.state.id)))
        .unwrap()
        .len();
    assert!(
        main_bytes > 500_000,
        "expected >500 KB json, got {main_bytes}"
    );
    assert!(
        trace_bytes > 2_500_000,
        "expected >2.5 MB traces, got {trace_bytes}"
    );

    // Inject 250ms slow full-save disk writes (matching measured 207-807ms stalls).
    write_delay_ms.store(250, Ordering::Relaxed);

    // Open Agent View + start two concurrent streaming turns (gemini + chatgpt).
    let mut term = Terminal::new(TestBackend::new(140, 36)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    app.run_slash("view gemini chatgpt");
    let g_id = app.state.push_message("gemini", "✎", "", None, false, true);
    let c_id = app.state.push_message("chatgpt", "", "", None, false, true);
    app.running.insert("gemini".into(), idle_turn(g_id));
    app.running.insert("chatgpt".into(), idle_turn(c_id));
    // Warm the BodyCache for the initial frame.
    term.draw(|f| app.draw(f)).unwrap();

    // Trigger an immediate slow full save (250ms) in the background while typing 40 keys
    // alongside simultaneous streaming chunks + ToolDone + Plan events.
    app.save();
    let mut latencies_us: Vec<u128> = Vec::new();
    for i in 0..40usize {
        if i % 4 == 0 {
            let _ = app.tx.send(RunnerEvent::Chunk {
                msg_id: c_id,
                text: format!("streaming word {i} "),
            });
            let _ = app.tx.send(RunnerEvent::ToolDone {
                member: "gemini".into(),
                msg_id: g_id,
                id: format!("live-{i}"),
                parent_id: None,
                name: "Read".into(),
                summary: "src/channel/mod.rs".into(),
                output: Some("ok".into()),
                is_error: false,
                duration_ms: Some(10),
            });
            let _ = app.tx.send(RunnerEvent::Plan {
                member: "gemini".into(),
                msg_id: g_id,
                replace: true,
                entries: vec![PlanEntry {
                    id: None,
                    title: format!("Step {i}"),
                    status: PlanStatus::InProgress,
                }],
            });
            let _ = app.drain_runner();
        }
        let ch = (b'a' + (i as u8 % 26)) as char;
        let t0 = Instant::now();
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        term.draw(|f| app.draw(f)).unwrap();
        latencies_us.push(t0.elapsed().as_micros());
    }
    latencies_us.sort_unstable();
    let p50_ms = latencies_us[latencies_us.len() / 2] as f64 / 1000.0;
    let p95_ms =
        latencies_us[(latencies_us.len() * 95 / 100).min(latencies_us.len() - 1)] as f64 / 1000.0;
    let max_ms = *latencies_us.last().unwrap() as f64 / 1000.0;
    eprintln!(
        "typing latency under 250ms slow disk + 4MB traces ({main_bytes}B json, {trace_bytes}B traces): p50={p50_ms:.2}ms p95={p95_ms:.2}ms max={max_ms:.2}ms"
    );
    assert_eq!(app.main_input.text.len(), 40);
    let budget_ms = if cfg!(debug_assertions) { 100.0 } else { 50.0 };
    assert!(
        p95_ms < budget_ms,
        "keystroke-to-render p95 stalled on background disk write: {p95_ms:.1}ms (budget {budget_ms}ms)"
    );

    // Clear artificial delay before shutdown flush so test finishes fast.
    write_delay_ms.store(0, Ordering::Relaxed);
    app.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn persistence_worker_coalesces_respects_delete_orders_workspace_and_handles_crash_tmp() {
    use std::sync::atomic::Ordering;

    let dir = std::env::temp_dir().join(format!(
        "tangent-persist-durability-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = ChannelStore::at(dir.clone());
    let save_calls = store.save_calls.clone();
    let trace_save_calls = store.trace_save_calls.clone();
    let write_delay_ms = store.write_delay_ms.clone();

    let (tx, rx) = mpsc::channel();
    let mut app = ChannelApp::new(
        ChannelState::from_config(&ChannelConfig::default()),
        Some(store.clone()),
        tx,
        rx,
    );
    let ch1_id = app.state.id.clone();

    // 1. Slow first write occupies worker while we enqueue a full save followed
    //    by lightweight checkpoints -> worker coalesces them and NEVER downgrades full->checkpoint!
    app.state
        .push_message("you", "", "msg 1", None, false, false);
    app.save();
    app.flush_persistence();
    let calls_before = save_calls.load(Ordering::Relaxed);

    write_delay_ms.store(120, Ordering::Relaxed);
    let mid = app
        .state
        .push_message("gemini", "", "part 1", None, false, false);
    app.state
        .get_msg_mut(mid)
        .unwrap()
        .steps
        .push(TraceStep::Thinking {
            text: "reasoning".into(),
            tokens: 10,
        });
    app.state.bump_trace_rev();
    // Kick off in-flight slow full save on ch1...
    app.save();
    std::thread::sleep(Duration::from_millis(20));
    // ...then enqueue another full save AND 5 lightweight checkpoints while worker is busy.
    app.state.get_msg_mut(mid).unwrap().text = "part 2".into();
    app.save();
    for i in 0..5 {
        app.state.get_msg_mut(mid).unwrap().text = format!("part final {i}");
        app.save_checkpoint();
    }
    write_delay_ms.store(0, Ordering::Relaxed);
    app.flush_persistence();

    let reloaded = store.load(&ch1_id).unwrap();
    assert_eq!(reloaded.get_msg(mid).unwrap().text, "part final 4");
    assert_eq!(
        reloaded.get_msg(mid).unwrap().steps.len(),
        1,
        "pending full save must not be downgraded to checkpoint"
    );
    assert!(
        save_calls.load(Ordering::Relaxed) <= calls_before + 3,
        "5 queued checkpoints must coalesce into the pending slot"
    );
    assert!(trace_save_calls.load(Ordering::Relaxed) >= 1);

    // 2. Deleting a channel while a save is in-flight must never recreate it,
    //    and workspace.json written afterward stays consistent.
    app.create_new_channel("unused_ephemeral");
    let ch2_id = app.state.id.clone();
    write_delay_ms.store(80, Ordering::Relaxed);
    app.save();
    app.delete_channel_files(&ch2_id);
    app.open_order.retain(|id| id != &ch2_id);
    app.save_workspace();
    write_delay_ms.store(0, Ordering::Relaxed);
    app.flush_persistence();
    assert!(
        !dir.join(format!("{ch2_id}.json")).exists(),
        "deleted channel must never be recreated by an in-flight/queued save"
    );
    let ws = store.load_workspace().unwrap().expect("workspace saved");
    assert!(!ws.open_channels.contains(&ch2_id));

    // 3. Simulated forced termination mid-write: a partial `.tmp-*` file next to
    //    the previously committed `.json` leaves the channel cleanly recoverable.
    let tmp_crash = dir.join(format!("{ch1_id}.tmp-99999"));
    std::fs::write(&tmp_crash, b"{\"id\":\"truncated").unwrap();
    let recovered = store.load(&ch1_id).unwrap();
    assert_eq!(recovered.get_msg(mid).unwrap().text, "part final 4");

    // 4. Keystroke burst helper batches printable chars only when no modal/card is open.
    assert!(app.can_batch_printable_keys());
    assert!(is_printable_key_event(&TermEvent::Key(KeyEvent::new(
        KeyCode::Char('x'),
        KeyModifiers::NONE
    ))));
    assert!(!is_printable_key_event(&TermEvent::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE
    ))));
    assert!(!is_printable_key_event(&TermEvent::Key(KeyEvent::new(
        KeyCode::Char('s'),
        KeyModifiers::CONTROL
    ))));
    app.help = true;
    assert!(!app.can_batch_printable_keys());
    app.help = false;

    app.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn add_fresh_refuses_busy_member_ignores_stale_session_and_flushes_traces_periodically() {
    use std::sync::atomic::Ordering;

    let dir = std::env::temp_dir().join(format!(
        "tangent-fresh-trace-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = ChannelStore::at(dir.clone());
    let trace_save_calls = store.trace_save_calls.clone();
    let (tx, rx) = mpsc::channel();
    let mut app = ChannelApp::new(
        ChannelState::from_config(&ChannelConfig::default()),
        Some(store),
        tx,
        rx,
    );

    // 1. `/add claude claude --fresh` is refused while `claude` is running.
    let m1 = app.state.push_message("claude", "✎", "", None, false, true);
    app.running.insert("claude".into(), idle_turn(m1));
    app.state.members.get_mut("claude").unwrap().session_id = Some("old-sid".into());
    app.notice = None;
    app.run_slash("add claude claude --fresh");
    assert!(
        app.notice
            .as_ref()
            .is_some_and(|(n, _)| n.contains("currently running or has queued")),
        "{:?}",
        app.notice
    );
    assert_eq!(
        app.state.members["claude"].session_id.as_deref(),
        Some("old-sid")
    );

    // 2. After `/remove claude` + `/add --fresh claude`, late `Session` and
    //    `Finished` events from the cancelled old turn must NOT restore `old-sid`!
    app.run_slash("remove claude");
    app.run_slash("add --fresh claude");
    assert_eq!(app.state.members["claude"].session_id, None);
    let _ = app.tx.send(RunnerEvent::Session {
        member: "claude".into(),
        thread_root: None,
        session_id: "stale-sid".into(),
    });
    let _ = app.tx.send(RunnerEvent::Finished {
        member: "claude".into(),
        msg_id: m1,
        thread_root: None,
        auto_hops: 0,
        session_id: Some("stale-sid".into()),
        final_text: Some("late".into()),
        stats: None,
        error: None,
    });
    app.drain_runner();
    assert_eq!(
        app.state.members["claude"].session_id, None,
        "stale turn events must never overwrite a fresh seat's session_id"
    );

    // 3. Long streaming turn flushes `.traces.json` periodically after 30s so a
    //    mid-turn crash preserves folded trace steps.
    let m2 = app.state.push_message("gemini", "", "", None, false, true);
    app.running.insert("gemini".into(), idle_turn(m2));
    app.flush_persistence();
    let traces_before = trace_save_calls.load(Ordering::Relaxed);
    app.last_stream_save_by_channel.insert(
        app.state.id.clone(),
        Instant::now() - Duration::from_secs(5),
    );
    app.last_trace_save_by_channel.insert(
        app.state.id.clone(),
        Instant::now() - Duration::from_secs(35),
    );
    let _ = app.tx.send(RunnerEvent::ToolDone {
        member: "gemini".into(),
        msg_id: m2,
        id: "t-long".into(),
        parent_id: None,
        name: "Read".into(),
        summary: "src/main.rs".into(),
        output: Some("contents".into()),
        is_error: false,
        duration_ms: Some(15),
    });
    app.drain_runner();
    app.flush_persistence();
    assert_eq!(
        trace_save_calls.load(Ordering::Relaxed),
        traces_before + 1,
        "30s periodic flush during a long turn must write .traces.json"
    );

    app.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
