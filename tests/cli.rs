//! Runs the built binary's CLI subcommands.

use serde_json::json;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tangent"))
}

fn runtime(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("tangent-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run_with_stdin(mut cmd: Command, input: &str) -> (i32, String, String) {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn help_and_version_and_unknown_args() {
    let (code, out, _) = run_with_stdin(
        {
            let mut c = bin();
            c.arg("--help");
            c
        },
        "",
    );
    assert_eq!(code, 0);
    assert!(out.contains("tangent read-thread"), "{out}");

    let (code, out, _) = run_with_stdin(
        {
            let mut c = bin();
            c.arg("--version");
            c
        },
        "",
    );
    assert_eq!(code, 0);
    assert!(out.starts_with("tangent "), "{out}");

    let (code, _, err) = run_with_stdin(
        {
            let mut c = bin();
            c.arg("--agent");
            c
        },
        "",
    );
    assert_eq!(code, 1);
    assert!(err.contains("unknown argument `--agent`"), "{err}");
}

#[test]
fn read_thread_picks_the_channel_from_flag_env_or_latest() {
    let state = runtime("read-thread");
    let dir = state.join("tangent/channels");
    std::fs::create_dir_all(&dir).unwrap();
    let msg = |id: u64, root: Option<u64>, author: &str, text: &str| json!({"id": id, "thread_root": root, "author": author, "text": text, "time": 0});
    let channel = |id: &str, updated: u64, thread_text: &str| {
        let st = json!({
            "id": id, "created": 0, "updated": updated, "default_target": "last",
            "writer": "claude", "max_auto_hops": 2, "next_msg_id": 3, "members": {},
            "messages": [msg(1, None, "agy", "root in main"), msg(2, Some(1), "you", thread_text)],
        });
        std::fs::write(dir.join(format!("{id}.json")), st.to_string()).unwrap();
    };
    channel("ch-old", 1, "old thread reply");
    channel("ch-new", 2, "new thread reply");
    let read = |args: &[&str], env: Option<&str>| {
        let mut c = bin();
        c.arg("read-thread")
            .args(args)
            .env("XDG_STATE_HOME", &state);
        match env {
            Some(e) => c.env("TANGENT_CHANNEL", e),
            None => c.env_remove("TANGENT_CHANNEL"),
        };
        run_with_stdin(c, "")
    };

    let (code, out, err) = read(&["1"], None);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Side thread #1 in channel ch-new"), "{out}");
    assert!(
        out.contains("[agy]: root in main") && out.contains("[you]: new thread reply"),
        "{out}"
    );

    let (_, out, _) = read(&["#2"], Some("ch-old"));
    assert!(
        out.contains("[you]: old thread reply"),
        "env wins over latest: {out}"
    );

    let (_, out, _) = read(&["--channel", "ch-new", "1"], Some("ch-old"));
    assert!(
        out.contains("new thread reply"),
        "flag wins over env: {out}"
    );

    let (code, _, err) = read(&["--channel", "ch-new"], None);
    assert_eq!(code, 1);
    assert!(err.contains("usage: tangent read-thread"), "{err}");
    let (code, _, err) = read(&["9"], None);
    assert_eq!(code, 1);
    assert!(err.contains("no message #9"), "{err}");
}

#[test]
fn read_history_supports_before_after_limit_and_search() {
    let state = runtime("read-history");
    let dir = state.join("tangent/channels");
    std::fs::create_dir_all(&dir).unwrap();
    let msg = |id: u64, root: Option<u64>, author: &str, text: &str| json!({"id": id, "thread_root": root, "author": author, "text": text, "time": 0});
    let st = json!({
        "id": "ch-hist", "name": "demo", "created": 0, "updated": 5, "default_target": "last",
        "writer": "claude", "max_auto_hops": 2, "next_msg_id": 7, "members": {},
        "messages": [
            msg(1, None, "system", "welcome"),
            msg(2, None, "you", "first auth decision"),
            msg(3, Some(2), "claude", "side thread chatter"),
            msg(4, None, "claude", "agreed on oauth"),
            msg(5, None, "you", "second topic"),
            msg(6, None, "gemini", "final reply")
        ],
    });
    std::fs::write(dir.join("ch-hist.json"), st.to_string()).unwrap();

    let run = |args: &[&str]| {
        let mut c = bin();
        c.arg("read-history")
            .args(args)
            .env("XDG_STATE_HOME", &state)
            .env("TANGENT_CHANNEL", "ch-hist");
        run_with_stdin(c, "")
    };

    // --before 6 --limit 2 skips #6, system #1, and side thread #3 -> shows #4 and #5 + earlier hint.
    let (code, out, err) = run(&["--before", "6", "--limit", "2"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("[#4 claude]: agreed on oauth"), "{out}");
    assert!(out.contains("[#5 you]: second topic"), "{out}");
    assert!(!out.contains("final reply"), "{out}");
    assert!(!out.contains("side thread chatter"), "{out}");
    assert!(out.contains("run with --before 4"), "{out}");

    // --search filters case-insensitively across main messages.
    let (code, out, err) = run(&["--search", "OAUTH"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("[#4 claude]: agreed on oauth"), "{out}");
    assert!(!out.contains("second topic"), "{out}");

    // --after 4 returns only #5 and #6.
    let (code, out, err) = run(&["--after", "4"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("[#5 you]: second topic"), "{out}");
    assert!(out.contains("[#6 gemini]: final reply"), "{out}");
    assert!(!out.contains("agreed on oauth"), "{out}");
}

#[test]
fn readme_installs_this_version() {
    let version = env!("CARGO_PKG_VERSION");
    let readme = include_str!("../README.md");
    assert!(readme.contains(&format!("\nVERSION={version}\n")));
    assert!(readme.contains(&format!("--tag v{version}\n")));
}
