//! Small helpers shared across the channel UI and CLI.

use std::path::PathBuf;

/// Seconds since the Unix epoch.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn ago(then: u64, now: u64) -> String {
    let s = now.saturating_sub(then);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", s / 60),
        3600..=86_399 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86_400),
    }
}

/// `$XDG_STATE_HOME/tangent`, else `~/.local/state/tangent`.
pub fn state_dir() -> Option<PathBuf> {
    if let Some(x) = std::env::var_os("XDG_STATE_HOME").filter(|x| !x.is_empty()) {
        return Some(PathBuf::from(x).join("tangent"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state/tangent"))
}

/// Folders where the agent CLIs' installers put them. A terminal's `PATH` can
/// miss these: the shell profile wasn't reloaded after installing, or tangent
/// was started by something other than a login shell (common on macOS).
const CLI_DIRS: [&str; 12] = [
    "~/.local/bin",
    "~/.claude/local",
    "~/.npm-global/bin",
    "~/.bun/bin",
    "~/.volta/bin",
    "~/.local/share/mise/shims",
    "~/.asdf/shims",
    "~/Library/pnpm",
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/opt/local/bin",
    "/home/linuxbrew/.linuxbrew/bin",
];

/// The newest Node installed by nvm, where `npm install -g` puts CLIs.
fn nvm_bin(home: &std::path::Path) -> Option<PathBuf> {
    let version = |dir: &PathBuf| -> Option<Vec<u32>> {
        let name = dir.file_name()?.to_str()?.strip_prefix('v')?;
        name.split('.').map(|n| n.parse().ok()).collect()
    };
    std::fs::read_dir(home.join(".nvm/versions/node"))
        .ok()?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter_map(|dir| Some((version(&dir)?, dir)))
        .max()
        .map(|(_, dir)| dir.join("bin"))
}

/// `path` with the `CLI_DIRS` and nvm folder that exist added at the end, so everything already
/// on `PATH` still wins.
pub fn with_cli_dirs(path: &std::ffi::OsStr, home: Option<&std::path::Path>) -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|d| !d.as_os_str().is_empty())
        .collect();
    let home = home.filter(|h| h.is_absolute());
    let known = CLI_DIRS
        .iter()
        .filter_map(|dir| match dir.strip_prefix("~/") {
            Some(rest) => home.map(|h| h.join(rest)),
            None => Some(PathBuf::from(dir)),
        });
    for dir in known.chain(home.and_then(nvm_bin)) {
        if dir.is_dir() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| path.to_os_string())
}

/// A key that is safe to use as a file name.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn fresh_id(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{prefix}{}-{nanos}", std::process::id())
}

/// `text` flattened to one line and cut to `max_chars` (with `…`).
pub fn quote(text: &str, max_chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        return flat;
    }
    let mut q: String = flat.chars().take(max_chars).collect();
    q.push('…');
    q
}

pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Standard RFC 4648 base64 encoder (used for OSC 52 clipboard writes).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Puts `text` on the clipboard of the computer showing the terminal `out`.
/// Apple's Terminal ignores OSC 52, so a local Mac uses `pbcopy`; over SSH only
/// the terminal can reach the right clipboard.
pub fn copy_to_clipboard(text: &str, out: &mut impl std::io::Write) -> std::io::Result<()> {
    let over_ssh = ["SSH_CONNECTION", "SSH_TTY"]
        .iter()
        .any(|k| std::env::var_os(k).is_some());
    if cfg!(target_os = "macos") && !over_ssh && pipe_into("/usr/bin/pbcopy", text) {
        return Ok(());
    }
    out.write_all(&osc52_copy(text))?;
    out.flush()
}

/// Runs `prog` with `text` as its input; returns whether it succeeded.
fn pipe_into(prog: &str, text: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new(prog)
        // Without a UTF-8 locale, `pbcopy` garbles anything that isn't ASCII.
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let sent = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
    child.wait().is_ok_and(|s| s.success()) && sent
}

/// Wraps `text` in an OSC 52 terminal clipboard write sequence (`\x1b]52;c;<b64>\x07`).
pub fn osc52_copy(text: &str) -> Vec<u8> {
    format!("\x1b]52;c;{}\x07", base64_encode(text.as_bytes())).into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_restricted() {
        assert!(valid_key("123-main"));
        assert!(!valid_key("../etc"));
        assert!(!valid_key(""));
    }

    #[test]
    fn quoting_survives_single_quotes() {
        assert_eq!(shell_quote("/a b/it's"), r"'/a b/it'\''s'");
    }

    #[test]
    fn quotes_are_one_line_and_bounded() {
        assert_eq!(quote("a\n  b\tc", 10), "a b c");
        assert_eq!(quote("abcdefghijkl", 5), "abcde…");
    }

    #[test]
    fn ago_buckets() {
        assert_eq!(ago(100, 100), "just now");
        assert_eq!(ago(0, 7200), "2h ago");
    }

    #[test]
    fn cli_dirs_are_added_after_the_existing_path() {
        let home = std::env::temp_dir().join(format!("tangent-cli-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::create_dir_all(home.join(".bun/bin")).unwrap();
        let nvm = home.join(".nvm/versions/node");
        for node in ["v9.11.2", "v22.3.0", "v20.19.1", "system"] {
            std::fs::create_dir_all(nvm.join(node).join("bin")).unwrap();
        }
        let bun = home.join(".bun/bin");
        let path = std::env::join_paths([PathBuf::from("/usr/bin"), bun.clone()]).unwrap();
        let dirs: Vec<PathBuf> =
            std::env::split_paths(&with_cli_dirs(&path, Some(&home))).collect();
        assert_eq!(dirs[..2], [PathBuf::from("/usr/bin"), bun.clone()]);
        assert!(dirs[2..].contains(&home.join(".local/bin")));
        assert_eq!(dirs.iter().filter(|d| **d == bun).count(), 1, "no repeats");
        assert!(
            !dirs.contains(&home.join(".volta/bin")),
            "only real folders"
        );
        let node: Vec<_> = dirs.iter().filter(|d| d.starts_with(&nvm)).collect();
        assert_eq!(node, [&nvm.join("v22.3.0/bin")], "only the newest Node");
        let none = with_cli_dirs(std::ffi::OsStr::new("/usr/bin"), None);
        assert!(!none.to_string_lossy().contains('~'));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn clipboard_helper_reports_whether_it_worked() {
        assert!(pipe_into("/bin/cat", "héllo"));
        assert!(!pipe_into("/usr/bin/false", ""));
        assert!(!pipe_into("/nonexistent/pbcopy", "hello"));
    }
}
