use super::*;

#[test]
fn input_prompt_and_divider_follow_the_default_target() {
    let mut app = app();
    app.focus = Focus::Main;
    let (w, h) = (40u16, 2u16);
    let colours = |app: &ChannelApp| {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| app.draw_main_input(f, Rect::new(0, 0, w, h)))
            .unwrap();
        let buf = term.backend().buffer();
        (buf[(0, 0)].fg, buf[(1, 1)].fg)
    };
    let yellow = member_color(&app.state, "claude");
    assert_eq!(colours(&app), (yellow, yellow));
    app.state.default_target = state::DefaultTarget::Member("gemini".into());
    let cyan = member_color(&app.state, "gemini");
    assert_eq!(colours(&app), (cyan, cyan));
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw_main_input(f, Rect::new(0, 0, w, h)))
        .unwrap();
    let prompt_row = render_rows(term.backend().buffer(), w, h)[1].concat();
    assert!(prompt_row.starts_with(" → gemini > "), "{prompt_row:?}");
    app.main_to_thread = true;
    assert_eq!(colours(&app).1, cyan);
}

#[test]
fn input_prompt_updates_live_for_single_and_multiple_mentions() {
    let mut app = app();
    app.focus = Focus::Main;
    assert_eq!(app.state.default_target, state::DefaultTarget::Last);
    let (w, h) = (60u16, 2u16);
    let render = |app: &ChannelApp| {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| app.draw_main_input(f, Rect::new(0, 0, w, h)))
            .unwrap();
        let buf = term.backend().buffer().clone();
        let row1: String = render_rows(&buf, w, h)[1].concat();
        (buf, row1)
    };

    // Single @mention switches prompt text and divider colour live.
    app.main_input.insert_str("@gemini check this");
    let (buf, row1) = render(&app);
    let cyan = member_color(&app.state, "gemini");
    assert!(
        row1.starts_with(" → gemini > @gemini check this"),
        "{row1:?}"
    );
    assert_eq!(buf[(0, 0)].fg, cyan);
    assert_eq!(buf[(1, 1)].fg, cyan);

    // Multiple @mentions list each target in its own colour with white divider.
    app.main_input.clear();
    app.main_input.insert_str("@claude @gemini compare");
    let (buf, row1) = render(&app);
    assert!(
        row1.starts_with(" → claude, gemini > @claude @gemini compare"),
        "{row1:?}"
    );
    assert_eq!(buf[(0, 0)].fg, Color::White);
    let cx = row1.find("claude").unwrap() as u16;
    let gx = row1.find("gemini").unwrap() as u16;
    assert_eq!(buf[(cx, 1)].fg, member_color(&app.state, "claude"));
    assert_eq!(buf[(gx, 1)].fg, cyan);

    // Clearing input reverts to sticky/default target (without `(last)` clutter).
    app.main_input.clear();
    let (buf, row1) = render(&app);
    assert!(row1.starts_with(" → claude > "), "{row1:?}");
    assert_eq!(buf[(0, 0)].fg, member_color(&app.state, "claude"));
}

#[test]
fn input_wraps_long_comments_and_tracks_cursor() {
    let (rows, crow, ccol) = wrap_input_lines(3, "abcdefghij", 10, 8);
    assert_eq!(rows, vec!["abcde", "fghij"]);
    assert_eq!((crow, ccol), (1, 7));

    let (rows2, crow2, ccol2) = wrap_input_lines(3, "abcdefghij", 5, 8);
    assert_eq!(rows2, vec!["abcde", "fghij"]);
    assert_eq!((crow2, ccol2), (1, 2));
}

#[test]
fn thread_and_main_sigils_consume_prefix_cleanly() {
    let mut app = app();
    for ch in ['>', '>', ' '] {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert!(app.main_to_thread);
    assert_eq!(app.main_input.text, "");
    // Backspace on empty input clears thread-divert mode.
    app.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    assert!(!app.main_to_thread);

    let root = app
        .state
        .push_message("claude", "✎", "root", None, false, false);
    app.open_thread = Some(root);
    app.focus = Focus::Thread;
    for ch in ['<', '<', ' '] {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert!(app.thread_also_main);
    assert_eq!(app.thread_input.text, "");
    app.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    assert!(!app.thread_also_main);
}

#[test]
fn enter_in_mention_list_selects_a_fully_typed_handle() {
    let mut app = app();
    app.main_input.insert_str("@gemini");
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.main_input.text, "@gemini ");
    assert!(app.state.messages.is_empty(), "Enter must not send");
    assert!(app.mention_popup().is_none());
}

#[test]
fn queued_messages_support_up_arrow_edit_and_batch_delivery() {
    let mut app = app();
    // Simulate claude currently running a turn.
    app.running.insert(
        "claude".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: 1,
            can_write: true,
            tool: None,
            thinking: false,
            after_step: false,
            started: Instant::now(),
            thread_root: None,
            also_main: false,
        },
    );
    app.send_user_message("first queued", None, false);
    app.send_user_message("second queued", None, false);
    // Both sit in pre-delivery queue (not committed to messages yet).
    assert!(app.state.messages.is_empty());
    assert_eq!(app.state.queued_inputs.len(), 2);

    // Pressing ↑ on empty input pops the newest queued item into main_input.
    app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.main_input.text, "second queued");
    assert_eq!(app.state.queued_inputs.len(), 1);

    // Edit and re-queue it.
    app.main_input.insert_str(" edited");
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.queued_inputs.len(), 2);
    assert_eq!(app.state.queued_inputs[1].text, "second queued edited");

    // When claude finishes, flush_ready_queued_inputs commits both messages
    // and coalesces them into ONE PendingTurn for claude.
    app.running.clear();
    assert!(flush_ready_queued_inputs(
        &mut app.state,
        &app.running,
        &mut app.pending,
        false
    ));
    assert!(app.state.queued_inputs.is_empty());
    assert_eq!(app.state.messages.len(), 2);
    assert_eq!(app.pending.len(), 1);
    assert_eq!(app.pending[0].member, "claude");
    assert_eq!(app.pending[0].up_to_msg_id, app.state.messages[1].id);
}

#[test]
fn steer_injects_live_on_claude_and_interrupts_on_gemini() {
    let mut app = app();
    let cm = app.state.push_message("claude", "✎", "", None, false, true);
    let gm = app
        .state
        .push_message("gemini", "", "partial", None, false, true);
    let (steer_tx, steer_rx) = mpsc::channel();
    app.running.insert(
        "claude".into(),
        RunningTurn {
            pid: 0,
            steer: Some(steer_tx),
            msg_id: cm,
            can_write: true,
            tool: None,
            thinking: false,
            after_step: false,
            started: Instant::now(),
            thread_root: None,
            also_main: false,
        },
    );
    app.running.insert(
        "gemini".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: gm,
            can_write: false,
            tool: None,
            thinking: false,
            after_step: false,
            started: Instant::now(),
            thread_root: None,
            also_main: false,
        },
    );

    // Ctrl-J (send now) steers @claude live over stdin without cancelling its turn.
    app.main_input.insert_str("@claude switch to tests");
    app.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
    let sent = steer_rx
        .try_recv()
        .expect("claude received live stdin steer");
    assert!(sent.contains("switch to tests"), "{sent}");
    assert!(app.running.contains_key("claude"), "claude stays running");
    assert!(app.running.contains_key("gemini"), "gemini untouched");

    // `/steer @gemini focus on edge cases` cancels only gemini and leaves claude running.
    app.run_slash("steer @gemini focus on edge cases");
    assert!(app.running.contains_key("claude"), "claude still untouched");
    assert!(
        app.state
            .get_msg(gm)
            .unwrap()
            .text
            .contains("[interrupted to steer]")
    );
}

#[test]
fn prompt_word_delete_and_word_navigation_cover_ctrl_and_alt_bindings() {
    let mut app = app();
    app.main_input.insert_str("review src/main.rs please now");

    // Ctrl-Backspace deletes the last word.
    app.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL));
    assert_eq!(app.main_input.text, "review src/main.rs please ");

    // Alt-Backspace skips trailing whitespace and deletes the previous word.
    app.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::ALT));
    assert_eq!(app.main_input.text, "review src/main.rs ");

    // Ctrl-W deletes backward across word boundaries (`rs`, `.`, `main`).
    app.on_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    assert_eq!(app.main_input.text, "review src/main.");
    // Ctrl-H (what legacy terminals emit for Ctrl-Backspace) also deletes backward by word.
    app.on_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL));
    assert_eq!(app.main_input.text, "review src/main");

    // Ctrl-Left moves by word; Alt-d deletes the word forward (never inserts 'd').
    app.on_key(KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.main_input.cursor, "review src/".len());
    app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::ALT));
    assert_eq!(app.main_input.text, "review src/");

    // Jump to start and delete forward with Ctrl-Delete.
    app.main_input.home();
    app.on_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::CONTROL));
    assert_eq!(app.main_input.text, " src/");
    app.on_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::ALT));
    assert_eq!(app.main_input.text, "/");
}
