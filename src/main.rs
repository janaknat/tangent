mod channel;
mod config;
mod daemon;
mod util;

use anyhow::{Context, Result, anyhow, bail};
use config::Config;
use std::path::PathBuf;

const USAGE: &str = "\
tangent: A Rust TUI for working with multiple agents in channels

USAGE
  tangent [--resume ID] [--no-daemon]
      Open tangent, attaching to a running background server or starting one
      automatically so agents keep running when you detach or disconnect.
      Pass --resume ID to open a specific saved or archived channel directly,
      or --no-daemon to run directly in the foreground.

  tangent kill-server
      Stop the running background tangent server cleanly (saving state).

  tangent read-thread [--channel ID] N
      Print side thread #N of a channel (used by agents via $TANGENT_CHANNEL
      when a cross-posted message references a side thread).

  tangent read-history [--channel ID] [--before N] [--after N] [--limit N] [--search TERM]
      Print earlier main-channel messages (used by newly added agents via
      $TANGENT_CHANNEL when older history was omitted from their initial catch-up).

  tangent --help | --version

Config: ~/.config/tangent/config.toml (see README).
";

static CACHED_EXE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn exe() -> Result<PathBuf> {
    if let Some(p) = CACHED_EXE.get() {
        return Ok(p.clone());
    }
    let p = std::env::current_exe().context("finding tangent's own path")?;
    let clean = p
        .to_str()
        .and_then(|s| s.strip_suffix(" (deleted)"))
        .map(PathBuf::from)
        .unwrap_or(p);
    let _ = CACHED_EXE.set(clean.clone());
    Ok(clean)
}

fn main() {
    let _ = exe();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path = std::env::var_os("PATH").unwrap_or_default();
    // SAFETY: nothing has started a thread yet.
    unsafe { std::env::set_var("PATH", util::with_cli_dirs(&path, home.as_deref())) };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match dispatch(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("tangent: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn dispatch(args: &[String]) -> Result<i32> {
    match args.first().map(String::as_str) {
        Some("help" | "-h" | "--help") => {
            print!("{USAGE}");
            Ok(0)
        }
        Some("-V" | "--version") => {
            println!("tangent {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        Some("kill-server") => daemon::kill_server(),
        Some("__daemon") => {
            let mut resume = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--resume" | "-r" => {
                        resume = Some(
                            args.get(i + 1)
                                .cloned()
                                .ok_or_else(|| anyhow!("--resume needs a channel ID"))?,
                        );
                        i += 2;
                    }
                    other => bail!("unknown daemon argument `{other}`"),
                }
            }
            let cfg = Config::load_default_paths()?;
            channel::run_daemon(cfg, channel::Options { resume })
        }
        Some("read-thread") => {
            let n = args[1..]
                .iter()
                .enumerate()
                // args[i] is the word before a, which must not be `--channel`.
                .find(|&(i, a)| !a.starts_with('-') && args[i] != "--channel")
                .map(|(_, a)| a.trim_start_matches('#'))
                .ok_or_else(|| anyhow!("usage: tangent read-thread [--channel ID] N"))?;
            let n: u64 = n
                .parse()
                .map_err(|_| anyhow!("thread number must be a message ID, got {n:?}"))?;
            let store = channel::state::ChannelStore::locate()?;
            let st = store.load_for_cli(flag(args, "--channel"))?;
            print!("{}", st.thread_transcript(n)?);
            Ok(0)
        }
        Some("read-history") => {
            let mut channel_id: Option<&str> = None;
            let mut before: Option<u64> = None;
            let mut after: Option<u64> = None;
            let mut limit: usize = 30;
            let mut search: Option<&str> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--channel" => {
                        channel_id = Some(
                            args.get(i + 1)
                                .map(String::as_str)
                                .ok_or_else(|| anyhow!("--channel needs an ID"))?,
                        );
                        i += 2;
                    }
                    "--before" => {
                        let raw = args
                            .get(i + 1)
                            .map(|s| s.trim_start_matches('#'))
                            .ok_or_else(|| anyhow!("--before needs a message ID"))?;
                        before =
                            Some(raw.parse().map_err(|_| {
                                anyhow!("--before must be a message ID, got {raw:?}")
                            })?);
                        i += 2;
                    }
                    "--after" => {
                        let raw = args
                            .get(i + 1)
                            .map(|s| s.trim_start_matches('#'))
                            .ok_or_else(|| anyhow!("--after needs a message ID"))?;
                        after =
                            Some(raw.parse().map_err(|_| {
                                anyhow!("--after must be a message ID, got {raw:?}")
                            })?);
                        i += 2;
                    }
                    "--limit" | "-n" => {
                        let raw = args
                            .get(i + 1)
                            .ok_or_else(|| anyhow!("--limit needs a number"))?;
                        limit = raw.parse().map_err(|_| {
                            anyhow!("--limit must be a positive integer, got {raw:?}")
                        })?;
                        i += 2;
                    }
                    "--search" | "-s" => {
                        search = Some(
                            args.get(i + 1)
                                .map(String::as_str)
                                .ok_or_else(|| anyhow!("--search needs a term"))?,
                        );
                        i += 2;
                    }
                    other => bail!(
                        "unknown read-history argument `{other}` (usage: tangent read-history [--channel ID] [--before N] [--after N] [--limit N] [--search TERM])"
                    ),
                }
            }
            let store = channel::state::ChannelStore::locate()?;
            let st = store.load_for_cli(channel_id)?;
            print!("{}", st.history_transcript(before, after, limit, search)?);
            Ok(0)
        }
        _ => run_channel(args),
    }
}

fn run_channel(args: &[String]) -> Result<i32> {
    let mut resume = None;
    let mut no_daemon = std::env::var("TANGENT_NO_DAEMON")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--resume" | "-r" => {
                resume = Some(
                    args.get(i + 1)
                        .cloned()
                        .ok_or_else(|| anyhow!("--resume needs a channel ID"))?,
                );
                i += 2;
            }
            "--no-daemon" => {
                no_daemon = true;
                i += 1;
            }
            other => bail!("unknown argument `{other}` (see `tangent --help`)"),
        }
    }
    if no_daemon {
        let cfg = Config::load_default_paths()?;
        channel::run(cfg, channel::Options { resume })
    } else {
        daemon::run_client(resume)
    }
}
