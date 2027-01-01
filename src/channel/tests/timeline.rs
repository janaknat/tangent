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
    let (hit, _, target, reanchor) = app
        .trace_hits
        .iter()
        .find(|(_, i, _, _)| *i == id)
        .copied()
        .expect("compact trace is clickable");
    assert_eq!((target, reanchor), (ScrollTarget::Main, false));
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
    let (hit, hid, target, reanchor) = app.trace_hits[0];
    assert_eq!(
        (hid, target, reanchor, hit.y),
        (id, ScrollTarget::Main, true, area.y)
    );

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
        ]
        .into();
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

/// Draws at `w` x 24 and returns the screen's rows.
fn screen_rows(app: &mut ChannelApp, w: u16) -> Vec<String> {
    let mut term = Terminal::new(TestBackend::new(w, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    render_rows(term.backend().buffer(), w, 24)
        .into_iter()
        .map(|r| r.concat())
        .collect()
}

fn footer(app: &mut ChannelApp, w: u16) -> String {
    screen_rows(app, w).pop().unwrap()
}

fn click_running(app: &mut ChannelApp, name: &str) {
    let hit = app.running_hits.iter().find(|(_, n)| n == name);
    let rect = hit.expect("agent in footer").0;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: rect.x + 1,
        row: rect.y,
        modifiers: KeyModifiers::NONE,
    });
}

#[test]
fn footer_lists_running_agents_and_a_click_opens_the_right_place() {
    let mut app = app();
    let root = app
        .state
        .push_message("you", "", "root msg", None, false, false);
    let cm = app.state.push_message("claude", "✎", "", None, false, true);
    let gm = app
        .state
        .push_message("gemini", "", "", Some(root), false, true);
    footer(&mut app, 150);
    assert!(app.running_hits.is_empty(), "nothing running");

    // One agent: says what it's doing.
    let mut claude = idle_turn(cm);
    claude.thinking = true;
    app.running.insert("claude".into(), claude);
    let row = footer(&mut app, 150);
    assert!(
        row.starts_with(" @claude: thinking 0s · Ctrl-J send immediately · Esc stops"),
        "{row}"
    );

    // Several: names and times only, plus what you'd otherwise miss. The
    // timeline keeps its height.
    let mut gemini = idle_turn(gm);
    gemini.thread_root = Some(root);
    gemini.tool = Some("Bash".into());
    app.running.insert("gemini".into(), gemini);
    app.running.get_mut("claude").unwrap().compacting = true;
    app.running.get_mut("claude").unwrap().bypass_launched = true;
    let rows = screen_rows(&mut app, 150);
    let row = rows.last().unwrap();
    assert!(
        row.starts_with(&format!(
            " @claude 0s compacting [yolo] · @gemini 0s thread #{root} · Ctrl-J"
        )),
        "{row}"
    );
    assert!(!rows.iter().any(|r| r.contains("Live (")), "{rows:?}");

    click_running(&mut app, "gemini");
    assert_eq!(app.open_thread, Some(root));
    assert_eq!(app.focus, Focus::Thread);
}

#[test]
fn footer_drops_hints_before_agents_and_never_overflows() {
    let mut app = app();
    for name in ["chatgpt", "claude", "gemini", "yukawa"] {
        let id = app.state.push_message(name, "", "", None, false, true);
        app.running.insert(name.into(), idle_turn(id));
    }
    let mut shown_at = Vec::new();
    for w in (38..=160).rev() {
        let row = footer(&mut app, w);
        let agents = app.running_hits.len();
        shown_at.push(agents);
        // The long hint never takes an agent's place.
        assert!(agents == 4 || !row.contains("immediately"), "{w}: {row}");
        match agents {
            0 => assert!(row.starts_with(" 4 running"), "{w}: {row}"),
            4 => assert!(!row.contains('+'), "{w}: {row}"),
            n => assert!(row.contains(&format!(" · +{}", 4 - n)), "{w}: {row}"),
        }
        // Click targets sit exactly on their labels.
        for (rect, name) in &app.running_hits {
            let text: String = row
                .chars()
                .skip(rect.x as usize)
                .take(rect.width as usize)
                .collect();
            assert!(text.starts_with(&format!("@{name}")), "{w}: {text:?}");
        }
        assert!(row.contains("mode: "), "{w}: {row}");
    }
    assert_eq!((shown_at[0], *shown_at.last().unwrap()), (4, 0));
}

#[test]
fn clicking_a_running_agent_shows_the_live_end_of_its_message() {
    let mut app = app();
    let long = |tag: &str| {
        let lines: Vec<String> = (0..40).map(|i| format!("{tag} line {i}")).collect();
        lines.join("\n\n")
    };
    let cm = app
        .state
        .push_message("claude", "", long("first"), None, false, true);
    let gm = app
        .state
        .push_message("gemini", "", long("second"), None, false, true);
    app.running.insert("claude".into(), idle_turn(cm));
    app.running.insert("gemini".into(), idle_turn(gm));
    let has = |rows: &[String], text: &str| rows.iter().any(|r| r.contains(text));
    assert!(has(&screen_rows(&mut app, 120), "second line 39"));

    // Claude's reply is above Gemini's: show its newest line, not the bottom.
    click_running(&mut app, "claude");
    let rows = screen_rows(&mut app, 120);
    assert!(has(&rows, "first line 39"), "{rows:#?}");
    assert!(!has(&rows, "second line 39"), "{rows:#?}");

    // Gemini's is the newest, so the view follows it again.
    click_running(&mut app, "gemini");
    assert!(has(&screen_rows(&mut app, 120), "second line 39"));
    assert_eq!(app.main_scroll_up, 0);
}

#[test]
fn clicking_a_running_agent_hidden_from_both_panes_brings_it_in() {
    let mut app = app();
    for name in ["chatgpt", "claude", "gemini"] {
        let id = app.state.push_message(name, "", "", None, false, true);
        app.running.insert(name.into(), idle_turn(id));
    }
    footer(&mut app, 150);
    app.run_slash("view claude gemini");
    app.active_agent_pane = 0;
    app.agent_panes[0].scroll_up = 7;
    app.notice = None;
    footer(&mut app, 150);
    let kept = app.agent_panes[0].scroll_up;

    click_running(&mut app, "chatgpt");
    let filters: Vec<_> = app.agent_panes.iter().map(|p| p.filter.label()).collect();
    assert_eq!(filters, ["@claude", "@chatgpt"]);
    assert_eq!(app.active_agent_pane, 1);
    assert_eq!(app.agent_panes[0].scroll_up, kept, "left pane stays put");

    // Already visible: focus its pane without changing the layout.
    app.notice = None;
    footer(&mut app, 150);
    click_running(&mut app, "claude");
    assert_eq!(app.active_agent_pane, 0);
    assert_eq!(app.agent_panes[1].filter.label(), "@chatgpt");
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
    app.toggle_trace(traced, ScrollTarget::Main, false);
    assert!(screen(&mut app, 100).contains("· hide"));
    assert_eq!(app.main_bodies.renders, n + 2);
    screen(&mut app, 90);
    assert_eq!(app.main_bodies.renders, 2 * n + 2);

    // A streaming body reuses its laid-out Markdown across keystrokes and
    // spinner ticks while its `rev` is unchanged; only trace rows rebuild on
    // spinner ticks when steps exist, and Markdown rebuilds only on new chunks.
    let live = app
        .state
        .push_message("claude", "", "partial", None, false, true);
    app.state
        .get_msg_mut(live)
        .unwrap()
        .steps
        .push(TraceStep::Tool(tool("Read", false, false)));
    screen(&mut app, 90);
    let renders_after_first = app.main_bodies.renders;
    let md_after_first = app.main_bodies.markdown_renders;
    // Keystroke redraw with unchanged rev and spinner: 0 renders, 0 Markdown parses.
    screen(&mut app, 90);
    assert_eq!(app.main_bodies.renders, renders_after_first);
    assert_eq!(app.main_bodies.markdown_renders, md_after_first);
    // Spinner tick with unchanged rev: only trace updates (0 Markdown parses).
    app.spinner_tick += 1;
    screen(&mut app, 90);
    assert_eq!(app.main_bodies.renders, renders_after_first + 1);
    assert_eq!(app.main_bodies.markdown_renders, md_after_first);
    // New streaming chunk bumps `rev`: Markdown re-parses once.
    app.state.get_msg_mut(live).unwrap().text.push_str(" more");
    screen(&mut app, 90);
    assert_eq!(app.main_bodies.markdown_renders, md_after_first + 1);
    // Finishing streaming rebuilds once, then reuses cleanly.
    app.state.get_msg_mut(live).unwrap().streaming = false;
    let before_finish = app.main_bodies.renders;
    screen(&mut app, 90);
    screen(&mut app, 90);
    assert_eq!(app.main_bodies.renders, before_finish + 1);

    // Mention colours follow the roster, so a roster change starts over.
    let before_roster = app.main_bodies.renders;
    assert!(app.state.members.remove("gemini").is_some());
    screen(&mut app, 90);
    assert_eq!(app.main_bodies.renders, before_roster + n + 1);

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

#[test]
fn scrolled_up_viewport_stays_pinned_and_shows_clickable_new_messages_pill() {
    let mut app = app();
    for i in 0..16 {
        app.state.push_message(
            "claude",
            "",
            format!("old message number {i}"),
            None,
            false,
            false,
        );
    }
    let (w, h) = (90u16, 16u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let capture = |app: &mut ChannelApp, term: &mut Terminal<TestBackend>| -> Vec<String> {
        term.draw(|f| app.draw(f)).unwrap();
        render_rows(term.backend().buffer(), w, h)
            .into_iter()
            .map(|r| r.concat())
            .collect()
    };

    // Initial draw at bottom: no pill shown.
    let _ = capture(&mut app, &mut term);
    assert!(app.main_jump_bottom_hit.is_none());

    // Scroll up 10 rows and capture the top visible message line.
    app.main_scroll_up = 10;
    let before = capture(&mut app, &mut term);
    let pinned_line = before[1].clone();
    assert!(
        app.main_jump_bottom_hit.is_none(),
        "no New messages pill before new messages arrive"
    );

    // New messages arrive while scrolled up: viewport MUST NOT move, and pill appears!
    app.state.push_message(
        "claude",
        "",
        "brand new incoming reply\nwith multiple lines\nthat would otherwise yank scroll",
        None,
        false,
        false,
    );
    let after = capture(&mut app, &mut term);
    assert_eq!(
        after[1], pinned_line,
        "scrolled-up viewport must stay pinned on the exact same row"
    );
    assert!(app.main_new_below);
    let pill = app
        .main_jump_bottom_hit
        .expect("New messages pill must appear when new content arrives while scrolled up");
    let joined = after.join("\n");
    assert!(joined.contains("↓ New messages"), "{joined}");

    // Clicking the pill jumps straight to the latest and hides the pill.
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: pill.x + 2,
        row: pill.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.main_scroll_up, 0);
    assert!(!app.main_new_below);
    let at_bottom = capture(&mut app, &mut term).join("\n");
    assert!(
        at_bottom.contains("brand new incoming reply"),
        "{at_bottom}"
    );
    assert!(app.main_jump_bottom_hit.is_none());

    // Scroll up again, receive another message, and jump via Ctrl-Down keycombo.
    app.main_scroll_up = 10;
    let _ = capture(&mut app, &mut term);
    app.state
        .push_message("claude", "", "another incoming reply", None, false, false);
    let _ = capture(&mut app, &mut term);
    assert!(app.main_new_below);
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL));
    assert_eq!(app.main_scroll_up, 0);
    assert!(!app.main_new_below);
}

#[test]
fn message_anchored_pinning_survives_upstream_growth_resize_and_permission_card() {
    let mut app = app();
    let mut ids = Vec::new();
    for i in 0..24 {
        let id = app.state.push_message(
            "claude",
            "",
            format!("pinned entry #{i:02}\nsecond line {i:02}"),
            None,
            false,
            i == 0,
        );
        ids.push(id);
    }
    let (w, h) = (96u16, 18u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let capture_with =
        |app: &mut ChannelApp, term: &mut Terminal<TestBackend>, cw: u16, ch: u16| {
            term.draw(|f| app.draw(f)).unwrap();
            render_rows(term.backend().buffer(), cw, ch)
                .into_iter()
                .map(|r| r.concat())
                .collect::<Vec<_>>()
        };

    let _ = capture_with(&mut app, &mut term, w, h);
    app.main_scroll_up = 20;
    let before = capture_with(&mut app, &mut term, w, h);
    let pinned_row = before[1].clone();

    // 1) An upstream message (above the viewport) grows while streaming:
    // viewport MUST stay pinned on the exact same top message and MUST NOT raise `new_below`!
    app.state.get_msg_mut(ids[0]).unwrap().text =
        "pinned entry #00\nline a\nline b\nline c\nline d\nline e".into();
    let after_upstream = capture_with(&mut app, &mut term, w, h);
    assert_eq!(after_upstream[1], pinned_row);
    assert!(
        !app.main_new_below,
        "upstream growth must not raise false New messages"
    );

    // 2) Terminal resizes narrower (wrapping increases row count):
    // viewport stays anchored on the same message and `new_below` stays false!
    let mut narrow_term = Terminal::new(TestBackend::new(70, h)).unwrap();
    let after_resize = capture_with(&mut app, &mut narrow_term, 70, h);
    assert!(
        after_resize[1].contains(pinned_row.split_whitespace().next().unwrap_or("")),
        "resize lost anchor: before={pinned_row:?} after={:?}",
        after_resize[1]
    );
    assert!(
        !app.main_new_below,
        "terminal resize must not raise false New messages"
    );

    // 3) Permission card opens: viewport stays anchored on the same message,
    // and clicking `↓ New messages` or pressing Ctrl-End still works while the card is open!
    let _ = capture_with(&mut app, &mut term, w, h);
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
    let after_card = capture_with(&mut app, &mut term, w, h);
    assert_eq!(after_card[1], pinned_row);

    app.state
        .push_message("claude", "", "reply while card open", None, false, false);
    let _ = capture_with(&mut app, &mut term, w, h);
    assert!(app.main_new_below);
    let pill = app
        .main_jump_bottom_hit
        .expect("New messages pill visible with card open");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: pill.x + 1,
        row: pill.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(
        app.main_scroll_up, 0,
        "clicking New messages must work while permission card is open"
    );
    assert!(!app.perm_queue.is_empty(), "card remains open to approve");

    // Ctrl-End also jumps to latest while the permission card is open.
    app.main_scroll_up = 12;
    let _ = capture_with(&mut app, &mut term, w, h);
    app.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL));
    assert_eq!(app.main_scroll_up, 0);
}

#[test]
fn agent_view_trace_expansion_and_sticky_anchor_are_scoped_per_pane() {
    let mut app = app();
    // Shared message that appears in both claude and gemini panes (gemini hands off to @claude).
    let shared = app.state.push_message(
        "gemini",
        "",
        "@claude see detailed trace\nline 2\nline 3",
        None,
        false,
        false,
    );
    {
        let m = app.state.get_msg_mut(shared).unwrap();
        for i in 0..12 {
            m.steps.push(TraceStep::Tool(tool(
                &format!("Read file_{i}.rs"),
                true,
                false,
            )));
        }
    }
    for i in 0..10 {
        let id = app.state.push_message(
            "gemini",
            "",
            format!("@claude filler {i}\nline b"),
            None,
            false,
            false,
        );
        app.state
            .set_msg_targets(id, vec!["claude".into(), "gemini".into()]);
    }

    let (w, h) = (140u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    app.run_slash("view claude gemini");
    assert_eq!(app.agent_panes.len(), 2);

    // Expand `shared` ONLY in pane 1 (gemini); pane 0 (claude) stays collapsed.
    app.toggle_trace(shared, ScrollTarget::AgentPane(1), false);
    assert!(!app.agent_panes[0].expanded_traces.contains(&shared));
    assert!(app.agent_panes[1].expanded_traces.contains(&shared));

    // Scroll pane 1 into the middle of the expanded trace and trigger sticky re-anchor.
    app.agent_panes[0].scroll_up = 0;
    app.agent_panes[1].scroll_up = 20;
    term.draw(|f| app.draw(f)).unwrap();
    let pane0_before = app.agent_panes[0].scroll_up;
    app.toggle_trace(shared, ScrollTarget::AgentPane(1), true);
    term.draw(|f| app.draw(f)).unwrap();
    assert_eq!(
        app.agent_panes[0].scroll_up, pane0_before,
        "sticky trace collapse in pane 2 must not scroll pane 1"
    );
}

#[test]
fn own_trace_fold_keeps_prose_pinned_and_channel_switch_preserves_new_messages() {
    let mut app = app();
    for i in 0..8 {
        app.state
            .push_message("you", "", format!("earlier #{i}"), None, false, false);
    }
    let long_id = app.state.push_message(
        "claude",
        "✎",
        (0..24)
            .map(|i| format!("prose line {i:02}"))
            .collect::<Vec<_>>()
            .join("\n"),
        None,
        false,
        true,
    );
    {
        let m = app.state.get_msg_mut(long_id).unwrap();
        for i in 0..6 {
            m.steps
                .push(TraceStep::Tool(tool(&format!("Read f{i}.rs"), true, false)));
        }
    }
    let (w, h) = (100u16, 14u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();

    // Scroll up into the middle of the streaming reply's prose.
    app.main_scroll_up = 8;
    term.draw(|f| app.draw(f)).unwrap();
    let before_top = render_rows(term.backend().buffer(), w, h)[1].concat();
    assert!(before_top.contains("prose line"), "{before_top}");

    // The reply finishes and its own trace folds from 4+ rows to 1 compact row:
    // the exact top prose line MUST stay pinned!
    app.state.get_msg_mut(long_id).unwrap().streaming = false;
    term.draw(|f| app.draw(f)).unwrap();
    let after_top = render_rows(term.backend().buffer(), w, h)[1].concat();
    assert_eq!(
        after_top, before_top,
        "folding the anchored message's own trace must not shift prose"
    );

    // Switch to a second channel while scrolled up, post a message back in ch1,
    // then switch back: ch1 stays pinned AND immediately raises `↓ New messages`!
    let ch1 = app.state.id.clone();
    app.create_new_channel("other");
    assert_ne!(app.state.id, ch1);
    app.bg_channels.get_mut(&ch1).unwrap().state.push_message(
        "claude",
        "✎",
        "posted while away",
        None,
        false,
        false,
    );
    app.switch_channel(&ch1);
    term.draw(|f| app.draw(f)).unwrap();
    let back_top = render_rows(term.backend().buffer(), w, h)[1].concat();
    assert!(
        back_top.contains(before_top.trim()),
        "channel switch must keep anchor: before={before_top:?} back={back_top:?}"
    );
    assert!(
        app.main_new_below,
        "returning to a scrolled-up channel with new bg messages must show New messages"
    );
}
