use super::*;

#[test]
fn multi_channel_switch_preserves_drafts_and_attention_priority_jump() {
    let mut app = app();
    app.state.name = "main-task".into();
    let main_id = app.state.id.clone();
    app.main_input.insert_str("wip draft in main");

    // Create two more channels: #unread and #interrupted.
    app.create_new_channel("unread");
    let unread_id = app.state.id.clone();
    app.create_new_channel("broken");
    let broken_id = app.state.id.clone();

    // Switch back to main-task and verify its draft was preserved.
    app.switch_channel(&main_id);
    assert_eq!(app.state.id, main_id);
    assert_eq!(app.main_input.text, "wip draft in main");

    // Mark #unread with an unread reply and #broken as interrupted.
    app.bg_channels
        .get_mut(&unread_id)
        .unwrap()
        .state
        .push_message("claude", "✎", "done!", None, false, false);
    app.bg_channels
        .get_mut(&broken_id)
        .unwrap()
        .state
        .interrupted = true;

    // Attention jump picks #broken (interrupted) over #unread.
    app.jump_next_attention();
    assert_eq!(app.state.id, broken_id);

    // Clearing interrupted and jumping again picks #unread.
    app.state.interrupted = false;
    app.jump_next_attention();
    assert_eq!(app.state.id, unread_id);
}

#[test]
fn channel_switcher_typing_new_name_and_enter_creates_channel() {
    let mut app = app();
    let orig_count = app.open_order.len();

    // Open switcher via Ctrl-K (Normal mode), press `/` to search, type a brand new name, press Enter.
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(app.switcher.open);
    assert!(!app.switcher.searching);
    app.on_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    assert!(app.switcher.searching);
    for ch in "payments".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

    assert!(!app.switcher.open);
    assert_eq!(app.open_order.len(), orig_count + 1);
    assert_eq!(app.state.display_name(), "payments");
}

#[test]
fn channel_switcher_clicking_new_row_creates_channel() {
    let mut app = app();
    let orig_count = app.open_order.len();

    app.switcher.open_fresh();
    app.on_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    for ch in "billing".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let (w, h) = (120u16, 30u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let screen = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !screen.contains("[ +new ]"),
        "redundant top button removed:\n{screen}"
    );

    let row = app
        .switcher
        .hits
        .iter()
        .find(|(_, id)| id == SWITCHER_NEW_ID)
        .expect("+ new row hit rect should be populated")
        .0;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: row.x + 1,
        row: row.y,
        modifiers: KeyModifiers::NONE,
    });

    assert!(!app.switcher.open);
    assert_eq!(app.open_order.len(), orig_count + 1);
    assert_eq!(app.state.display_name(), "billing");
}

#[test]
fn channel_and_thread_switchers_support_vim_navigation_and_slash_search() {
    let mut app = app();
    app.state.name = "alpha".into();
    let r1 = app
        .state
        .push_message("claude", "✎", "auth cookie bug", None, false, false);
    app.state
        .push_message("you", "", "check expiry", Some(r1), false, false);
    let r2 = app
        .state
        .push_message("claude", "✎", "sidebar layout plan", None, false, false);
    app.state
        .push_message("you", "", "vim movement", Some(r2), false, false);
    let alpha_id = app.state.id.clone();

    app.create_new_channel("beta");
    let beta_id = app.state.id.clone();
    app.create_new_channel("gamma");
    app.switch_channel(&alpha_id);

    // Channel switcher: j/k/g/G move selection without typing into search query.
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(app.switcher.open && !app.switcher.searching);
    assert_eq!(app.switcher.sel, 0);
    app.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    assert_eq!(app.switcher.sel, 1);
    assert!(app.switcher.query.is_empty(), "j moves instead of typing");
    app.on_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE));
    assert_eq!(app.switcher.sel, 3, "G jumps to bottom (+new row)");
    app.on_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
    assert_eq!(app.switcher.sel, 0, "g jumps to top");
    app.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.id, beta_id, "j + Enter switches to #beta");

    // Switch back to alpha and test / search -> Esc back to Normal -> q closes.
    app.switch_channel(&alpha_id);
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    assert!(app.switcher.searching);
    for ch in "gam".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(
        app.switcher.open && !app.switcher.searching,
        "Esc leaves search mode first"
    );
    assert_eq!(app.switcher.query, "gam", "filter persists in normal mode");
    app.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
    assert!(!app.switcher.open, "q closes in normal mode");

    // Thread switcher: Ctrl-L opens, j/k navigate, `/` filters threads, Enter opens match.
    app.on_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL));
    assert!(app.thread_switcher.open && !app.thread_switcher.searching);
    app.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    assert_eq!(app.thread_switcher.sel, 1);
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
    assert_eq!(app.thread_switcher.sel, 0);
    app.on_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    assert!(app.thread_switcher.searching);
    for ch in "cookie".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.thread_switcher.open && !app.thread_switcher.searching);
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!app.thread_switcher.open);
    assert_eq!(app.open_thread, Some(r1), "filtered thread opens cleanly");
    assert_eq!(app.focus, Focus::Thread);
}

#[test]
fn channel_switcher_inline_rename_and_targeted_slash_rename() {
    let mut app = app();
    app.state.name = "main-work".into();
    let main_id = app.state.id.clone();

    app.create_new_channel("scratch");
    let scratch_id = app.state.id.clone();
    app.switch_channel(&main_id);

    // Open Ctrl-K, move to #scratch with `j`, press `r`, clear with Ctrl-U, type "auth-fix", Enter.
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    assert_eq!(app.switcher.renaming.as_deref(), Some(scratch_id.as_str()));
    assert_eq!(app.switcher.rename_buf, "scratch");

    // Renders inline rename bar cleanly without panicking.
    let (w, h) = (120u16, 30u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let screen = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("rename → #scratch"), "{screen}");

    app.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    for ch in "auth-fix".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.switcher.renaming.is_none());
    assert!(app.switcher.open, "stays in switcher after inline rename");
    assert_eq!(
        app.bg_channels[&scratch_id].state.display_name(),
        "auth-fix"
    );
    app.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));

    // Targeted `/rename <old> <new>` renames background channel without switching.
    app.run_slash("rename auth-fix billing");
    assert_eq!(app.state.id, main_id, "stays on active channel");
    assert_eq!(app.bg_channels[&scratch_id].state.display_name(), "billing");

    // Single-arg `/rename <new>` still renames active channel.
    app.run_slash("rename core");
    assert_eq!(app.state.display_name(), "core");
}

#[test]
fn channel_switcher_puts_archived_channels_at_bottom_under_heading() {
    let dir = std::env::temp_dir().join(format!("tangent-arch-sw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = ChannelStore::at(dir.clone());
    let mut app = app();
    app.set_store(store.clone());
    app.state.name = "active-work".into();
    store.save(&app.state).unwrap();

    // Save 7 used archived channels (newest first) + 1 unused welcome-only channel.
    for i in 0..7u64 {
        let mut ch = ChannelState::from_config(&ChannelConfig::default());
        ch.id = format!("ch-arch-{i}");
        ch.name = format!("sprint-{i}");
        ch.push_message("you", "", format!("msg {i}"), None, false, false);
        ch.updated = 1000 + i;
        store.save(&ch).unwrap();
    }
    let mut unused = ChannelState::from_config(&ChannelConfig::default());
    unused.id = "ch-unused".into();
    seed_welcome_message(&mut unused);
    store.save(&unused).unwrap();

    // Unfiltered: open + "+ new" + 5 most recent archived (unused omitted, 2 hidden).
    let (items, total_arch) = app.switcher_candidates_with_totals();
    assert_eq!(total_arch, 7);
    assert_eq!(items.len(), 7, "1 open + 1 new + 5 capped archived");
    assert_eq!(items[0].name, "active-work");
    assert!(items[1].is_new);
    assert_eq!(items[2].name, "sprint-6");
    assert_eq!(items[6].name, "sprint-2");
    assert!(!items.iter().any(|i| i.id == "ch-unused"));

    app.switcher.open_fresh();
    let (w, h) = (120u16, 30u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let screen = render_rows(term.backend().buffer(), w, h)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    let open_head = screen.find("─ Open (1)").expect("missing Open heading");
    let new_pos = screen.find("+ new channel").expect("missing + new channel");
    let arch_head = screen
        .find("─ Archived (7)")
        .expect("missing Archived heading");
    let arch_pos = screen
        .find("#sprint-6")
        .expect("missing newest archived channel");
    let more_pos = screen
        .find("… 2 more · / to search")
        .expect("missing more-archived row");
    assert!(
        open_head < new_pos && new_pos < arch_head && arch_head < arch_pos && arch_pos < more_pos,
        "{screen}"
    );

    // Searching lifts the 5-item cap and finds older archived channels like sprint-0.
    app.switcher.query = "sprint-0".into();
    let (filtered, f_total) = app.switcher_candidates_with_totals();
    assert_eq!(f_total, 1);
    assert!(filtered.iter().any(|i| i.name == "sprint-0"));
    app.switcher.query.clear();

    // Navigating and wheel-scrolling inside the open switcher never re-reads
    // archived channel JSONs from disk, and wheel scroll moves selection.
    assert_eq!(app.switcher.archived_loads, 1);
    for _ in 0..8 {
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        term.draw(|f| app.draw(f)).unwrap();
    }
    assert_eq!(app.switcher.sel, 6);
    for _ in 0..8 {
        app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        term.draw(|f| app.draw(f)).unwrap();
    }
    assert_eq!(app.switcher.sel, 0);
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 20,
        row: 10,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.switcher.sel, 1);
    assert_eq!(app.main_scroll_up, 0, "wheel scrolls modal, not main");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 20,
        row: 10,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.switcher.sel, 0);
    assert_eq!(
        app.switcher.archived_loads, 1,
        "scrolling/drawing never re-reads archived channels from disk"
    );

    // Re-draw unfiltered and click #sprint-6 -> hits exact row past both headings.
    term.draw(|f| app.draw(f)).unwrap();
    let arch_rect = app
        .switcher
        .hits
        .iter()
        .find(|(_, id)| id == "ch-arch-6")
        .expect("archived channel hit rect")
        .0;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: arch_rect.x + 2,
        row: arch_rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(!app.switcher.open);
    assert_eq!(app.state.id, "ch-arch-6");

    // Startup cleanup deletes unused non-open channels.
    let pruned = store.prune_unused(&app.open_order);
    assert_eq!(pruned, vec!["ch-unused"]);
    assert!(store.load("ch-unused").is_err());

    // `/done` on an unused unnamed channel deletes its file instead of archiving it.
    app.create_new_channel("");
    let empty_id = app.state.id.clone();
    app.archive_active_channel();
    app.flush_persistence();
    assert!(!app.archived_channels.contains(&empty_id));
    assert!(
        store.load(&empty_id).is_err(),
        "unused channel file should be deleted"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn channel_navigation_shortcuts_cycle_and_toggle_previous_visited() {
    let mut app = app();
    app.state.name = "alpha".into();
    let alpha_id = app.state.id.clone();

    app.create_new_channel("beta");
    let beta_id = app.state.id.clone();
    app.create_new_channel("gamma");
    let gamma_id = app.state.id.clone();

    // Currently on gamma, last visited is beta.
    assert_eq!(app.state.id, gamma_id);
    assert_eq!(app.last_channel_id.as_deref(), Some(beta_id.as_str()));

    let key = |c: char, m: KeyModifiers| KeyEvent::new(KeyCode::Char(c), m);
    let (ctrl, alt) = (KeyModifiers::CONTROL, KeyModifiers::ALT);

    // Ctrl-^ (arrives as Ctrl-6) toggles back to beta, then right back to gamma.
    app.on_key(key('6', ctrl));
    assert_eq!(app.state.id, beta_id);
    app.on_key(key('^', ctrl));
    assert_eq!(app.state.id, gamma_id);

    // C-\ - also toggles back to beta (works inside Vim/shell too).
    app.on_key(key('\\', ctrl));
    app.on_key(key('-', KeyModifiers::NONE));
    assert_eq!(app.state.id, beta_id);

    // Ctrl-N cycles forward; Ctrl-P cycles backward.
    app.on_key(key('n', ctrl));
    assert_eq!(app.state.id, gamma_id);
    app.on_key(key('n', ctrl));
    assert_eq!(app.state.id, alpha_id);
    app.on_key(key('p', ctrl));
    assert_eq!(app.state.id, gamma_id);
    app.on_key(key('p', ctrl));
    assert_eq!(app.state.id, beta_id);

    // The `alt` preset's keys do nothing under the default `ctrl` preset.
    for c in ['n', 'p', '-'] {
        app.on_key(key(c, alt));
    }
    assert_eq!(app.state.id, beta_id);

    // `alt` preset: Alt-N / Alt-P / Alt-- instead, and Ctrl-N stays free.
    app.keys = ResolvedChannelKeys::from_config(&ChannelKeys::for_preset(KeyPreset::Alt));
    app.on_key(key('n', alt));
    assert_eq!(app.state.id, gamma_id);
    app.on_key(key('p', alt));
    assert_eq!(app.state.id, beta_id);
    app.on_key(key('-', alt));
    assert_eq!(app.state.id, gamma_id);
    app.on_key(key('n', ctrl));
    assert_eq!(app.state.id, gamma_id);
    app.on_key(key('-', alt));
    assert_eq!(app.state.id, beta_id);

    // C-\ ] and C-\ [ also cycle forward/backward.
    app.on_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE));
    assert_eq!(app.state.id, gamma_id);
    app.on_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::NONE));
    assert_eq!(app.state.id, beta_id);
}

#[test]
fn bootstrap_preserves_workspace_on_resume_and_preserves_archives_after_done_quit() {
    let dir = std::env::temp_dir().join(format!("tangent-ws-resume-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = ChannelStore::at(dir.clone());
    let cfg = Config::default();

    let mk_chan = |id: &str, name: &str, body: &str| {
        let mut st = ChannelState::from_config(&cfg.channel);
        st.id = id.into();
        st.name = name.into();
        st.push_message("you", "", body, None, false, false);
        st
    };

    for (id, name, body) in [
        ("ch-open-1", "one", "first"),
        ("ch-open-2", "two", "second"),
        ("ch-open-3", "three", "third"),
        ("ch-arch-1", "old1", "archived one"),
        ("ch-arch-2", "old2", "archived two"),
    ] {
        store.save(&mk_chan(id, name, body)).unwrap();
    }
    store
        .save_workspace(&WorkspaceManifest {
            version: 1,
            open_channels: vec!["ch-open-1".into(), "ch-open-2".into(), "ch-open-3".into()],
            active_channel: "ch-open-1".into(),
            archived_channels: vec!["ch-arch-1".into(), "ch-arch-2".into()],
            dnd: true,
            sidebar_override: Some(false),
        })
        .unwrap();

    // 1. `--resume ch-open-2` preserves all 3 open channels, both archives, and DND.
    let resumed = bootstrap_app_with_store(
        cfg.clone(),
        Options {
            resume: Some("ch-open-2".into()),
        },
        true,
        Some(ChannelStore::at(dir.clone())),
    )
    .unwrap();
    assert_eq!(resumed.state.id, "ch-open-2");
    assert_eq!(
        resumed.open_order,
        vec!["ch-open-1", "ch-open-2", "ch-open-3"]
    );
    assert_eq!(resumed.bg_channels.len(), 2);
    assert_eq!(resumed.archived_channels, vec!["ch-arch-1", "ch-arch-2"]);
    assert!(resumed.dnd);
    assert_eq!(
        resumed.sidebar_override,
        Some(false),
        "hidden sidebar preference must persist across restarts"
    );
    drop(resumed);

    // 2. `/done` -> `q` on an unused last channel deletes its file AND `shutdown()`
    //    must NOT recreate it, while keeping `archived_channels` intact in workspace.json.
    let mut unused = ChannelState::from_config(&cfg.channel);
    unused.id = "ch-unused-last".into();
    seed_welcome_message(&mut unused);
    store.save(&unused).unwrap();
    store
        .save_workspace(&WorkspaceManifest {
            version: 1,
            open_channels: vec!["ch-unused-last".into()],
            active_channel: "ch-unused-last".into(),
            archived_channels: vec!["ch-arch-1".into(), "ch-arch-2".into()],
            dnd: true,
            sidebar_override: Some(false),
        })
        .unwrap();

    let mut app_last = bootstrap_app_with_store(
        cfg.clone(),
        Options { resume: None },
        true,
        Some(ChannelStore::at(dir.clone())),
    )
    .unwrap();
    assert_eq!(app_last.state.id, "ch-unused-last");
    app_last.run_slash("done");
    assert_eq!(app_last.leave_prompt, Some(LeavePrompt::DoneLastChannel));
    app_last.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
    assert!(app_last.quit);
    app_last.shutdown();

    assert!(
        store.load("ch-unused-last").is_err(),
        "unused last channel must stay deleted after shutdown"
    );

    // 3. Starting again with empty `open_channels` still loads `archived_channels` and `dnd`!
    let next_start = bootstrap_app_with_store(
        cfg,
        Options { resume: None },
        true,
        Some(ChannelStore::at(dir.clone())),
    )
    .unwrap();
    assert_eq!(next_start.archived_channels, vec!["ch-arch-1", "ch-arch-2"]);
    assert!(next_start.dnd);
    assert_eq!(next_start.sidebar_override, Some(false));
    assert_eq!(next_start.open_order.len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}
