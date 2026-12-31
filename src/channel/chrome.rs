//! Channel header and sidebar.

use super::*;

impl ChannelApp {
    pub(super) fn draw_header(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let base = Style::default().fg(Color::DarkGray);
        let spin = SPINNER[self.spinner_tick % SPINNER.len()];
        let lead = if !self.running.is_empty() {
            format!("{spin} ")
        } else {
            String::new()
        };
        let chan_title = if self.open_order.len() <= 1 {
            format!(" {lead}#{} ", self.state.display_name())
        } else {
            let mut blockers = 0usize;
            let mut interrupted = 0usize;
            let mut unread = 0usize;
            for cid in &self.open_order {
                if cid == &self.state.id {
                    continue;
                }
                let Some(slot) = self.bg_channels.get(cid) else {
                    continue;
                };
                if self.channel_has_blocker(cid) {
                    blockers += 1;
                } else if slot.state.interrupted {
                    interrupted += 1;
                } else if slot.state.has_unread() {
                    unread += 1;
                }
            }
            let mut parts = Vec::new();
            if blockers > 0 {
                parts.push(format!("? {blockers}"));
            }
            if interrupted > 0 {
                parts.push(format!("! {interrupted}"));
            }
            if unread > 0 {
                parts.push(format!("• {unread}"));
            }
            if parts.is_empty() {
                format!(" {lead}#{} ", self.state.display_name())
            } else {
                format!(
                    " {lead}#{} · {} ",
                    self.state.display_name(),
                    parts.join("  ")
                )
            }
        };
        let chan_w = UnicodeWidthStr::width(chan_title.as_str()) as u16;
        let chan_rect = Rect::new(area.x, area.y, chan_w, 1);
        let chan_hovered = self.hover.is_some_and(|p| chan_rect.contains(p));
        let chan_flashing = self
            .header_flash
            .as_ref()
            .is_some_and(|(n, t)| n == "__chan__" && t.elapsed() <= HEADER_FLASH_FOR);
        let chan_style = if chan_flashing {
            Style::default()
                .fg(Color::Black)
                .bg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else if chan_hovered {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        };
        self.chan_pill_hit = Some(chan_rect);
        let mut spans = vec![Span::styled(chan_title, chan_style)];
        let mut x = area.x + chan_w;
        let members = self.state.active_members();
        let active_targets = self.main_draft_targets();
        let in_agent_view = !self.agent_panes.is_empty();
        let waiting_member = self.perm_queue.front().map(|p| p.member.as_str());
        for m in members {
            spans.push(Span::styled(" ", base));
            x = x.saturating_add(1);
            let write = if self.state.can_write(&m.name) {
                " ✎ "
            } else {
                ""
            };
            // Always reserve a constant 1-column indicator slot so pills never
            // resize or jump when an agent starts thinking or running tools.
            let has_hidden_unread = in_agent_view && self.hidden_agent_unread.contains(&m.name);
            let indicator = if waiting_member == Some(m.name.as_str()) {
                "?"
            } else if self.running.contains_key(&m.name) {
                spin
            } else if has_hidden_unread {
                "•"
            } else {
                " "
            };
            let pct = m.compaction_pct();
            let head = format!(" {}{write} {indicator} ", m.name);
            let pct_text = pct.map(|p| format!(" {p:>2}% "));
            let w = (UnicodeWidthStr::width(head.as_str())
                + pct_text.as_deref().map_or(0, UnicodeWidthStr::width)) as u16;
            let rect = Rect::new(x, area.y, w, 1);
            let color = member_color(&self.state, &m.name);
            let vis_panes = self
                .agent_panes
                .len()
                .min(self.max_agent_panes_allowed().max(1));
            let is_active = if in_agent_view {
                self.agent_panes[..vis_panes]
                    .iter()
                    .any(|p| matches!(&p.filter, PaneFilter::Member(n) if n == &m.name))
            } else {
                active_targets.iter().any(|t| t == &m.name)
            };
            let is_hovered = self.hover.is_some_and(|p| rect.contains(p));
            let is_flashing = self
                .header_flash
                .as_ref()
                .is_some_and(|(n, t)| n == &m.name && t.elapsed() <= HEADER_FLASH_FOR);
            let st = if is_flashing {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else if is_active && is_hovered {
                Style::default()
                    .fg(Color::Black)
                    .bg(color)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else if is_active {
                Style::default()
                    .fg(Color::Black)
                    .bg(color)
                    .add_modifier(Modifier::BOLD)
            } else if is_hovered {
                Style::default()
                    .fg(color)
                    .bg(Color::Indexed(240))
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::default().fg(color).bg(Color::Indexed(236))
            };
            self.header_hits.push((rect, m.name.clone()));
            x = x.saturating_add(w);
            if let (Some(p), Some(p_txt)) = (pct, pct_text) {
                let pct_fg = if p < 40 {
                    Color::Green
                } else if p <= 80 {
                    Color::Indexed(208)
                } else {
                    Color::Red
                };
                let pct_st = if is_flashing {
                    st
                } else {
                    let bg = if is_active {
                        Color::Indexed(235)
                    } else if is_hovered {
                        Color::Indexed(240)
                    } else {
                        Color::Indexed(236)
                    };
                    let mut s = Style::default()
                        .fg(pct_fg)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD);
                    if is_hovered {
                        s = s.add_modifier(Modifier::UNDERLINED);
                    }
                    s
                };
                spans.push(Span::styled(head, st));
                spans.push(Span::styled(p_txt, pct_st));
            } else {
                spans.push(Span::styled(head, st));
            }
        }
        if !self.dispatches.is_empty() {
            let dbadge = format!(" ! {} ", self.dispatches.len());
            let dw = UnicodeWidthStr::width(dbadge.as_str()) as u16;
            if x + 1 + dw <= area.right() {
                spans.push(Span::styled(" ", base));
                x = x.saturating_add(1);
                let drect = Rect::new(x, area.y, dw, 1);
                let d_flash = self
                    .header_flash
                    .as_ref()
                    .is_some_and(|(n, t)| n == "__dispatch__" && t.elapsed() <= HEADER_FLASH_FOR);
                let dst = if d_flash {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::White)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(Color::Black)
                        .bg(TANGERINE_COLOR)
                        .add_modifier(Modifier::BOLD)
                };
                self.dispatch_badge_hit = Some(drect);
                spans.push(Span::styled(dbadge, dst));
            }
        }
        f.render_widget(Paragraph::new(Line::from(spans)).style(base), area);
    }

    /// Persistent vertical sidebar: live Channels on top + Threads in the
    /// active channel underneath, so multi-channel state is always glanceable
    /// and vertical space is used productively.
    pub(super) fn draw_sidebar(&mut self, f: &mut ratatui::Frame, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let spin = SPINNER[self.spinner_tick % SPINNER.len()];
        let buf = f.buffer_mut();
        let max_w = area.width.saturating_sub(2) as usize;

        // Top section header: CHANNELS
        let head = Line::from(Span::styled(
            " CHANNELS",
            Style::default()
                .fg(Color::Gray)
                .add_modifier(Modifier::BOLD),
        ));
        Paragraph::new(head).render_into(Rect::new(area.x, area.y, area.width, 1), buf);

        // Reserve room for the Threads section at the bottom when height allows.
        let threads = self.cached_threaded_roots().to_vec();
        let reserve_threads: u16 = if area.height >= 12 {
            let wanted = if threads.is_empty() {
                4
            } else {
                (2 + threads.len().min(4) as u16 * 2).min(area.height * 40 / 100)
            };
            wanted.max(4)
        } else {
            0
        };
        let chan_bottom = area.bottom().saturating_sub(reserve_threads);
        let mut y = area.y + 1;
        let open_ids = self.open_order.clone();
        let mut rendered_chans = 0usize;

        for cid in &open_ids {
            if y >= chan_bottom {
                break;
            }
            // If there are more channels than remaining space, save 1 row for overflow hint.
            let remaining_chans = open_ids.len() - rendered_chans;
            if remaining_chans > 1 && y + 1 >= chan_bottom {
                break;
            }
            let is_active = cid == &self.state.id;
            let (name, has_blocker, interrupted, unread, running_color, just_done, activity) =
                if is_active {
                    let rc = self
                        .running
                        .keys()
                        .next()
                        .map(|m| member_color(&self.state, m));
                    (
                        self.state.display_name().to_string(),
                        self.channel_has_blocker(cid),
                        self.state.interrupted,
                        false,
                        rc,
                        false,
                        self.channel_activity_text(&self.state, &self.running, cid, true),
                    )
                } else if let Some(slot) = self.bg_channels.get(cid) {
                    let unread = slot.state.has_unread();
                    let just_done = unread
                        && slot
                            .last_done
                            .is_some_and(|t| t.elapsed() <= RECENT_DONE_FOR);
                    let act = if just_done {
                        slot.state
                            .messages
                            .iter()
                            .rev()
                            .find(|m| m.author != "you" && m.author != "system")
                            .map(|m| format!("{} done", m.author))
                            .unwrap_or_else(|| "done".into())
                    } else {
                        self.channel_activity_text(&slot.state, &slot.running, cid, false)
                    };
                    let rc = slot
                        .running
                        .keys()
                        .next()
                        .map(|m| member_color(&slot.state, m));
                    (
                        slot.state.display_name().to_string(),
                        self.channel_has_blocker(cid),
                        slot.state.interrupted,
                        unread,
                        rc,
                        just_done,
                        act,
                    )
                } else {
                    continue;
                };

            let (glyph, gcol) = if has_blocker {
                ("?", TANGERINE_COLOR)
            } else if interrupted {
                ("!", Color::Red)
            } else if let Some(rc) = running_color {
                (spin, rc)
            } else if just_done {
                ("✓", Color::Green)
            } else if unread {
                ("•", Color::Cyan)
            } else if is_active {
                ("▸", Color::Cyan)
            } else {
                (" ", Color::DarkGray)
            };
            let row_h = if y + 1 < chan_bottom { 2 } else { 1 };
            let card_rect = Rect::new(area.x, y, area.width, row_h);
            let hovered = self.hover.is_some_and(|p| card_rect.contains(p));
            let mut title_style = if is_active {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else if has_blocker {
                Style::default()
                    .fg(TANGERINE_COLOR)
                    .add_modifier(Modifier::BOLD)
            } else if just_done {
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            } else if unread {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            if hovered {
                title_style = title_style.add_modifier(Modifier::UNDERLINED);
            }
            let act_fg = if has_blocker {
                TANGERINE_COLOR
            } else if just_done {
                Color::Green
            } else if let Some(rc) = running_color {
                rc
            } else {
                Color::DarkGray
            };
            let row0 = Line::from(vec![
                Span::styled(
                    format!(" {glyph} "),
                    Style::default().fg(gcol).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("#{}", truncate_chars(&name, max_w.saturating_sub(3))),
                    title_style,
                ),
            ]);
            Paragraph::new(row0).render_into(Rect::new(area.x, y, area.width, 1), buf);
            if row_h == 2 {
                let row1 = Line::from(Span::styled(
                    format!("   {}", truncate_chars(&activity, max_w.saturating_sub(2))),
                    Style::default().fg(act_fg),
                ));
                Paragraph::new(row1).render_into(Rect::new(area.x, y + 1, area.width, 1), buf);
            }
            self.sidebar_chan_hits.push((card_rect, cid.clone()));
            rendered_chans += 1;
            y += row_h;
        }

        if rendered_chans < open_ids.len() && y < chan_bottom {
            let more = open_ids.len() - rendered_chans;
            Paragraph::new(Line::from(Span::styled(
                format!(" … +{more} more (Ctrl-K)"),
                Style::default().fg(Color::DarkGray),
            )))
            .render_into(Rect::new(area.x, y, area.width, 1), buf);
            y += 1;
        }

        // Bottom section: THREADS in the active channel.
        if y + 3 <= area.bottom() {
            let sep_y = if y + 1 < chan_bottom { y + 1 } else { y };
            if sep_y + 2 <= area.bottom() {
                let rule = "─".repeat(area.width as usize);
                let rule_fg = if self.dnd {
                    Color::Red
                } else {
                    Color::DarkGray
                };
                Paragraph::new(Line::from(Span::styled(rule, Style::default().fg(rule_fg))))
                    .render_into(Rect::new(area.x, sep_y, area.width, 1), buf);

                let th_title = if threads.is_empty() {
                    " THREADS".to_string()
                } else {
                    format!(" THREADS ({})", threads.len())
                };
                Paragraph::new(Line::from(Span::styled(
                    th_title,
                    Style::default()
                        .fg(Color::Gray)
                        .add_modifier(Modifier::BOLD),
                )))
                .render_into(Rect::new(area.x, sep_y + 1, area.width, 1), buf);

                let mut ty = sep_y + 2;
                if threads.is_empty() {
                    if ty < area.bottom() {
                        Paragraph::new(Line::from(Span::styled(
                            "  no threads yet",
                            Style::default().fg(Color::DarkGray),
                        )))
                        .render_into(Rect::new(area.x, ty, area.width, 1), buf);
                    }
                    if ty + 1 < area.bottom() {
                        Paragraph::new(Line::from(Span::styled(
                            "  click msg to fork",
                            Style::default().fg(Color::DarkGray),
                        )))
                        .render_into(Rect::new(area.x, ty + 1, area.width, 1), buf);
                    }
                } else {
                    for (root_id, count, _last, quote) in threads {
                        if ty >= area.bottom() {
                            break;
                        }
                        let is_open = self.open_thread == Some(root_id);
                        let row_h = if ty + 1 < area.bottom() { 2 } else { 1 };
                        let trect = Rect::new(area.x, ty, area.width, row_h);
                        let hovered = self.hover.is_some_and(|p| trect.contains(p));
                        let marker = if is_open { "▸" } else { "↳" };
                        let mut id_style = Style::default()
                            .fg(if is_open { Color::White } else { Color::Gray })
                            .add_modifier(if is_open {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            });
                        if hovered {
                            id_style = id_style.add_modifier(Modifier::UNDERLINED);
                        }
                        let head_line = Line::from(vec![
                            Span::styled(
                                format!(" {marker} "),
                                Style::default()
                                    .fg(if is_open {
                                        Color::Cyan
                                    } else {
                                        Color::DarkGray
                                    })
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(format!("#{root_id}"), id_style),
                            Span::styled(
                                format!(" ({count})"),
                                Style::default().fg(Color::DarkGray),
                            ),
                        ]);
                        Paragraph::new(head_line)
                            .render_into(Rect::new(area.x, ty, area.width, 1), buf);
                        if row_h == 2 {
                            let qline = Line::from(Span::styled(
                                format!("   {}", truncate_chars(&quote, max_w.saturating_sub(2))),
                                Style::default().fg(Color::DarkGray),
                            ));
                            Paragraph::new(qline)
                                .render_into(Rect::new(area.x, ty + 1, area.width, 1), buf);
                        }
                        self.sidebar_thread_hits.push((trect, root_id));
                        ty += row_h;
                    }
                }
            }
        }
    }
}
