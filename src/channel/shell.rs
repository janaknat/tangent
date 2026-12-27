//! The `/sh` shell pane and its Vim hook.

use super::*;

impl ChannelApp {
    pub(super) fn drain_vim(&mut self) {
        if let Some(v) = &mut self.vim {
            if !v.drain() {
                self.close_vim();
                self.say("Shell session closed");
                return;
            }
            // Whenever Vim opens or switches to a new file (including via `vi`
            // inside `/sh`), silently pre-read the file into the warm Tangerine worker.
            let file_to_warm = v
                .vim_active()
                .then(|| v.context())
                .flatten()
                .filter(|c| !c.file.is_empty() && c.file != self.tangerine.warmed_file)
                .cloned();
            if let Some(ctx) = file_to_warm
                && !self.tangerine.warming
                && !self.tangerine.streaming
            {
                self.warmup_tangerine_file(&ctx);
            }
        }
        // Drain events from the persistent warm Haiku worker.
        let mut worker_dead = false;
        let mut record_note = false;
        let mut trigger_pending: Option<String> = None;
        if let Some(worker) = &self.tangerine.worker {
            while let Some(ev) = worker.try_recv() {
                match ev {
                    TangerineEvent::Tool(label) => {
                        if !self.tangerine.warming && self.tangerine.streaming {
                            self.tangerine.tool = Some(label);
                            // Drop any filler text emitted before a tool call so the
                            // compact 1-2 line answer stays crisp.
                            self.tangerine.reply.clear();
                        }
                    }
                    TangerineEvent::Chunk(text) => {
                        if !self.tangerine.warming && self.tangerine.streaming {
                            self.tangerine.tool = None;
                            self.tangerine.reply.push_str(&text);
                        }
                    }
                    TangerineEvent::Done { final_text, error } => {
                        self.tangerine.tool = None;
                        if self.tangerine.warming {
                            self.tangerine.warming = false;
                            trigger_pending = self.tangerine.pending_question.take();
                        } else if self.tangerine.streaming {
                            self.tangerine.streaming = false;
                            if self.tangerine.reply.trim().is_empty() {
                                if let Some(err) = error {
                                    self.tangerine.reply = format!("[error: {err}]");
                                } else if let Some(ft) = final_text {
                                    self.tangerine.reply = ft.trim().to_string();
                                }
                            } else if let Some(err) = error {
                                self.tangerine.reply.push_str(&format!(" [error: {err}]"));
                            }
                            self.tangerine.reply = compact_single_paragraph(&self.tangerine.reply);
                            record_note = true;
                        }
                    }
                    TangerineEvent::Dead => {
                        worker_dead = true;
                        break;
                    }
                }
            }
        }
        if record_note {
            self.record_tangerine_note();
        }
        if worker_dead {
            self.tangerine.worker = None;
            self.tangerine.warming = false;
            self.tangerine.tool = None;
            self.tangerine.warmed_file.clear();
            if self.tangerine.streaming {
                self.tangerine.streaming = false;
                if self.tangerine.reply.trim().is_empty() {
                    self.tangerine.reply = "[Tangerine worker exited]".into();
                }
            }
        }
        if let Some(q) = trigger_pending {
            self.dispatch_tangerine_question(q);
        }
        // Fallback single-turn receiver (used if no Claude CLI is configured).
        while let Ok(ev) = self.tangerine_rx.try_recv() {
            match ev {
                RunnerEvent::Chunk { text, .. } => {
                    self.tangerine.reply.push_str(&text);
                }
                RunnerEvent::PermissionRequest(req) => {
                    let _ = req.reply.send(PermissionDecision::Deny);
                }
                RunnerEvent::Finished {
                    final_text, error, ..
                } => {
                    self.tangerine.streaming = false;
                    self.tangerine.pid = None;
                    if self.tangerine.reply.trim().is_empty() {
                        if let Some(err) = error {
                            self.tangerine.reply = format!("[error: {err}]");
                        } else if let Some(ft) = final_text {
                            self.tangerine.reply = ft.trim().to_string();
                        }
                    } else if let Some(err) = error {
                        self.tangerine.reply.push_str(&format!(" [error: {err}]"));
                    }
                    self.tangerine.reply = compact_single_paragraph(&self.tangerine.reply);
                    self.record_tangerine_note();
                }
                _ => {}
            }
        }
    }

    pub(super) fn open_shell(&mut self) {
        if self.vim.is_some() {
            self.focus = Focus::Vim;
            self.say("Switched focus to open terminal pane (C-\\ t Tangerine · C-\\ Tab chat)");
            return;
        }
        self.open_thread = None;
        let size = (
            self.areas.main_msgs.height.saturating_sub(1).max(12),
            (self.areas.header.width * 64 / 100).max(52),
        );
        match VimSession::spawn_shell(size) {
            Ok(session) => {
                self.vim = Some(session);
                self.focus = Focus::Vim;
                let _ = self.ensure_tangerine_worker();
                self.say("Shell open (vi/vim auto-hooked) · C-\\ t Tangerine · C-\\ Tab chat · exit closes");
            }
            Err(e) => self.say(format!("Couldn't start shell: {e:#}")),
        }
    }

    pub(super) fn close_vim(&mut self) {
        self.cancel_tangerine();
        self.tangerine.worker = None;
        self.tangerine.warming = false;
        self.tangerine.warmed_file.clear();
        self.tangerine.pending_question = None;
        self.tangerine.open = false;
        self.vim = None;
        if matches!(self.focus, Focus::Vim | Focus::Tangerine) {
            self.focus = Focus::Main;
        }
    }

    pub(super) fn threads_blocked_by_vim(&mut self) -> bool {
        if self.vim.is_some() {
            self.say("Side threads are disabled while the shell pane is open (exit to close)");
            true
        } else {
            false
        }
    }

    pub(super) fn draw_vim_header(&mut self, f: &mut ratatui::Frame, area: Rect) {
        if area.height == 0 || area.width == 0 {
            return;
        }
        let focused = matches!(self.focus, Focus::Vim | Focus::Tangerine);
        let ctx_lbl = self
            .vim
            .as_ref()
            .map(VimSession::header_label)
            .unwrap_or_else(|| " sh".into());
        let style = if focused {
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        f.render_widget(Paragraph::new(ctx_lbl).style(style), area);
        let mut right_edge = area.right();
        if area.width >= 5 {
            let btn = Rect::new(right_edge - 3, area.y, 3, 1);
            let hovered = self.hover.is_some_and(|p| btn.contains(p));
            let bst = if hovered {
                Style::default()
                    .fg(Color::White)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            let buf = f.buffer_mut();
            for (i, ch) in " x ".chars().enumerate() {
                let mut s = [0u8; 4];
                buf[(btn.x + i as u16, btn.y)]
                    .set_symbol(ch.encode_utf8(&mut s))
                    .set_style(bst);
            }
            self.vim_close_hit = Some(btn);
            right_edge = right_edge.saturating_sub(4);
        }
        if area.width >= 22 {
            let lbl = if self.tangerine.warming {
                " ✦ reading… "
            } else {
                " ✦ Tangerine "
            };
            let lw = UnicodeWidthStr::width(lbl) as u16;
            if right_edge >= area.x + lw {
                let jbtn = Rect::new(right_edge - lw, area.y, lw, 1);
                let hovered = self.hover.is_some_and(|p| jbtn.contains(p));
                let jst = if self.tangerine.open || hovered {
                    Style::default()
                        .fg(Color::Black)
                        .bg(TANGERINE_COLOR)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(TANGERINE_COLOR).bg(Color::Indexed(236))
                };
                let buf = f.buffer_mut();
                let mut x = jbtn.x;
                for ch in lbl.chars() {
                    if x >= right_edge {
                        break;
                    }
                    let mut s = [0u8; 4];
                    buf[(x, jbtn.y)]
                        .set_symbol(ch.encode_utf8(&mut s))
                        .set_style(jst);
                    x = x.saturating_add(UnicodeWidthChar::width(ch).unwrap_or(1) as u16);
                }
                self.vim_tangerine_hit = Some(jbtn);
                right_edge = right_edge.saturating_sub(lw + 1);
            }
        }
        // Subtle failure indicator when the latest shell command exited non-zero.
        if let Some(v) = &self.vim
            && !v.vim_active()
            && let Some((rc, _)) = v.last_failed_exit()
        {
            let flbl = format!(" ✗ exit {rc} ");
            let fw = UnicodeWidthStr::width(flbl.as_str()) as u16;
            if right_edge >= area.x + fw + 8 {
                let fx = right_edge - fw;
                let fst = Style::default()
                    .fg(Color::White)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD);
                let buf = f.buffer_mut();
                let mut x = fx;
                for ch in flbl.chars() {
                    if x >= right_edge {
                        break;
                    }
                    let mut s = [0u8; 4];
                    buf[(x, area.y)]
                        .set_symbol(ch.encode_utf8(&mut s))
                        .set_style(fst);
                    x = x.saturating_add(UnicodeWidthChar::width(ch).unwrap_or(1) as u16);
                }
            }
        }
    }
}
