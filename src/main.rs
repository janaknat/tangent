mod channel;
mod config;
mod util;

use anyhow::{Result, bail};

const USAGE: &str = "\
tangent: Slack-style multi-agent channel for coding agents

USAGE
  tangent --help | --version
";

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

fn dispatch(args: &[String]) -> Result<i32> {
    match args.first().map(String::as_str) {
        None | Some("help" | "-h" | "--help") => {
            print!("{USAGE}");
            Ok(0)
        }
        Some("-V" | "--version") => {
            println!("tangent {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        Some(other) => bail!("unknown argument `{other}` (see `tangent --help`)"),
    }
}
