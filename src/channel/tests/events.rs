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
            tool: None,
            thinking: false,
            after_step: false,
            started: Instant::now(),
            thread_root: None,
            also_main: false,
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
            tool: None,
            thinking: false,
            after_step: false,
            started: Instant::now(),
            thread_root: None,
            also_main: false,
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
