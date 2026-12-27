//! Embedded Vim PTY pane and live cursor/buffer context hook for `tangent`.
//!
//! Launches the user's real `vim` inside a wide PTY split with a transient
//! `-S <hook.vim>` script (never touching `~/.vimrc`). On cursor pauses,
//! buffer switches, and saves, Vim writes a small JSON snapshot of the active
//! file, cursor line/col, and surrounding buffer lines so `#tangent` agents
//! and the cursor-anchored Tangerine hover bubble see what you are coding live.

use super::screen::Term;
use anyhow::{Context, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::Deserialize;
use std::io::{Read, Seek, SeekFrom, Write};
use std::num::NonZeroU16;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandBlock {
    pub cwd: String,
    pub command: String,
    pub exit_code: i32,
    pub output_tail: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct EditorContext {
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub line: usize,
    #[serde(default)]
    pub col: usize,
    #[serde(default)]
    pub total_lines: usize,
    #[serde(default)]
    pub modified: bool,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub snippet_start: usize,
    #[serde(default)]
    pub snippet: String,
}

fn default_mode() -> String {
    "n".into()
}

impl EditorContext {
    pub fn short_name(&self) -> String {
        if self.file.is_empty() {
            return "[No Name]".into();
        }
        if let Ok(cwd) = std::env::current_dir()
            && let Ok(rel) = Path::new(&self.file).strip_prefix(&cwd)
        {
            return rel.to_string_lossy().into_owned();
        }
        Path::new(&self.file)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.file.clone())
    }

    /// Formats the live Vim cursor + surrounding unsaved buffer (+ optional
    /// compact `git diff`) to prepend to Tangerine or `#tangent` prompts.
    pub fn format_for_prompt(&self) -> String {
        let name = self.short_name();
        let mod_tag = if self.modified { " [unsaved]" } else { "" };
        let mut out = format!(
            "[Live Vim context: {name}:{}:{} (of {} lines){mod_tag}]\n",
            self.line, self.col, self.total_lines
        );
        if !self.snippet.is_empty() {
            let start = self.snippet_start.max(1);
            out.push_str("```text\n");
            for (i, text) in self.snippet.lines().enumerate() {
                let ln = start + i;
                let mark = if ln == self.line { "→" } else { " " };
                out.push_str(&format!("{mark}{ln:>4} | {text}\n"));
            }
            out.push_str("```\n");
        }
        if !self.file.is_empty()
            && let Some(diff) = compact_git_diff(&self.file, 36)
        {
            out.push_str("[Uncommitted git diff for this file]\n```diff\n");
            out.push_str(&diff);
            if !diff.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("```\n");
        }
        out
    }

    /// Reads the full file from disk (capped at 800 lines / 32 KB) so Tangerine
    /// can pre-warm its prompt cache once when the user opens a file in Vim.
    pub fn read_full_file(&self) -> Option<String> {
        if self.file.is_empty() {
            return None;
        }
        let raw = std::fs::read_to_string(&self.file).ok()?;
        let mut out = String::new();
        let total = raw.lines().count();
        for (i, line) in raw.lines().enumerate() {
            if i >= 800 || out.len() >= 32_768 {
                let rem = total.saturating_sub(i);
                if rem > 0 {
                    out.push_str(&format!("... (+{rem} more lines truncated)\n"));
                }
                break;
            }
            out.push_str(&format!("{:>4} | {line}\n", i + 1));
        }
        Some(out)
    }
}

fn compact_git_diff(file: &str, max_lines: usize) -> Option<String> {
    let output = Command::new("git")
        .args(["diff", "--no-color", "--", file])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    if lines.len() <= max_lines {
        Some(trimmed.to_string())
    } else {
        let mut s = lines[..max_lines].join("\n");
        s.push_str(&format!(
            "\n... (+{} more diff lines)",
            lines.len() - max_lines
        ));
        Some(s)
    }
}

enum VimEvent {
    Output(Vec<u8>),
    Exited,
}

pub struct VimSession {
    parser: vt100::Parser<Term>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    rx: Receiver<VimEvent>,
    pub size: (u16, u16),
    pub exited: bool,
    cwd: String,
    ctx_path: PathBuf,
    hook_path: PathBuf,
    blocks_path: Option<PathBuf>,
    blocks_offset: u64,
    rc_path: Option<PathBuf>,
    shim_dir: Option<PathBuf>,
    blocks: Vec<CommandBlock>,
    last_failed: Option<(i32, String)>,
    last_ctx: Option<EditorContext>,
    last_ctx_poll: Instant,
}

fn write_vim_hook(hook_path: &Path, ctx_path: &Path) -> Result<()> {
    let escaped_ctx = ctx_path.to_string_lossy().replace('\'', "''");
    let hook = format!(
        "let s:tangent_ctx = '{escaped_ctx}'\n\
         if &updatetime > 700 | set updatetime=700 | endif\n\
         function! s:TangentWriteCtx(...) abort\n\
           let l:file = expand('%:p')\n\
           let l:line = line('.')\n\
           let l:col = col('.')\n\
           let l:total = line('$')\n\
           let l:start = max([1, l:line - 20])\n\
           let l:end = min([l:total, l:line + 20])\n\
           let l:data = {{\n\
                 \\ 'file': l:file,\n\
                 \\ 'line': l:line,\n\
                 \\ 'col': l:col,\n\
                 \\ 'total_lines': l:total,\n\
                 \\ 'modified': &modified ? v:true : v:false,\n\
                 \\ 'mode': mode(),\n\
                 \\ 'snippet_start': l:start,\n\
                 \\ 'snippet': join(getline(l:start, l:end), \"\\n\"),\n\
                 \\ }}\n\
           silent! call writefile([json_encode(l:data)], s:tangent_ctx)\n\
         endfunction\n\
         augroup TangentTangerine\n\
           autocmd!\n\
           autocmd BufEnter,BufWritePost,CursorHold,CursorHoldI,InsertLeave,ModeChanged * call s:TangentWriteCtx()\n\
         augroup END\n\
         call s:TangentWriteCtx()\n"
    );
    std::fs::write(hook_path, hook).context("writing temporary vim context hook")
}

fn runtime_dir_and_stamp() -> (PathBuf, String) {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(|d| PathBuf::from(d).join("tangent"))
        .unwrap_or_else(|| std::env::temp_dir().join("tangent"));
    let _ = std::fs::create_dir_all(&dir);
    let stamp = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    (dir, stamp)
}

fn resolve_real_vim() -> String {
    if let Ok(out) = Command::new("which").arg("vim").output()
        && out.status.success()
    {
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !p.is_empty() {
            return p;
        }
    }
    "/usr/bin/vim".into()
}

fn shorten_cwd(cwd: &str) -> String {
    if let Some(home) = std::env::var_os("HOME").and_then(|h| h.into_string().ok())
        && let Some(rest) = cwd.strip_prefix(&home)
    {
        return if rest.is_empty() {
            "~".into()
        } else {
            format!("~{rest}")
        };
    }
    cwd.to_string()
}

impl VimSession {
    /// Spawns the user's real interactive shell (`bash`) inside the wide PTY
    /// pane with:
    /// - a transient `--rcfile` that sources `~/.bashrc` first and logs
    ///   completed command blocks (`exit_code`, `cwd`, `command`), and
    /// - a transparent `vi`/`vim` shim on `PATH` that attaches the live Vim
    ///   context hook whenever the user runs `vi <file>` inside the shell.
    pub fn spawn_shell(size: (u16, u16)) -> Result<VimSession> {
        let (rows, cols) = (size.0.max(4), size.1.max(20));
        let (dir, stamp) = runtime_dir_and_stamp();
        let ctx_path = dir.join(format!("vim-ctx-{stamp}.json"));
        let hook_path = dir.join(format!("vim-hook-{stamp}.vim"));
        let blocks_path = dir.join(format!("sh-blocks-{stamp}.tsv"));
        let rc_path = dir.join(format!("sh-rc-{stamp}.bash"));
        let shim_dir = dir.join(format!("sh-shim-{stamp}"));
        write_vim_hook(&hook_path, &ctx_path)?;
        let _ = std::fs::write(&blocks_path, "");
        std::fs::create_dir_all(&shim_dir).context("creating vim shim directory")?;

        let real_vim = resolve_real_vim();
        let shim_body = format!(
            "#!/usr/bin/env bash\n\
             trap 'rm -f \"{}\"' EXIT\n\
             \"{}\" -S \"{}\" \"$@\"\n",
            ctx_path.to_string_lossy(),
            real_vim,
            hook_path.to_string_lossy()
        );
        for name in ["vi", "vim"] {
            let p = shim_dir.join(name);
            std::fs::write(&p, &shim_body).context("writing vi/vim shim")?;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
        }

        let rc_body = format!(
            "[ -f \"$HOME/.bashrc\" ] && source \"$HOME/.bashrc\"\n\
             export PATH=\"{}:$PATH\"\n\
             unalias vi vim 2>/dev/null || true\n\
             __tangent_blocks=\"{}\"\n\
             __tangent_last_cmd=\"\"\n\
             __tangent_preexec() {{\n\
               case \"$BASH_COMMAND\" in\n\
                 __tangent_precmd*|history*) ;;\n\
                 *) [ -z \"$__tangent_last_cmd\" ] && __tangent_last_cmd=\"$BASH_COMMAND\" ;;\n\
               esac\n\
             }}\n\
             __tangent_precmd() {{\n\
               local rc=$?\n\
               if [ -n \"$__tangent_last_cmd\" ]; then\n\
                 local clean=\"${{__tangent_last_cmd//$'\t'/ }}\"\n\
                 clean=\"${{clean//$'\n'/ }}\"\n\
                 printf '%s\t%s\t%s\n' \"$rc\" \"$PWD\" \"$clean\" >> \"$__tangent_blocks\"\n\
                 __tangent_last_cmd=\"\"\n\
               else\n\
                 printf 'cwd\t%s\t\n' \"$PWD\" >> \"$__tangent_blocks\"\n\
               fi\n\
             }}\n\
             trap '__tangent_preexec' DEBUG\n\
             if [ -n \"${{PROMPT_COMMAND:-}}\" ]; then\n\
               PROMPT_COMMAND=\"__tangent_precmd; $PROMPT_COMMAND\"\n\
             else\n\
               PROMPT_COMMAND=\"__tangent_precmd\"\n\
             fi\n",
            shim_dir.to_string_lossy(),
            blocks_path.to_string_lossy(),
        );
        std::fs::write(&rc_path, rc_body).context("writing temporary bash rcfile")?;

        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("opening PTY for shell")?;

        let mut cmd = CommandBuilder::new("bash");
        cmd.arg("--rcfile");
        cmd.arg(&rc_path);
        cmd.arg("-i");
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".into());
        cmd.cwd(&cwd);
        cmd.env("TERM", "xterm-256color");

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .context("starting interactive `bash` shell")?;
        drop(pair.slave);
        let killer = child.clone_killer();
        let mut reader = pair
            .master
            .try_clone_reader()
            .context("reading shell PTY")?;
        let writer = pair.master.take_writer().context("writing shell PTY")?;

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(VimEvent::Output(buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = child.wait();
            let _ = tx.send(VimEvent::Exited);
        });

        Ok(VimSession {
            parser: vt100::Parser::new_with_callbacks(
                NonZeroU16::new(rows).unwrap(),
                NonZeroU16::new(cols).unwrap(),
                0,
                Term::default(),
            ),
            writer,
            master: pair.master,
            killer,
            rx,
            size: (rows, cols),
            exited: false,
            cwd,
            ctx_path,
            hook_path,
            blocks_path: Some(blocks_path),
            blocks_offset: 0,
            rc_path: Some(rc_path),
            shim_dir: Some(shim_dir),
            blocks: Vec::new(),
            last_failed: None,
            last_ctx: None,
            last_ctx_poll: Instant::now() - Duration::from_secs(1),
        })
    }

    /// Processes any queued PTY output and refreshes live Vim & shell state.
    /// Returns `true` while the child process is still running.
    pub fn drain(&mut self) -> bool {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                VimEvent::Output(bytes) => {
                    self.parser.process(&bytes);
                    let replies = std::mem::take(&mut self.parser.callbacks_mut().replies);
                    if !replies.is_empty() {
                        let _ = self.writer.write_all(&replies);
                        let _ = self.writer.flush();
                    }
                }
                VimEvent::Exited => {
                    self.exited = true;
                }
            }
        }
        if !self.exited && self.last_ctx_poll.elapsed() >= Duration::from_millis(200) {
            self.last_ctx_poll = Instant::now();
            self.refresh_context();
            self.poll_shell_blocks();
        }
        !self.exited
    }

    pub fn refresh_context(&mut self) {
        if let Ok(raw) = std::fs::read_to_string(&self.ctx_path)
            && let Ok(ctx) = serde_json::from_str::<EditorContext>(raw.trim())
        {
            self.last_ctx = Some(ctx);
        } else {
            // Absence of the ctx file means Vim is not running in the shell.
            self.last_ctx = None;
        }
    }

    fn poll_shell_blocks(&mut self) {
        let Some(ref path) = self.blocks_path else {
            return;
        };
        let Ok(mut f) = std::fs::File::open(path) else {
            return;
        };
        let Ok(meta) = f.metadata() else {
            return;
        };
        if meta.len() <= self.blocks_offset {
            return;
        }
        if f.seek(SeekFrom::Start(self.blocks_offset)).is_err() {
            return;
        }
        let mut buf = String::new();
        if f.read_to_string(&mut buf).is_err() {
            return;
        }
        self.blocks_offset += buf.len() as u64;
        for line in buf.lines() {
            let mut parts = line.splitn(3, '\t');
            let first = parts.next().unwrap_or("");
            let cwd = parts.next().unwrap_or("").trim();
            let cmd = parts.next().unwrap_or("").trim();
            if !cwd.is_empty() {
                self.cwd = cwd.to_string();
            }
            if first == "cwd" || cmd.is_empty() {
                continue;
            }
            if let Ok(rc) = first.parse::<i32>() {
                let output_tail = self.screen_tail(22);
                self.blocks.push(CommandBlock {
                    cwd: self.cwd.clone(),
                    command: cmd.to_string(),
                    exit_code: rc,
                    output_tail,
                });
                if self.blocks.len() > 8 {
                    let excess = self.blocks.len() - 8;
                    self.blocks.drain(..excess);
                }
                if rc != 0 {
                    self.last_failed = Some((rc, cmd.to_string()));
                } else {
                    self.last_failed = None;
                }
            }
        }
    }

    pub fn vim_active(&self) -> bool {
        self.last_ctx.is_some()
    }

    pub fn context(&self) -> Option<&EditorContext> {
        self.last_ctx.as_ref()
    }

    pub fn header_label(&self) -> String {
        if self.vim_active()
            && let Some(c) = &self.last_ctx
        {
            let m = if c.modified { " [+]" } else { "" };
            return format!(" vim · {}:{}{m}", c.short_name(), c.line);
        }
        format!(" sh · {}", shorten_cwd(&self.cwd))
    }

    pub fn short_location(&self) -> String {
        if self.vim_active()
            && let Some(c) = &self.last_ctx
        {
            format!("{}:{}", c.short_name(), c.line)
        } else {
            shorten_cwd(&self.cwd)
        }
    }

    pub fn last_failed_exit(&self) -> Option<(i32, &str)> {
        self.last_failed
            .as_ref()
            .map(|(rc, cmd)| (*rc, cmd.as_str()))
    }

    /// Returns up to `max_lines` trailing non-empty visible rows from the PTY screen.
    pub fn screen_tail(&self, max_lines: usize) -> String {
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        let mut lines: Vec<String> = Vec::new();
        for r in 0..rows.get() {
            let mut s = String::new();
            for c in 0..cols.get() {
                if let Some(cell) = screen.cell(r, c) {
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    let txt = cell.contents();
                    s.push_str(if txt.is_empty() { " " } else { txt });
                }
            }
            lines.push(s.trim_end().to_string());
        }
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        let start = lines.len().saturating_sub(max_lines);
        lines[start..].join("\n")
    }

    /// Formats live shell state (absolute cwd, recent command blocks, and visible
    /// terminal output) for Tangerine and `#tangent` agents.
    pub fn format_shell_context(&self) -> String {
        let mut out = format!("[Live Shell context: cwd={}]\n", self.cwd);
        if !self.blocks.is_empty() {
            out.push_str("Recent commands:\n");
            let start = self.blocks.len().saturating_sub(5);
            for b in &self.blocks[start..] {
                let status = if b.exit_code == 0 {
                    "ok".to_string()
                } else {
                    format!("FAILED exit {}", b.exit_code)
                };
                out.push_str(&format!("- `$ {}` ({status})\n", b.command));
            }
        }
        let screen = self.screen_tail(28);
        if !screen.trim().is_empty() {
            out.push_str("Visible terminal output:\n```text\n");
            out.push_str(&screen);
            out.push_str("\n```\n");
        }
        out
    }

    /// True when Vim is active and currently in Normal mode.
    pub fn in_normal_mode(&self) -> bool {
        self.vim_active()
            && self
                .last_ctx
                .as_ref()
                .map(|c| c.mode.starts_with('n'))
                .unwrap_or(true)
    }

    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    pub fn cursor_position(&self) -> (u16, u16) {
        self.parser.screen().cursor_position()
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let (rows, cols) = (rows.max(4), cols.max(20));
        if self.size == (rows, cols) {
            return;
        }
        self.size = (rows, cols);
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
        self.parser.screen_mut().set_size(
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
        );
    }

    pub fn write_bytes(&mut self, data: &[u8]) {
        if !self.exited {
            let _ = self.writer.write_all(data);
            let _ = self.writer.flush();
        }
    }

    pub fn write_key(&mut self, k: KeyEvent) {
        let bytes = encode_key_for_vim(k);
        if !bytes.is_empty() {
            self.write_bytes(&bytes);
        }
    }
}

impl Drop for VimSession {
    fn drop(&mut self) {
        if !self.exited {
            let _ = self.killer.kill();
        }
        let _ = std::fs::remove_file(&self.ctx_path);
        let _ = std::fs::remove_file(&self.hook_path);
        if let Some(p) = &self.blocks_path {
            let _ = std::fs::remove_file(p);
        }
        if let Some(p) = &self.rc_path {
            let _ = std::fs::remove_file(p);
        }
        if let Some(d) = &self.shim_dir {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

/// Translates a crossterm `KeyEvent` into standard VT/xterm bytes for Vim.
pub fn encode_key_for_vim(k: KeyEvent) -> Vec<u8> {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    let mut out = Vec::new();
    match k.code {
        KeyCode::Char(c) => {
            if alt {
                out.push(0x1b);
            }
            if ctrl {
                let lc = c.to_ascii_lowercase();
                if lc.is_ascii_lowercase() {
                    out.push((lc as u8) - b'a' + 1);
                } else {
                    match c {
                        ' ' | '@' | '2' => out.push(0x00),
                        '[' | '3' => out.push(0x1b),
                        '\\' | '4' => out.push(0x1c),
                        ']' | '5' => out.push(0x1d),
                        '^' | '6' => out.push(0x1e),
                        '_' | '7' => out.push(0x1f),
                        _ => {}
                    }
                }
            } else {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
        KeyCode::Enter => out.push(b'\r'),
        KeyCode::Esc => out.push(0x1b),
        KeyCode::Backspace => out.push(0x7f),
        KeyCode::Tab => out.push(b'\t'),
        KeyCode::BackTab => out.extend_from_slice(b"\x1b[Z"),
        KeyCode::Up => out.extend_from_slice(b"\x1b[A"),
        KeyCode::Down => out.extend_from_slice(b"\x1b[B"),
        KeyCode::Right => out.extend_from_slice(b"\x1b[C"),
        KeyCode::Left => out.extend_from_slice(b"\x1b[D"),
        KeyCode::Home => out.extend_from_slice(b"\x1b[H"),
        KeyCode::End => out.extend_from_slice(b"\x1b[F"),
        KeyCode::Insert => out.extend_from_slice(b"\x1b[2~"),
        KeyCode::Delete => out.extend_from_slice(b"\x1b[3~"),
        KeyCode::PageUp => out.extend_from_slice(b"\x1b[5~"),
        KeyCode::PageDown => out.extend_from_slice(b"\x1b[6~"),
        KeyCode::F(n) => {
            let seq: &[u8] = match n {
                1 => b"\x1bOP",
                2 => b"\x1bOQ",
                3 => b"\x1bOR",
                4 => b"\x1bOS",
                5 => b"\x1b[15~",
                6 => b"\x1b[17~",
                7 => b"\x1b[18~",
                8 => b"\x1b[19~",
                9 => b"\x1b[20~",
                10 => b"\x1b[21~",
                11 => b"\x1b[23~",
                12 => b"\x1b[24~",
                _ => b"",
            };
            out.extend_from_slice(seq);
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_common_vim_keys() {
        assert_eq!(
            encode_key_for_vim(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            vec![0x1b]
        );
        assert_eq!(
            encode_key_for_vim(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)),
            vec![0x12]
        );
        assert_eq!(
            encode_key_for_vim(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)),
            vec![0x17]
        );
        assert_eq!(
            encode_key_for_vim(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)),
            b"\x1b[A"
        );
        assert_eq!(
            encode_key_for_vim(KeyEvent::new(KeyCode::Char('é'), KeyModifiers::NONE)),
            "é".as_bytes()
        );
    }

    #[test]
    fn editor_context_marks_cursor_line() {
        let ctx = EditorContext {
            file: "/tmp/demo.rs".into(),
            line: 11,
            col: 5,
            total_lines: 20,
            modified: true,
            mode: "n".into(),
            snippet_start: 10,
            snippet: "fn a() {}\nlet x = 1;\nlet y = 2;".into(),
        };
        let prompt = ctx.format_for_prompt();
        assert!(prompt.contains("demo.rs:11:5"));
        assert!(prompt.contains("[unsaved]"));
        assert!(prompt.contains("→  11 | let x = 1;"));
        assert!(prompt.contains("   10 | fn a() {}"));
    }
}
