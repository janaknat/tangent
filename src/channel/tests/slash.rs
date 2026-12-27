use super::*;

#[test]
fn slash_exit_closes_thread_or_channel_and_quit_exits_app() {
    let mut app = app();
    let main_id = app.state.id.clone();
    let root = app
        .state
        .push_message("claude", "✎", "root", None, false, false);
    app.open_thread = Some(root);
    app.focus = Focus::Thread;

    // /exit in a thread closes only the thread.
    app.run_slash("exit");
    assert!(!app.quit, "/exit in a thread must not quit the app");
    assert!(app.open_thread.is_none());
    assert_eq!(app.focus, Focus::Main);

    // /exit on the last open channel never quits the app.
    app.run_slash("exit");
    assert!(!app.quit, "/exit on last channel must not quit the app");
    assert_eq!(app.open_order.len(), 1);

    // With 2 open channels, /exit (and silent alias /close) closes only the active channel.
    app.create_new_channel("second");
    assert_eq!(app.open_order.len(), 2);
    app.run_slash("exit");
    assert!(
        !app.quit,
        "/exit in a multi-channel workspace closes only that channel"
    );
    assert_eq!(app.open_order.len(), 1);
    assert_eq!(app.state.id, main_id);

    app.create_new_channel("third");
    app.run_slash("close");
    assert!(!app.quit);
    assert_eq!(app.open_order.len(), 1);
    assert_eq!(app.state.id, main_id);

    // /quit exits the entire application.
    app.run_slash("quit");
    assert!(app.quit, "/quit exits the application");
}

#[test]
fn slash_thread_opens_a_thread_by_number() {
    let mut app = app();
    let root = app
        .state
        .push_message("gemini", "", "root", None, false, false);
    let reply = app
        .state
        .push_message("you", "", "reply", Some(root), true, false);
    let lone = app
        .state
        .push_message("you", "", "no thread here", None, false, false);

    app.run_slash(&format!("thread #{reply}"));
    assert_eq!(app.open_thread, Some(root), "a reply opens its thread");
    assert_eq!(app.focus, Focus::Thread);

    app.open_thread = None;
    app.focus = Focus::Main;
    app.run_slash(&format!("thread {root}"));
    assert_eq!(app.open_thread, Some(root));

    app.open_thread = None;
    for bad in [
        format!("thread {lone}"),
        "thread 999".into(),
        "thread".into(),
        "thread x".into(),
    ] {
        app.run_slash(&bad);
        assert_eq!(app.open_thread, None, "{bad}");
        assert!(app.notice.is_some(), "{bad} explains itself");
    }
}

#[test]
fn opt_discovers_lists_validates_and_sets_agent_options() {
    let dir = std::env::temp_dir().join(format!("tangent-opt-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let claude = dir.join("fake_claude.py");
    std::fs::write(
        &claude,
        "print('Options:')\n\
             print('  --bare                    Minimal mode')\n\
             print('  --effort <level>          Effort level (low, medium, high, xhigh, max)')\n\
             print('  --output-format <format>  Output format')\n",
    )
    .unwrap();
    let agy = dir.join("fake_agy.py");
    std::fs::write(
            &agy,
            r#"import json, sys
if "--help" in sys.argv:
    print("Flags:\n  --sandbox   Run in a sandbox\n")
    sys.exit(0)
for line in sys.stdin:
    req = json.loads(line)
    rid = req.get("id")
    if req.get("method") == "initialize":
        res = {"protocolVersion": 1}
    else:
        res = {"sessionId": "probe", "configOptions": [{"id": "thought_level", "name": "Thinking Level",
            "currentValue": "high", "options": [{"value": "low"}, {"value": "high"}, {"value": "xhigh"}]}]}
    print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}), flush=True)
"#,
        )
        .unwrap();
    let py =
        |p: &std::path::Path| vec!["python3".to_string(), "-I".into(), p.display().to_string()];
    let mut app = app();
    app.state.members.get_mut("claude").unwrap().command = py(&claude);
    app.state.members.get_mut("gemini").unwrap().command = py(&agy);

    let before = app.state.messages.len();
    app.run_slash("opt claude");
    let listing = drain_until_options(&mut app, before);
    assert!(
        listing.contains("- `--effort <level>` · low | medium | high | xhigh | max"),
        "{listing}"
    );
    assert!(listing.contains("`--bare`"), "{listing}");
    assert!(
        !listing.contains("output-format"),
        "tangent-owned flags are hidden:\n{listing}"
    );

    app.run_slash("effort claude ludicrous");
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .0
            .contains("isn't a valid effort")
    );
    assert!(app.state.members["claude"].options.is_empty());
    app.run_slash("effort claude max");
    assert_eq!(app.state.members["claude"].options["effort"], "max");
    app.run_slash("opt claude output-format text");
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .0
            .contains("managed by tangent")
    );
    app.run_slash("opt claude bare true");
    app.run_slash("opt claude effort default");
    assert_eq!(
        app.state.members["claude"].options,
        BTreeMap::from([("bare".to_string(), "true".to_string())])
    );

    let before = app.state.messages.len();
    app.run_slash("opt gemini");
    let listing = drain_until_options(&mut app, before);
    assert!(listing.contains("Session options"), "{listing}");
    assert!(
        listing.contains("`thought_level` = high (agent default) · low | high | xhigh"),
        "{listing}"
    );
    assert!(listing.contains("`--sandbox`"), "{listing}");
    app.run_slash("effort gemini max");
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .0
            .contains("low | high | xhigh")
    );
    app.run_slash("opt gemini effort xhigh");
    assert_eq!(
        app.state.members["gemini"].options["thought_level"],
        "xhigh"
    );

    // Cached now, so `/opt` posts without waiting.
    let before = app.state.messages.len();
    app.run_slash("opt gemini thought");
    assert_eq!(app.state.messages.len(), before + 1);
    assert!(
        app.state
            .messages
            .last()
            .unwrap()
            .text
            .contains("= **xhigh**")
    );
    app.run_slash("opt");
    let summary = &app.state.messages.last().unwrap().text;
    assert!(
        summary.contains("@claude: bare=true") && summary.contains("@gemini: thought_level=xhigh"),
        "{summary}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slash_add_auto_names_and_shows_in_header() {
    let mut app = app();
    app.run_slash("add claude");
    app.run_slash("add gemini");
    assert_eq!(app.state.active_members().len(), 4);

    let (w, h) = (140u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let header = render_rows(term.backend().buffer(), w, h)[0].concat();
    assert!(header.contains("claude ✎"), "{header}");
    assert!(header.contains("gemini"), "{header}");

    let extra = app
        .state
        .active_members()
        .into_iter()
        .find(|m| m.name != "claude" && m.name != "gemini")
        .unwrap()
        .name
        .clone();
    assert!(
        header.contains(&extra),
        "added scientist handle appears in header: {header}"
    );
    app.run_slash(&format!("remove {extra}"));
    assert_eq!(app.state.active_members().len(), 3);
}
