use super::*;

#[test]
fn inline_permission_renders_home_row_alpha_labels() {
    let mut app = app();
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
    let (w, h) = (70u16, 8u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw_inline_permission(f, Rect::new(0, 0, w, h)))
        .unwrap();
    let text: String = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("[y] Yes"), "{text}");
    assert!(text.contains("[a] Always"), "{text}");
    assert!(text.contains("[n] No"), "{text}");
}

#[test]
fn inline_question_card_supports_single_multi_other_and_multi_question() {
    let mut app = app();
    let (q_tx, q_rx) = mpsc::channel();
    app.question_queue.push_back(QuestionRequest {
        member: "claude".into(),
        thread_root: None,
        questions: vec![
            QuestionItem {
                header: "Store".into(),
                question: "Pick storage engine".into(),
                multi_select: false,
                options: vec![
                    runner::QuestionOption {
                        label: "SQLite".into(),
                        description: "Embedded".into(),
                    },
                    runner::QuestionOption {
                        label: "Postgres".into(),
                        description: "Server".into(),
                    },
                ],
            },
            QuestionItem {
                header: "Extras".into(),
                question: "Pick features".into(),
                multi_select: true,
                options: vec![
                    runner::QuestionOption {
                        label: "FTS".into(),
                        description: String::new(),
                    },
                    runner::QuestionOption {
                        label: "Metrics".into(),
                        description: String::new(),
                    },
                ],
            },
            QuestionItem {
                header: "Notes".into(),
                question: "Any custom note?".into(),
                multi_select: false,
                options: vec![runner::QuestionOption {
                    label: "None".into(),
                    description: String::new(),
                }],
            },
        ],
        reply: q_tx,
        handoff: None,
    });

    // Renders Question 1/3 with home-row labels.
    let (w, h) = (100u16, 24u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let screen = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("Question 1/3"), "{screen}");
    assert!(screen.contains("[a] SQLite"), "{screen}");
    assert!(screen.contains("[s] Postgres"), "{screen}");
    assert!(screen.contains("[o] Other"), "{screen}");

    // Q1: press 's' -> picks Postgres and advances to Q2/3.
    app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
    assert_eq!(app.question_ui.q_idx, 1);
    assert_eq!(app.question_queue.len(), 1);

    // Q2 (multi-select): press 'a' and 's' to check both, then Enter to advance to Q3/3.
    app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.question_ui.q_idx, 2);

    // Q3: press 'o', type "ship it", press Enter -> finishes & sends all 3 answers!
    app.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
    for ch in "ship it".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

    assert!(app.question_queue.is_empty());
    let reply = q_rx.try_recv().expect("question reply sent");
    match reply {
        QuestionReply::Answers(map) => {
            assert_eq!(
                map.get("Pick storage engine").map(String::as_str),
                Some("Postgres")
            );
            assert_eq!(
                map.get("Pick features").map(String::as_str),
                Some("FTS, Metrics")
            );
            assert_eq!(
                map.get("Any custom note?").map(String::as_str),
                Some("ship it")
            );
        }
        QuestionReply::Dismiss => panic!("expected answers"),
    }
}

#[test]
fn inline_permission_wraps_and_scrolls_long_multiline_command() {
    let mut app = app();
    let (tx, _rx) = mpsc::channel();
    let cmd = (1..=12)
        .map(|i| format!("echo CMD_LINE_{i:02} --with-extra-argument-to-ensure-wrapping"))
        .collect::<Vec<_>>()
        .join("\n");
    app.perm_queue.push_back(PermissionRequest {
        member: "claude".into(),
        thread_root: None,
        tool_name: "Bash".into(),
        summary: cmd,
        reason: "Run multi-line build and commit sequence".into(),
        can_always: true,
        can_write: true,
        input: serde_json::json!({"command": "echo"}),
        reply: tx,
    });

    let (w, h) = (72u16, 22u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let render = |app: &mut ChannelApp, term: &mut Terminal<TestBackend>| -> String {
        term.draw(|f| app.draw(f)).unwrap();
        render_rows(term.backend().buffer(), w, h)
            .into_iter()
            .map(|r| r.concat())
            .collect::<Vec<_>>()
            .join("\n")
    };

    // Big multi-line commands (> 8 wrapped lines) start collapsed showing the
    // first 3 lines, a `▸ N more lines` pill, and the last line so you never
    // blindly approve a hidden tail command.
    let collapsed = render(&mut app, &mut term);
    assert!(collapsed.contains("CMD_LINE_01"), "{collapsed}");
    assert!(collapsed.contains("CMD_LINE_02"), "{collapsed}");
    assert!(collapsed.contains("CMD_LINE_03"), "{collapsed}");
    assert!(collapsed.contains("more lines (i or click"), "{collapsed}");
    assert!(collapsed.contains("CMD_LINE_12"), "{collapsed}");
    assert!(!collapsed.contains("CMD_LINE_07"), "{collapsed}");
    assert!(collapsed.contains("[y] Yes"), "{collapsed}");
    assert!(collapsed.contains("[a] Always"), "{collapsed}");
    assert!(collapsed.contains("[n] No"), "{collapsed}");

    // Clicking the inspect pill expands the full wrapped & scrollable command.
    let pill = app.perm_inspect_hit.expect("perm_inspect_hit recorded");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: pill.x + 2,
        row: pill.y,
        modifiers: KeyModifiers::NONE,
    });
    let top = render(&mut app, &mut term);
    assert!(top.contains("Hide command"), "{top}");
    assert!(top.contains("CMD_LINE_01"), "{top}");
    assert!(top.contains("PgUp/PgDn"), "{top}");
    assert!(top.contains("[y] Yes"), "{top}");
    assert!(top.contains("[a] Always"), "{top}");
    assert!(top.contains("[n] No"), "{top}");
    assert!(!top.contains("CMD_LINE_12"), "{top}");

    // Scroll down with PageDown until the bottom of the command is visible.
    for _ in 0..8 {
        app.on_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    }
    let bottom = render(&mut app, &mut term);
    assert!(bottom.contains("CMD_LINE_12"), "{bottom}");
    assert!(bottom.contains("[y] Yes"), "{bottom}");
    assert!(bottom.contains("[n] No"), "{bottom}");

    // Mouse wheel up inside the inline prompt rect scrolls back toward the top.
    let rect = app.inline_prompt_rect.expect("inline_prompt_rect recorded");
    for _ in 0..10 {
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: rect.x + 2,
            row: rect.y + 2,
            modifiers: KeyModifiers::NONE,
        });
    }
    let back_top = render(&mut app, &mut term);
    assert!(back_top.contains("CMD_LINE_01"), "{back_top}");

    // Pressing `i` collapses it back behind the pill.
    app.on_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
    let recollapsed = render(&mut app, &mut term);
    assert!(recollapsed.contains("more lines"), "{recollapsed}");
    assert!(!recollapsed.contains("CMD_LINE_07"), "{recollapsed}");
}

#[test]
fn inline_question_wraps_long_options_shows_more_than_six_and_scrolls() {
    let mut app = app();
    let (q_tx, _q_rx) = mpsc::channel();
    let options: Vec<runner::QuestionOption> = (1..=8)
        .map(|i| runner::QuestionOption {
            label: format!("Choice {i}"),
            description: format!(
                "Detailed multi-word explanation for option number {i} ending with OPT_{i}_TAIL"
            ),
        })
        .collect();
    app.question_queue.push_back(QuestionRequest {
        member: "claude".into(),
        thread_root: None,
        questions: vec![QuestionItem {
            header: "Architecture".into(),
            question: "Which long multi-line architecture option should we choose for the next milestone? QUESTION_END_MARKER".into(),
            multi_select: false,
            options,
        }],
        reply: q_tx,
        handoff: None,
    });

    let (w, h) = (68u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let render = |app: &mut ChannelApp, term: &mut Terminal<TestBackend>| -> String {
        term.draw(|f| app.draw(f)).unwrap();
        render_rows(term.backend().buffer(), w, h)
            .into_iter()
            .map(|r| r.concat())
            .collect::<Vec<_>>()
            .join("\n")
    };

    let initial = render(&mut app, &mut term);
    assert!(initial.contains("QUESTION_END_MARKER"), "{initial}");
    assert!(initial.contains("OPT_1_TAIL"), "{initial}");
    assert!(initial.contains("PgUp/PgDn"), "{initial}");

    // Move selection down to the 8th option (past the old 6-option cap); auto-scroll reveals it.
    for _ in 0..7 {
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        let _ = render(&mut app, &mut term);
    }
    let at_opt8 = render(&mut app, &mut term);
    assert!(at_opt8.contains("Choice 8"), "{at_opt8}");
    assert!(at_opt8.contains("OPT_8_TAIL"), "{at_opt8}");

    // Manual scroll up via PageUp brings the wrapped question back into view.
    for _ in 0..8 {
        app.on_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE));
    }
    let scrolled_up = render(&mut app, &mut term);
    assert!(scrolled_up.contains("QUESTION_END_MARKER"), "{scrolled_up}");
    assert!(app.question_ui.manual_scroll);

    // Moving selection again clears manual_scroll and snaps back to the selected option.
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert!(!app.question_ui.manual_scroll);
    let snapped = render(&mut app, &mut term);
    assert!(snapped.contains("[o] Other"), "{snapped}");
}

#[test]
fn dispatch_modal_wraps_and_scrolls_long_question_and_permission() {
    let mut app = app();
    let (q_tx, _q_rx) = mpsc::channel();
    let options: Vec<runner::QuestionOption> = (1..=8)
        .map(|i| runner::QuestionOption {
            label: format!("BgOpt {i}"),
            description: format!("Long description for background choice {i} BG_OPT_{i}_END"),
        })
        .collect();
    app.push_dispatch(
        "bg-chan".into(),
        "bg".into(),
        DispatchKind::Question(QuestionRequest {
            member: "claude".into(),
            thread_root: None,
            questions: vec![QuestionItem {
                header: "Bg".into(),
                question: "Pick a background strategy from this long wrapped list".into(),
                multi_select: false,
                options,
            }],
            reply: q_tx,
            handoff: None,
        }),
    );
    app.open_dispatch_modal();

    let (w, h) = (76u16, 18u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let render = |app: &mut ChannelApp, term: &mut Terminal<TestBackend>| -> String {
        term.draw(|f| app.draw(f)).unwrap();
        render_rows(term.backend().buffer(), w, h)
            .into_iter()
            .map(|r| r.concat())
            .collect::<Vec<_>>()
            .join("\n")
    };

    let q_top = render(&mut app, &mut term);
    assert!(q_top.contains("BG_OPT_1_END"), "{q_top}");
    assert!(q_top.contains("PgUp/PgDn"), "{q_top}");

    for _ in 0..7 {
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        let _ = render(&mut app, &mut term);
    }
    let q_bottom = render(&mut app, &mut term);
    assert!(q_bottom.contains("BgOpt 8"), "{q_bottom}");
    assert!(q_bottom.contains("BG_OPT_8_END"), "{q_bottom}");

    // Now test a long multi-line background permission in the HUD modal.
    app.dispatches.clear();
    let (p_tx, _p_rx) = mpsc::channel();
    let long_cmd = (1..=14)
        .map(|i| format!("step_{i:02} --flag=value"))
        .collect::<Vec<_>>()
        .join("\n");
    app.push_dispatch(
        "bg-chan".into(),
        "bg".into(),
        DispatchKind::Permission(PermissionRequest {
            member: "claude".into(),
            thread_root: None,
            tool_name: "Bash".into(),
            summary: long_cmd,
            reason: "BG_REASON_TAIL".into(),
            can_always: true,
            can_write: true,
            input: serde_json::json!({"command": "step_01"}),
            reply: p_tx,
        }),
    );
    app.open_dispatch_modal();

    let p_collapsed = render(&mut app, &mut term);
    assert!(p_collapsed.contains("step_01"), "{p_collapsed}");
    assert!(p_collapsed.contains("step_03"), "{p_collapsed}");
    assert!(p_collapsed.contains("more lines"), "{p_collapsed}");
    assert!(p_collapsed.contains("step_14"), "{p_collapsed}");
    assert!(!p_collapsed.contains("step_08"), "{p_collapsed}");
    assert!(p_collapsed.contains("[y] Yes"), "{p_collapsed}");

    // Press `i` to inspect the full command in the HUD modal, then scroll.
    app.on_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
    let p_top = render(&mut app, &mut term);
    assert!(p_top.contains("Hide command"), "{p_top}");
    assert!(p_top.contains("step_01"), "{p_top}");
    assert!(p_top.contains("step_08"), "{p_top}");
    assert!(p_top.contains("[y] Yes"), "{p_top}");
    assert!(p_top.contains("PgUp/PgDn"), "{p_top}");

    for _ in 0..6 {
        app.on_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    }
    let p_bottom = render(&mut app, &mut term);
    assert!(p_bottom.contains("BG_REASON_TAIL"), "{p_bottom}");
    assert!(p_bottom.contains("[y] Yes"), "{p_bottom}");
}

#[test]
fn mode_switch_applies_live_to_queued_prompts_and_labels_read_only_cards() {
    let mut app = app();
    assert_eq!(app.state.permission_policy, PermissionPolicy::AcceptEdits);
    assert_eq!(app.live_policy.get(), PermissionPolicy::AcceptEdits);

    // Queue a writer prompt (unsafe command) AND a read-only agent prompt (unsafe command).
    let (w_tx, w_rx) = mpsc::channel();
    app.perm_queue.push_back(PermissionRequest {
        member: "claude".into(),
        thread_root: None,
        tool_name: "Bash".into(),
        summary: "rm -f scratch.tmp".into(),
        reason: String::new(),
        can_always: true,
        can_write: true,
        input: serde_json::json!({"command": "rm -f scratch.tmp"}),
        reply: w_tx,
    });
    let (ro_tx, ro_rx) = mpsc::channel();
    app.perm_queue.push_back(PermissionRequest {
        member: "gemini".into(),
        thread_root: None,
        tool_name: "run_command".into(),
        summary: "python3 -c 'print(1)'".into(),
        reason: String::new(),
        can_always: false,
        can_write: false,
        input: serde_json::json!({"CommandLine": "python3 -c 'print(1)'"}),
        reply: ro_tx,
    });

    // Shift-Tab while a permission card is open opens the 1-key mode picker
    // without silently approving anything; picking `2` selects Auto (neither
    // unsafe command auto-approves yet), then Shift-Tab + `3` selects Yolo
    // (writer card auto-approves immediately while the read-only card stays queued!).
    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert!(app.mode_picker.is_some());
    assert_eq!(app.perm_queue.len(), 2);
    app.on_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
    assert_eq!(app.state.permission_policy, PermissionPolicy::Auto);
    assert_eq!(app.live_policy.get(), PermissionPolicy::Auto);
    assert_eq!(app.perm_queue.len(), 2);
    assert!(w_rx.try_recv().is_err());

    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    app.on_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE));
    assert_eq!(app.state.permission_policy, PermissionPolicy::Yolo);
    assert_eq!(app.live_policy.get(), PermissionPolicy::Yolo);
    assert_eq!(w_rx.try_recv().ok(), Some(PermissionDecision::Allow));
    assert!(
        ro_rx.try_recv().is_err(),
        "yolo must not auto-approve read-only shell"
    );
    assert_eq!(app.perm_queue.len(), 1);
    assert_eq!(app.perm_queue.front().unwrap().member, "gemini");

    // The remaining read-only card clearly labels `[read-only agent]` and `(read-only)` in footer.
    let (w, h) = (120u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let rows = render_rows(term.backend().buffer(), w, h);
    let screen: String = rows
        .iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    let footer = rows[h as usize - 1].concat();
    assert!(screen.contains("[read-only agent]"), "{screen}");
    assert!(footer.contains("@gemini (read-only)"), "{footer}");
    assert!(!footer.contains("a: always"), "{footer}");
    assert!(
        footer.contains("mode: yolo (writer only) (S-Tab)"),
        "{footer}"
    );

    // Background HUD modal also labels read-only permissions.
    let (bg_tx, _bg_rx) = mpsc::channel();
    app.push_dispatch(
        "bg-chan".into(),
        "bg".into(),
        DispatchKind::Permission(PermissionRequest {
            member: "gemini".into(),
            thread_root: None,
            tool_name: "run_command".into(),
            summary: "python3 -c 'print(2)'".into(),
            reason: String::new(),
            can_always: false,
            can_write: false,
            input: serde_json::json!({"CommandLine": "python3 -c 'print(2)'"}),
            reply: bg_tx,
        }),
    );
    app.open_dispatch_modal();
    term.draw(|f| app.draw(f)).unwrap();
    let modal: String = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(modal.contains("@gemini (read-only)"), "{modal}");
}

#[test]
fn ctrl_and_alt_chords_do_not_trigger_permission_or_question_hotkeys() {
    let mut app = app();

    // 1. Inline permission card: Ctrl-A, Alt-A, Ctrl-Y, Ctrl-N must be ignored.
    let (ptx, prx) = mpsc::channel();
    app.perm_queue.push_back(PermissionRequest {
        member: "claude".into(),
        thread_root: None,
        tool_name: "Bash".into(),
        summary: "rm -rf build".into(),
        reason: String::new(),
        can_always: true,
        can_write: true,
        input: serde_json::json!({"command": "rm -rf build"}),
        reply: ptx,
    });
    for (ch, mods) in [
        ('a', KeyModifiers::CONTROL),
        ('a', KeyModifiers::ALT),
        ('y', KeyModifiers::CONTROL),
        ('n', KeyModifiers::CONTROL),
        ('1', KeyModifiers::CONTROL),
    ] {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), mods));
        assert_eq!(
            app.perm_queue.len(),
            1,
            "modified chord ({ch:?}, {mods:?}) must not resolve inline permission"
        );
        assert!(prx.try_recv().is_err());
    }
    // Unmodified 'n' still denies normally.
    app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert!(app.perm_queue.is_empty());
    assert_eq!(prx.try_recv().unwrap(), PermissionDecision::Deny);

    // 2. Background HUD dispatch permission modal: Ctrl-A / Alt-Y must be ignored.
    let (dtx, drx) = mpsc::channel();
    app.push_dispatch(
        "bg-chan".into(),
        "bg".into(),
        DispatchKind::Permission(PermissionRequest {
            member: "claude".into(),
            thread_root: None,
            tool_name: "Bash".into(),
            summary: "git push --force".into(),
            reason: String::new(),
            can_always: true,
            can_write: true,
            input: serde_json::json!({"command": "git push --force"}),
            reply: dtx,
        }),
    );
    app.open_dispatch_modal();
    app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::ALT));
    assert_eq!(app.dispatches.len(), 1);
    assert!(drx.try_recv().is_err());
    app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert_eq!(drx.try_recv().unwrap(), PermissionDecision::Deny);

    // 3. Inline question card: Ctrl-A / Alt-A must not select option 1.
    let (qtx, qrx) = mpsc::channel();
    app.question_queue.push_back(QuestionRequest {
        member: "claude".into(),
        thread_root: None,
        questions: vec![QuestionItem {
            header: "Choice".into(),
            question: "Pick one".into(),
            multi_select: false,
            options: vec![runner::QuestionOption {
                label: "Option A".into(),
                description: String::new(),
            }],
        }],
        reply: qtx,
        handoff: None,
    });
    app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT));
    assert_eq!(app.question_queue.len(), 1);
    assert!(qrx.try_recv().is_err());
}
