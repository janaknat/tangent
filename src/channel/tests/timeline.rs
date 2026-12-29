use super::*;
use crate::channel::timeline::{USER_ACCENT, USER_TINT};

#[test]
fn thread_pane_scrolls_to_newest_reply() {
    let mut app = app();
    let root = app.state.push_message(
        "claude",
        "✎",
        "A fairly long root message that the thread pane quotes at the top and has to wrap 😀 too",
        None,
        false,
        false,
    );
    let body =
        "Wide 日本語 text and 🎉 emoji, plus words that must wrap across many rows. ".repeat(4);
    app.state
        .push_message("you", "", "question?", Some(root), false, false);
    app.state.push_message(
        "claude",
        "✎",
        format!("{body} THE-END"),
        Some(root),
        false,
        false,
    );
    let (w, h) = (28u16, 8u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw_thread_messages(f, Rect::new(0, 0, w, h), root))
        .unwrap();
    let buf = term.backend().buffer();
    let rows: Vec<String> = (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect();
    assert!(
        rows.last().unwrap().contains("THE-END"),
        "newest text not on the last row:\n{}",
        rows.join("\n")
    );
    // Thread replies should show the author's left rail color like main.
    assert_eq!(buf[(0, h - 1)].symbol(), "▎");
    assert_eq!(buf[(0, h - 1)].fg, member_color(&app.state, "claude"));
}

#[test]
fn user_messages_are_tinted_with_a_you_pill_in_main_and_thread() {
    let mut app = app();
    let root = app
        .state
        .push_message("you", "", "my question", None, false, false);
    app.state
        .push_message("claude", "✎", "agent answer", None, false, false);
    app.state
        .push_message("euler", "gemini ✎", "custom writer", None, false, false);
    let (w, h) = (120u16, 24u16);
    let buf = frame(&mut app, w, h);
    let rows: Vec<String> = render_rows(&buf, w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect();
    let row_of = |needle: &str| rows.iter().position(|r| r.contains(needle)).unwrap() as u16;
    let area = app.areas.main_msgs;
    let (urow, arow, erow) = (
        row_of("my question"),
        row_of("agent answer"),
        row_of("custom writer"),
    );
    assert!(
        rows[arow as usize - 1].contains("claude ✎  · "),
        "writer baton sits outside parens: {}",
        rows[arow as usize - 1]
    );
    assert!(
        !rows[arow as usize - 1].contains("(✎)"),
        "{}",
        rows[arow as usize - 1]
    );
    assert!(
        rows[erow as usize - 1].contains("euler (gemini) ✎  · "),
        "{}",
        rows[erow as usize - 1]
    );
    assert_eq!(buf[(area.x, urow)].symbol(), "▌");
    assert_eq!(buf[(area.x, urow)].fg, USER_ACCENT);
    assert_eq!(
        buf[(area.right() - 1, urow)].bg,
        USER_TINT,
        "tint spans the row"
    );
    assert!(
        rows[urow as usize - 1].contains(" you "),
        "{}",
        rows[urow as usize - 1]
    );
    assert_eq!(buf[(area.x, arow)].symbol(), "▎");
    assert_ne!(
        buf[(area.right() - 1, arow)].bg,
        USER_TINT,
        "agent rows stay untinted"
    );

    // Same treatment for the user's replies in a side thread.
    app.state
        .push_message("you", "", "thread follow-up", Some(root), false, false);
    app.open_thread = Some(root);
    let buf = frame(&mut app, w, h);
    let rows: Vec<String> = render_rows(&buf, w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect();
    let t = app.areas.thread_msgs.expect("thread pane open");
    let trow = rows
        .iter()
        .enumerate()
        .rposition(|(_, r)| r.contains("thread follow-up"))
        .unwrap() as u16;
    assert_eq!(buf[(t.x, trow)].symbol(), "▌");
    assert_eq!(buf[(t.right() - 1, trow)].bg, USER_TINT);
}

#[test]
fn clicking_a_trace_expands_it_and_the_sticky_pill_collapses_it() {
    let mut app = app();
    let id = app
        .state
        .push_message("claude", "", "all done", None, false, false);
    {
        let m = app.state.get_msg_mut(id).unwrap();
        for i in 0..30 {
            let mut t = tool("Read", true, false);
            t.id = format!("t{i}");
            t.summary = format!("file{i}.rs");
            m.steps.push(TraceStep::Tool(t));
        }
    }
    let (w, h) = (120u16, 18u16);
    frame(&mut app, w, h);
    let (hit, _, anchor) = app
        .trace_hits
        .iter()
        .find(|(_, i, _)| *i == id)
        .copied()
        .expect("compact trace is clickable");
    assert_eq!(anchor, None);
    click(&mut app, hit.x + 4, hit.y);
    assert!(
        app.expanded_traces.contains(&id),
        "click expands that message only"
    );
    assert!(
        app.open_thread.is_none(),
        "trace click must not open a thread"
    );
    assert!(!app.tools_expanded);

    // Scroll into the middle of the expanded trace: header is off-screen.
    app.main_scroll_up = 8;
    let buf = frame(&mut app, w, h);
    let area = app.areas.main_msgs;
    let top: String = (area.x..area.right())
        .map(|x| buf[(x, area.y)].symbol())
        .collect();
    assert!(
        top.contains("@claude") && top.contains("▾ Close"),
        "sticky pill: {top}"
    );
    let (hit, hid, anchor) = app.trace_hits[0];
    assert_eq!((hid, anchor, hit.y), (id, Some(false), area.y));

    click(&mut app, hit.right() - 3, hit.y);
    assert!(!app.expanded_traces.contains(&id), "sticky pill collapses");
    let buf = frame(&mut app, w, h);
    assert!(app.scroll_anchor.is_none());
    let rows: Vec<String> = render_rows(&buf, w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect();
    assert!(
        rows.iter().any(|r| r.contains("all done")),
        "message back in view"
    );
    assert!(!rows.iter().any(|r| r.contains("▾ Close")));

    // Ctrl-O resets per-message overrides.
    app.expanded_traces.insert(id);
    app.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert!(app.tools_expanded && app.expanded_traces.is_empty());
}

#[test]
fn member_colours_follow_the_agent() {
    let app = app();
    assert_eq!(member_color(&app.state, "claude"), Color::Yellow);
    assert_eq!(member_color(&app.state, "gemini"), Color::Cyan);
    assert_eq!(member_color(&app.state, "you"), Color::Indexed(75));
    let m = |h: &str| mention_color(&app.state, h);
    let spans = parse_inline_markdown("ping @gemini, @all and @nobody", &m);
    let fg = |tok: &str| spans.iter().find(|(t, _)| t == tok).map(|(_, s)| s.fg);
    assert_eq!(fg("@gemini"), Some(Some(Color::Cyan)));
    assert_eq!(fg("@all"), Some(Some(Color::Green)));
    assert_eq!(fg("@nobody"), None, "unknown handles stay plain text");
}

#[test]
fn spinners_and_tool_names_use_the_agent_colour() {
    for (author, want) in [("claude", Color::Yellow), ("gemini", Color::Cyan)] {
        let mut app = app();
        let id = app.state.push_message(author, "", "", None, false, true);
        app.state.get_msg_mut(id).unwrap().steps = vec![
            TraceStep::Tool(tool("Bash", false, false)),
            TraceStep::Tool(tool("Read", true, false)),
            TraceStep::Tool(tool("Edit", true, true)),
        ];
        let (w, h) = (48u16, 6u16);
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| app.draw_main_messages(f, Rect::new(0, 0, w, h)))
            .unwrap();
        let buf = term.backend().buffer();
        let rows = render_rows(buf, w, h);
        let cells = |sym: &str| -> Vec<(u16, u16)> {
            let mut v = Vec::new();
            for (y, row) in rows.iter().enumerate() {
                for (x, s) in row.iter().enumerate() {
                    if s == sym {
                        v.push((x as u16, y as u16));
                    }
                }
            }
            v
        };
        let spins = cells(SPINNER[0]);
        assert_eq!(
            spins.len(),
            1,
            "{author}: spinner on message header only (not duplicated on steps)"
        );
        for (x, y) in spins {
            assert_eq!(buf[(x, y)].fg, want, "{author}: spinner at {x},{y}");
        }
        let (rx, ry) = cells("▸")[0];
        assert_eq!(buf[(rx, ry)].fg, want, "{author}: running step marker");
        assert_eq!(buf[(rx + 2, ry)].symbol(), "R");
        assert_eq!(buf[(rx + 2, ry)].fg, want, "{author}: running tool verb");
        let (x, y) = cells("✓")[0];
        assert_eq!(
            buf[(x, y)].fg,
            Color::Green,
            "{author}: ✓ keeps its status colour"
        );
        assert_eq!(buf[(x + 2, y)].symbol(), "R");
        assert_eq!(buf[(x + 2, y)].fg, want, "{author}: finished tool name");
        let (x, y) = cells("✗")[0];
        assert_eq!(buf[(x, y)].fg, Color::Red);
        assert_eq!(
            buf[(x + 2, y)].fg,
            Color::Red,
            "{author}: failed tool stays red"
        );
    }
}

#[test]
fn pinned_live_strip_only_shows_with_multiple_running_agents_and_jumps_on_click() {
    let mut app = app();
    let root = app
        .state
        .push_message("you", "", "root msg", None, false, false);
    let cm = app.state.push_message("claude", "✎", "", None, false, true);
    let gm = app
        .state
        .push_message("gemini", "", "", Some(root), false, true);

    // Idle: 0 live strip hits.
    let (w, h) = (120u16, 24u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    assert!(app.live_strip_hits.is_empty(), "0 rows when idle");

    // Only 1 agent running: Live strip stays hidden (timeline already shows it).
    app.running.insert(
        "claude".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: cm,
            can_write: true,
            tool: Some("Bash".into()),
            thinking: false,
            after_step: false,
            started: Instant::now(),
            thread_root: None,
            also_main: false,
        },
    );
    term.draw(|f| app.draw(f)).unwrap();
    let one_screen = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        app.live_strip_hits.is_empty(),
        "hidden when only 1 agent running"
    );
    assert!(!one_screen.contains("─ Live ("), "{one_screen}");

    // 2+ agents running -> both appear pinned above input!
    app.running.insert(
        "gemini".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: gm,
            can_write: false,
            tool: None,
            thinking: true,
            after_step: false,
            started: Instant::now(),
            thread_root: Some(root),
            also_main: false,
        },
    );
    term.draw(|f| app.draw(f)).unwrap();
    let screen = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("─ Live (2)"), "{screen}");
    assert!(screen.contains("@claude"), "{screen}");
    assert!(screen.contains("@gemini"), "{screen}");
    assert!(screen.contains(&format!("thread #{root}")), "{screen}");
    assert_eq!(app.live_strip_hits.len(), 2);

    // Clicking gemini's live strip row opens & focuses thread #root.
    let g_rect = app
        .live_strip_hits
        .iter()
        .find(|(_, tr)| *tr == Some(root))
        .unwrap()
        .0;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: g_rect.x + 2,
        row: g_rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.open_thread, Some(root));
    assert_eq!(app.focus, Focus::Thread);
}

#[test]
fn finished_message_bodies_are_laid_out_once_until_they_change() {
    let mut app = app();
    for i in 0..6 {
        app.state
            .push_message("claude", "", format!("reply **{i}**"), None, false, false);
    }
    let traced = app
        .state
        .push_message("claude", "", "with trace", None, false, false);
    app.state
        .get_msg_mut(traced)
        .unwrap()
        .steps
        .push(TraceStep::Tool(tool("Read", true, false)));
    let n = app.state.main_messages().len();
    let screen = |app: &mut ChannelApp, w: u16| {
        let buf = frame(app, w, 30);
        render_rows(&buf, w, 30)
            .into_iter()
            .map(|r| r.concat())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let first = screen(&mut app, 100);
    assert_eq!(app.main_bodies.renders, n);

    // Redraws, spinner ticks, hover and scrolling reuse every body as-is.
    app.spinner_tick += 1;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Moved,
        column: 5,
        row: 5,
        modifiers: KeyModifiers::NONE,
    });
    app.hover = None;
    assert_eq!(screen(&mut app, 100), first);
    assert_eq!(app.main_bodies.renders, n);

    // Changing one message re-lays out only that message.
    let last = app.state.messages.last().unwrap().id;
    app.state.get_msg_mut(last).unwrap().text = "edited reply".into();
    assert!(screen(&mut app, 100).contains("edited reply"));
    assert_eq!(app.main_bodies.renders, n + 1);

    // Toggling one trace re-lays out that message; a width change, all.
    app.toggle_trace(traced, None);
    assert!(screen(&mut app, 100).contains("· hide"));
    assert_eq!(app.main_bodies.renders, n + 2);
    screen(&mut app, 90);
    assert_eq!(app.main_bodies.renders, 2 * n + 2);

    // A streaming body is rebuilt every frame, then reused once done.
    let live = app
        .state
        .push_message("claude", "", "partial", None, false, true);
    screen(&mut app, 90);
    screen(&mut app, 90);
    assert_eq!(app.main_bodies.renders, 2 * n + 4);
    app.state.get_msg_mut(live).unwrap().streaming = false;
    screen(&mut app, 90);
    screen(&mut app, 90);
    assert_eq!(app.main_bodies.renders, 2 * n + 5);

    // Mention colours follow the roster, so a roster change starts over.
    assert!(app.state.members.remove("gemini").is_some());
    screen(&mut app, 90);
    assert_eq!(app.main_bodies.renders, 3 * n + 6);

    // The thread pane keeps its own cache the same way.
    let root = app.state.messages[0].id;
    app.state
        .push_message("claude", "", "thread reply", Some(root), false, false);
    let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();
    for _ in 0..3 {
        term.draw(|f| app.draw_thread_messages(f, Rect::new(0, 0, 60, 20), root))
            .unwrap();
    }
    assert_eq!(app.thread_bodies.renders, 1);
}
