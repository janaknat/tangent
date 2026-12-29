use super::*;

#[test]
fn tangerine_hud_dispatch_does_not_steal_focus_and_resolves_with_home_row_y() {
    let mut app = app();
    let main_id = app.state.id.clone();
    app.create_new_channel("auth");
    let auth_id = app.state.id.clone();
    app.switch_channel(&main_id);
    assert_eq!(app.focus, Focus::Main);

    // Background #auth sends a permission request.
    let (reply_tx, reply_rx) = mpsc::channel();
    let _ = app.bg_tx.send((
        auth_id.clone(),
        RunnerEvent::PermissionRequest(PermissionRequest {
            member: "claude".into(),
            thread_root: None,
            tool_name: "Bash".into(),
            summary: "cargo test".into(),
            reason: "run auth tests".into(),
            can_always: true,
            can_write: true,
            input: serde_json::json!({"command": "cargo test"}),
            reply: reply_tx,
        }),
    ));
    app.drain_runner();

    // Stage 1: focus MUST NOT be stolen while typing in #tangent!
    assert_eq!(app.focus, Focus::Main);
    assert_eq!(app.dispatches.len(), 1);
    app.on_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(app.main_input.text, "y", "keystrokes stay in active pane");
    assert!(
        reply_rx.try_recv().is_err(),
        "must not accidentally approve"
    );

    // Stage 1 toast renders cleanly without panicking.
    let (w, h) = (140u16, 30u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer();
    let screen: String = render_rows(buf, w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("#auth"), "toast shows asking channel");
    assert!(screen.contains("cargo test"), "toast shows tool summary");
    assert!(
        screen.contains("[Ctrl-T/Space]"),
        "toast names both HUD keys"
    );

    // Ctrl-K toggles the fuzzy channel switcher directly in 1 chord.
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(app.switcher.open);
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(!app.switcher.open);

    // Stage 2: Ctrl-Space toggles HUD modal open/closed, and C-\ a works on macOS.
    app.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL));
    assert_eq!(app.focus, Focus::Dispatch);
    app.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL));
    assert_eq!(app.focus, Focus::Main, "Ctrl-Space toggles modal back off");
    app.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    assert_eq!(app.focus, Focus::Dispatch, "Ctrl-T opens modal");
    app.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    assert_eq!(app.focus, Focus::Main, "Ctrl-T toggles modal back off");
    app.on_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    assert_eq!(app.focus, Focus::Dispatch, "C-\\ a opens modal on macOS");
    term.draw(|f| app.draw(f)).unwrap();
    let modal: String = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(modal.contains("[y] Yes") && modal.contains("[a] Always") && modal.contains("[n] No"));

    app.on_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(reply_rx.try_recv().unwrap(), PermissionDecision::Allow);
    assert_eq!(app.focus, Focus::Main, "focus restored to previous pane");
    assert!(app.dispatches.is_empty());
}

#[test]
fn background_question_surfaces_in_tangerine_hud_and_answers_without_leaving_channel() {
    let mut app = app();
    let main_id = app.state.id.clone();
    app.create_new_channel("auth");
    let auth_id = app.state.id.clone();
    app.switch_channel(&main_id);

    let (q_tx, q_rx) = mpsc::channel();
    app.bg_tx
        .send((
            auth_id.clone(),
            RunnerEvent::QuestionRequest(QuestionRequest {
                member: "claude".into(),
                thread_root: None,
                questions: vec![QuestionItem {
                    header: "Auth".into(),
                    question: "Use JWT or cookies?".into(),
                    multi_select: false,
                    options: vec![
                        runner::QuestionOption {
                            label: "JWT".into(),
                            description: "Stateless".into(),
                        },
                        runner::QuestionOption {
                            label: "Cookies".into(),
                            description: "HttpOnly".into(),
                        },
                    ],
                }],
                reply: q_tx,
                handoff: None,
            }),
        ))
        .unwrap();
    app.drain_runner();
    assert_eq!(app.dispatches.len(), 1);
    assert!(app.dispatches[0].is_question());

    // Stage 1 peripheral toast renders without stealing focus.
    let (w, h) = (120u16, 28u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let toast = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(toast.contains("asks a question"), "{toast}");
    assert!(toast.contains("Use JWT or cookies?"), "{toast}");
    assert_eq!(app.focus, Focus::Main);

    // Stage 2: Ctrl-Space focuses Tangerine HUD modal, renders options, 's' answers Cookies!
    app.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL));
    assert_eq!(app.focus, Focus::Dispatch);
    term.draw(|f| app.draw(f)).unwrap();
    let modal = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(modal.contains("[a] JWT"), "{modal}");
    assert!(modal.contains("[s] Cookies"), "{modal}");

    app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
    assert_eq!(app.focus, Focus::Main, "returns focus to active channel");
    assert_eq!(app.state.id, main_id, "never left active channel");
    assert!(app.dispatches.is_empty());
    match q_rx.try_recv().unwrap() {
        QuestionReply::Answers(map) => {
            assert_eq!(
                map.get("Use JWT or cookies?").map(String::as_str),
                Some("Cookies")
            );
        }
        QuestionReply::Dismiss => panic!("expected Cookies answer"),
    }
}
