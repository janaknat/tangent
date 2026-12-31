use super::*;

#[test]
fn key_presets_bind_tangerine_and_alias_ctrl_space_only_in_ctrl() {
    let ctrl_t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
    let ctrl_space = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL);
    let nul = KeyEvent::new(KeyCode::Null, KeyModifiers::NONE);
    let alt_t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::ALT);
    let keys = ResolvedChannelKeys::from_config(&ChannelKeys::default());
    assert!(keys.is_tangerine(ctrl_t));
    assert!(keys.is_tangerine(nul), "Ctrl-Space often arrives as NUL");
    assert!(!keys.is_tangerine(alt_t));
    assert_eq!(keys.tangerine_label, "Ctrl-T / Ctrl-Space");
    assert_eq!(keys.tangerine_hint, "Ctrl-T/Space");

    // Ctrl-Space claimed by another action: no alias, labels drop it.
    let keys = ResolvedChannelKeys::from_config(&ChannelKeys {
        trace: "ctrl-space".into(),
        ..Default::default()
    });
    assert!(keys.is_tangerine(ctrl_t));
    assert!(!keys.is_tangerine(nul));
    assert_eq!(keys.tangerine_label, "Ctrl-T");

    // Tangerine unbound: no alias either; the toast points at the chord.
    let keys = ResolvedChannelKeys::from_config(&ChannelKeys {
        tangerine: "none".into(),
        ..Default::default()
    });
    assert!(!keys.is_tangerine(ctrl_t) && !keys.is_tangerine(ctrl_space));
    assert_eq!(keys.tangerine_hint, "C-\\ a");

    // `alt` preset: Alt-T only, Ctrl stays free for the shell.
    let keys = ResolvedChannelKeys::from_config(&ChannelKeys::for_preset(KeyPreset::Alt));
    assert!(keys.is_tangerine(alt_t));
    assert!(!keys.is_tangerine(ctrl_t) && !keys.is_tangerine(nul));
    assert_eq!(keys.tangerine_label, "Alt-t");
}

#[test]
fn ctrl_j_steers_without_shadowing_enter_and_ctrl_caret_matches_ctrl_6() {
    let keys = ResolvedChannelKeys::from_config(&ChannelKeys::default());
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    let ctrl_j = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL);
    assert!(key_matches(keys.send_immediately, ctrl_j));
    assert!(!key_matches(keys.send_immediately, enter));
    assert_eq!(keys.send_immediately_label, "Ctrl-J");
    // 0x1E decodes as Ctrl-6; kitty-protocol terminals report Ctrl-^.
    for code in [KeyCode::Char('6'), KeyCode::Char('^')] {
        assert!(key_matches(
            keys.last_channel,
            KeyEvent::new(code, KeyModifiers::CONTROL)
        ));
    }
    assert!(!key_matches(
        keys.last_channel,
        KeyEvent::new(KeyCode::Char('6'), KeyModifiers::NONE)
    ));
    assert_eq!(keys.last_channel_label, "Ctrl-^");
}

#[test]
fn shift_tab_cycles_permission_mode_and_custom_channel_keys_work() {
    let mut app = app();
    let (w, h) = (120u16, 20u16);
    let status_row = |app: &mut ChannelApp| {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        render_rows(term.backend().buffer(), w, h)[h as usize - 1].concat()
    };

    assert_eq!(app.state.permission_policy, PermissionPolicy::AcceptEdits);
    assert!(status_row(&mut app).contains("mode: accept-edits (S-Tab)"));

    // Plain Tab is reserved for switching panes and does not cycle permissions.
    app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.state.permission_policy, PermissionPolicy::AcceptEdits);

    // Shift-Tab opens the 1-key mode picker without changing the active mode yet;
    // pressing 1-4 jumps directly to any mode (never stepping through intermediates).
    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert!(app.mode_picker.is_some());
    assert_eq!(app.state.permission_policy, PermissionPolicy::AcceptEdits);
    // Pressing Esc closes without changing mode.
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.mode_picker.is_none());
    assert_eq!(app.state.permission_policy, PermissionPolicy::AcceptEdits);

    // Shift-Tab then 2 -> Auto.
    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    app.on_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
    assert!(app.mode_picker.is_none());
    assert_eq!(app.state.permission_policy, PermissionPolicy::Auto);
    assert!(status_row(&mut app).contains("mode: auto (S-Tab)"));

    // Shift-Tab then 3 -> Yolo (writer only).
    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE));
    assert_eq!(app.state.permission_policy, PermissionPolicy::Yolo);
    assert!(status_row(&mut app).contains("mode: yolo (writer only) (S-Tab)"));

    // Shift-Tab then 4 -> YoloAll.
    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    app.on_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::NONE));
    assert_eq!(app.state.permission_policy, PermissionPolicy::YoloAll);
    assert!(status_row(&mut app).contains("mode: yolo (all) (S-Tab)"));

    // Shift-Tab then 1 -> AcceptEdits (jumps directly back without stepping through).
    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    app.on_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
    assert_eq!(app.state.permission_policy, PermissionPolicy::AcceptEdits);
    assert!(status_row(&mut app).contains("mode: accept-edits (S-Tab)"));
    app.notice = None;

    // Customizing [channel.keys] updates both key matching and UI hint labels.
    let custom = ChannelKeys {
        cycle_mode: "ctrl-tab".into(),
        ..Default::default()
    };
    app.keys = ResolvedChannelKeys::from_config(&custom);
    assert!(status_row(&mut app).contains("mode: accept-edits (Ctrl-Tab)"));
    // Shift-Tab no longer opens the picker once rebound.
    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert!(app.mode_picker.is_none());
    // New Ctrl-Tab opens the picker, and Enter after moving down selects Auto.
    app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::CONTROL));
    assert!(app.mode_picker.is_some());
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.permission_policy, PermissionPolicy::Auto);
    app.keys = ResolvedChannelKeys::from_config(&ChannelKeys::default());
    app.state.permission_policy = PermissionPolicy::AcceptEdits;

    // Running footer says "Ctrl-J send immediately" (not "steer") and keeps mode badge.
    let cm = app.state.push_message("claude", "✎", "", None, false, true);
    app.running.insert(
        "claude".into(),
        RunningTurn {
            pid: 0,
            steer: None,
            msg_id: cm,
            can_write: true,
            bypass_launched: false,
            tool: None,
            thinking: true,
            compacting: false,
            had_session: false,
            after_step: false,
            started: Instant::now(),
            thread_root: None,
            also_main: false,
            barrier_id: None,
        },
    );
    let row = status_row(&mut app);
    assert!(row.contains("Ctrl-J send immediately"), "{row}");
    assert!(!row.contains("steer"), "{row}");
    assert!(row.contains("mode: accept-edits (S-Tab)"), "{row}");
}
