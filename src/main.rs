mod channel;
mod config;
mod util;

use anyhow::{Context, Result, anyhow, bail};
use config::Config;
use std::path::PathBuf;

const USAGE: &str = "\
tangent: Slack-style multi-agent channel for coding agents

USAGE
  tangent [-c | --resume ID] [--writer NAME] [--default TARGET]
      Open the Slack-like multi-agent channel (you + Claude + Gemini) with
      @mention routing, forked side threads, and single-writer safety.

  tangent read-thread [--channel ID] N
      Print side thread #N of a channel (the one named by --channel, else
      $TANGENT_CHANNEL, else the most recent). N may be any message in it.

  tangent --help | --version

Config: ~/.config/tangent/config.toml (see README).
";

pub fn exe() -> Result<PathBuf> {
    std::env::current_exe().context("finding tangent's own path")
}

fn main() {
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
        _ => run_channel(args),
    }
}

fn run_channel(args: &[String]) -> Result<i32> {
    let mut cfg = Config::load_default_paths()?;
    let mut opts = channel::Options {
        resume: None,
        continue_latest: false,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--resume" | "-r" => {
                opts.resume = Some(
                    args.get(i + 1)
                        .cloned()
                        .ok_or_else(|| anyhow!("--resume needs a channel ID"))?,
                );
                i += 2;
            }
            "-c" | "--continue" => {
                opts.continue_latest = true;
                i += 1;
            }
            "--writer" => {
                cfg.channel.writer = args
                    .get(i + 1)
                    .cloned()
                    .ok_or_else(|| anyhow!("--writer needs a member name"))?;
                i += 2;
            }
            "--default" => {
                cfg.channel.default = args
                    .get(i + 1)
                    .cloned()
                    .ok_or_else(|| anyhow!("--default needs a target"))?;
                i += 2;
            }
            other => bail!("unknown argument `{other}` (see `tangent --help`)"),
        }
    }
    channel::run(cfg, opts)
}
