use super::*;

#[test]
fn main_wakes_once_after_thread_replies_to_a_cross_post() {
    let mut app = app();
    let root = app
        .state
        .push_message("claude", "✎", "root", None, false, false);
    app.state
        .push_message("you", "", "also to main", Some(root), true, false);
    let reply = app
        .state
        .push_message("gemini", "", "answer", Some(root), true, false);

    // Another answer to the cross-post is still queued: don't wake yet.
    app.pending.push_back(PendingTurn {
        member: "claude".into(),
        thread_root: Some(root),
        up_to_msg_id: reply,
        auto_hops: 0,
        also_main: true,
        barrier_id: None,
    });
    app.wake_main_after_thread(root);
    assert_eq!(app.pending.len(), 1);

    app.pending.clear();
    app.wake_main_after_thread(root);
    app.wake_main_after_thread(root);
    let main: Vec<&PendingTurn> = app
        .pending
        .iter()
        .filter(|p| p.thread_root.is_none())
        .collect();
    assert_eq!(main.len(), 1, "{:?}", app.pending);
    assert_eq!(main[0].member, "claude");
    assert_eq!(main[0].up_to_msg_id, reply);
    assert!(!main[0].also_main);
}

#[test]
fn cross_channel_same_repo_writer_guard_blocks_only_matching_cwd() {
    let mut app = app();
    app.state.cwd = "/tmp/repo-a".into();
    let a1 = app.state.id.clone();

    app.create_new_channel("a2");
    app.state.cwd = "/tmp/repo-a".into();
    let a2 = app.state.id.clone();

    app.create_new_channel("b1");
    app.state.cwd = "/tmp/repo-b".into();
    let _b1 = app.state.id.clone();

    // Mark writer running in background channel a1 (/tmp/repo-a).
    app.bg_channels.get_mut(&a1).unwrap().running.insert(
        "claude".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: 1,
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

    // /tmp/repo-b is NOT blocked; /tmp/repo-a IS blocked.
    assert!(!app.active_writer_busy_for_cwd("/tmp/repo-b"));
    assert!(app.active_writer_busy_for_cwd("/tmp/repo-a"));
    app.switch_channel(&a2);
    assert!(app.member_busy_for_scope("claude", None));
    assert!(!app.member_busy_for_scope("gemini", None));
}

#[test]
fn queued_writer_message_names_cross_channel_lock_holder() {
    let mut app = app();
    app.state.cwd = "/tmp/repo-a".into();
    app.state.name = "busy".into();
    let busy = app.state.id.clone();
    app.create_new_channel("idle");
    app.state.cwd = "/tmp/repo-a".into();
    let writer = app.state.writer.clone();
    app.bg_channels.get_mut(&busy).unwrap().running.insert(
        writer.clone(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: 1,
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
    let wait = format!("waiting on #busy (@{writer} ✎)");
    let (w, h) = (160u16, 30u16);
    let screen = |app: &mut ChannelApp| {
        app.notice = None;
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        render_rows(term.backend().buffer(), w, h)
            .into_iter()
            .map(|r| r.concat())
            .collect::<Vec<_>>()
            .join("\n")
    };

    // Pre-delivery queued message: badge + footer both name the blocker.
    app.state.queued_inputs.push(QueuedMessage {
        text: "please edit".into(),
        thread_root: None,
        also_in_main: false,
        targets: vec![writer.clone()],
    });
    let s = screen(&mut app);
    assert!(s.contains(&format!("queued · {wait} · ↑ to edit")), "{s}");
    assert!(
        s.contains(&format!(" 1 queued · {wait} · ↑ to edit")),
        "{s}"
    );
    assert!(
        !s.contains("Ctrl-K channels"),
        "must not show idle hint: {s}"
    );

    // Delivered but still pending behind the lock.
    app.state.queued_inputs.clear();
    app.pending.push_back(PendingTurn {
        member: writer.clone(),
        thread_root: None,
        up_to_msg_id: 1,
        auto_hops: 0,
        also_main: false,
        barrier_id: None,
    });
    let s = screen(&mut app);
    assert!(
        s.contains(&format!("1 turn(s) queued · {wait} · Esc stops")),
        "{s}"
    );

    // Lock released: generic text, no stale blocker.
    app.bg_channels.get_mut(&busy).unwrap().running.clear();
    let s = screen(&mut app);
    assert!(
        s.contains("1 turn(s) queued behind single-writer lock"),
        "{s}"
    );
    assert!(!s.contains("waiting on #busy"), "{s}");
}

#[test]
fn esc_opens_one_key_stop_picker_and_stops_only_chosen_agent() {
    let mut app = app();
    let cm = app
        .state
        .push_message("claude", "✎", "working", None, false, true);
    let gm = app
        .state
        .push_message("gemini", "", "reviewing", None, false, true);
    app.running.insert(
        "claude".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: cm,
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
    app.running.insert(
        "gemini".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: gm,
            can_write: false,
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

    // Esc with 2+ agents opens the 1-key stop picker instead of killing both.
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.stop_picker);
    assert_eq!(app.running.len(), 2);

    let (w, h) = (120u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let status = render_rows(term.backend().buffer(), w, h)[h as usize - 1].concat();
    assert!(status.contains("[c] @claude"), "{status}");
    assert!(status.contains("[g] @gemini"), "{status}");
    assert!(status.contains("[a] all"), "{status}");

    // Pressing `c` stops ONLY claude and leaves gemini running!
    app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert!(!app.stop_picker);
    assert!(!app.running.contains_key("claude"));
    assert!(app.running.contains_key("gemini"));
    assert!(app.state.get_msg(cm).unwrap().text.contains("[cancelled]"));
    assert!(app.state.get_msg(gm).unwrap().streaming);

    // `/stop gemini` stops the remaining agent cleanly.
    app.run_slash("stop gemini");
    assert!(app.running.is_empty());
    assert!(app.state.get_msg(gm).unwrap().text.contains("[cancelled]"));
}

#[test]
fn start_turn_skips_empty_prompt_without_pushing_blank_message() {
    let mut app = app();
    let user_msg = app
        .state
        .push_message("you", "", "hello", None, false, false);
    {
        let m = app.state.members.get_mut("claude").unwrap();
        m.session_id = Some("sess-1".into());
        m.command = vec!["nonexistent-binary-must-not-spawn".into()];
    }
    app.state.mark_briefed("claude", user_msg);
    let before = app.state.messages.len();

    // `up_to_msg_id <= last_seen_id` with an active session and unchanged brief
    // yields an empty prompt; start_turn must no-op without pushing a bubble.
    app.start_turn(PendingTurn {
        member: "claude".into(),
        thread_root: None,
        up_to_msg_id: user_msg,
        auto_hops: 0,
        also_main: false,
        barrier_id: None,
    });
    assert!(app.running.is_empty());
    assert_eq!(app.state.messages.len(), before);
}

#[test]
fn queued_native_slash_commands_stay_ordered_and_unmerged() {
    let mut app = app();
    let m1 = app
        .state
        .push_message("you", "", "@claude /compact", None, false, false);
    let m2 = app
        .state
        .push_message("you", "", "@claude /usage", None, false, false);
    let m3 = app
        .state
        .push_message("you", "", "@claude now review", None, false, false);
    let m4 = app
        .state
        .push_message("you", "", "@claude also check tests", None, false, false);

    for up_to in [m1, m2, m3, m4] {
        push_pending_coalesced(
            &app.state,
            &mut app.pending,
            PendingTurn {
                member: "claude".into(),
                thread_root: None,
                up_to_msg_id: up_to,
                auto_hops: 0,
                also_main: false,
                barrier_id: None,
            },
        );
    }
    // Two native commands stay separate, and the two normal messages coalesce AFTER them.
    assert_eq!(app.pending.len(), 3);
    assert_eq!(app.pending[0].up_to_msg_id, m1);
    assert_eq!(app.pending[1].up_to_msg_id, m2);
    assert_eq!(app.pending[2].up_to_msg_id, m4);
}

#[test]
fn quitting_the_daemon_tells_the_client_whether_the_final_save_worked() {
    use crate::daemon::{ClientWriter, ServerMsg, read_raw_frame};
    let quit = |app: &mut ChannelApp| {
        let (server, mut client) = std::os::unix::net::UnixStream::pair().unwrap();
        let result = finish_daemon(app, Some(ClientWriter::spawn(server).unwrap()));
        // The notice is on the wire before `finish_daemon` returns.
        client.set_nonblocking(true).unwrap();
        let (_, body) = read_raw_frame(&mut client).unwrap();
        match serde_json::from_slice(&body).unwrap() {
            ServerMsg::Shutdown { error } => (result.is_ok(), error),
            _ => panic!("expected a shutdown notice"),
        }
    };
    let path = std::env::temp_dir().join(format!("tangent-daemon-quit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);

    let mut good = app();
    good.set_store(ChannelStore::at(path.clone()));
    assert_eq!(quit(&mut good), (true, None));
    std::fs::remove_dir_all(&path).unwrap();

    std::fs::write(&path, b"blocker").unwrap();
    let mut bad = app();
    bad.set_store(ChannelStore::at(path.clone()));
    let (ok, error) = quit(&mut bad);
    assert!(!ok);
    assert!(error.is_some_and(|e| e.starts_with("Save failed:")));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_failed_final_save_becomes_the_exit_error() {
    let bad_path = std::env::temp_dir().join(format!("tangent-exit-save-{}", std::process::id()));
    std::fs::write(&bad_path, b"blocker").unwrap();
    let mut app = app();
    app.set_store(ChannelStore::at(bad_path.clone()));
    let err = app.shutdown_and_report().unwrap_err().to_string();
    assert!(err.starts_with("Save failed:"), "{err}");
    let _ = std::fs::remove_file(&bad_path);
}

#[test]
fn always_allow_is_scoped_per_agent_and_save_errors_surface_in_footer() {
    let mut app = app();
    // Approving [a] Always for writer `claude` must NOT grant `Bash` to `chatgpt`.
    let (tx, _rx) = mpsc::channel();
    app.perm_queue.push_back(PermissionRequest {
        member: "claude".into(),
        thread_root: None,
        tool_name: "Bash".into(),
        summary: "cargo test".into(),
        reason: String::new(),
        can_always: true,
        can_write: true,
        input: serde_json::json!({"command": "cargo test"}),
        reply: tx,
    });
    app.resolve_permission(PermissionDecision::Always);
    let cwd = app.state.effective_cwd();
    let covers = |app: &ChannelApp, who: &str, cmd: &str| {
        let args = serde_json::json!({ "command": cmd });
        app.always_allowed.covers(who, "Bash", &args, &cwd)
    };
    assert!(covers(&app, "claude", "cargo test"));
    assert!(!covers(&app, "claude", "cargo publish"));
    assert!(!covers(&app, "chatgpt", "cargo test"));
    app.run_slash("permissions reset");
    assert!(!covers(&app, "claude", "cargo test"));

    // A save failure surfaces persistently in the footer until a later save succeeds.
    let bad_path = std::env::temp_dir().join(format!("tangent-not-a-dir-{}", std::process::id()));
    std::fs::write(&bad_path, b"blocker").unwrap();
    app.set_store(ChannelStore::at(bad_path.clone()));
    app.save();
    app.flush_persistence();
    assert!(app.active_save_error().is_some());
    let (w, h) = (120u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let footer = render_rows(term.backend().buffer(), w, h)[h as usize - 1].concat();
    assert!(footer.contains("Save failed:"), "{footer}");
    let _ = std::fs::remove_file(&bad_path);

    // Pointing at a valid dir succeeds, clears the banner, and writes with 0600 on Unix.
    let ok_dir = std::env::temp_dir().join(format!("tangent-save-ok-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ok_dir);
    app.set_store(ChannelStore::at(ok_dir.clone()));
    app.save();
    app.flush_persistence();
    assert!(app.active_save_error().is_none());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let ch_path = ok_dir.join(format!("{}.json", app.state.id));
        let mode = std::fs::metadata(&ch_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let _ = std::fs::remove_dir_all(&ok_dir);
}

#[test]
fn pop_coalesced_never_merges_across_barrier_and_disabled_member_settles_barrier() {
    let mut app = app();
    let m1 = app
        .state
        .push_message("you", "", "@claude first", None, false, false);
    let m2 = app
        .state
        .push_message("you", "", "@claude review", None, false, false);
    let m3 = app
        .state
        .push_message("you", "", "@claude after review", None, false, false);

    // Queue: non-barrier (m1), barrier #1 (m2), non-barrier (m3) for the same member.
    app.pending.push_back(PendingTurn {
        member: "claude".into(),
        thread_root: None,
        up_to_msg_id: m1,
        auto_hops: 0,
        also_main: false,
        barrier_id: None,
    });
    app.pending.push_back(PendingTurn {
        member: "claude".into(),
        thread_root: None,
        up_to_msg_id: m2,
        auto_hops: 0,
        also_main: false,
        barrier_id: Some(1),
    });
    app.pending.push_back(PendingTurn {
        member: "claude".into(),
        thread_root: None,
        up_to_msg_id: m3,
        auto_hops: 0,
        also_main: false,
        barrier_id: None,
    });

    // Popping m1 must NOT jump over barrier #1 to swallow m3!
    let first = super::super::turns::pop_coalesced(&app.state, &mut app.pending).unwrap();
    assert_eq!(first.up_to_msg_id, m1);
    assert_eq!(app.pending.len(), 2);
    assert_eq!(app.pending[0].barrier_id, Some(1));
    assert_eq!(app.pending[1].up_to_msg_id, m3);

    // If a queued barrier participant is disabled before its turn starts,
    // pump_queue settles the barrier instead of stalling forever.
    app.pending.clear();
    let bid = app.state.alloc_barrier_id();
    app.state.barriers.push(CoordinationBarrier {
        id: bid,
        label: "Review".into(),
        synthesizer: Some("claude".into()),
        expected: vec!["gemini".into(), "chatgpt".into()],
        completed: vec!["chatgpt".into()],
        failed: Vec::new(),
        auto_hops: 0,
        thread_root: None,
        synthesis_note: None,
    });
    app.state.members.get_mut("gemini").unwrap().enabled = false;
    app.pending.push_back(PendingTurn {
        member: "gemini".into(),
        thread_root: None,
        up_to_msg_id: m2,
        auto_hops: 0,
        also_main: false,
        barrier_id: Some(bid),
    });
    // Mark claude running so pump_queue doesn't actually spawn a real CLI for synthesis.
    app.running.insert("claude".into(), idle_turn(m2));
    app.pump_queue();
    assert!(
        app.state.barriers.is_empty(),
        "disabled participant must settle the barrier"
    );
    assert!(
        app.pending.iter().any(|t| t.member == "claude"),
        "synthesizer must be queued with partial findings"
    );
}

#[test]
fn stop_picker_and_done_prompt_ignore_ctrl_chords_and_failed_first_turn_preserves_catchup() {
    let mut app = app();

    // 1. Stop picker ignores Ctrl-A / Ctrl-G so they don't accidentally cancel turns.
    let m1 = app.state.push_message("claude", "✎", "", None, false, true);
    let m2 = app.state.push_message("gemini", "", "", None, false, true);
    app.running.insert("claude".into(), idle_turn(m1));
    app.running.insert("gemini".into(), idle_turn(m2));
    app.stop_picker = true;
    app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert!(app.stop_picker, "Ctrl chords must not trigger stop picker");
    assert_eq!(app.running.len(), 2);
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.stop_picker);
    app.running.clear();

    // 2. Last-channel /done prompt ignores Ctrl-N / Ctrl-D / Ctrl-Q.
    let orig_id = app.state.id.clone();
    app.daemon_mode = true;
    app.leave_prompt = Some(LeavePrompt::DoneLastChannel);
    app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
    assert_eq!(app.leave_prompt, Some(LeavePrompt::DoneLastChannel));
    assert_eq!(app.state.id, orig_id);
    assert!(!app.detach && !app.quit);
    app.leave_prompt = None;

    // 3. Failed first turn must NOT advance `last_seen_id` or `last_briefed`, so
    //    retrying still sends the original prompt and briefing.
    let mut app2 = super::app();
    app2.state.members.get_mut("gemini").unwrap().command =
        vec!["/nonexistent/tangent-missing-binary".into()];
    let req_id = app2.state.push_message(
        "you",
        "",
        "@gemini inspect the startup bug",
        None,
        false,
        false,
    );
    let res = start_turn_in(
        &mut app2.state,
        &mut app2.running,
        &mut app2.pending,
        PendingTurn {
            member: "gemini".into(),
            thread_root: None,
            up_to_msg_id: req_id,
            auto_hops: 0,
            also_main: false,
            barrier_id: None,
        },
        &app2.always_allowed,
        &app2.live_policy,
        app2.bg_tx.clone(),
    );
    assert!(res.is_err());
    assert_eq!(
        app2.state.members["gemini"].last_seen_id, 0,
        "failed first launch must not advance last_seen_id"
    );
    assert!(
        app2.state.members["gemini"].last_briefed.is_none(),
        "failed first launch must not mark briefed"
    );
    let retry_id = app2
        .state
        .push_message("you", "", "@gemini try again", None, false, false);
    let retry_prompt = app2.state.build_turn_prompt("gemini", None, retry_id);
    assert!(
        retry_prompt.contains("@gemini inspect the startup bug"),
        "retry prompt must still include the original failed request: {retry_prompt}"
    );
}
