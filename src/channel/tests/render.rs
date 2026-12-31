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

    // Clicking gemini pill flashes white immediately and opens Agent View: [Main, @gemini].
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: gemini_rect.x + 1,
        row: gemini_rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.agent_panes.len(), 2);
    assert_eq!(app.agent_panes[0].filter, PaneFilter::All);
    assert_eq!(
        app.agent_panes[1].filter,
        PaneFilter::Member("gemini".into())
    );
    let buf = draw(&mut app);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].bg, Color::White);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].fg, Color::Black);

    // After flash ends, only the popped-out gemini pill is solid in Agent View.
    app.header_flash = None;
    let buf = draw(&mut app);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].bg, cyan);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].fg, Color::Black);
    assert_eq!(buf[(claude_rect.x + 1, 0)].bg, Color::Indexed(236));
    assert_eq!(buf[(claude_rect.x + 1, 0)].fg, yellow);

    // Clicking gemini pill again closes Agent View back to unified timeline.
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: gemini_rect.x + 1,
        row: gemini_rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.agent_panes.is_empty());
    app.header_flash = None;
    app.hover = None;
    let buf = draw(&mut app);
    assert_eq!(buf[(claude_rect.x + 1, 0)].bg, yellow);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].bg, Color::Indexed(236));

    // Hovering inactive gemini pill visibly highlights it.
    app.hover = Some(Position::new(gemini_rect.x + 1, gemini_rect.y));
    let buf = draw(&mut app);
    assert_eq!(buf[(gemini_rect.x + 1, 0)].bg, Color::Indexed(240));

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
        screen.contains("#tangent "),
        "header pill shows channel name"
    );
    assert!(
        !screen.contains("#tangent · 2"),
        "header pill omits open channel count"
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
        done_screen.contains("#tangent · • 1"),
        "header pill shows spaced unread indicator without channel count: {done_screen}"
    );
    // Current-channel running spins on the left of the header pill.
    let cur_mid = app.state.push_message("gemini", "", "", None, false, true);
    app.running.insert("gemini".into(), idle_turn(cur_mid));
    term.draw(|f| app.draw(f)).unwrap();
    let run_header = render_rows(term.backend().buffer(), w, h)[0].concat();
    assert!(
        run_header.contains("⠋ #tangent · • 1"),
        "current channel spinner should lead the header pill: {run_header}"
    );
    app.running.clear();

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

    // Header has no `threads`, `hud`, or `default` pills; footer omits `default:`.
    let (header, footer_accept) = draw_rows(&mut app, &mut term);
    assert!(!header.contains("threads"), "header: {header}");
    assert!(!header.contains("hud"), "header: {header}");
    assert!(!header.contains("default"), "header: {header}");
    assert!(
        !footer_accept.contains("default:"),
        "footer should not repeat default target: {footer_accept}"
    );
    assert!(
        footer_accept.contains("mode: accept-edits (S-Tab)"),
        "footer: {footer_accept}"
    );
    let mode_col_accept = col_of(&footer_accept, "mode:").unwrap();

    // Switching permission modes keeps `mode:` in the exact same column.
    app.state.permission_policy = PermissionPolicy::Auto;
    let (_, footer_auto) = draw_rows(&mut app, &mut term);
    assert!(
        footer_auto.contains("mode: auto (S-Tab)"),
        "footer: {footer_auto}"
    );
    assert_eq!(
        col_of(&footer_auto, "mode:"),
        Some(mode_col_accept),
        "mode shifted between accept-edits and auto:\n{footer_accept}\n{footer_auto}"
    );

    app.state.permission_policy = PermissionPolicy::Yolo;
    let (_, footer_yolo) = draw_rows(&mut app, &mut term);
    assert!(
        footer_yolo.contains("mode: yolo (writer only) (S-Tab)"),
        "footer: {footer_yolo}"
    );
    assert_eq!(col_of(&footer_yolo, "mode:"), Some(mode_col_accept));

    // Enabling DND tints input and sidebar dividers red and shows a clickable footer DND badge.
    app.toggle_dnd();
    let (header_dnd, footer_dnd) = draw_rows(&mut app, &mut term);
    assert!(!header_dnd.contains("DND"), "header: {header_dnd}");
    assert!(footer_dnd.contains(" DND "), "footer: {footer_dnd}");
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

#[test]
fn prompt_target_picker_changes_agent_and_follow_last_mode() {
    let mut app = app();
    let (w, h) = (110u16, 24u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();

    // Clicking the prompt prefix opens the 1-key target picker.
    let hit = app.prompt_target_hit.expect("prompt target hit recorded");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: hit.x + 2,
        row: hit.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.target_picker.is_some());
    term.draw(|f| app.draw(f)).unwrap();
    let screen = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("Talk to"), "{screen}");
    assert!(screen.contains("── Mode"), "{screen}");
    assert!(screen.contains("follow last"), "{screen}");
    assert!(screen.contains("always"), "{screen}");

    // Clicking gemini while `follow last` is ON switches `last_addressed` and
    // stays in `DefaultTarget::Last`.
    let gemini_row = app
        .target_picker_hits
        .iter()
        .find(|(_, a)| *a == TargetPickerAction::Member("gemini".into()))
        .unwrap()
        .0;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: gemini_row.x + 1,
        row: gemini_row.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.target_picker.is_none());
    assert_eq!(app.state.default_target, state::DefaultTarget::Last);
    assert_eq!(app.state.last_addressed.as_deref(), Some("gemini"));

    // Open via `C-\ t`, press `a` to pin to `always`, then click `follow last` to switch back.
    app.on_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
    assert!(app.target_picker.is_some());
    app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    // Picking mode keeps the picker open so you can also pick an agent if desired.
    assert!(app.target_picker.is_some());
    assert_eq!(
        app.state.default_target,
        state::DefaultTarget::Member("gemini".into())
    );
    term.draw(|f| app.draw(f)).unwrap();
    let last_row = app
        .target_picker_hits
        .iter()
        .find(|(_, a)| *a == TargetPickerAction::ModeLast)
        .unwrap()
        .0;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: last_row.x + 1,
        row: last_row.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.state.default_target, state::DefaultTarget::Last);

    // Pressing `@all` via Enter on the All row switches to DefaultTarget::All.
    let all_idx = app
        .target_picker_rows()
        .iter()
        .position(|a| *a == TargetPickerAction::All)
        .unwrap();
    app.target_picker = Some(all_idx);
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.target_picker.is_none());
    assert_eq!(app.state.default_target, state::DefaultTarget::All);
}

#[test]
fn agent_view_filters_conversation_and_supports_split_controls_and_thread_exclusion() {
    let mut app = app();
    // Seed a mixed conversation involving claude, gemini, and chatgpt.
    let u1 = app
        .state
        .push_message("you", "", "Check the parser", None, false, false);
    app.state.set_msg_targets(u1, vec!["claude".into()]);
    app.state
        .push_message("claude", "✎", "Parser looks solid.", None, false, false);
    // Legacy unmentioned user prompt answered by gemini.
    app.state
        .push_message("you", "", "Refactor sidebar?", None, false, false);
    app.state.push_message(
        "gemini",
        "",
        "Done. @claude please review sidebar.",
        None,
        false,
        false,
    );
    app.state
        .push_message("gemini", "", "Unrelated gemini note.", None, false, false);
    app.state.push_message(
        "chatgpt",
        "",
        "ChatGPT independent check.",
        None,
        false,
        false,
    );

    // Filtered conversation for claude includes:
    // - user message targeted to claude ("Check the parser")
    // - claude's reply ("Parser looks solid.")
    // - gemini's peer message handing off to @claude ("Done. @claude please review sidebar.")
    // and excludes gemini's unrelated messages & chatgpt's message.
    let claude_msgs: Vec<&str> = app
        .state
        .main_messages_for_agent("claude")
        .into_iter()
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(
        claude_msgs,
        vec![
            "Check the parser",
            "Parser looks solid.",
            "Done. @claude please review sidebar."
        ]
    );
    let gemini_msgs: Vec<&str> = app
        .state
        .main_messages_for_agent("gemini")
        .into_iter()
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(
        gemini_msgs,
        vec![
            "Refactor sidebar?",
            "Done. @claude please review sidebar.",
            "Unrelated gemini note."
        ]
    );

    // Draw once, open a side thread, then click a header pill: thread closes & Agent View opens.
    let (w, h) = (140u16, 28u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    app.open_thread_pane(u1);
    assert_eq!(app.open_thread, Some(u1));
    term.draw(|f| app.draw(f)).unwrap();

    let claude_pill = app
        .header_hits
        .iter()
        .find(|(_, n)| n == "claude")
        .unwrap()
        .0;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: claude_pill.x + 1,
        row: claude_pill.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.open_thread.is_none(), "Agent View closes open thread");
    assert_eq!(app.agent_panes.len(), 2);
    // `claude` is the current default target, so clicking `claude` keeps
    // `@claude` on the LEFT and puts `Others` (excluding `@claude`) on the RIGHT!
    assert_eq!(
        app.agent_panes[0].filter,
        PaneFilter::Member("claude".into())
    );
    assert_eq!(app.agent_panes[1].filter, PaneFilter::All);
    assert_eq!(app.active_agent_pane, 0);

    term.draw(|f| app.draw(f)).unwrap();
    let rows = render_rows(term.backend().buffer(), w, h);
    let screen = rows
        .iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("Others ▾"), "{screen}");
    // Right pane (`Others`) hides Claude's isolated messages until Agent View closes!
    let right_pane: String = rows
        .iter()
        .skip(1)
        .take(20)
        .map(|r| r.iter().skip(70).cloned().collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !right_pane.contains("Parser looks solid."),
        "Others pane must hide popped-out @claude replies:\n{right_pane}"
    );
    assert!(
        !right_pane.contains("Check the parser"),
        "Others pane must hide sole-@claude user prompts:\n{right_pane}"
    );
    assert!(
        right_pane.contains("ChatGPT independent check."),
        "{right_pane}"
    );
    assert!(screen.contains("Parser looks solid."), "{screen}");

    // Tab cycles focus between panes (0 -> 1 -> 0).
    assert_eq!(app.active_agent_pane, 0);
    app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.active_agent_pane, 1);
    app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.active_agent_pane, 0);

    // Clicking pane 1's filter label opens dropdown; selecting `@gemini` switches pane 1.
    let fhit = app.agent_panes[1].filter_hit.expect("pane filter hit");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: fhit.x + 1,
        row: fhit.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.pane_filter_picker.map(|(i, _)| i), Some(1));
    term.draw(|f| app.draw(f)).unwrap();
    // Pane 0 already shows `@claude`, so pane 1's dropdown must NOT list `@claude`!
    assert!(
        !app.pane_filter_picker_hits
            .iter()
            .any(|(_, f)| *f == PaneFilter::Member("claude".into())),
        "dropdown must omit agents already visible in another pane"
    );
    let gemini_hit = app
        .pane_filter_picker_hits
        .iter()
        .find(|(_, f)| *f == PaneFilter::Member("gemini".into()))
        .unwrap()
        .0;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: gemini_hit.x + 1,
        row: gemini_hit.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.pane_filter_picker.is_none());
    assert_eq!(
        app.agent_panes[1].filter,
        PaneFilter::Member("gemini".into())
    );
    term.draw(|f| app.draw(f)).unwrap();
    let screen_gem = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        screen_gem.contains("Unrelated gemini note."),
        "{screen_gem}"
    );

    // Switching pane 1 back to `Others` works via the same dropdown.
    let fhit = app.agent_panes[1].filter_hit.expect("pane filter hit");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: fhit.x + 1,
        row: fhit.y,
        modifiers: KeyModifiers::NONE,
    });
    term.draw(|f| app.draw(f)).unwrap();
    let all_hit = app
        .pane_filter_picker_hits
        .iter()
        .find(|(_, f)| *f == PaneFilter::All)
        .unwrap()
        .0;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: all_hit.x + 1,
        row: all_hit.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.pane_filter_picker.is_none());
    assert_eq!(app.agent_panes[1].filter, PaneFilter::All);

    // Configurable `max_agent_panes = 3` allows adding a 3rd pane on a wide screen,
    // and resizing narrower hides the 3rd pane while preserving its filter for widen!
    app.channel_cfg.max_agent_panes = 3;
    app.run_slash("view claude gemini chatgpt");
    assert_eq!(app.agent_panes.len(), 3);
    let mut narrow_term = Terminal::new(TestBackend::new(90, h)).unwrap();
    narrow_term.draw(|f| app.draw(f)).unwrap();
    assert_eq!(app.agent_panes.len(), 3, "hidden pane filter is preserved");
    assert!(
        app.agent_panes[2].close_hit.is_none(),
        "hidden pane has no stale hit"
    );
    term.draw(|f| app.draw(f)).unwrap();
    assert!(
        app.agent_panes[2].close_hit.is_some(),
        "widening restores 3rd pane"
    );

    // Closing one of 3 panes leaves 2 agent panes (`@claude | @gemini`);
    // closing `@gemini` keeps current target `@claude` on the left (`@claude | Others`);
    // closing `@claude` returns to unified view!
    let close2 = app.agent_panes[2].close_hit.expect("close hit");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: close2.x + 1,
        row: close2.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.agent_panes.len(), 2);
    term.draw(|f| app.draw(f)).unwrap();
    let close1 = app.agent_panes[1].close_hit.expect("close hit");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: close1.x + 1,
        row: close1.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.agent_panes.len(), 2);
    assert_eq!(
        app.agent_panes[0].filter,
        PaneFilter::Member("claude".into())
    );
    assert_eq!(app.agent_panes[1].filter, PaneFilter::All);
    term.draw(|f| app.draw(f)).unwrap();
    let close_last = app.agent_panes[0].close_hit.expect("close hit");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: close_last.x + 1,
        row: close_last.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.agent_panes.is_empty());

    // Narrow terminal refuses Agent View WITHOUT closing an already-open thread!
    app.open_thread_pane(u1);
    let mut tiny_term = Terminal::new(TestBackend::new(56, h)).unwrap();
    tiny_term.draw(|f| app.draw(f)).unwrap();
    app.open_or_toggle_agent_pane("claude");
    assert_eq!(
        app.open_thread,
        Some(u1),
        "failed narrow Agent View must not close open thread"
    );
    assert!(app.agent_panes.is_empty());

    // Opening a side thread while in Agent View exits Agent View.
    term.draw(|f| app.draw(f)).unwrap();
    app.run_slash("view claude gemini");
    assert_eq!(app.agent_panes.len(), 2);
    app.open_thread_pane(u1);
    assert!(app.agent_panes.is_empty());
    assert_eq!(app.open_thread, Some(u1));
}

#[test]
fn message_body_clicks_do_not_open_threads_and_action_pill_opens_menu_or_thread() {
    let mut app = app();
    let msg_id = app
        .state
        .push_message("claude", "✎", "Here is the analysis.", None, false, false);
    let (w, h) = (120u16, 24u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();

    // Clicking the body text directly in main does NOT open a thread.
    let body_y = app.areas.main_msgs.y + 1;
    let body_x = app.areas.main_msgs.x + 4;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: body_x,
        row: body_y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.open_thread.is_none());
    assert!(app.msg_action_menu.is_none());

    // Hovering the message shows the `⋯ Actions ▾` pill; clicking it opens the
    // dropdown with both Open thread and Open @claude in Agent View.
    app.hover = Some(Position::new(body_x, body_y));
    term.draw(|f| app.draw(f)).unwrap();
    assert_eq!(app.msg_action_hits.len(), 1);
    let hit = app.msg_action_hits[0].clone();
    assert!(!hit.direct_thread_only);
    assert_eq!(hit.agent.as_deref(), Some("claude"));

    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: hit.rect.x + 1,
        row: hit.rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.msg_action_menu.is_some());
    term.draw(|f| app.draw(f)).unwrap();
    let screen = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("Open thread"), "{screen}");
    assert!(screen.contains("Open @claude in Agent View"), "{screen}");

    // Picking `2` opens @claude (current target) in Agent View ([@claude, Others]).
    app.on_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
    assert!(app.msg_action_menu.is_none());
    assert_eq!(app.agent_panes.len(), 2);
    assert_eq!(
        app.agent_panes[0].filter,
        PaneFilter::Member("claude".into())
    );
    assert_eq!(app.agent_panes[1].filter, PaneFilter::All);

    // In Agent View, clicking the message body in pane 0 focuses pane 0 without opening a thread.
    app.active_agent_pane = 1;
    app.hover = None;
    term.draw(|f| app.draw(f)).unwrap();
    let p0 = app.agent_panes[0].msgs_rect;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: p0.x + 4,
        row: p0.y + 1,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.active_agent_pane, 0);
    assert!(app.open_thread.is_none());
    assert_eq!(app.agent_panes.len(), 2);

    // Hovering a message inside Agent View shows a direct `↳ Thread` pill (no dropdown);
    // clicking that pill opens the thread and exits Agent View.
    app.hover = Some(Position::new(p0.x + 4, p0.y + 1));
    term.draw(|f| app.draw(f)).unwrap();
    let av_hit = app
        .msg_action_hits
        .iter()
        .find(|h| h.target_id == msg_id)
        .expect("Agent View thread pill hit")
        .clone();
    assert!(av_hit.direct_thread_only);
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: av_hit.rect.x + 1,
        row: av_hit.rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.msg_action_menu.is_none());
    assert!(app.agent_panes.is_empty());
    assert_eq!(app.open_thread, Some(msg_id));
}

#[test]
fn downgrading_mode_during_bypass_turn_warns_and_tags_running_footer() {
    let mut app = app();
    app.state.permission_policy = PermissionPolicy::Yolo;
    app.running.insert(
        "claude".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: 0,
            can_write: true,
            bypass_launched: true,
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
    app.select_permission_mode(PermissionPolicy::AcceptEdits);
    let notice = app.notice.as_ref().map(|(s, _)| s.as_str()).unwrap_or("");
    assert!(notice.contains("yolo bypass"), "{notice}");

    app.notice = None;
    let (w, h) = (100u16, 1u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw_status(f, Rect::new(0, 0, w, h)))
        .unwrap();
    let footer = render_rows(term.backend().buffer(), w, h)[0].concat();
    assert!(footer.contains("[yolo]"), "{footer}");
}

#[test]
fn agent_view_swaps_duplicates_brings_hidden_panes_into_view_and_keeps_filter_cache_warm() {
    let mut app = app();
    let msg = app
        .state
        .push_message("claude", "✎", "streaming...", None, false, true);
    app.channel_cfg.max_agent_panes = 3;

    // Wide terminal: 3 panes [claude, gemini, chatgpt].
    let (wide_w, h) = (150u16, 24u16);
    let mut wide_term = Terminal::new(TestBackend::new(wide_w, h)).unwrap();
    wide_term.draw(|f| app.draw(f)).unwrap();
    app.run_slash("view claude gemini chatgpt");
    assert_eq!(app.agent_panes.len(), 3);
    app.agent_panes[0].scroll_up = 5;
    app.agent_panes[1].scroll_up = 9;

    // Choosing `@gemini` on pane 0 swaps panes 0 and 1 instead of duplicating `@gemini`!
    app.set_agent_pane_filter(0, PaneFilter::Member("gemini".into()));
    assert_eq!(
        app.agent_panes[0].filter,
        PaneFilter::Member("gemini".into())
    );
    assert_eq!(
        app.agent_panes[1].filter,
        PaneFilter::Member("claude".into())
    );
    assert_eq!(app.agent_panes[0].scroll_up, 9);
    assert_eq!(app.agent_panes[1].scroll_up, 5);

    // Narrow terminal (90 cols -> 2 visible panes; pane 2 `@chatgpt` is hidden).
    let mut narrow_term = Terminal::new(TestBackend::new(90, h)).unwrap();
    narrow_term.draw(|f| app.draw(f)).unwrap();
    assert!(app.agent_panes[2].close_hit.is_none());

    // Clicking `@chatgpt`'s header pill brings it into view instead of deleting it!
    let chatgpt_pill = app
        .header_hits
        .iter()
        .find(|(_, n)| n == "chatgpt")
        .unwrap()
        .0;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: chatgpt_pill.x + 1,
        row: chatgpt_pill.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.agent_panes.len(), 3, "hidden pane must not be deleted");
    assert!(
        app.agent_panes[..2]
            .iter()
            .any(|p| p.filter == PaneFilter::Member("chatgpt".into())),
        "hidden @chatgpt pane must now be in the visible slots"
    );

    // Streaming text deltas bump `msg_rev` but NOT `filter_rev`, keeping the filter cache warm.
    let rev_before = app.state.filter_rev;
    app.state.get_msg_mut(msg).unwrap().text.push_str(" more");
    assert_eq!(app.state.filter_rev, rev_before);
}

#[test]
fn agent_view_hidden_unread_send_scroll_and_slash_effort_single_modal() {
    let mut app = app();
    let (w, h) = (130u16, 22u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();

    // Seed enough messages in Main and Claude so both panes can scroll.
    let mut old_claude_id = 0;
    for i in 0..16 {
        let u = app
            .state
            .push_message("you", "", format!("@gemini task {i}"), None, false, false);
        app.state.set_msg_targets(u, vec!["gemini".into()]);
        app.state.push_message(
            "gemini",
            "",
            format!("gemini reply {i}"),
            None,
            false,
            false,
        );
        let c = app.state.push_message(
            "claude",
            "✎",
            format!("claude note {i}"),
            None,
            false,
            false,
        );
        if i == 1 {
            old_claude_id = c;
        }
    }

    // 1) Row 1 vs Row 2 placement:
    // - Current target (`claude`) -> left pane (`@claude | Others`, or `@claude | <running peer>`).
    // - Another agent (`gemini`) -> right pane (`Others | @gemini`).
    // - `/view others gemini` & `/view main gemini` both work.
    term.draw(|f| app.draw(f)).unwrap();
    app.run_slash("view claude");
    assert_eq!(app.agent_panes.len(), 2);
    assert_eq!(
        app.agent_panes[0].filter,
        PaneFilter::Member("claude".into())
    );
    assert_eq!(app.agent_panes[1].filter, PaneFilter::All);

    // When another agent (`gemini`) is running, clicking/viewing current target
    // (`claude`) pairs `@claude` on the left with `@gemini` on the right!
    app.close_agent_view();
    app.running.insert("gemini".into(), idle_turn(0));
    app.open_or_toggle_agent_pane("claude");
    assert_eq!(
        app.agent_panes[0].filter,
        PaneFilter::Member("claude".into())
    );
    assert_eq!(
        app.agent_panes[1].filter,
        PaneFilter::Member("gemini".into())
    );
    app.running.clear();
    app.close_agent_view();

    // Clicking/viewing a non-target agent (`gemini`) puts `Others` on the left and `@gemini` on the right.
    app.run_slash("view gemini");
    assert_eq!(app.agent_panes[0].filter, PaneFilter::All);
    assert_eq!(
        app.agent_panes[1].filter,
        PaneFilter::Member("gemini".into())
    );
    app.run_slash("view others gemini");
    assert_eq!(app.agent_panes[0].filter, PaneFilter::All);
    assert_eq!(
        app.agent_panes[1].filter,
        PaneFilter::Member("gemini".into())
    );

    // 2) Sending to isolated `@claude` while scrolled up in `Others` must NOT jump `Others`!
    app.run_slash("view claude");
    app.agent_panes[0].scroll_up = 10;
    app.agent_panes[1].scroll_up = 10;
    term.draw(|f| app.draw(f)).unwrap();
    app.jump_panes_for_targets(&["claude".into()]);
    assert_eq!(
        app.agent_panes[0].scroll_up, 0,
        "@claude pane jumps to bottom for its new message"
    );
    assert_eq!(
        app.agent_panes[1].scroll_up, 10,
        "Others must stay scrolled when sending only to isolated @claude"
    );

    // 3) Hidden agent unread badge & system error visibility when `Main` is replaced.
    app.run_slash("view claude gemini");
    app.state.push_message(
        "system",
        "",
        "System error notice visible in pane 0",
        None,
        false,
        false,
    );
    app.hidden_agent_unread.insert("chatgpt".into());
    term.draw(|f| app.draw(f)).unwrap();
    let rows = render_rows(term.backend().buffer(), w, h);
    let header = rows[0].concat();
    let body = rows
        .iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        header.contains("chatgpt •"),
        "hidden agent pill must show unread dot: {header}"
    );
    assert!(
        body.contains("System error notice visible in pane 0"),
        "system errors must remain visible when Main is hidden"
    );

    // 4) Opening an older message in Agent View via action menu anchors on that message.
    app.close_agent_view();
    app.apply_msg_action(MsgAction::OpenAgentView(
        "claude".into(),
        Some(old_claude_id),
    ));
    term.draw(|f| app.draw(f)).unwrap();
    let screen = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        screen.contains("claude note 1"),
        "Open in Agent View must anchor on the clicked older message:\n{screen}"
    );

    // 5) Selecting `/effort` from the slash popup inserts `/effort` (no trailing space)
    // so pressing Enter immediately opens the 1-modal all-agents Effort Picker!
    app.main_input.clear();
    app.main_input.insert_str("/eff");
    let sp = app.slash_popup().expect("slash popup for /eff");
    let item = sp
        .items
        .iter()
        .find(|i| i.label == "/effort")
        .cloned()
        .expect("/effort in slash popup");
    app.accept_slash(&item);
    assert_eq!(app.main_input.text, "/effort");
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        app.effort.open,
        "pressing Enter after selecting /effort must open the 1-modal Effort Picker directly"
    );
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.effort.open);

    // 6) Clicking the prompt divider's `effort ▾` pill opens the Effort panel
    // docked directly above `main_input` without changing who you're talking to!
    let target_before = (
        app.state.default_target.clone(),
        app.state.last_addressed.clone(),
    );
    term.draw(|f| app.draw(f)).unwrap();
    let ehit = app
        .prompt_effort_hit
        .expect("prompt effort pill hit recorded");
    assert_eq!(ehit.y, app.areas.main_input.y);
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: ehit.x + 1,
        row: ehit.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.effort.open);
    term.draw(|f| app.draw(f)).unwrap();
    let erect = app.effort.rect.expect("effort panel rect recorded");
    assert_eq!(
        erect.bottom(),
        app.areas.main_input.y,
        "effort panel must dock directly above main_input"
    );
    assert_eq!(
        (
            app.state.default_target.clone(),
            app.state.last_addressed.clone()
        ),
        target_before,
        "opening effort must not alter target agent"
    );
}

#[test]
fn agent_view_layout_persists_across_restarts_and_channel_switches() {
    let dir = std::env::temp_dir().join(format!(
        "tangent-av-persist-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = ChannelStore::at(dir.clone());
    let (tx, rx) = mpsc::channel();
    let mut app = ChannelApp::new(
        ChannelState::from_config(&ChannelConfig::default()),
        Some(store),
        tx,
        rx,
    );
    app.areas.header = Rect::new(0, 0, 120, 1);

    // Channel 1: open Agent View (`@claude | Others`) -> persisted immediately on disk.
    let ch1_id = app.state.id.clone();
    app.open_or_toggle_agent_pane("claude");
    assert_eq!(app.agent_panes.len(), 2);
    assert_eq!(app.state.agent_panes, vec!["claude", "all"]);

    // Channel 2: open `Others | @gemini`, switch back to channel 1, then shut down.
    app.create_new_channel("second");
    let ch2_id = app.state.id.clone();
    app.open_or_toggle_agent_pane("gemini");
    assert_eq!(app.state.agent_panes, vec!["all", "gemini"]);
    app.switch_channel(&ch1_id);
    app.shutdown();

    // Simulate a reboot / fresh process loading both channels from disk.
    let store2 = ChannelStore::at(dir.clone());
    let ch1_loaded = store2.load(&ch1_id).unwrap();
    let ch2_loaded = store2.load(&ch2_id).unwrap();
    let (tx2, rx2) = mpsc::channel();
    let mut restored = ChannelApp::new(ch1_loaded, Some(store2), tx2, rx2);
    restored
        .bg_channels
        .insert(ch2_id.clone(), ChannelSlot::from_state(ch2_loaded));
    restored.open_order = vec![ch1_id.clone(), ch2_id.clone()];

    // Active channel restores `@claude | Others` with pane 0 focused.
    assert_eq!(restored.agent_panes.len(), 2);
    assert_eq!(
        restored.agent_panes[0].filter,
        PaneFilter::Member("claude".into())
    );
    assert_eq!(restored.agent_panes[1].filter, PaneFilter::All);
    assert_eq!(restored.active_agent_pane, 0);

    // Switching to background channel 2 restores `Others | @gemini` with `@gemini` focused.
    restored.switch_channel(&ch2_id);
    assert_eq!(restored.agent_panes.len(), 2);
    assert_eq!(restored.agent_panes[0].filter, PaneFilter::All);
    assert_eq!(
        restored.agent_panes[1].filter,
        PaneFilter::Member("gemini".into())
    );
    assert_eq!(restored.active_agent_pane, 1);

    // Removing an isolated member closes its pane and persists the cleanup.
    restored.run_slash("remove gemini");
    restored.flush_persistence();
    assert!(restored.agent_panes.is_empty());
    let ch2_after = ChannelStore::at(dir.clone()).load(&ch2_id).unwrap();
    assert!(ch2_after.agent_panes.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sidebar_running_activity_uses_running_agents_member_color() {
    let mut app = app();
    app.sidebar_override = Some(true);
    let mid = app.state.push_message("gemini", "", "", None, false, false);
    let mut turn = idle_turn(mid);
    turn.tool = Some("run_command".into());
    app.running.insert("gemini".into(), turn);
    let buf = frame(&mut app, 120, 24);
    let sb = app.areas.sidebar.expect("sidebar visible");
    // Row 1 is `#tangent`, row 2 is `gemini: Running (0s)` — both spinner and
    // activity line must use Gemini's cyan member_color instead of Yellow.
    let spinner_cell = &buf[(sb.x + 1, sb.y + 1)];
    assert_eq!(
        spinner_cell.fg,
        Color::Cyan,
        "running gemini spinner in sidebar should be Cyan"
    );
    let act_cell = &buf[(sb.x + 3, sb.y + 2)];
    assert_eq!(act_cell.symbol(), "g");
    assert_eq!(
        act_cell.fg,
        Color::Cyan,
        "running gemini activity text in sidebar should be Cyan"
    );
}

#[test]
fn ctrl_s_and_header_pill_toggle_split_and_preserve_layout_and_scroll() {
    let dir = std::env::temp_dir().join(format!(
        "tangent-ctrl-s-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = ChannelStore::at(dir.clone());
    let (tx, rx) = mpsc::channel();
    let mut app = ChannelApp::new(
        ChannelState::from_config(&ChannelConfig::default()),
        Some(store),
        tx,
        rx,
    );
    let _ = frame(&mut app, 120, 28);

    // 1. Open explicit 2-agent split (`gemini | chatgpt`), scroll both, focus pane 1.
    app.run_slash("view gemini chatgpt");
    assert_eq!(app.agent_panes.len(), 2);
    app.agent_panes[0].scroll_up = 7;
    app.agent_panes[1].scroll_up = 12;
    app.agent_panes[1].expanded_traces.insert(42);
    app.active_agent_pane = 1;

    // 2. Ctrl-S toggles to unified view and preserves the split snapshot + persists last_agent_panes.
    app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert!(app.agent_panes.is_empty());
    assert!(app.state.agent_panes.is_empty());
    assert_eq!(app.state.last_agent_panes, vec!["gemini", "chatgpt"]);

    // 3. Ctrl-S toggles back and restores exact order, scroll positions, expanded traces, and active pane!
    app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert_eq!(app.agent_panes.len(), 2);
    assert_eq!(
        app.agent_panes[0].filter,
        PaneFilter::Member("gemini".into())
    );
    assert_eq!(
        app.agent_panes[1].filter,
        PaneFilter::Member("chatgpt".into())
    );
    assert_eq!(app.agent_panes[0].scroll_up, 7);
    assert_eq!(app.agent_panes[1].scroll_up, 12);
    assert!(app.agent_panes[1].expanded_traces.contains(&42));
    assert_eq!(app.active_agent_pane, 1);

    // 4. Toggle back to unified via Ctrl-S.
    app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert!(app.agent_panes.is_empty());

    // 5. Explicit `/view gemini chatgpt` from unified creates a FRESH layout (scroll_up == 0).
    app.run_slash("view gemini chatgpt");
    assert_eq!(app.agent_panes[0].scroll_up, 0);
    assert_eq!(app.agent_panes[1].scroll_up, 0);

    // 6. Toggle to unified, restart from disk, and verify Ctrl-S still restores the remembered split!
    app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    let ch_id = app.state.id.clone();
    app.shutdown();
    let loaded = ChannelStore::at(dir.clone()).load(&ch_id).unwrap();
    let (tx2, rx2) = mpsc::channel();
    let mut restored = ChannelApp::new(loaded, Some(ChannelStore::at(dir.clone())), tx2, rx2);
    let _ = frame(&mut restored, 120, 28);
    assert!(
        restored.agent_panes.is_empty(),
        "restarts in unified view as left"
    );
    restored.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert_eq!(restored.agent_panes.len(), 2);
    assert_eq!(
        restored.agent_panes[0].filter,
        PaneFilter::Member("gemini".into())
    );
    assert_eq!(
        restored.agent_panes[1].filter,
        PaneFilter::Member("chatgpt".into())
    );

    // 7. Closing `Others | @gemini` via `[x]` still snapshots it so `Ctrl-S`
    //    restores `Others | @gemini` (not `@claude | Others`).
    restored.run_slash("view others gemini");
    let _ = frame(&mut restored, 120, 28);
    let close_x = restored.agent_panes[1].close_hit.expect("close [x] hit");
    click(&mut restored, close_x.x + 1, close_x.y);
    assert!(restored.agent_panes.is_empty());
    restored.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert_eq!(restored.agent_panes.len(), 2);
    assert_eq!(restored.agent_panes[0].filter, PaneFilter::All);
    assert_eq!(
        restored.agent_panes[1].filter,
        PaneFilter::Member("gemini".into())
    );

    // 8. Pressing Enter in the threads switcher while in Agent View exits
    //    Agent View cleanly via `open_thread_pane` (never 3 columns).
    let root = restored
        .state
        .push_message("claude", "", "root msg", None, false, false);
    restored
        .state
        .push_message("you", "", "thread reply", Some(root), false, false);
    restored.thread_switcher.open_fresh();
    restored.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(restored.open_thread, Some(root));
    assert_eq!(restored.focus, Focus::Thread);
    assert!(
        restored.agent_panes.is_empty(),
        "Enter in thread switcher must close Agent View"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn help_scrolls_to_its_last_line_on_short_terminals() {
    let mut app = app();
    let (w, h) = (100u16, 24u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let mut screen = |app: &mut ChannelApp| {
        term.draw(|f| app.draw(f)).unwrap();
        render_rows(term.backend().buffer(), w, h)
            .iter()
            .map(|r| r.concat())
            .collect::<Vec<_>>()
            .join("\n")
    };
    app.help = true;
    let top = screen(&mut app);
    assert!(top.contains("/remove <name>") && !top.contains("Ctrl-Q / /quit"));

    app.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    let bottom = screen(&mut app);
    assert!(bottom.contains("Ctrl-Q / /quit"), "{bottom}");
    // Scrolling back moves at once: the offset never runs past the end.
    app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert!(!screen(&mut app).contains("Ctrl-Q / /quit"));

    // Closing resets the position for next time.
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.help && app.help_scroll == 0);
}

#[test]
fn archiving_a_channel_restores_the_next_ones_own_view() {
    let dir = std::env::temp_dir().join(format!("tangent-av-done-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = ChannelStore::at(dir.clone());
    let mut app = app();
    app.set_store(store.clone());
    app.areas.header = Rect::new(0, 0, 120, 1);

    // Channel 1 has a split; channel 2 has another and is then archived.
    app.open_or_toggle_agent_pane("claude");
    app.main_new_below = true;
    app.hidden_agent_unread.insert("gemini".into());
    let ch1 = app.state.id.clone();
    app.create_new_channel("second");
    assert!(app.agent_panes.is_empty());
    app.open_or_toggle_agent_pane("gemini");
    app.state
        .push_message("you", "", "keep me", None, false, false);
    app.archive_active_channel();

    assert_eq!(app.state.id, ch1);
    assert_eq!(app.state.agent_panes, ["claude", "all"]);
    assert_eq!(app.agent_panes.len(), 2);
    assert!(app.main_new_below && app.hidden_agent_unread.contains("gemini"));
    app.flush_persistence();
    assert_eq!(store.load(&ch1).unwrap().agent_panes, ["claude", "all"]);

    // Archiving the last channel starts a clean one.
    app.state
        .push_message("you", "", "keep me too", None, false, false);
    app.archive_active_channel();
    assert_ne!(app.state.id, ch1);
    assert!(app.agent_panes.is_empty() && !app.main_new_below);
    let _ = std::fs::remove_dir_all(&dir);
}
