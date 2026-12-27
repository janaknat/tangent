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
