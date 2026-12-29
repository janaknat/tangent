use super::*;

#[test]
fn side_by_side_inputs_share_a_bottom_line() {
    for (mrows, trows) in [(1, 1), (3, 3), (5, 5)] {
        let l = compute_layout(Rect::new(0, 0, 160, 40), true, false, mrows, trows);
        let (ti, tf) = (l.thread_input.unwrap(), l.thread_footer.unwrap());
        assert_eq!(l.main_input.y, ti.y, "rows {mrows}/{trows}");
        assert_eq!(l.main_input.bottom(), ti.bottom());
        assert_eq!(l.main_input.bottom(), tf.y);
        assert_eq!(tf.bottom(), l.status.y);
        assert_eq!(l.main_msgs.bottom(), l.main_input.y);
    }
    // Different line counts: borders differ, bottoms still line up.
    let l = compute_layout(Rect::new(0, 0, 160, 40), true, false, 1, 3);
    assert_eq!(l.main_input.bottom(), l.thread_input.unwrap().bottom());
}

#[test]
fn stacked_and_threadless_layouts_keep_main_input_at_body_bottom() {
    let l = compute_layout(Rect::new(0, 0, 80, 40), true, false, 1, 1);
    assert_eq!(l.main_input, Rect::new(0, 20, 80, 2));
    assert_eq!(l.main_input.bottom(), l.thread_header.unwrap().y);
    for w in [80, 160] {
        let l = compute_layout(Rect::new(0, 0, w, 40), false, false, 1, 1);
        assert_eq!(l.main_input.bottom(), l.status.y);
        assert!(l.thread_footer.is_none());
    }
}

#[test]
fn header_pills_show_active_state_and_flash_on_click() {
    let mut app = app();
    let (w, h) = (100u16, 1u16);
    let draw = |app: &mut ChannelApp| {
        app.header_hits.clear();
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| app.draw_header(f, Rect::new(0, 0, w, h)))
            .unwrap();
        term.backend().buffer().clone()
    };

    let yellow = member_color(&app.state, "claude");
    let cyan = member_color(&app.state, "gemini");

    // Initially claude is active (solid) and gemini is inactive (muted chip).
    let buf = draw(&mut app);
    let claude_rect = app
        .header_hits
        .iter()
        .find(|(_, n)| n == "claude")
        .unwrap()
        .0;
    let gemini_rect = app
        .header_hits
        .iter()
        .find(|(_, n)| n == "gemini")
        .unwrap()
        .0;
    assert_eq!(buf[(claude_rect.x + 1, 0)].bg, yellow);
    assert_eq!(buf[(claude_rect.x + 1, 0)].fg, Color::Black);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].bg, Color::Indexed(236));
    assert_eq!(buf[(gemini_rect.x + 1, 0)].fg, cyan);

    // Clicking gemini pill flashes white immediately and keeps sticky-last mode.
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: gemini_rect.x + 1,
        row: gemini_rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.state.default_target, state::DefaultTarget::Last);
    assert_eq!(app.state.last_addressed.as_deref(), Some("gemini"));
    let buf = draw(&mut app);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].bg, Color::White);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].fg, Color::Black);

    // After flash ends, gemini stays solid active and claude becomes muted.
    app.header_flash = None;
    let buf = draw(&mut app);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].bg, cyan);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].fg, Color::Black);
    assert_eq!(buf[(claude_rect.x + 1, 0)].bg, Color::Indexed(236));
    assert_eq!(buf[(claude_rect.x + 1, 0)].fg, yellow);

    // Hovering inactive claude pill visibly highlights it.
    app.hover = Some(Position::new(claude_rect.x + 1, claude_rect.y));
    let buf = draw(&mut app);
    assert_eq!(buf[(claude_rect.x + 1, 0)].bg, Color::Indexed(240));

    // Tagging both agents lights up both pills solid.
    app.hover = None;
    app.main_input.insert_str("@claude @gemini both");
    let buf = draw(&mut app);
    assert_eq!(buf[(claude_rect.x + 1, 0)].bg, yellow);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].bg, cyan);
}

#[test]
fn header_pills_show_compaction_pct_with_threshold_colors() {
    let mut app = app();
    // Compaction limit = 800k.
    // Claude at 200k = 25% (<40% -> green); Gemini at 480k = 60% (40..=80% -> orange).
    apply_runner_event(
        &mut app.state,
        &mut app.running,
        &mut app.pending,
        RunnerEvent::ContextUsage {
            member: "claude".into(),
            thread_root: None,
            used: 200_000,
            limit: 800_000,
        },
    );
    apply_runner_event(
        &mut app.state,
        &mut app.running,
        &mut app.pending,
        RunnerEvent::ContextUsage {
            member: "gemini".into(),
            thread_root: None,
            used: 480_000,
            limit: 800_000,
        },
    );
    // Side-thread usage must not overwrite main-channel context usage.
    apply_runner_event(
        &mut app.state,
        &mut app.running,
        &mut app.pending,
        RunnerEvent::ContextUsage {
            member: "claude".into(),
            thread_root: Some(42),
            used: 750_000,
            limit: 800_000,
        },
    );

    let (w, h) = (120u16, 1u16);
    let draw = |app: &mut ChannelApp| {
        app.header_hits.clear();
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| app.draw_header(f, Rect::new(0, 0, w, h)))
            .unwrap();
        term.backend().buffer().clone()
    };

    let buf = draw(&mut app);
    let row = render_rows(&buf, w, h)[0].concat();
    assert!(row.contains("claude ✎     25% "), "{row}");
    assert!(row.contains("gemini    60% "), "{row}");
    let idle_claude_w = app
        .header_hits
        .iter()
        .find(|(_, n)| n == "claude")
        .unwrap()
        .0
        .width;
    // Account for multi-byte `✎` (1 display col, 3 UTF-8 bytes) by scanning buffer cells.
    let find_cell = |buf: &ratatui::buffer::Buffer, needle: &str| -> u16 {
        let chars: Vec<char> = needle.chars().collect();
        for x in 0..w.saturating_sub(chars.len() as u16) {
            if chars
                .iter()
                .enumerate()
                .all(|(i, c)| buf[(x + i as u16, 0)].symbol() == c.to_string())
            {
                return x;
            }
        }
        panic!("missing {needle} in header: {row}");
    };
    let c25 = find_cell(&buf, "25%");
    let c60 = find_cell(&buf, "60%");
    // Both active and inactive pills render the `%` in a dark right-side badge
    // so green/orange/red never clashes with yellow/green/cyan pill fills.
    assert_eq!(buf[(c25, 0)].fg, Color::Green);
    assert_eq!(buf[(c25, 0)].bg, Color::Indexed(235));
    assert_eq!(buf[(c60, 0)].fg, Color::Indexed(208));
    assert_eq!(buf[(c60, 0)].bg, Color::Indexed(236));

    // Pill width stays identical when running (spinner sits in the middle slot)
    // and for single-digit vs two-digit percentages.
    app.running.insert(
        "claude".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: 0,
            can_write: true,
            tool: None,
            thinking: false,
            after_step: false,
            started: Instant::now(),
            thread_root: None,
            also_main: false,
        },
    );
    app.state.members.get_mut("claude").unwrap().context_used = 40_000; // 5%
    let buf_run = draw(&mut app);
    let run_row = render_rows(&buf_run, w, h)[0].concat();
    assert!(run_row.contains("claude ✎  ⠋   5% "), "{run_row}");
    let running_claude_w = app
        .header_hits
        .iter()
        .find(|(_, n)| n == "claude")
        .unwrap()
        .0
        .width;
    assert_eq!(idle_claude_w, running_claude_w);
    app.running.remove("claude");

    // > 80% toward compaction turns red and caps at 100%.
    apply_runner_event(
        &mut app.state,
        &mut app.running,
        &mut app.pending,
        RunnerEvent::ContextUsage {
            member: "gemini".into(),
            thread_root: None,
            used: 720_000, // 90% of 800k
            limit: 800_000,
        },
    );
    let buf2 = draw(&mut app);
    let c90 = find_cell(&buf2, "90%");
    assert_eq!(buf2[(c90, 0)].fg, Color::Red);

    app.state.members.get_mut("gemini").unwrap().context_used = 950_000;
    assert_eq!(app.state.members["gemini"].compaction_pct(), Some(100));
}

#[test]
fn running_footer_colours_each_agent() {
    let mut app = app();
    for name in ["claude", "gemini"] {
        app.running.insert(
            name.into(),
            RunningTurn {
                pid: 0,
                steer: None,
                msg_id: 0,
                can_write: false,
                tool: None,
                thinking: false,
                after_step: false,
                started: Instant::now(),
                thread_root: None,
                also_main: false,
            },
        );
    }
    let (w, h) = (60u16, 1u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw_status(f, Rect::new(0, 0, w, h)))
        .unwrap();
    let buf = term.backend().buffer();
    let row: String = render_rows(buf, w, h)[0].concat();
    for (name, want) in [("@claude", Color::Yellow), ("@gemini", Color::Cyan)] {
        let x = row
            .find(name)
            .unwrap_or_else(|| panic!("{name} missing: {row}"));
        assert_eq!(buf[(x as u16, 0)].fg, want, "{name} segment");
    }
}

#[test]
fn sidebar_stays_open_with_thread_focus_weighted_and_renders_threads_and_done() {
    let mut app = app();
    app.state.name = "tangent".into();
    let root_id =
        app.state
            .push_message("claude", "✎", "architecture proposal", None, false, false);
    app.state.push_message(
        "you",
        "",
        "let's discuss sidebar details",
        Some(root_id),
        false,
        false,
    );
    let main_id = app.state.id.clone();

    // Add a second channel and switch back to #tangent.
    app.create_new_channel("auth");
    let auth_id = app.state.id.clone();
    app.switch_channel(&main_id);

    // Open the side thread and verify the vertical sidebar STAYS open (never folds).
    app.open_thread = Some(root_id);
    app.focus = Focus::Main;

    let (w, h) = (150u16, 30u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();

    assert!(
        app.areas.sidebar.is_some(),
        "sidebar stays open with 2+ channels + thread"
    );
    assert_eq!(app.areas.sidebar.unwrap().width, SIDEBAR_WIDTH);
    assert_eq!(app.areas.main_msgs.x, SIDEBAR_WIDTH + 1);
    let main_w_when_main = app.areas.main_msgs.width;
    let thread_w_when_main = app.areas.thread_msgs.unwrap().width;
    assert!(
        main_w_when_main > thread_w_when_main,
        "focusing main gives main more width ({main_w_when_main} vs {thread_w_when_main})"
    );

    let screen = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        screen.contains("CHANNELS"),
        "sidebar shows CHANNELS section"
    );
    assert!(
        screen.contains("THREADS (1)"),
        "sidebar shows THREADS section"
    );
    assert!(
        screen.contains("#tangent · 2"),
        "header pill still shows channel count"
    );
    let buf = term.backend().buffer();
    let mm = app.areas.main_msgs;
    assert_eq!(
        buf[(mm.x + 2, mm.y)].bg,
        Color::Reset,
        "main channel messages use terminal background"
    );
    let tm = app.areas.thread_msgs.unwrap();
    assert_eq!(
        buf[(tm.x + 2, tm.y)].bg,
        Color::Reset,
        "thread messages use terminal background"
    );
    let sb = app.areas.sidebar.unwrap();
    assert_eq!(
        buf[(sb.x + 2, sb.y + 1)].bg,
        Color::Reset,
        "sidebar channel cards use terminal background"
    );

    // Switch focus to Thread -> focus-weighted split flips to favor Thread!
    app.focus = Focus::Thread;
    term.draw(|f| app.draw(f)).unwrap();
    let main_w_when_thread = app.areas.main_msgs.width;
    let thread_w_when_thread = app.areas.thread_msgs.unwrap().width;
    assert!(
        thread_w_when_thread > main_w_when_thread,
        "focusing thread gives thread more width ({thread_w_when_thread} vs {main_w_when_thread})"
    );

    // Simulate a clean background completion in #auth -> sidebar flashes `✓` + `done`.
    let bg_slot = app.bg_channels.get_mut(&auth_id).unwrap();
    let bg_msg_id =
        bg_slot
            .state
            .push_message("claude", "✎", "auth fix complete", None, false, true);
    bg_slot.running.insert(
        "claude".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: bg_msg_id,
            can_write: true,
            tool: None,
            thinking: false,
            after_step: false,
            started: Instant::now(),
            thread_root: None,
            also_main: false,
        },
    );
    let _ = app.bg_tx.send((
        auth_id.clone(),
        RunnerEvent::Finished {
            member: "claude".into(),
            msg_id: bg_msg_id,
            thread_root: None,
            auto_hops: 0,
            session_id: None,
            final_text: Some("auth fix complete".into()),
            stats: None,
            error: None,
        },
    ));
    app.drain_runner();
    term.draw(|f| app.draw(f)).unwrap();
    let done_screen = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        done_screen.contains("✓"),
        "sidebar shows green checkmark on fresh completion"
    );
    assert!(
        done_screen.contains("claude done"),
        "sidebar shows who finished"
    );
    assert!(
        done_screen.contains("#tangent · •1"),
        "header pill reflects unread"
    );

    // Clicking a thread row in the sidebar opens & focuses it.
    app.open_thread = None;
    app.focus = Focus::Main;
    term.draw(|f| app.draw(f)).unwrap();
    let th_rect = app
        .sidebar_thread_hits
        .iter()
        .find(|(_, id)| *id == root_id)
        .map(|(r, _)| *r)
        .expect("thread hit recorded in sidebar");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: th_rect.x + 1,
        row: th_rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.open_thread, Some(root_id));
    assert_eq!(app.focus, Focus::Thread);

    // C-\ b toggles the sidebar off to reclaim full width, and back on.
    app.toggle_sidebar();
    term.draw(|f| app.draw(f)).unwrap();
    assert!(app.areas.sidebar.is_none());
    assert_eq!(app.areas.main_msgs.x, 0);
    app.toggle_sidebar();
    term.draw(|f| app.draw(f)).unwrap();
    assert!(app.areas.sidebar.is_some());
}

#[test]
fn header_omits_threads_and_hud_footer_keeps_default_and_mode_aligned_and_dnd_tints_dividers() {
    let mut app = app();
    app.state.default_target = state::DefaultTarget::Member("gemini".into());
    let (w, h) = (120u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();

    let draw_rows = |app: &mut ChannelApp, term: &mut Terminal<TestBackend>| {
        term.draw(|f| app.draw(f)).unwrap();
        let rows = render_rows(term.backend().buffer(), w, h);
        (rows[0].concat(), rows[h as usize - 1].concat())
    };

    let col_of = |row: &str, needle: &str| {
        row.find(needle)
            .map(|byte_idx| UnicodeWidthStr::width(&row[..byte_idx]))
    };

    // Header has no `threads`, `hud`, or `default` pills.
    let (header, footer_accept) = draw_rows(&mut app, &mut term);
    assert!(!header.contains("threads"), "header: {header}");
    assert!(!header.contains("hud"), "header: {header}");
    assert!(!header.contains("default"), "header: {header}");
    assert!(
        footer_accept.contains("default: @gemini | mode: accept-edits (S-Tab)"),
        "footer: {footer_accept}"
    );
    let def_col_accept = col_of(&footer_accept, "default: @gemini").unwrap();
    let mode_col_accept = col_of(&footer_accept, "mode:").unwrap();

    // Switching permission modes keeps `default:` and `mode:` in the exact same columns.
    app.state.permission_policy = PermissionPolicy::Auto;
    let (_, footer_auto) = draw_rows(&mut app, &mut term);
    assert!(
        footer_auto.contains("default: @gemini | mode: auto (S-Tab)"),
        "footer: {footer_auto}"
    );
    assert_eq!(
        col_of(&footer_auto, "default: @gemini"),
        Some(def_col_accept),
        "default shifted between accept-edits and auto:\n{footer_accept}\n{footer_auto}"
    );
    assert_eq!(
        col_of(&footer_auto, "mode:"),
        Some(mode_col_accept),
        "mode shifted between accept-edits and auto:\n{footer_accept}\n{footer_auto}"
    );

    app.state.permission_policy = PermissionPolicy::Yolo;
    let (_, footer_yolo) = draw_rows(&mut app, &mut term);
    assert!(
        footer_yolo.contains("default: @gemini | mode: yolo (writer only) (S-Tab)"),
        "footer: {footer_yolo}"
    );
    assert_eq!(
        col_of(&footer_yolo, "default: @gemini"),
        Some(def_col_accept)
    );
    assert_eq!(col_of(&footer_yolo, "mode:"), Some(mode_col_accept));

    // Enabling DND tints input and sidebar dividers red and shows a clickable footer DND badge.
    app.toggle_dnd();
    let (header_dnd, footer_dnd) = draw_rows(&mut app, &mut term);
    assert!(!header_dnd.contains("DND"), "header: {header_dnd}");
    assert!(footer_dnd.contains(" DND "), "footer: {footer_dnd}");
    assert_eq!(
        col_of(&footer_dnd, "default: @gemini"),
        Some(def_col_accept)
    );
    assert_eq!(col_of(&footer_dnd, "mode:"), Some(mode_col_accept));

    let buf = term.backend().buffer();
    let in_div_y = app.areas.main_input.y;
    let in_div_x = app.areas.main_input.x;
    assert_eq!(buf[(in_div_x, in_div_y)].fg, Color::Red);
    if let Some(sd) = app.areas.sidebar_divider {
        assert_eq!(buf[(sd.x, sd.y)].fg, Color::Red);
    }

    // Clicking the footer DND badge turns DND back off.
    let dnd_rect = app.dnd_hit.expect("footer DND hit rect recorded");
    assert_eq!(dnd_rect.y, h - 1);
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: dnd_rect.x + 1,
        row: dnd_rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(!app.dnd);
}
