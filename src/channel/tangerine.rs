//! Tangerine: the inline pair-programmer panel and its warm worker.

use super::*;

pub(super) const TANGERINE_COLOR: Color = Color::Indexed(208);

#[derive(Debug, Clone)]
pub(super) struct TangerineNote {
    pub(super) loc: String,
    pub(super) question: String,
    pub(super) answer: String,
}

#[derive(Default)]
pub(super) struct TangerineState {
    pub(super) open: bool,
    pub(super) input: TextInput,
    pub(super) agent: String,
    pub(super) question: String,
    pub(super) reply: String,
    /// Connected Q&A trail from Tangerine across the Vim session, shared as
    /// background context with every model in `#tangent` (`@claude`, `@gemini`).
    pub(super) history: Vec<TangerineNote>,
    pub(super) streaming: bool,
    /// Active read-only tool call (e.g. `Read(README.md)`) while Tangerine answers.
    pub(super) tool: Option<String>,
    /// True while the background warm worker is silently reading a newly opened file.
    pub(super) warming: bool,
    /// Path of the file currently pre-loaded into the warm worker's context.
    pub(super) warmed_file: String,
    /// If the user asks a question while file warm-up is still finishing, run it
    /// immediately once warm-up completes.
    pub(super) pending_question: Option<String>,
    /// Persistent fast warm worker (`claude --model haiku --tools ""`).
    pub(super) worker: Option<TangerineWorker>,
    pub(super) pid: Option<u32>,
    pub(super) scroll_up: usize,
    /// Vim screen `(row, col)` captured when Tangerine opened so the modal stays
    /// anchored right next to the line you asked about.
    pub(super) anchor: (u16, u16),
    /// Last drawn modal rectangle, used for cursor placement & mouse clicks.
    pub(super) rect: Option<Rect>,
    /// Clickable `[→ main]` pill inside the Tangerine modal.
    pub(super) promote_hit: Option<Rect>,
    /// Input row Y inside `rect`.
    pub(super) input_y: u16,
}

impl ChannelApp {
    pub(super) fn record_tangerine_note(&mut self) {
        if self.tangerine.question.is_empty() || self.tangerine.reply.is_empty() {
            return;
        }
        let loc = self
            .vim
            .as_ref()
            .map(VimSession::short_location)
            .unwrap_or_else(|| "shell".into());
        self.tangerine.history.push(TangerineNote {
            loc,
            question: self.tangerine.question.clone(),
            answer: self.tangerine.reply.clone(),
        });
        if self.tangerine.history.len() > 10 {
            let excess = self.tangerine.history.len() - 10;
            self.tangerine.history.drain(..excess);
        }
    }

    pub(super) fn ensure_tangerine_worker(&mut self) -> bool {
        if self.tangerine.worker.is_some() {
            return true;
        }
        // Prefer any configured Claude member for the warm Haiku worker (~0.65s).
        let claude_member = self
            .state
            .members
            .values()
            .find(|m| m.kind == crate::config::MemberKind::Claude)
            .cloned();
        let Some(member) = claude_member else {
            return false;
        };
        match TangerineWorker::spawn(&member.command, "haiku") {
            Ok(w) => {
                self.tangerine.worker = Some(w);
                self.tangerine.agent = member.name;
                true
            }
            Err(_) => false,
        }
    }

    pub(super) fn warmup_tangerine_file(&mut self, ctx: &vim::EditorContext) {
        self.tangerine.warmed_file = ctx.file.clone();
        if !self.ensure_tangerine_worker() {
            return;
        }
        let Some(full) = ctx.read_full_file() else {
            return;
        };
        let prompt = format!(
            "You are Tangerine, a fast pair-programming whisper in a tiny hover bubble next to the user's Vim cursor.\n\
             Rules for every question: reply in 1-2 short sentences max (under 180 characters). Plain text only — NO markdown headings, NO bullet lists, NO file links, NO multi-paragraph essays.\n\
             The user just opened `{}` in Vim. Read the entire file below and reply only `OK`:\n\
             ```text\n{full}```",
            ctx.short_name()
        );
        if let Some(worker) = &mut self.tangerine.worker
            && worker.send_turn(&prompt).is_ok()
        {
            self.tangerine.warming = true;
        }
    }

    pub(super) fn editor_context_prefix(&mut self) -> String {
        let mut out = String::new();
        if let Some(v) = &mut self.vim {
            v.refresh_context();
            if v.vim_active()
                && let Some(ctx) = v.context()
            {
                out.push_str(&ctx.format_for_prompt());
                out.push('\n');
            } else {
                out.push_str(&v.format_shell_context());
                out.push('\n');
            }
        }
        if !self.tangerine.history.is_empty() {
            out.push_str("[Recent Tangerine Q&A from terminal/Vim session]\n");
            let start = self.tangerine.history.len().saturating_sub(6);
            for note in &self.tangerine.history[start..] {
                out.push_str(&format!(
                    "- ({}) Q: {} → A: {}\n",
                    note.loc, note.question, note.answer
                ));
            }
            out.push('\n');
        }
        out
    }

    pub(super) fn pick_tangerine_agent(&self) -> Option<String> {
        if let Some(m) = self
            .state
            .members
            .values()
            .find(|m| m.enabled && m.kind == crate::config::MemberKind::Claude)
        {
            return Some(m.name.clone());
        }
        self.state
            .active_members()
            .into_iter()
            .next()
            .map(|m| m.name.clone())
    }

    pub(super) fn open_tangerine(&mut self) {
        let Some(v) = &mut self.vim else {
            return self
                .say("Open a shell with /sh (vi/vim there is auto-hooked) to use Tangerine");
        };
        v.refresh_context();
        let new_anchor = v.cursor_position();
        // Starting Tangerine on a different line begins a fresh lookup so
        // earlier answers don't bleed into or confuse a new search.
        if !self.tangerine.streaming && new_anchor != self.tangerine.anchor {
            self.tangerine.question.clear();
            self.tangerine.reply.clear();
            self.tangerine.scroll_up = 0;
        }
        self.tangerine.anchor = new_anchor;
        if self.tangerine.agent.is_empty()
            || !self.state.members.contains_key(&self.tangerine.agent)
        {
            self.tangerine.agent = self.pick_tangerine_agent().unwrap_or_default();
        }
        self.tangerine.open = true;
        self.tangerine.scroll_up = 0;
        self.focus = Focus::Tangerine;
    }

    pub(super) fn cancel_tangerine(&mut self) {
        if let Some(pid) = self.tangerine.pid.take() {
            unsafe {
                libc::kill(pid as i32, libc::SIGTERM);
            }
        }
        if self.tangerine.streaming {
            self.tangerine.streaming = false;
            // Respawn the warm worker if we interrupted it mid-turn so stdin stays in sync.
            if self.tangerine.worker.is_some() {
                self.tangerine.worker = None;
                self.tangerine.warmed_file.clear();
            }
            if self.tangerine.reply.trim().is_empty() {
                self.tangerine.reply = "[cancelled]".into();
            }
        }
    }

    pub(super) fn submit_tangerine(&mut self) {
        let raw = self.tangerine.input.take();
        let q = raw.trim().to_string();
        if q.is_empty() {
            // Pressing Enter on empty input right after a failed shell command
            // immediately diagnoses the failure.
            if let Some(v) = &self.vim
                && !v.vim_active()
                && let Some((rc, cmd)) = v.last_failed_exit()
            {
                let auto_q = format!("Why did `{cmd}` fail (exit {rc}) and how do I fix it?");
                self.dispatch_tangerine_question(auto_q);
            }
            return;
        }
        if q == ">>" || q.eq_ignore_ascii_case("/main") || q.eq_ignore_ascii_case("/post") {
            self.promote_tangerine_to_main(None);
            return;
        }
        if let Some(rest) = q.strip_prefix(">>").map(str::trim) {
            self.promote_tangerine_to_main((!rest.is_empty()).then(|| rest.to_string()));
            return;
        }
        if self.tangerine.warming {
            self.tangerine.question = q.clone();
            self.tangerine.reply.clear();
            self.tangerine.streaming = true;
            self.tangerine.pending_question = Some(q);
            return;
        }
        self.dispatch_tangerine_question(q);
    }

    pub(super) fn dispatch_tangerine_question(&mut self, q: String) {
        self.cancel_tangerine();
        let mentions = self.state.resolve_mentions(&q, None);
        let explicit_non_claude = mentions.first().and_then(|name| {
            self.state
                .members
                .get(name)
                .filter(|m| m.kind != crate::config::MemberKind::Claude)
                .map(|m| m.name.clone())
        });

        self.tangerine.question = q.clone();
        self.tangerine.reply.clear();
        self.tangerine.tool = None;
        self.tangerine.scroll_up = 0;
        self.tangerine.streaming = true;

        // Fast path: persistent warm Haiku worker (already has full file cached when in Vim!).
        if explicit_non_claude.is_none() && self.ensure_tangerine_worker() {
            if let Some(v) = &mut self.vim {
                v.refresh_context();
            }
            let vim_active = self.vim.as_ref().is_some_and(VimSession::vim_active);
            let ctx = vim_active
                .then(|| self.vim.as_ref().and_then(|v| v.context()).cloned())
                .flatten();
            let prompt = if let Some(c) = ctx {
                if c.file == self.tangerine.warmed_file {
                    let start = c.snippet_start.max(1);
                    let window_lo = c.line.saturating_sub(5).max(start);
                    let window_hi = c.line.saturating_add(5);
                    let mut excerpt = String::new();
                    for (i, text) in c.snippet.lines().enumerate() {
                        let ln = start + i;
                        if ln >= window_lo && ln <= window_hi {
                            let mark = if ln == c.line { "→" } else { " " };
                            excerpt.push_str(&format!("{mark}{ln:>4} | {text}\n"));
                        }
                    }
                    let mod_tag = if c.modified { " [unsaved]" } else { "" };
                    format!(
                        "Focus on the current cursor snippet below, and connect it to earlier questions in this session when helpful.\n\
                         Cursor: {}:{}:{}{mod_tag}\n```text\n{excerpt}```\n\
                         Answer in 1-2 short plain-text sentences (under 180 chars, no bullets/headings/links): {q}",
                        c.short_name(),
                        c.line,
                        c.col
                    )
                } else {
                    let full = c.read_full_file().unwrap_or_default();
                    self.tangerine.warmed_file = c.file.clone();
                    format!(
                        "The user switched to `{}` (cursor line {}). Connect to earlier questions when helpful.\n\
                         ```text\n{full}```\n\
                         Answer in 1-2 short plain-text sentences (under 180 chars, no bullets/headings/links): {q}",
                        c.short_name(),
                        c.line
                    )
                }
            } else if let Some(v) = &self.vim {
                let shell_ctx = v.format_shell_context();
                format!(
                    "You are Tangerine, a fast terminal pair-programmer whispering in a tiny inline panel.\n\
                     Focus on the live terminal state below and connect to earlier questions when helpful.\n\
                     You have read-only Read/Glob/Grep tools — use them directly to read files in the user's cwd instead of asking the user to paste or open them.\n\
                     {shell_ctx}\n\
                     Answer in 1-2 short plain-text sentences (under 180 chars, no bullets/headings/links): {q}"
                )
            } else {
                format!(
                    "Connect to earlier questions in this session when helpful.\n\
                     Answer in 1-2 short plain-text sentences (under 180 chars, no bullets/headings/links): {q}"
                )
            };
            if let Some(worker) = &mut self.tangerine.worker
                && worker.send_turn(&prompt).is_ok()
            {
                return;
            }
            self.tangerine.worker = None;
            self.tangerine.warmed_file.clear();
        }

        // Fallback path (e.g. explicitly asked @agy or no Claude member configured).
        let target = explicit_non_claude
            .or_else(|| mentions.into_iter().next())
            .or_else(|| self.pick_tangerine_agent());
        let Some(agent_name) = target else {
            self.tangerine.streaming = false;
            self.tangerine.reply = "[no active agent available]".into();
            return;
        };
        let Some(member) = self.state.members.get(&agent_name).cloned() else {
            self.tangerine.streaming = false;
            return;
        };
        let fast_model = match member.kind {
            crate::config::MemberKind::Claude => "haiku".to_string(),
            crate::config::MemberKind::Gemini => "gemini-4-carbon-low".to_string(),
            crate::config::MemberKind::Chatgpt => String::new(),
        };
        let ctx_block = self.editor_context_prefix();
        let prompt = format!(
            "You are Tangerine, a concise pair-programmer in a tiny hover bubble next to Vim.\n\
             Reply in 1-2 short plain-text sentences max (under 180 chars). No headings, no bullet lists, no file links. Do NOT edit files or run commands.\n\n\
             {ctx_block}Question: {q}"
        );
        self.tangerine.agent = agent_name.clone();
        let spec = TurnSpec {
            channel_id: self.state.id.clone(),
            member: member.name.clone(),
            kind: member.kind,
            command: member.command,
            model: fast_model,
            session_id: None,
            fork_session: false,
            can_write: false,
            permission_policy: PermissionPolicy::AcceptEdits,
            always_allowed_tools: HashSet::new(),
            prompt,
            fresh_prompt: None,
            thread_root: Some(0),
            msg_id: 0,
            auto_hops: 0,
            cwd: Some(PathBuf::from(self.state.effective_cwd())),
            options: Default::default(),
            extra_args: Vec::new(),
        };
        match runner::spawn_turn(spec, self.tangerine_tx.clone()) {
            Ok(handle) => self.tangerine.pid = Some(handle.pid),
            Err(e) => {
                self.tangerine.streaming = false;
                self.tangerine.reply = format!("[failed to ask @{agent_name}: {e:#}]");
            }
        }
    }

    pub(super) fn promote_tangerine_to_main(&mut self, followup: Option<String>) {
        if self.tangerine.question.is_empty()
            && self.tangerine.reply.is_empty()
            && followup.is_none()
        {
            self.tangerine.open = false;
            self.focus = Focus::Main;
            return;
        }
        let loc = self
            .vim
            .as_ref()
            .map(|v| format!(" ({})", v.short_location()))
            .unwrap_or_default();
        if !self.tangerine.question.is_empty() {
            self.state.push_message(
                "you",
                format!("from Tangerine{loc}"),
                self.tangerine.question.clone(),
                None,
                false,
                false,
            );
        }
        if !self.tangerine.reply.is_empty() {
            let author = if self.tangerine.agent.is_empty() {
                "system".to_string()
            } else {
                self.tangerine.agent.clone()
            };
            self.state.push_message(
                author,
                format!("Tangerine{loc}"),
                self.tangerine.reply.clone(),
                None,
                false,
                false,
            );
        }
        self.save();
        self.tangerine.question.clear();
        self.tangerine.reply.clear();
        self.tangerine.scroll_up = 0;
        self.tangerine.open = false;
        self.focus = Focus::Main;
        if let Some(msg) = followup {
            self.say("Moved Tangerine note into #tangent");
            self.send_user_message(&msg, None, false);
        } else {
            self.say("Moved Tangerine note into #tangent — continue talking there");
        }
    }

    /// Renders the Vim screen with Tangerine inserted inline directly below the
    /// cursor line, pushing the lower Vim lines down so no code below the cursor
    /// is covered up.
    pub(super) fn draw_vim_with_inline_tangerine(&mut self, f: &mut ratatui::Frame, vb: Rect) {
        if vb.width < 12 || vb.height < 5 {
            if let Some(v) = &self.vim {
                screen::draw_screen(v.screen(), vb, f.buffer_mut());
            }
            return;
        }
        let content_w = vb.width.saturating_sub(3).max(1) as usize;
        let spin = SPINNER[self.spinner_tick % SPINNER.len()];

        let mut body_lines: Vec<Line<'static>> = Vec::new();
        if self.tangerine.streaming && self.tangerine.reply.is_empty() {
            let phase = if self.tangerine.warming {
                format!("{spin} reading file…")
            } else if let Some(t) = &self.tangerine.tool {
                format!("{spin} {t}…")
            } else {
                format!("{spin} thinking…")
            };
            body_lines.push(Line::from(Span::styled(
                phase,
                Style::default().fg(TANGERINE_COLOR),
            )));
        } else if !self.tangerine.reply.is_empty() {
            for wrapped in wrap_text(&self.tangerine.reply, content_w) {
                body_lines.push(Line::from(Span::styled(
                    wrapped,
                    Style::default().fg(Color::White),
                )));
            }
            if self.tangerine.streaming {
                body_lines.push(Line::from(Span::styled(
                    spin.to_string(),
                    Style::default().fg(TANGERINE_COLOR),
                )));
            }
        } else {
            let hint = if self.tangerine.warming {
                format!("{spin} reading file… ask away")
            } else if let Some(v) = &self.vim
                && !v.vim_active()
                && let Some((rc, _)) = v.last_failed_exit()
            {
                format!("Enter: explain exit {rc} · or ask anything · >> to #tangent · Esc closes")
            } else {
                "Ask a quick question · >> to move to #tangent · Esc closes".into()
            };
            body_lines.push(Line::from(Span::styled(
                truncate_chars(&hint, content_w),
                Style::default().fg(Color::DarkGray),
            )));
        }

        // Inline band height: top rule (1) + 1..=3 answer lines + input (1) + bottom rule (1).
        let body_h = (body_lines.len() as u16).clamp(1, 3);
        let panel_h = (body_h + 3).min(vb.height.saturating_sub(1).max(4));
        let anchor_row = self.tangerine.anchor.0.min(vb.height.saturating_sub(1));

        let (src_top, top_h, panel_y, bot_y, bot_h, src_bot) =
            if anchor_row + 1 + panel_h <= vb.height {
                let th = anchor_row + 1;
                let py = vb.y + th;
                let by = py + panel_h;
                let bh = vb.bottom().saturating_sub(by);
                (0u16, th, py, by, bh, anchor_row + 1)
            } else {
                let th = vb.height.saturating_sub(panel_h).max(1);
                let st = (anchor_row + 1).saturating_sub(th);
                let py = vb.y + th;
                let by = py + panel_h;
                let bh = vb.bottom().saturating_sub(by);
                (st, th, py, by, bh, anchor_row + 1)
            };

        let buf = f.buffer_mut();
        if let Some(v) = &self.vim {
            let top_rect = Rect::new(vb.x, vb.y, vb.width, top_h);
            screen::draw_screen_rows(v.screen(), src_top, top_rect, buf);
            if bot_h > 0 {
                let bot_rect = Rect::new(vb.x, bot_y, vb.width, bot_h);
                screen::draw_screen_rows(v.screen(), src_bot, bot_rect, buf);
            }
        }

        let rect = Rect::new(vb.x, panel_y, vb.width, panel_h);
        self.tangerine.rect = Some(rect);
        let bg = Color::Indexed(233);
        let loc = self
            .vim
            .as_ref()
            .map(|v| format!(" · {}", v.short_location()))
            .unwrap_or_default();

        // Top hairline with inline Tangerine title.
        let title_str = format!(" ✦ Tangerine{loc} ");
        let tw = UnicodeWidthStr::width(title_str.as_str());
        let left_rule = "──";
        let right_n = (vb.width as usize).saturating_sub(2 + tw);
        let top_line = Line::from(vec![
            Span::styled(left_rule, Style::default().fg(TANGERINE_COLOR)),
            Span::styled(
                title_str,
                Style::default()
                    .fg(TANGERINE_COLOR)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("─".repeat(right_n), Style::default().fg(TANGERINE_COLOR)),
        ]);
        Paragraph::new(top_line).render_into(Rect::new(rect.x, rect.y, rect.width, 1), buf);

        // Answer rows (1..=3 lines) with tangerine left rail + dark tint.
        let avail_body = panel_h.saturating_sub(3) as usize;
        let max_scroll = body_lines.len().saturating_sub(avail_body);
        let scroll_up = self.tangerine.scroll_up.min(max_scroll);
        self.tangerine.scroll_up = scroll_up;
        let top_idx = max_scroll.saturating_sub(scroll_up);
        let visible_body: Vec<Line<'static>> = body_lines
            .into_iter()
            .skip(top_idx)
            .take(avail_body)
            .collect();
        for i in 0..avail_body {
            let y = rect.y + 1 + i as u16;
            for x in rect.x..rect.right() {
                buf[(x, y)].set_bg(bg);
            }
            buf[(rect.x, y)]
                .set_symbol("▎")
                .set_style(Style::default().fg(TANGERINE_COLOR).bg(bg));
            if let Some(line) = visible_body.get(i) {
                Paragraph::new(line.clone())
                    .style(Style::default().bg(bg))
                    .render_into(
                        Rect::new(rect.x + 2, y, rect.width.saturating_sub(2), 1),
                        buf,
                    );
            }
        }

        // Input row inside inline panel.
        let input_y = rect.y + 1 + avail_body as u16;
        self.tangerine.input_y = input_y;
        for x in rect.x..rect.right() {
            buf[(x, input_y)].set_bg(bg);
        }
        buf[(rect.x, input_y)]
            .set_symbol("▎")
            .set_style(Style::default().fg(TANGERINE_COLOR).bg(bg));
        let to_main = self.tangerine.input.text.trim_start().starts_with(">>");
        let (prompt_lbl, prompt_col) = if to_main {
            ("→ main > ", Color::Green)
        } else {
            ("✦ > ", TANGERINE_COLOR)
        };
        Paragraph::new(Line::from(vec![
            Span::styled(
                prompt_lbl,
                Style::default()
                    .fg(prompt_col)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(self.tangerine.input.text.clone(), Style::default().bg(bg)),
        ]))
        .style(Style::default().bg(bg))
        .render_into(
            Rect::new(rect.x + 2, input_y, rect.width.saturating_sub(2), 1),
            buf,
        );

        // Right-aligned clickable ` → main (>>) ` pill once there is a note.
        if (!self.tangerine.reply.is_empty() || !self.tangerine.question.is_empty())
            && rect.width >= 26
        {
            let pill = " → main (>>) ";
            let pw = UnicodeWidthStr::width(pill) as u16;
            let px = rect.right().saturating_sub(pw + 1);
            let prect = Rect::new(px, input_y, pw, 1);
            let hovered = self.hover.is_some_and(|p| prect.contains(p));
            let pst = if hovered {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::Black)
                    .bg(TANGERINE_COLOR)
                    .add_modifier(Modifier::BOLD)
            };
            let mut cur_x = px;
            for ch in pill.chars() {
                if cur_x >= rect.right() {
                    break;
                }
                let mut s = [0u8; 4];
                buf[(cur_x, input_y)]
                    .set_symbol(ch.encode_utf8(&mut s))
                    .set_style(pst);
                cur_x = cur_x.saturating_add(UnicodeWidthChar::width(ch).unwrap_or(1) as u16);
            }
            self.tangerine.promote_hit = Some(prect);
        }

        // Bottom hairline separating Tangerine from the pushed-down Vim lines below.
        let bot_rule_y = rect.bottom().saturating_sub(1);
        if bot_rule_y > input_y {
            Paragraph::new(Line::from(Span::styled(
                "─".repeat(rect.width as usize),
                Style::default().fg(TANGERINE_COLOR),
            )))
            .render_into(Rect::new(rect.x, bot_rule_y, rect.width, 1), buf);
        }
    }
}
