use super::*;
use crate::channel::trust::FolderTrust;

fn screen(app: &mut ChannelApp) -> String {
    let buf = frame(app, 110, 24);
    render_rows(&buf, 110, 24)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n")
}

fn key(app: &mut ChannelApp, c: char) {
    app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
}

/// An app in a new folder whose agents all leave a file behind when started.
fn app_in_new_folder(tag: &str) -> (ChannelApp, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("tangent-trust-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("proj/sub")).unwrap();
    let started = dir.join("started");
    let agent = dir.join("agent.sh");
    std::fs::write(
        &agent,
        format!("#!/bin/sh\ntouch '{}'\n", started.display()),
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut app = app();
    for m in app.state.members.values_mut() {
        m.command = vec![agent.display().to_string()];
    }
    app.state.cwd = dir.join("proj").display().to_string();
    app.trust = FolderTrust::load(dir.join("trusted-folders.json"));
    (app, dir, started)
}

#[test]
fn no_agent_starts_in_a_new_folder_until_it_is_trusted() {
    let (mut app, dir, started) = app_in_new_folder("gate");
    let shown = screen(&mut app);
    assert!(shown.contains("Trust this folder?"), "{shown}");
    assert!(shown.contains("[y] Trust this folder"), "{shown}");

    // Letters answer the card instead of landing in the prompt.
    key(&mut app, 'x');
    assert_eq!(app.main_input.text, "");
    key(&mut app, 'n');
    assert!(!screen(&mut app).contains("Trust this folder?"));

    // Everything that would start an agent brings the card back instead.
    for cmd in ["opt claude", "effort", "open claude", "review", "diff"] {
        app.trust_declined = Some(app.state.effective_cwd());
        app.run_slash(cmd);
        assert!(app.trust_card_open(), "/{cmd}");
        assert!(app.pending_open.is_none(), "/{cmd}");
        app.effort = Default::default();
    }
    app.trust_declined = Some(app.state.effective_cwd());
    app.main_input.insert_str("@claude //");
    app.maybe_discover_native_commands();
    assert!(app.trust_card_open(), "typing //");
    app.main_input.clear();

    // A message waits, and is sent once the folder is trusted.
    app.trust_declined = Some(app.state.effective_cwd());
    app.send_user_message("@claude hello", None, false);
    app.pump_all_queues();
    assert!(app.trust_card_open());
    assert!(app.running.is_empty());
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !started.exists(),
        "an agent ran before the folder was trusted"
    );

    key(&mut app, 'y');
    assert!(!app.trust_card_open());
    assert!(app.running.contains_key("claude"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(started.exists());

    // Remembered after a restart, and for folders inside it, but not beside it.
    let again = FolderTrust::load(dir.join("trusted-folders.json"));
    assert!(again.is_trusted(&dir.join("proj").display().to_string()));
    assert!(again.is_trusted(&dir.join("proj/sub").display().to_string()));
    assert!(!again.is_trusted(&dir.display().to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn trust_card_lets_shortcuts_through_and_takes_clicks() {
    let (mut app, dir, _) = app_in_new_folder("keys");
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(app.switcher.open, "Ctrl-K still opens the channel list");
    app.switcher.close();
    screen(&mut app);
    let (rect, _) = app
        .trust_hits
        .iter()
        .copied()
        .find(|(_, yes)| *yes)
        .unwrap();
    click(&mut app, rect.x + 1, rect.y);
    assert!(!app.trust_card_open());

    // Trusting the home folder doesn't trust every project in it.
    let home = std::env::var("HOME").unwrap();
    let list = dir.join("home.json");
    std::fs::write(&list, serde_json::to_vec(&[&home, "/"]).unwrap()).unwrap();
    let trust = FolderTrust::load(list);
    assert!(trust.is_trusted(&home));
    assert!(!trust.is_trusted(env!("CARGO_MANIFEST_DIR")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn first_run_messages_match_what_is_installed() {
    // No CLIs: says what to install instead of introducing three agents.
    let dir = std::env::temp_dir().join(format!("tangent-first-run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = app();
    for m in app.state.members.values_mut() {
        m.command = vec![dir.join(&m.name).display().to_string()];
    }
    seed_welcome_message(&mut app.state);
    let welcome = app.state.messages[0].text.clone();
    assert!(welcome.starts_with(NO_CLI_WELCOME), "{welcome}");
    assert!(welcome.contains("`agy`") && !welcome.contains("Active team"));

    // One CLI: `/model` lists only it, and Agent View explains itself.
    std::fs::write(dir.join("claude"), "").unwrap();
    assert_eq!(app.state.prune_missing_clis(), ["chatgpt", "gemini"]);
    app.state.messages.clear();
    seed_welcome_message(&mut app.state);
    assert!(
        app.state.messages[0]
            .text
            .contains("Active team: @claude ✎.")
    );
    app.run_slash("model");
    let listed = app.notice.as_ref().unwrap().0.clone();
    assert!(
        listed.contains("@claude") && !listed.contains("@gemini"),
        "{listed}"
    );
    screen(&mut app);
    app.open_or_toggle_agent_pane("claude");
    assert!(app.agent_panes.is_empty());
    let hint = app.notice.as_ref().unwrap().0.clone();
    assert!(hint.contains("/add reviewer claude"), "{hint}");
    app.run_slash("add reviewer claude");
    app.open_or_toggle_agent_pane("claude");
    assert_eq!(app.agent_panes.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}
