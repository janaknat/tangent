//! Frame layout, the status bar, help overlay and cursor placement.

use super::*;

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct LayoutAreas {
    pub(super) header: Rect,
    pub(super) sidebar: Option<Rect>,
    pub(super) sidebar_divider: Option<Rect>,
    pub(super) main_msgs: Rect,
    pub(super) main_input: Rect,
    pub(super) thread_header: Option<Rect>,
    pub(super) thread_msgs: Option<Rect>,
    pub(super) thread_input: Option<Rect>,
    pub(super) thread_footer: Option<Rect>,
    pub(super) divider: Option<Rect>,
    pub(super) status: Rect,
}

/// Focus-weighted Main ↔ Thread split: ~65% to the focused pane and ~35% to
/// the unfocused pane, keeping side-by-side usable down to 96 columns even
/// while the vertical sidebar stays open.
pub(super) fn split_main_thread_widths(body_width: u16, thread_focused: bool) -> (u16, u16) {
    let secondary = (body_width * 35 / 100)
        .max(32)
        .min(body_width.saturating_sub(36));
    let primary = body_width.saturating_sub(secondary + 1);
    if thread_focused {
        (secondary, primary)
    } else {
        (primary, secondary)
    }
}

pub(super) fn compute_layout(
    area: Rect,
    has_thread: bool,
    thread_focused: bool,
    main_text_rows: u16,
    thread_text_rows: u16,
) -> LayoutAreas {
    let header = Rect::new(area.x, area.y, area.width, 1.min(area.height));
    let status = Rect::new(
        area.x,
        area.bottom().saturating_sub(1),
        area.width,
        1.min(area.height),
    );
    let body_y = area.y + header.height;
    let body_h = area.height.saturating_sub(header.height + status.height);
    let body = Rect::new(area.x, body_y, area.width, body_h);
    let mrows = main_text_rows.clamp(1, 8);
    let trows = thread_text_rows.clamp(1, 8);

    if !has_thread {
        let max_in = body.height.saturating_sub(2).max(2).min(body.height);
        let input_h = (mrows + 1).min(max_in);
        let msgs_h = body.height.saturating_sub(input_h);
        return LayoutAreas {
            header,
            main_msgs: Rect::new(body.x, body.y, body.width, msgs_h),
            main_input: Rect::new(body.x, body.y + msgs_h, body.width, input_h),
            status,
            ..Default::default()
        };
    }

    if body.width >= 96 {
        let (main_w, thread_w) = split_main_thread_widths(body.width, thread_focused);
        let main_col = Rect::new(body.x, body.y, main_w, body.height);
        let divider = Rect::new(body.x + main_w, body.y, 1, body.height);
        let thread_col = Rect::new(body.x + main_w + 1, body.y, thread_w, body.height);

        // The thread column ends in a one-row footer. Leave a matching blank
        // row under main's input so both input boxes share a bottom line.
        let tf = if body.height > 5 { 1 } else { 0 };
        let main_avail = main_col.height.saturating_sub(tf);
        let max_main_in = main_avail.saturating_sub(2).max(2).min(main_avail);
        let main_in_h = (mrows + 1).min(max_main_in);
        let main_msgs = Rect::new(
            main_col.x,
            main_col.y,
            main_col.width,
            main_avail.saturating_sub(main_in_h),
        );
        let main_input = Rect::new(main_col.x, main_msgs.bottom(), main_col.width, main_in_h);

        let th = 1.min(thread_col.height);
        let avail_t = thread_col.height.saturating_sub(th + tf);
        let max_tin = avail_t.saturating_sub(3).max(2).min(avail_t);
        let tin = (trows + 1).min(max_tin);
        let tmsgs_h = avail_t.saturating_sub(tin);
        let thread_header = Rect::new(thread_col.x, thread_col.y, thread_col.width, th);
        let thread_msgs = Rect::new(
            thread_col.x,
            thread_header.bottom(),
            thread_col.width,
            tmsgs_h,
        );
        let thread_input = Rect::new(thread_col.x, thread_msgs.bottom(), thread_col.width, tin);
        let thread_footer =
            (tf > 0).then(|| Rect::new(thread_col.x, thread_input.bottom(), thread_col.width, tf));

        LayoutAreas {
            header,
            main_msgs,
            main_input,
            thread_header: Some(thread_header),
            thread_msgs: Some(thread_msgs),
            thread_input: Some(thread_input),
            thread_footer,
            divider: Some(divider),
            status,
            ..Default::default()
        }
    } else {
        let thread_h = (body.height * 45 / 100)
            .max(6)
            .min(body.height.saturating_sub(6));
        let main_h = body.height.saturating_sub(thread_h);
        let main_row = Rect::new(body.x, body.y, body.width, main_h);
        let thread_row = Rect::new(body.x, body.y + main_h, body.width, thread_h);

        let max_main_in = main_row
            .height
            .saturating_sub(2)
            .max(2)
            .min(main_row.height);
        let main_in_h = (mrows + 1).min(max_main_in);
        let main_msgs = Rect::new(
            main_row.x,
            main_row.y,
            main_row.width,
            main_row.height.saturating_sub(main_in_h),
        );
        let main_input = Rect::new(main_row.x, main_msgs.bottom(), main_row.width, main_in_h);

        let th = 1.min(thread_row.height);
        let tf = if thread_row.height > 4 { 1 } else { 0 };
        let avail_t = thread_row.height.saturating_sub(th + tf);
        let max_tin = avail_t.saturating_sub(2).max(2).min(avail_t);
        let tin = (trows + 1).min(max_tin);
        let tmsgs_h = avail_t.saturating_sub(tin);
        let thread_header = Rect::new(thread_row.x, thread_row.y, thread_row.width, th);
        let thread_msgs = Rect::new(
            thread_row.x,
            thread_header.bottom(),
            thread_row.width,
            tmsgs_h,
        );
        let thread_input = Rect::new(thread_row.x, thread_msgs.bottom(), thread_row.width, tin);
        let thread_footer =
            (tf > 0).then(|| Rect::new(thread_row.x, thread_input.bottom(), thread_row.width, tf));

        LayoutAreas {
            header,
            main_msgs,
            main_input,
            thread_header: Some(thread_header),
            thread_msgs: Some(thread_msgs),
            thread_input: Some(thread_input),
            thread_footer,
            divider: None,
            status,
            ..Default::default()
        }
    }
}

/// The colour that identifies `name` everywhere it shows up: header pill,
/// name, rail, spinners, tool rows, running agents in the footer and `@mentions`.
/// Status colours (✓ green, ✗ red) stay fixed regardless of who acted.
pub(super) fn member_color(state: &ChannelState, name: &str) -> Color {
    match name {
        "you" => Color::Indexed(75),
        "system" => Color::DarkGray,
        "tangent" => Color::Cyan,
        "claude" => Color::Yellow,
        "gemini" | "agy" => Color::Cyan,
        "chatgpt" | "codex" => Color::Indexed(114),
        _ => {
            // Give dynamically added instances (e.g. `@ramanujan`, `@youyou`) a
            // distinct color from the default `@claude`/`@gemini` seats.
            const PALETTE: &[Color] = &[
                Color::Magenta,
                Color::Green,
                Color::LightBlue,
                Color::LightMagenta,
                Color::LightGreen,
                Color::LightYellow,
                Color::LightCyan,
            ];
            if state.members.contains_key(name) {
                let hash = name.bytes().fold(0usize, |acc, b| {
                    acc.wrapping_mul(31).wrapping_add(b as usize)
                });
                PALETTE[hash % PALETTE.len()]
            } else {
                Color::Green
            }
        }
    }
}

pub(super) fn truncate_chars(s: &str, max: usize) -> String {
    let mut it = s.chars();
    let head: String = it.by_ref().take(max).collect();
    if it.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

pub(super) fn fmt_dur_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        let secs = ms as f64 / 1000.0;
        if secs < 10.0 {
            format!("{secs:.1}s")
        } else {
            format!("{}s", secs.round() as u64)
        }
    }
}

pub(super) trait RenderInto {
    fn render_into(self, area: Rect, buf: &mut ratatui::buffer::Buffer);
}

impl<'a> RenderInto for Paragraph<'a> {
    fn render_into(self, area: Rect, buf: &mut ratatui::buffer::Buffer) {
        use ratatui::widgets::Widget;
        self.render(area, buf);
    }
}

impl ChannelApp {
    pub(super) fn sidebar_visible(&self, term_width: u16) -> bool {
        if term_width < 90 {
            return false;
        }
        match self.sidebar_override {
            Some(v) => v,
            None => self.open_order.len() > 1,
        }
    }

    pub(super) fn toggle_sidebar(&mut self) {
        let cur = self.sidebar_visible(self.areas.header.width.max(120));
        self.sidebar_override = Some(!cur);
        self.save_workspace();
        self.say(if !cur {
            "Sidebar shown (C-\\ b to hide)"
        } else {
            "Sidebar hidden (C-\\ b to show)"
        });
    }

    pub(super) fn draw(&mut self, f: &mut ratatui::Frame) {
        let area = f.area();
        let has_thread = self.open_thread.is_some();
        let show_sidebar = self.sidebar_visible(area.width);
        let thread_focused = has_thread
            && (self.focus == Focus::Thread
                || (self.focus == Focus::Dispatch && self.dispatch_prev_focus == Focus::Thread));

        // Keep the vertical sidebar open alongside Main and Thread so
        // multi-channel status stays glanceable at all times.
        let inner_area = if show_sidebar {
            let rx = SIDEBAR_WIDTH + 1;
            Rect::new(
                area.x + rx,
                area.y,
                area.width.saturating_sub(rx),
                area.height,
            )
        } else {
            area
        };

        let (main_w, thread_w) = if has_thread && inner_area.width >= 96 {
            split_main_thread_widths(inner_area.width, thread_focused)
        } else {
            (inner_area.width, inner_area.width)
        };
        let (_, mprompt_w) = self.main_prompt_spans();
        let (mwrapped, _, _) = wrap_input_lines(
            mprompt_w,
            &self.main_input.text,
            self.main_input.cursor,
            main_w as usize,
        );
        let (twrapped, _, _) = wrap_input_lines(
            3,
            &self.thread_input.text,
            self.thread_input.cursor,
            thread_w as usize,
        );
        self.areas = compute_layout(
            inner_area,
            has_thread,
            thread_focused,
            mwrapped.len() as u16,
            twrapped.len() as u16,
        );
        self.areas.header = Rect::new(area.x, area.y, area.width, 1.min(area.height));
        self.areas.status = Rect::new(
            area.x,
            area.bottom().saturating_sub(1),
            area.width,
            1.min(area.height),
        );
        if show_sidebar {
            let body_y = area.y + self.areas.header.height;
            let body_h = area
                .height
                .saturating_sub(self.areas.header.height + self.areas.status.height);
            self.areas.sidebar = Some(Rect::new(area.x, body_y, SIDEBAR_WIDTH, body_h));
            self.areas.sidebar_divider = Some(Rect::new(area.x + SIDEBAR_WIDTH, body_y, 1, body_h));
        }
        self.msg_action_hits.clear();
        self.msg_action_menu_hits.clear();
        self.trace_hits.clear();
        self.header_hits.clear();
        self.running_hits.clear();
        self.usage.rect = None;
        self.usage.refresh_hit = None;
        self.usage.close_hit = None;
        self.chan_pill_hit = None;
        self.dnd_hit = None;
        self.dispatch_badge_hit = None;
        self.sidebar_chan_hits.clear();
        self.sidebar_thread_hits.clear();
        self.dispatch_hits.clear();
        self.switcher.hits.clear();
        self.thread_switcher.hits.clear();
        self.thread_post_hit = None;
        self.thread_close_hit = None;
        self.checkbox_hit = None;
        self.mention_hits.clear();
        self.slash_hits.clear();
        self.perm_hits.clear();
        self.perm_inspect_hit = None;
        self.question_hits.clear();
        self.inline_prompt_rect = None;
        self.prompt_target_hit = None;
        self.prompt_effort_hit = None;
        self.trust_hits.clear();
        self.target_picker_hits.clear();
        self.pane_filter_picker_hits.clear();
        // Forget an Esc-dismissal once the cursor leaves that `@token`.
        if let Some((focus, at)) = self.mention_dismissed {
            let input = match focus {
                Focus::Main => Some(&self.main_input),
                Focus::Thread => Some(&self.thread_input),
                Focus::Dispatch => None,
            };
            if focus != self.focus || input.and_then(mention_query).map(|(a, _)| a) != Some(at) {
                self.mention_dismissed = None;
            }
        }

        let has_perm = !self.perm_queue.is_empty();
        let perm_in_thread = self
            .perm_queue
            .front()
            .is_some_and(|r| r.thread_root.is_some() && r.thread_root == self.open_thread);
        let question_in_thread = !has_perm
            && self
                .question_queue
                .front()
                .is_some_and(|r| r.thread_root.is_some() && r.thread_root == self.open_thread);
        let inline_in_thread = if has_perm {
            perm_in_thread
        } else {
            question_in_thread
        };
        let prompt_w = if inline_in_thread {
            self.areas
                .thread_msgs
                .map_or(self.areas.main_msgs.width, |t| t.width)
        } else {
            self.areas.main_msgs.width
        };
        let inline_h = if has_perm {
            self.inline_permission_height(prompt_w)
        } else {
            self.inline_question_height(prompt_w)
        };

        let (main_msgs_area, main_perm_area) = if inline_h > 0 && !inline_in_thread {
            let m = self.areas.main_msgs;
            let total_h = m.height + self.areas.main_input.height;
            let max_h = (total_h * 65 / 100)
                .max(8)
                .min(total_h.saturating_sub(3).max(4))
                .min(total_h);
            let ph = inline_h.min(max_h);
            let mh = total_h.saturating_sub(ph);
            let pa = Rect::new(m.x, m.y + mh, m.width, ph);
            self.inline_prompt_rect = Some(pa);
            (Rect::new(m.x, m.y, m.width, mh), Some(pa))
        } else {
            (self.areas.main_msgs, None)
        };

        self.draw_header(f, self.areas.header);
        if let Some(sb) = self.areas.sidebar {
            self.draw_sidebar(f, sb);
        }
        let divider_fg = if self.dnd {
            Color::Red
        } else {
            Color::DarkGray
        };
        if let Some(sd) = self.areas.sidebar_divider {
            let buf = f.buffer_mut();
            for y in sd.y..sd.bottom() {
                buf[(sd.x, y)]
                    .set_symbol("│")
                    .set_style(Style::default().fg(divider_fg));
            }
        }
        if self.agent_panes.is_empty() {
            self.draw_main_messages(f, main_msgs_area);
        } else {
            self.draw_agent_panes(f, main_msgs_area);
        }
        if let Some(pa) = main_perm_area {
            if has_perm {
                self.draw_inline_permission(f, pa);
            } else {
                self.draw_inline_question(f, pa);
            }
        } else {
            self.draw_main_input(f, self.areas.main_input);
        }

        if let Some(d) = self.areas.divider {
            let buf = f.buffer_mut();
            for y in d.y..d.bottom() {
                buf[(d.x, y)]
                    .set_symbol("│")
                    .set_style(Style::default().fg(divider_fg));
            }
        }
        if let Some(root_id) = self.open_thread {
            if let Some(h) = self.areas.thread_header {
                self.draw_thread_header(f, h);
            }
            if let Some(m) = self.areas.thread_msgs {
                let (t_msgs_area, t_perm_area) = if inline_h > 0 && inline_in_thread {
                    let in_h = self.areas.thread_input.map_or(0, |r| r.height);
                    let ft_h = self.areas.thread_footer.map_or(0, |r| r.height);
                    let total_h = m.height + in_h + ft_h;
                    let max_h = (total_h * 65 / 100)
                        .max(8)
                        .min(total_h.saturating_sub(3).max(4))
                        .min(total_h);
                    let ph = inline_h.min(max_h);
                    let mh = total_h.saturating_sub(ph);
                    let pa = Rect::new(m.x, m.y + mh, m.width, ph);
                    self.inline_prompt_rect = Some(pa);
                    (Rect::new(m.x, m.y, m.width, mh), Some(pa))
                } else {
                    (m, None)
                };
                self.draw_thread_messages(f, t_msgs_area, root_id);
                if let Some(pa) = t_perm_area {
                    if has_perm {
                        self.draw_inline_permission(f, pa);
                    } else {
                        self.draw_inline_question(f, pa);
                    }
                } else {
                    if let Some(i) = self.areas.thread_input {
                        self.draw_thread_input(f, i);
                    }
                    if let Some(ft) = self.areas.thread_footer {
                        self.draw_thread_footer(f, ft);
                    }
                }
            }
        }
        self.draw_status(f, self.areas.status);
        if self.help {
            self.draw_help(f, area);
        } else if self.away_summary.is_some() {
            self.draw_away_summary(f, area);
        } else if self.mode_picker.is_some() {
            self.draw_mode_picker(f, area);
        } else if self.target_picker.is_some() {
            self.draw_target_picker(f, area);
        } else if self.pane_filter_picker.is_some() {
            self.draw_pane_filter_picker(f, area);
        } else if self.msg_action_menu.is_some() {
            self.draw_msg_action_menu(f, area);
        } else if self.effort.open {
            self.draw_effort_picker(f, area);
        } else if self.usage.open {
            self.draw_usage_modal(f, area);
        } else if self.switcher.open {
            self.draw_channel_switcher(f, area);
        } else if self.focus == Focus::Dispatch {
            self.draw_dispatch_modal(f, area);
        } else if self.thread_switcher.open {
            self.draw_thread_list(f, area);
        } else if self.trust_card_open() {
            self.draw_trust_card(f, area);
        } else {
            if !self.dnd {
                self.draw_dispatch_toast(f, area);
            }
            if self.perm_queue.is_empty() && self.question_queue.is_empty() {
                if self.slash_popup().is_some() {
                    self.draw_slash_popup(f, area);
                } else {
                    self.draw_mention_popup(f, area);
                }
                self.place_cursor(f);
            }
        }
    }

    /// Who is running, shortened to fit `area`. One agent shows what it's doing;
    /// several show only name and time, so their click targets stay put.
    /// Key hints go first when space runs out, then agents collapse into `+N`,
    /// and a very narrow footer just counts them.
    fn running_footer(&mut self, area: Rect, tools_tag: &str) -> Line<'static> {
        const SEP: &str = " · ";
        let width = |s: &str| UnicodeWidthStr::width(s);
        let solo = self.running.len() == 1;
        let policy_is_yolo = matches!(
            self.state.permission_policy,
            PermissionPolicy::Yolo | PermissionPolicy::YoloAll
        );
        // `(name, label, warning)` per agent.
        let chips: Vec<(String, String, &str)> = self
            .running
            .iter()
            .map(|(name, r)| {
                let phase = match &r.tool {
                    _ if !solo => String::new(),
                    _ if r.compacting => ": compacting".into(),
                    Some(t) => format!(": {}", tool_verb(t, false).0),
                    None if r.thinking => ": thinking".into(),
                    None => String::new(),
                };
                let mut label = format!("@{name}{phase} {}s", r.started.elapsed().as_secs());
                if r.compacting && !solo {
                    label.push_str(" compacting");
                }
                if let Some(root) = r.thread_root {
                    label.push_str(&format!(" thread #{root}"));
                }
                let warning = if r.bypass_launched && !policy_is_yolo {
                    " [yolo]"
                } else {
                    ""
                };
                (name.clone(), label, warning)
            })
            .collect();

        let mut spans = vec![Span::raw(" ")];
        let mut x = 1usize;
        if let Some(b) = self.state.barriers.first() {
            let done = b.completed.len() + b.failed.len();
            let text = format!("{} {done}/{}{SEP}", b.label, b.expected.len());
            x += width(&text);
            spans.push(Span::styled(
                text,
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ));
        }

        let max = area.width as usize;
        let rest = |shown: usize| match chips.len() - shown {
            0 => String::new(),
            n if shown == 0 => format!("{n} running"),
            n => format!("{SEP}+{n}"),
        };
        let chips_w = |shown: usize| {
            let text: usize = chips[..shown]
                .iter()
                .map(|(_, label, warning)| width(label) + width(warning))
                .sum();
            text + width(SEP) * (shown - 1) + width(&rest(shown))
        };
        let shown = (1..=chips.len())
            .rev()
            .find(|&n| x + chips_w(n) <= max)
            .unwrap_or(usize::from(solo));

        for (i, (name, label, warning)) in chips[..shown].iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw(SEP));
                x += width(SEP);
            }
            let w = (width(label) + width(warning)).min(max.saturating_sub(x));
            let rect = Rect::new(area.x + x as u16, area.y, w as u16, 1);
            x += w;
            let mut style = Style::default().fg(member_color(&self.state, name));
            if self.hover.is_some_and(|p| rect.contains(p)) {
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            spans.push(Span::styled(label.clone(), style));
            if !warning.is_empty() {
                spans.push(Span::styled(
                    *warning,
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                ));
            }
            self.running_hits.push((rect, name.clone()));
        }
        let dim = Style::default().fg(Color::DarkGray);
        let rest = rest(shown);
        x += width(&rest);
        spans.push(Span::styled(rest, dim));

        let esc = format!("{SEP}Esc stops");
        let steer = match self.keys.send_immediately_label.as_str() {
            "" => String::new(),
            key => format!("{SEP}{key} send immediately"),
        };
        let hint = [
            format!("{steer}{esc}{tools_tag}"),
            format!("{steer}{esc}"),
            esc,
        ]
        .into_iter()
        .find(|hint| x + width(hint) <= max);
        spans.extend(hint.map(|hint| Span::styled(hint, dim)));
        Line::from(spans)
    }

    pub(super) fn draw_status(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let mode_key_suffix = if self.keys.cycle_mode_label.is_empty() {
            String::new()
        } else {
            format!(" ({})", self.keys.cycle_mode_label)
        };
        let (mode_name, mode_style) = match self.state.permission_policy {
            PermissionPolicy::AcceptEdits => ("accept-edits", Style::default().fg(Color::Gray)),
            PermissionPolicy::Auto => (
                "auto",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            PermissionPolicy::Yolo => (
                "yolo (writer only)",
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            ),
            PermissionPolicy::YoloAll => (
                "yolo (all)",
                Style::default()
                    .fg(Color::LightRed)
                    .add_modifier(Modifier::BOLD),
            ),
        };
        // Reserve width for the longest mode label ("yolo (writer only)") on
        // full-width footers so cycling modes never shifts the text around it.
        // On very narrow terminals (compact branch), skip trailing padding so
        // the left status text keeps more room.
        let mode_raw = format!("mode: {mode_name}{mode_key_suffix}");
        let mode_slot_w = UnicodeWidthStr::width("mode: yolo (writer only)")
            + UnicodeWidthStr::width(mode_key_suffix.as_str())
            + 1;
        let mode_pad = mode_slot_w.saturating_sub(UnicodeWidthStr::width(mode_raw.as_str()));
        let mode_label = format!("{mode_raw}{}", " ".repeat(mode_pad));
        let mode_w = mode_slot_w as u16;
        let compact_mode_label = format!("{mode_raw} ");
        let compact_mode_w = UnicodeWidthStr::width(compact_mode_label.as_str()) as u16;

        let dnd_lbl = " DND ";
        let dnd_badge_w = UnicodeWidthStr::width(dnd_lbl) as u16;
        let dnd_w: u16 = if self.dnd { 1 + dnd_badge_w } else { 0 };
        let full_right_w = dnd_w + 1 + mode_w;
        let compact_right_w = dnd_w + 1 + compact_mode_w;
        let left_w = if area.width >= full_right_w + 40 {
            area.width - full_right_w
        } else if area.width > compact_right_w + 8 {
            area.width - compact_right_w
        } else {
            area.width
        };

        let tools_tag = if self.tools_expanded {
            " [trace: full]"
        } else {
            ""
        };
        let (text, style): (Line<'static>, Style) = if let Some(prompt) = self.leave_prompt {
            let mut spans = Vec::new();
            let running = self.total_running_turns();
            match prompt {
                LeavePrompt::QuitOrDetach => {
                    let head = if running > 0 {
                        format!(" {running} running — ")
                    } else {
                        " Leave: ".into()
                    };
                    spans.push(Span::styled(
                        head,
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ));
                    if self.daemon_mode {
                        spans.push(Span::styled(
                            "[d] ",
                            Style::default()
                                .fg(Color::Cyan)
                                .add_modifier(Modifier::BOLD),
                        ));
                        spans.push(Span::styled("detach  ", Style::default().fg(Color::White)));
                    }
                    spans.push(Span::styled(
                        "[q] ",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ));
                    spans.push(Span::styled(
                        if running > 0 {
                            "stop & quit  "
                        } else {
                            "quit  "
                        },
                        Style::default().fg(Color::White),
                    ));
                    spans.push(Span::styled(
                        "· Esc cancel",
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                LeavePrompt::DoneLastChannel => {
                    spans.push(Span::styled(
                        " Archive: ",
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ));
                    spans.push(Span::styled(
                        "[n] ",
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ));
                    spans.push(Span::styled("new  ", Style::default().fg(Color::White)));
                    if self.daemon_mode {
                        spans.push(Span::styled(
                            "[d] ",
                            Style::default()
                                .fg(Color::Cyan)
                                .add_modifier(Modifier::BOLD),
                        ));
                        spans.push(Span::styled("detach  ", Style::default().fg(Color::White)));
                    }
                    spans.push(Span::styled(
                        "[q] ",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ));
                    spans.push(Span::styled("quit  ", Style::default().fg(Color::White)));
                    spans.push(Span::styled(
                        "· Esc cancel",
                        Style::default().fg(Color::DarkGray),
                    ));
                }
            }
            (Line::from(spans), Style::default().fg(Color::Gray))
        } else if self.stop_picker && !self.running.is_empty() {
            let mut spans = vec![Span::styled(
                " Stop: ",
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )];
            for (key, name) in self.stop_picker_choices() {
                spans.push(Span::styled(
                    format!("[{key}] "),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled(
                    format!("@{name}  "),
                    Style::default()
                        .fg(member_color(&self.state, &name))
                        .add_modifier(Modifier::BOLD),
                ));
            }
            spans.push(Span::styled(
                "[a] all  ",
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                "· Esc keep running",
                Style::default().fg(Color::DarkGray),
            ));
            (Line::from(spans), Style::default().fg(Color::Gray))
        } else if self.focus == Focus::Dispatch {
            let is_q = self
                .active_dispatch_index()
                .is_some_and(|i| self.dispatches[i].is_question());
            let hint = if is_q {
                " TANGERINE HUD · a/s/d/f: pick · o: other · j: jump · l/Esc: later"
            } else {
                " TANGERINE HUD · y: yes · a: always · n: no · j: jump · l/Esc: later"
            };
            (hint.into(), Style::default().fg(TANGERINE_COLOR))
        } else if let Some(req) = self.perm_queue.front() {
            let ro_tag = if !req.can_write { " (read-only)" } else { "" };
            let always_hint = if req.can_always { " · a: always" } else { "" };
            let mode_hint = if !self.keys.cycle_mode_label.is_empty() {
                format!(" · {}: mode", self.keys.cycle_mode_label)
            } else {
                String::new()
            };
            (
                format!(
                    " @{}{ro_tag} asks permission for {} · y: yes{always_hint} · n: no{mode_hint} · ↑↓ · Enter · Esc",
                    req.member, req.tool_name
                )
                .into(),
                Style::default().fg(Color::Gray),
            )
        } else if let Some(qreq) = self.question_queue.front() {
            let hint = if self.question_ui.typing_other {
                format!(
                    " @{} asks · type answer · Enter send · Esc back",
                    qreq.member
                )
            } else if qreq
                .questions
                .get(self.question_ui.q_idx)
                .is_some_and(|q| q.multi_select)
            {
                format!(
                    " @{} asks · a/s/d/f or Space toggle · o: other · Enter submit · Esc dismiss",
                    qreq.member
                )
            } else {
                format!(
                    " @{} asks · a/s/d/f pick · o: other · ↑↓ · Enter · Esc dismiss",
                    qreq.member
                )
            };
            (hint.into(), Style::default().fg(Color::Gray))
        } else if self.prefix_armed {
            let pfx = if self.keys.prefix_label.is_empty() {
                "C-\\"
            } else {
                &self.keys.prefix_label
            };
            (
                format!(
                    " {pfx} … (t: target · e: effort · ]: next ch · [: prev ch · -: last ch · j: attention · k: channels · a: HUD · ?: help)"
                )
                .into(),
                Style::default().fg(Color::Yellow),
            )
        } else if let Some((err, _)) = self.active_save_error() {
            (
                format!(" ! {err} (retrying…)").into(),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )
        } else if let Some((n, _)) = &self.notice {
            (format!(" {n}").into(), Style::default().fg(Color::Cyan))
        } else if !self.running.is_empty() {
            let left = Rect::new(area.x, area.y, left_w, 1);
            (
                self.running_footer(left, tools_tag),
                Style::default().fg(Color::Gray),
            )
        } else if !self.pending.is_empty() {
            let reason = self
                .cross_writer_wait_label()
                .map(|w| format!(" · {w}"))
                .unwrap_or_else(|| " behind single-writer lock".into());
            (
                format!(
                    " {} turn(s) queued{reason} · Esc stops{tools_tag}",
                    self.pending.len()
                )
                .into(),
                Style::default().fg(Color::Gray),
            )
        } else if !self.state.queued_inputs.is_empty() {
            // Nothing running here but messages are parked: say why instead of
            // falling through to the idle hint.
            let wait = self
                .cross_writer_wait_label()
                .map(|w| format!(" · {w}"))
                .unwrap_or_default();
            (
                format!(
                    " {} queued{wait} · ↑ to edit{tools_tag}",
                    self.state.queued_inputs.len()
                )
                .into(),
                Style::default().fg(TANGERINE_COLOR),
            )
        } else {
            let mut hints: Vec<String> = Vec::new();
            if !self.keys.channels_label.is_empty() {
                hints.push(format!("{} channels", self.keys.channels_label));
            }
            hints.push("@ mentions".into());
            hints.push("/ commands".into());
            if !self.keys.trace_label.is_empty() {
                hints.push(format!("{} trace", self.keys.trace_label));
            }
            (
                format!(" {}{tools_tag}", hints.join(" · ")).into(),
                Style::default().fg(Color::DarkGray),
            )
        };
        let build_dnd_span = |drect: Rect| {
            let d_hovered = self.hover.is_some_and(|p| drect.contains(p));
            let d_flash = self
                .header_flash
                .as_ref()
                .is_some_and(|(n, t)| n == "__dnd__" && t.elapsed() <= HEADER_FLASH_FOR);
            let mut dst = if d_flash {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD)
            };
            if d_hovered {
                dst = dst.add_modifier(Modifier::UNDERLINED);
            }
            Span::styled(dnd_lbl, dst)
        };

        if area.width >= full_right_w + 40 {
            let left_area = Rect::new(area.x, area.y, area.width - full_right_w, 1);
            let right_area = Rect::new(area.right() - full_right_w, area.y, full_right_w, 1);
            let mut right_spans: Vec<Span<'static>> = Vec::with_capacity(4);
            if self.dnd {
                let drect = Rect::new(right_area.x + 1, area.y, dnd_badge_w, 1);
                right_spans.push(Span::raw(" "));
                right_spans.push(build_dnd_span(drect));
                self.dnd_hit = Some(drect);
            }
            right_spans.push(Span::raw(" "));
            right_spans.push(Span::styled(mode_label, mode_style));
            f.render_widget(Paragraph::new(text).style(style), left_area);
            f.render_widget(Paragraph::new(Line::from(right_spans)), right_area);
        } else if area.width > compact_right_w + 8 {
            let left_area = Rect::new(area.x, area.y, area.width - compact_right_w, 1);
            let right_area = Rect::new(area.right() - compact_right_w, area.y, compact_right_w, 1);
            let mut right_spans: Vec<Span<'static>> = Vec::with_capacity(4);
            if self.dnd {
                let drect = Rect::new(right_area.x + 1, area.y, dnd_badge_w, 1);
                right_spans.push(Span::raw(" "));
                right_spans.push(build_dnd_span(drect));
                self.dnd_hit = Some(drect);
            }
            right_spans.push(Span::raw(" "));
            right_spans.push(Span::styled(compact_mode_label, mode_style));
            f.render_widget(Paragraph::new(text).style(style), left_area);
            f.render_widget(Paragraph::new(Line::from(right_spans)), right_area);
        } else {
            f.render_widget(Paragraph::new(text).style(style), area);
        }
    }

    pub(super) fn draw_help(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let pfx = if self.keys.prefix_label.is_empty() {
            "C-\\"
        } else {
            self.keys.prefix_label.as_str()
        };
        // macOS keeps Ctrl-↓ for Mission Control.
        let latest_key = if cfg!(target_os = "macos") {
            format!("{pfx} G / Ctrl-End")
        } else {
            format!("Ctrl-↓ / Ctrl-End / {pfx} G")
        };
        let key_pair = |primary: &str, fallback: &str| -> String {
            match (primary.is_empty(), fallback.is_empty()) {
                (true, true) => "(unbound)".into(),
                (true, false) => fallback.into(),
                (false, true) => primary.into(),
                (false, false) => format!("{primary} / {fallback}"),
            }
        };
        let next_ch = key_pair(&self.keys.next_channel_label, &format!("{pfx} ]"));
        let prev_ch = key_pair(&self.keys.prev_channel_label, &format!("{pfx} ["));
        let last_ch = key_pair(&self.keys.last_channel_label, &format!("{pfx} -"));
        let ch_sw = key_pair(&self.keys.channels_label, &format!("{pfx} k"));
        let th_sw = key_pair(&self.keys.threads_label, &format!("{pfx} l"));
        let hud_key = key_pair(&self.keys.tangerine_label, &format!("{pfx} a"));
        let mode_key = key_pair(&self.keys.cycle_mode_label, "");
        let trace_key = key_pair(&self.keys.trace_label, "");
        let steer_key = key_pair(&self.keys.send_immediately_label, "/steer");

        let lines = vec![
            Line::from(" Engineering Team & Commands"),
            Line::from(""),
            Line::from(" /add <claude|gemini|chatgpt> [--model M]  add an auto-named agent"),
            Line::from(" /add <name> [claude|gemini|chatgpt] [--model M]  add a named agent"),
            Line::from("                             --fresh: start it without recent messages"),
            Line::from(" /remove <name>              remove an added agent from this channel"),
            Line::from(" /writer <name>              hand single-writer edit baton to one agent"),
            Line::from(" /default <name|last|all>    choose where unmentioned messages go"),
            Line::from(
                " /view [agent1 agent2 | off] split Agent View by agent (or click header pill)",
            ),
            Line::from(" /hops [N|default]           set agent-to-agent auto-handoff limit"),
            Line::from(" /permissions <accept-edits|auto|yolo|yolo-all|reset>"),
            Line::from(
                "                             set tool-approval mode (yolo-all: not in threads)",
            ),
            Line::from(" /copy [id|code]             copy latest reply, #id, or last code block"),
            Line::from(
                " /doctor                     check installed CLIs, versions, and auth paths",
            ),
            Line::from(
                " /review [focus]             read-only agents review diff; writer consolidates",
            ),
            Line::from(" /diff [base]                post git status & diff summary"),
            Line::from(" /assign m1: t1; m2: t2      assign parallel per-agent tasks"),
            Line::from(
                " /pin [#id|text] · /pins     pin & list channel decisions (survive compaction)",
            ),
            Line::from(" /unpin <id>                 remove a pinned channel decision"),
            Line::from(" /model <member> <M>         switch an agent's model (or `default`)"),
            Line::from(" /opt <member> [filter]      list every option that agent's CLI supports"),
            Line::from(" /opt <member> <key> <v>     set an option (`default` clears it)"),
            Line::from(" /effort [member] [level]    pick or set reasoning effort for agents"),
            Line::from(format!(
                " /trace [on|off]             toggle full thinking & tool trace ({trace_key})"
            )),
            Line::from(" /open <member>              pop into native claude/gemini/chatgpt TUI"),
            Line::from(" //<cmd>                     send a native slash command to the agent"),
            Line::from(" @claude @gemini @chatgpt @all  route a single message explicitly"),
            Line::from(""),
            Line::from(" Multi-Channel & Tangerine HUD"),
            Line::from(" /new [name] [--worktree | dir]  open a new persistent channel"),
            Line::from(" /rename <name> · /done      rename or archive active channel"),
            Line::from(format!(" {next_ch:<27} next open channel (wraps)")),
            Line::from(format!(" {prev_ch:<27} previous open channel (wraps)")),
            Line::from(format!(" {last_ch:<27} toggle last visited channel")),
            Line::from(format!(
                " {pfx} j{:<23} jump to next channel needing attention",
                ""
            )),
            Line::from(format!(
                " {ch_sw:<27} fuzzy channel switcher & archived list"
            )),
            Line::from(format!(
                " {pfx} b / /sidebar{:<13} toggle channels & threads sidebar",
                ""
            )),
            Line::from(format!(
                " {hud_key:<27} attend Tangerine HUD dispatch (y/a/n/j/l)"
            )),
            Line::from(" /usage [refresh]            unified quota modal across all agents"),
            Line::from(" /dnd                        toggle Do Not Disturb for HUD toasts"),
            Line::from(" /detach                     detach terminal (keep agents running)"),
            Line::from(" ↑ (on empty input)          edit/drop queued follow-up (or history)"),
            Line::from(""),
            Line::from(" Keys & Mouse  (customize under [channel.keys] in config.toml)"),
            Line::from(
                " Click header pill           open / toggle Agent View split for that agent",
            ),
            Line::from(format!(
                " Click prompt target / {pfx} t  pick who you're talking to & follow-last mode"
            )),
            Line::from(format!(
                " Click prompt effort / {pfx} e  open prompt-docked effort scales for all agents"
            )),
            Line::from(" Click running agent         jump to its message or thread (bottom line)"),
            Line::from(" Hover message → pill        open thread / Agent View actions"),
            Line::from(" Tab                         cycle focus between split panes / thread"),
            Line::from(format!(
                " {mode_key:<27} open 1-key permission mode picker (1-4)"
            )),
            Line::from(
                " Shift/Alt-Enter · \\+Enter   insert newline in prompt · Ctrl-G edit in $EDITOR",
            ),
            Line::from(format!(
                " {trace_key:<27} expand / collapse thinking & full tool details"
            )),
            Line::from(
                " >> text / << text           start thread in main / send to main in thread",
            ),
            Line::from(format!(
                " Ctrl+Enter / {pfx} Enter{:<6} same as >> / <<",
                ""
            )),
            Line::from(" Ctrl-S                      toggle Agent View split / unified timeline"),
            Line::from(" PageUp / PageDown / wheel   scroll timeline"),
            Line::from(format!(
                " {latest_key:<27} jump to latest messages (dismisses New messages pill)"
            )),
            Line::from(format!(" {steer_key:<27} send immediately mid-turn")),
            Line::from(
                " Esc / /stop [member|all]    stop running agent (1-key picker when 2+ running)",
            ),
            Line::from(" Ctrl-C                      stop running agents (or clear input)"),
            Line::from(format!(
                " {th_sw:<27} searchable threads switcher (j/k, / search)"
            )),
            Line::from(
                " /threads [N]                same, or open thread #N (any reply in it works)",
            ),
            Line::from(format!(
                " {pfx} p / /post{:<16} post thread's latest answer to main",
                ""
            )),
            Line::from(" /exit (or /close)           close thread/channel (prompts on last)"),
            Line::from(
                " Ctrl-Q / /quit              prompt to detach or quit (/quit stops immediately)",
            ),
        ];
        let w = 78.min(area.width);
        let h = (lines.len() as u16 + 2).min(area.height);
        let rect = Rect::new(
            area.width.saturating_sub(w) / 2,
            area.height.saturating_sub(h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, rect);
        let max_scroll = lines.len().saturating_sub(h.saturating_sub(2) as usize);
        self.help_scroll = self.help_scroll.min(max_scroll);
        let title = if max_scroll > 0 {
            " tangent help · ↑↓ scroll · Esc close "
        } else {
            " tangent help · Esc close "
        };
        f.render_widget(
            Paragraph::new(lines)
                .scroll((self.help_scroll as u16, 0))
                .block(Block::default().borders(Borders::ALL).title(title)),
            rect,
        );
    }

    pub(super) fn place_cursor(&self, f: &mut ratatui::Frame) {
        match self.focus {
            Focus::Main => {
                let area = self.areas.main_input;
                let text_rows = area.height.saturating_sub(1) as usize;
                if text_rows > 0 && area.width > 0 {
                    let (_, prompt_w) = self.main_prompt_spans();
                    let (_, cur_row, cur_col) = wrap_input_lines(
                        prompt_w,
                        &self.main_input.text,
                        self.main_input.cursor,
                        area.width as usize,
                    );
                    let scroll = cur_row.saturating_sub(text_rows.saturating_sub(1));
                    let vis_row = cur_row.saturating_sub(scroll) as u16;
                    let col = (cur_col as u16).min(area.width.saturating_sub(1));
                    f.set_cursor_position(Position::new(area.x + col, area.y + 1 + vis_row));
                }
            }
            Focus::Thread => {
                if let Some(area) = self.areas.thread_input {
                    let text_rows = area.height.saturating_sub(1) as usize;
                    if text_rows > 0 && area.width > 0 {
                        let (_, cur_row, cur_col) = wrap_input_lines(
                            3,
                            &self.thread_input.text,
                            self.thread_input.cursor,
                            area.width as usize,
                        );
                        let scroll = cur_row.saturating_sub(text_rows.saturating_sub(1));
                        let vis_row = cur_row.saturating_sub(scroll) as u16;
                        let col = (cur_col as u16).min(area.width.saturating_sub(1));
                        f.set_cursor_position(Position::new(area.x + col, area.y + 1 + vis_row));
                    }
                }
            }
            Focus::Dispatch => {}
        }
    }
}
