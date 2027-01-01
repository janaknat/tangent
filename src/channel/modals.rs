//! Channel switcher, thread list, and `/` / `@` pop-up rendering.

use super::*;

impl ChannelApp {
    pub(super) fn draw_channel_switcher(&mut self, f: &mut ratatui::Frame, area: Rect) {
        enum SwitcherRow {
            Heading(&'static str, usize),
            Item(usize),
            MoreArchived(usize),
        }

        self.ensure_switcher_archived();
        let (items, total_archived) = self.switcher_candidates_with_totals();
        let sel = self.switcher.sel.min(items.len().saturating_sub(1));
        self.switcher.sel = sel;

        let open_count = items.iter().filter(|i| !i.archived && !i.is_new).count();
        let shown_archived = items.iter().filter(|i| i.archived).count();
        let hidden_archived = total_archived.saturating_sub(shown_archived);

        let mut vrows: Vec<SwitcherRow> = Vec::with_capacity(items.len() + 3);
        vrows.push(SwitcherRow::Heading("Open", open_count));
        let mut added_archived_heading = false;
        let mut sel_vrow = 1usize;
        for (idx, item) in items.iter().enumerate() {
            if item.archived && !added_archived_heading {
                vrows.push(SwitcherRow::Heading("Archived", total_archived));
                added_archived_heading = true;
            }
            if idx == sel {
                sel_vrow = vrows.len();
            }
            vrows.push(SwitcherRow::Item(idx));
        }
        if hidden_archived > 0 {
            vrows.push(SwitcherRow::MoreArchived(hidden_archived));
        }

        let w = 84u16.min(area.width.saturating_sub(2)).max(32);
        let inner_w = w.saturating_sub(2);
        let max_rows = 16usize.min(area.height.saturating_sub(6) as usize);
        let vis = vrows.len().min(max_rows);
        let h = (vis as u16 + 5).min(area.height);
        let rx = area.x + area.width.saturating_sub(w) / 2;
        let ry = area.y + area.height.saturating_sub(h) / 3;
        let rect = Rect::new(rx, ry, w, h);

        let filter_y = ry + 1;
        let searching = self.switcher.searching;
        let renaming = self.switcher.renaming.is_some();
        let mut filter_spans = Vec::new();
        let mut search_cursor_x: Option<u16> = None;
        if renaming {
            let lead = " rename → #";
            let lead_w = UnicodeWidthStr::width(lead);
            let avail = (inner_w as usize).saturating_sub(lead_w + 1);
            let shown = truncate_chars(&self.switcher.rename_buf, avail.saturating_sub(1));
            let sw = UnicodeWidthStr::width(shown.as_str());
            search_cursor_x = Some((rx + 1 + (lead_w + sw) as u16).min(rx + inner_w));
            filter_spans.push(Span::styled(
                lead,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
            filter_spans.push(Span::styled(
                shown,
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            let prefix_style = if searching {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            filter_spans.push(Span::styled(" / ", prefix_style));
            let avail_q = (inner_w as usize).saturating_sub(4);
            let (q_text, q_style) = if searching {
                (
                    truncate_chars(&self.switcher.query, avail_q.saturating_sub(1)),
                    Style::default().fg(Color::White),
                )
            } else if self.switcher.query.is_empty() {
                (
                    truncate_chars("press / to search", avail_q.saturating_sub(1)),
                    Style::default().fg(Color::DarkGray),
                )
            } else {
                (
                    truncate_chars(&self.switcher.query, avail_q.saturating_sub(1)),
                    Style::default().fg(Color::Cyan),
                )
            };
            let q_w = UnicodeWidthStr::width(q_text.as_str());
            if searching {
                search_cursor_x = Some((rx + 1 + 3 + q_w as u16).min(rx + inner_w));
            }
            filter_spans.push(Span::styled(q_text, q_style));
        }

        let mut lines = vec![Line::from(filter_spans)];
        let status_w = (inner_w as usize).saturating_sub(38).max(12);
        let mut scroll = sel_vrow.saturating_sub(vis.saturating_sub(1));
        if scroll > 0
            && matches!(vrows.get(scroll - 1), Some(SwitcherRow::Heading(..)))
            && sel_vrow == scroll
        {
            scroll -= 1;
        }
        for (row_i, vrow) in vrows.iter().skip(scroll).take(vis).enumerate() {
            match *vrow {
                SwitcherRow::Heading(label, cnt) => {
                    let title = format!(" ─ {label} ({cnt}) ");
                    let fill = "─".repeat(
                        (inner_w as usize).saturating_sub(UnicodeWidthStr::width(title.as_str())),
                    );
                    lines.push(Line::from(Span::styled(
                        format!("{title}{fill}"),
                        Style::default()
                            .fg(Color::DarkGray)
                            .add_modifier(Modifier::BOLD),
                    )));
                }
                SwitcherRow::MoreArchived(more) => {
                    lines.push(Line::from(Span::styled(
                        format!("   … {more} more · / to search"),
                        Style::default().fg(Color::DarkGray),
                    )));
                }
                SwitcherRow::Item(idx) => {
                    let item = &items[idx];
                    let text = if item.is_new {
                        format!(
                            " + {:<32} {}",
                            truncate_chars(&item.name, 31),
                            truncate_chars(&item.status, status_w)
                        )
                    } else {
                        let glyph = match item.rank {
                            0 => "?",
                            1 => "!",
                            2 => "•",
                            3 => "⠋",
                            5 => "·",
                            _ if item.is_active => "▸",
                            _ => " ",
                        };
                        format!(
                            " {glyph} #{:<16} {:<14} {}",
                            truncate_chars(&item.name, 15),
                            truncate_chars(&item.dir, 13),
                            truncate_chars(&item.status, status_w)
                        )
                    };
                    let style = if idx == sel {
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Cyan)
                            .add_modifier(Modifier::BOLD)
                    } else if item.is_new {
                        Style::default().fg(Color::Green)
                    } else if item.archived {
                        Style::default().fg(Color::DarkGray)
                    } else {
                        Style::default().fg(Color::Gray)
                    };
                    lines.push(Line::from(Span::styled(text, style)));
                    let y = ry + 2 + row_i as u16;
                    if y < rect.bottom().saturating_sub(1) {
                        self.switcher
                            .hits
                            .push((Rect::new(rx + 1, y, inner_w, 1), item.id.clone()));
                    }
                }
            }
        }
        let footer = if renaming {
            " RENAME · type new name · Enter save · Esc cancel"
        } else if searching {
            " SEARCH · type to filter/create · Enter open/new · Esc normal mode"
        } else if self.switcher.query.is_empty() {
            " j/k/g/G move · / search · r rename · Enter open/new · q/Esc close"
        } else {
            " j/k/g/G move · / search · r rename · Backspace clear · q/Esc close"
        };
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            footer,
            Style::default().fg(Color::DarkGray),
        )));
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Cyan))
                    .title(" Channels (Ctrl-K / C-\\ k) "),
            ),
            rect,
        );
        if let Some(cx) = search_cursor_x {
            f.set_cursor_position(Position::new(cx, filter_y));
        }
    }

    pub(super) fn draw_slash_popup(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let Some(sp) = self.slash_popup() else {
            return;
        };
        let n = sp.items.len();
        let sel = self.slash_sel.min(n.saturating_sub(1));
        self.slash_sel = sel;
        let anchor = match sp.focus {
            Focus::Main | Focus::Dispatch => self.areas.main_input,
            Focus::Thread => self.areas.thread_input.unwrap_or(self.areas.main_input),
        };
        let max_vis = 14usize.min(anchor.y.saturating_sub(area.y + 2) as usize);
        if max_vis == 0 {
            return;
        }
        let vis = n.min(max_vis);
        let h = vis as u16 + 2;
        if anchor.y < area.y + h {
            return;
        }
        let title = if n > vis {
            format!("{} ({}/{}) ", sp.title.trim_end(), sel + 1, n)
        } else {
            sp.title.clone()
        };
        let max_w = area
            .width
            .saturating_sub(2)
            .max(anchor.width)
            .min(area.width) as usize;
        let label_w = sp
            .items
            .iter()
            .map(|i| UnicodeWidthStr::width(i.label.as_str()))
            .max()
            .unwrap_or(10)
            .clamp(10, 32)
            .min(max_w.saturating_sub(8).max(6));
        let max_desc_w = sp
            .items
            .iter()
            .map(|i| UnicodeWidthStr::width(i.desc.as_str()))
            .max()
            .unwrap_or(0);
        let title_w = UnicodeWidthStr::width(title.as_str()) + 2;
        let desired_w = (label_w + 3 + max_desc_w + 3).max(title_w).max(56);
        let w = desired_w.min(max_w).max(36.min(area.width as usize)) as u16;
        let rx = anchor.x.min(area.right().saturating_sub(w));
        let scroll = sel.saturating_sub(vis.saturating_sub(1));
        let rect = Rect::new(rx, anchor.y - h, w, h);
        let inner_w = w.saturating_sub(2) as usize;
        let label_w = label_w.min(inner_w.saturating_sub(6).max(6));
        let desc_w = inner_w.saturating_sub(label_w + 3);
        let mut lines = Vec::new();
        for (row_idx, (opt_idx, item)) in sp
            .items
            .iter()
            .enumerate()
            .skip(scroll)
            .take(vis)
            .enumerate()
        {
            let lbl = truncate_chars(&item.label, label_w);
            let pad = label_w.saturating_sub(UnicodeWidthStr::width(lbl.as_str()));
            let desc = truncate_chars(&item.desc, desc_w);
            let line = if opt_idx == sel {
                Line::from(Span::styled(
                    format!(" {lbl}{:pad$}  {desc}", ""),
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(vec![
                    Span::styled(
                        format!(" {lbl}{:pad$}  ", ""),
                        Style::default().fg(item.color).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(desc, Style::default().fg(Color::Gray)),
                ])
            };
            lines.push(line);
            let y = rect.y + 1 + row_idx as u16;
            if y < rect.bottom().saturating_sub(1) {
                self.slash_hits
                    .push((Rect::new(rect.x + 1, y, w.saturating_sub(2), 1), opt_idx));
            }
        }
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(title)),
            rect,
        );
    }

    pub(super) fn draw_mention_popup(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let Some(p) = self.mention_popup() else {
            return;
        };
        let sel = self.mention_sel.min(p.options.len().saturating_sub(1));
        self.mention_sel = sel;
        let anchor = match p.focus {
            Focus::Main | Focus::Dispatch => self.areas.main_input,
            Focus::Thread => self.areas.thread_input.unwrap_or(self.areas.main_input),
        };
        let w = 50.min(anchor.width.max(26)).min(area.width);
        let h = (p.options.len() as u16 + 2).min(anchor.y.saturating_sub(area.y).max(3));
        if h < 3 || anchor.y < area.y + h {
            return;
        }
        let rect = Rect::new(anchor.x, anchor.y - h, w, h);
        let mut lines = Vec::new();
        for (i, opt) in p.options.iter().enumerate() {
            let handle = format!("@{}", opt.handle);
            let line = if i == sel {
                Line::from(Span::styled(
                    format!(" {handle:<12} {}", opt.desc),
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(vec![
                    Span::styled(
                        format!(" {handle:<12} "),
                        Style::default().fg(opt.color).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(opt.desc.clone(), Style::default().fg(Color::Gray)),
                ])
            };
            lines.push(line);
            let y = rect.y + 1 + i as u16;
            if y < rect.bottom().saturating_sub(1) {
                self.mention_hits
                    .push((Rect::new(rect.x + 1, y, w.saturating_sub(2), 1), i));
            }
        }
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" @ mention (↑↓ · Tab/Enter · Esc) "),
            ),
            rect,
        );
    }

    pub(super) fn draw_thread_list(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let items = self.thread_switcher_candidates();
        let sel = self.thread_switcher.sel.min(items.len().saturating_sub(1));
        self.thread_switcher.sel = sel;
        let now_s = crate::util::now();

        let w = 84u16.min(area.width.saturating_sub(2)).max(32);
        let inner_w = w.saturating_sub(2);
        let max_rows = 12usize.min(area.height.saturating_sub(6) as usize);
        let vis = items.len().max(1).min(max_rows);
        let h = (vis as u16 + 5).min(area.height);
        let rx = area.x + area.width.saturating_sub(w) / 2;
        let ry = area.y + area.height.saturating_sub(h) / 3;
        let rect = Rect::new(rx, ry, w, h);

        let searching = self.thread_switcher.searching;
        let filter_y = ry + 1;
        let prefix_style = if searching {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        let avail_q = (inner_w as usize).saturating_sub(4);
        let (q_text, q_style) = if searching {
            (
                truncate_chars(&self.thread_switcher.query, avail_q.saturating_sub(1)),
                Style::default().fg(Color::White),
            )
        } else if self.thread_switcher.query.is_empty() {
            (
                truncate_chars("press / to search", avail_q.saturating_sub(1)),
                Style::default().fg(Color::DarkGray),
            )
        } else {
            (
                truncate_chars(&self.thread_switcher.query, avail_q.saturating_sub(1)),
                Style::default().fg(Color::Cyan),
            )
        };
        let q_w = UnicodeWidthStr::width(q_text.as_str());
        let search_cursor_x = searching.then(|| (rx + 1 + 3 + q_w as u16).min(rx + inner_w));

        let mut lines = vec![Line::from(vec![
            Span::styled(" / ", prefix_style),
            Span::styled(q_text, q_style),
        ])];

        if items.is_empty() {
            let empty_msg = if self.thread_switcher.query.is_empty() {
                " No threads yet — click any message or type `>> question` to start one."
            } else {
                " (no matching threads)"
            };
            lines.push(Line::from(Span::styled(
                empty_msg,
                Style::default().fg(Color::DarkGray),
            )));
        } else {
            let scroll = sel.saturating_sub(vis.saturating_sub(1));
            for (row_i, (idx, (root, count, last, quote))) in
                items.iter().enumerate().skip(scroll).take(vis).enumerate()
            {
                let rlbl = if *count == 1 {
                    "1 reply".to_string()
                } else {
                    format!("{count} replies")
                };
                let style = if idx == sel {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                lines.push(Line::from(Span::styled(
                    format!(
                        " {:>2}  #{root} {quote} · {rlbl} · {}",
                        idx + 1,
                        ago(*last, now_s)
                    ),
                    style,
                )));
                let y = ry + 2 + row_i as u16;
                if y < rect.bottom().saturating_sub(1) {
                    self.thread_switcher
                        .hits
                        .push((Rect::new(rx + 1, y, inner_w, 1), *root));
                }
            }
        }
        let footer = if searching {
            " SEARCH · type to filter · Enter open · Esc normal mode"
        } else if self.thread_switcher.query.is_empty() {
            " j/k/g/G move · / search · 1-9 jump · Enter open · q/Esc close"
        } else {
            " j/k/g/G move · / search · Backspace clear · Enter open · q/Esc close"
        };
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            footer,
            Style::default().fg(Color::DarkGray),
        )));
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Cyan))
                    .title(" Threads (Ctrl-L / C-\\ l) "),
            ),
            rect,
        );
        if let Some(cx) = search_cursor_x {
            f.set_cursor_position(Position::new(cx, filter_y));
        }
    }

    pub(super) fn draw_away_summary(&self, f: &mut ratatui::Frame, area: Rect) {
        let Some(summary) = &self.away_summary else {
            return;
        };
        let elapsed = if summary.elapsed_secs < 60 {
            format!("{}s", summary.elapsed_secs)
        } else if summary.elapsed_secs < 3600 {
            format!("{}m", summary.elapsed_secs / 60)
        } else {
            format!(
                "{}h {}m",
                summary.elapsed_secs / 3600,
                (summary.elapsed_secs % 3600) / 60
            )
        };
        let w = 78u16.min(area.width.saturating_sub(2)).max(36);
        let max_body = (w as usize).saturating_sub(6);
        let mut lines: Vec<Line<'static>> = Vec::new();
        for ev in summary.events.iter().take(12) {
            let (badge, badge_style, detail) = match &ev.kind {
                AwayKind::Finished(s) => (
                    "✓",
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                    if s.is_empty() {
                        "Finished turn".to_string()
                    } else {
                        s.clone()
                    },
                ),
                AwayKind::Error(e) => (
                    "✗",
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    format!("Error: {e}"),
                ),
                AwayKind::NeedsAttention(a) => (
                    "!",
                    Style::default()
                        .fg(TANGERINE_COLOR)
                        .add_modifier(Modifier::BOLD),
                    a.clone(),
                ),
            };
            let chan = if ev.channel_id == self.state.id {
                String::new()
            } else {
                format!(" (#{})", ev.channel_name)
            };
            let head = format!(" {badge} @{}{chan}  ", ev.member);
            let avail = max_body.saturating_sub(UnicodeWidthStr::width(head.as_str()));
            lines.push(Line::from(vec![
                Span::styled(format!(" {badge} "), badge_style),
                Span::styled(
                    format!("@{}", ev.member),
                    Style::default()
                        .fg(member_color(&self.state, &ev.member))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(chan, Style::default().fg(Color::DarkGray)),
                Span::raw("  "),
                Span::styled(
                    truncate_chars(&detail, avail),
                    Style::default().fg(Color::White),
                ),
            ]));
        }
        if summary.events.len() > 12 {
            lines.push(Line::from(Span::styled(
                format!("   … and {} more", summary.events.len() - 12),
                Style::default().fg(Color::DarkGray),
            )));
        }
        if summary.pending_prompts > 0 || summary.unread_channels > 0 {
            if !lines.is_empty() {
                lines.push(Line::from(""));
            }
            let mut bits = Vec::new();
            if summary.pending_prompts > 0 {
                bits.push(format!(
                    "{} pending prompt{}",
                    summary.pending_prompts,
                    if summary.pending_prompts == 1 {
                        ""
                    } else {
                        "s"
                    }
                ));
            }
            if summary.unread_channels > 0 {
                bits.push(format!(
                    "{} unread channel{}",
                    summary.unread_channels,
                    if summary.unread_channels == 1 {
                        ""
                    } else {
                        "s"
                    }
                ));
            }
            lines.push(Line::from(Span::styled(
                format!(" • {}", bits.join(" · ")),
                Style::default().fg(Color::Yellow),
            )));
        }
        lines.push(Line::from(""));
        let action_hint = if summary.pending_prompts > 0 {
            " [Enter] View pending request   [Esc] Dismiss"
        } else {
            " [Enter / Esc] Dismiss"
        };
        lines.push(Line::from(Span::styled(
            action_hint,
            Style::default().fg(Color::DarkGray),
        )));

        let h = (lines.len() as u16 + 2).min(area.height);
        let rect = Rect::new(
            area.x + area.width.saturating_sub(w) / 2,
            area.y + area.height.saturating_sub(h) / 3,
            w,
            h,
        );
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Cyan))
                    .title(format!(" While you were away · {elapsed} ")),
            ),
            rect,
        );
    }

    pub(super) fn draw_mode_picker(&mut self, f: &mut ratatui::Frame, area: Rect) {
        self.mode_picker_hits.clear();
        let Some(sel) = self.mode_picker else {
            return;
        };
        let rows_spec: [(PermissionPolicy, &str, &str, Color); 4] = [
            (
                PermissionPolicy::AcceptEdits,
                "accept-edits",
                "writer edits auto; commands prompt",
                Color::Gray,
            ),
            (
                PermissionPolicy::Auto,
                "auto",
                "also safe commands, tests and builds",
                Color::Green,
            ),
            (
                PermissionPolicy::Yolo,
                "yolo",
                "writer auto; read-only still asks",
                Color::Red,
            ),
            (
                PermissionPolicy::YoloAll,
                "yolo-all",
                "everyone; shell can still change files",
                Color::LightRed,
            ),
        ];
        let w = 66u16.min(area.width.saturating_sub(2)).max(36);
        let h = (rows_spec.len() as u16 + 2).min(area.height.saturating_sub(1));
        let rx = area.right().saturating_sub(w + 1);
        let ry = area.bottom().saturating_sub(h + 1);
        let rect = Rect::new(rx, ry, w, h);
        let inner_w = w.saturating_sub(2);
        let active = self.state.permission_policy;

        let mut lines = Vec::with_capacity(rows_spec.len());
        for (i, (policy, name, desc, color)) in rows_spec.iter().enumerate() {
            let is_sel = i == sel;
            let is_active = *policy == active;
            let marker = if is_sel { "❯" } else { " " };
            let dot = if is_active { "●" } else { " " };
            let key = i + 1;
            let row_style = if is_sel {
                Style::default().bg(Color::Indexed(238))
            } else {
                Style::default()
            };
            let name_style = row_style.fg(*color).add_modifier(Modifier::BOLD);
            let desc_style = row_style.fg(Color::DarkGray);
            let key_style = row_style.fg(Color::Cyan).add_modifier(Modifier::BOLD);
            let dot_style = row_style.fg(Color::Green);
            let pad_name = format!("{name:<13}");
            let used = 2 + 4 + 13 + 2 + 2;
            let avail_desc = (inner_w as usize).saturating_sub(used);
            lines.push(Line::from(vec![
                Span::styled(format!(" {marker} "), row_style.fg(Color::Yellow)),
                Span::styled(format!("[{key}] "), key_style),
                Span::styled(pad_name, name_style),
                Span::styled(format!("{dot} "), dot_style),
                Span::styled(truncate_chars(desc, avail_desc), desc_style),
            ]));
            let y = ry + 1 + i as u16;
            if y < rect.bottom().saturating_sub(1) {
                self.mode_picker_hits
                    .push((Rect::new(rx + 1, y, inner_w, 1), *policy));
            }
        }
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Cyan))
                    .title(" Mode (1-4 · ↑↓ · Enter · Esc) "),
            ),
            rect,
        );
    }

    pub(super) fn draw_target_picker(&mut self, f: &mut ratatui::Frame, area: Rect) {
        self.target_picker_hits.clear();
        let Some(sel) = self.target_picker else {
            return;
        };
        let rows = self.target_picker_rows();
        if rows.is_empty() {
            return;
        }
        let sel = sel.min(rows.len() - 1);
        self.target_picker = Some(sel);

        let is_last = matches!(self.state.default_target, state::DefaultTarget::Last);
        let is_always = matches!(self.state.default_target, state::DefaultTarget::Member(_));
        let is_all = matches!(self.state.default_target, state::DefaultTarget::All);
        let concrete = self.state.default_concrete_member();

        let w = 62u16.min(area.width.saturating_sub(2)).max(36);
        // +1 row for the `── Mode ──` divider separating agents from routing mode.
        let h = (rows.len() as u16 + 3).min(area.height.saturating_sub(1));
        let rx = self
            .areas
            .main_input
            .x
            .min(area.right().saturating_sub(w + 1));
        let ry = self
            .areas
            .main_input
            .y
            .saturating_sub(h)
            .max(area.y.saturating_add(1));
        let rect = Rect::new(rx, ry, w, h);
        let inner_w = w.saturating_sub(2);

        let mut lines = Vec::with_capacity(rows.len() + 1);
        let mut vis_row: u16 = 0;
        for (i, action) in rows.iter().enumerate() {
            if matches!(action, TargetPickerAction::ModeLast) {
                let title = " ── Mode ";
                let fill = "─"
                    .repeat((inner_w as usize).saturating_sub(UnicodeWidthStr::width(title) + 1));
                lines.push(Line::from(Span::styled(
                    format!("{title}{fill}"),
                    Style::default().fg(Color::DarkGray),
                )));
                vis_row += 1;
            }
            let is_sel = i == sel;
            let row_style = if is_sel {
                Style::default().bg(Color::Indexed(238))
            } else {
                Style::default()
            };
            let marker = if is_sel { "❯" } else { " " };
            let key_style = row_style.fg(Color::Cyan).add_modifier(Modifier::BOLD);
            let dot_style = row_style.fg(Color::Green);
            let desc_style = row_style.fg(Color::DarkGray);

            let line = match action {
                TargetPickerAction::Member(name) => {
                    let is_active = !is_all && concrete.as_deref() == Some(name.as_str());
                    let dot = if is_active { "●" } else { " " };
                    let color = member_color(&self.state, name);
                    let write = if self.state.can_write(name) {
                        "writer"
                    } else {
                        "read-only"
                    };
                    let key = i + 1;
                    let pad = format!("@{name:<12}");
                    let used = 3 + 4 + 13 + 2 + 1;
                    let avail = (inner_w as usize).saturating_sub(used);
                    Line::from(vec![
                        Span::styled(format!(" {marker} "), row_style.fg(Color::Yellow)),
                        Span::styled(format!("[{key}] "), key_style),
                        Span::styled(pad, row_style.fg(color).add_modifier(Modifier::BOLD)),
                        Span::styled(format!("{dot} "), dot_style),
                        Span::styled(truncate_chars(write, avail), desc_style),
                    ])
                }
                TargetPickerAction::All => {
                    let dot = if is_all { "●" } else { " " };
                    let key = i + 1;
                    let pad = format!("{:<13}", "@all");
                    let used = 3 + 4 + 13 + 2 + 1;
                    let avail = (inner_w as usize).saturating_sub(used);
                    Line::from(vec![
                        Span::styled(format!(" {marker} "), row_style.fg(Color::Yellow)),
                        Span::styled(format!("[{key}] "), key_style),
                        Span::styled(pad, row_style.fg(Color::White).add_modifier(Modifier::BOLD)),
                        Span::styled(format!("{dot} "), dot_style),
                        Span::styled(
                            truncate_chars("send to every active agent", avail),
                            desc_style,
                        ),
                    ])
                }
                TargetPickerAction::ModeLast => {
                    let dot = if is_last { "●" } else { " " };
                    let pad = format!("{:<13}", "follow last");
                    let used = 3 + 4 + 13 + 2 + 1;
                    let avail = (inner_w as usize).saturating_sub(used);
                    Line::from(vec![
                        Span::styled(format!(" {marker} "), row_style.fg(Color::Yellow)),
                        Span::styled("[l] ", key_style),
                        Span::styled(pad, row_style.fg(Color::White).add_modifier(Modifier::BOLD)),
                        Span::styled(format!("{dot} "), dot_style),
                        Span::styled(
                            truncate_chars("switches when you @mention", avail),
                            desc_style,
                        ),
                    ])
                }
                TargetPickerAction::ModeAlways => {
                    let dot = if is_always { "●" } else { " " };
                    let pad = format!("{:<13}", "always");
                    let used = 3 + 4 + 13 + 2 + 1;
                    let avail = (inner_w as usize).saturating_sub(used);
                    Line::from(vec![
                        Span::styled(format!(" {marker} "), row_style.fg(Color::Yellow)),
                        Span::styled("[a] ", key_style),
                        Span::styled(pad, row_style.fg(Color::White).add_modifier(Modifier::BOLD)),
                        Span::styled(format!("{dot} "), dot_style),
                        Span::styled(
                            truncate_chars("pinned to the chosen agent", avail),
                            desc_style,
                        ),
                    ])
                }
            };
            lines.push(line);
            let y = ry + 1 + vis_row;
            vis_row += 1;
            if y < rect.bottom().saturating_sub(1) {
                self.target_picker_hits
                    .push((Rect::new(rx + 1, y, inner_w, 1), action.clone()));
            }
        }
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Cyan))
                    .title(" Talk to (1-9 · l: last · a: always · Esc) "),
            ),
            rect,
        );
    }

    pub(super) fn draw_pane_filter_picker(&mut self, f: &mut ratatui::Frame, area: Rect) {
        self.pane_filter_picker_hits.clear();
        let Some((pane_idx, sel)) = self.pane_filter_picker else {
            return;
        };
        let Some(pane) = self.agent_panes.get(pane_idx) else {
            self.pane_filter_picker = None;
            return;
        };
        let choices = self.pane_filter_choices(pane_idx);
        if choices.is_empty() {
            return;
        }
        let sel = sel.min(choices.len() - 1);
        self.pane_filter_picker = Some((pane_idx, sel));
        let active_filter = pane.filter.clone();
        let anchor = pane.header_rect;

        let w = 34u16.min(area.width.saturating_sub(2)).max(24);
        let h = (choices.len() as u16 + 2).min(area.height.saturating_sub(2));
        let rx = anchor.x.min(area.right().saturating_sub(w + 1));
        let ry = (anchor.y + 1).min(area.bottom().saturating_sub(h + 1));
        let rect = Rect::new(rx, ry, w, h);
        let inner_w = w.saturating_sub(2);

        let mut lines = Vec::with_capacity(choices.len());
        for (i, choice) in choices.iter().enumerate() {
            let is_sel = i == sel;
            let is_active = *choice == active_filter;
            let row_style = if is_sel {
                Style::default().bg(Color::Indexed(238))
            } else {
                Style::default()
            };
            let marker = if is_sel { "❯" } else { " " };
            let dot = if is_active { "●" } else { " " };
            let key = i + 1;
            let (label, color) = match choice {
                PaneFilter::All => ("Others".to_string(), Color::White),
                PaneFilter::Member(m) => (format!("@{m}"), member_color(&self.state, m)),
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {marker} "), row_style.fg(Color::Yellow)),
                Span::styled(
                    format!("[{key}] "),
                    row_style.fg(Color::Cyan).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("{dot} "), row_style.fg(Color::Green)),
                Span::styled(
                    truncate_chars(&label, (inner_w as usize).saturating_sub(10)),
                    row_style.fg(color).add_modifier(Modifier::BOLD),
                ),
            ]));
            let y = ry + 1 + i as u16;
            if y < rect.bottom().saturating_sub(1) {
                self.pane_filter_picker_hits
                    .push((Rect::new(rx + 1, y, inner_w, 1), choice.clone()));
            }
        }
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Cyan))
                    .title(" Show agent (1-9 · Esc) "),
            ),
            rect,
        );
    }

    pub(super) fn draw_msg_action_menu(&mut self, f: &mut ratatui::Frame, area: Rect) {
        self.msg_action_menu_hits.clear();
        let Some(menu) = self.msg_action_menu.as_mut() else {
            return;
        };
        if menu.actions.is_empty() {
            self.msg_action_menu = None;
            return;
        }
        menu.sel = menu.sel.min(menu.actions.len() - 1);
        let sel = menu.sel;
        let anchor = menu.anchor;
        let actions = menu.actions.clone();

        let max_label_w = actions
            .iter()
            .map(|(lbl, _)| UnicodeWidthStr::width(lbl.as_str()))
            .max()
            .unwrap_or(18);
        let w = ((max_label_w + 11) as u16)
            .clamp(28, 46)
            .min(area.width.saturating_sub(2));
        let h = (actions.len() as u16 + 2).min(area.height.saturating_sub(2));
        let rx = anchor
            .right()
            .saturating_sub(w)
            .max(area.x.saturating_add(1))
            .min(area.right().saturating_sub(w + 1));
        let below_y = anchor.y.saturating_add(1);
        let ry = if below_y + h <= area.bottom().saturating_sub(1) {
            below_y
        } else {
            anchor.y.saturating_sub(h).max(area.y.saturating_add(1))
        };
        let rect = Rect::new(rx, ry, w, h);
        let inner_w = w.saturating_sub(2);

        let mut lines = Vec::with_capacity(actions.len());
        for (i, (label, act)) in actions.iter().enumerate() {
            let is_sel = i == sel;
            let row_style = if is_sel {
                Style::default().bg(Color::Indexed(238))
            } else {
                Style::default()
            };
            let marker = if is_sel { "❯" } else { " " };
            let key = i + 1;
            let fg = match act {
                MsgAction::OpenThread(_) => Color::Yellow,
                MsgAction::OpenAgentView(agent, _) => member_color(&self.state, agent),
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {marker} "), row_style.fg(Color::Yellow)),
                Span::styled(
                    format!("[{key}] "),
                    row_style.fg(Color::Cyan).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_chars(label, (inner_w as usize).saturating_sub(8)),
                    row_style.fg(fg).add_modifier(Modifier::BOLD),
                ),
            ]));
            let y = ry + 1 + i as u16;
            if y < rect.bottom().saturating_sub(1) {
                self.msg_action_menu_hits
                    .push((Rect::new(rx + 1, y, inner_w, 1), act.clone()));
            }
        }
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Cyan))
                    .title(" Message (1-2 · Esc) "),
            ),
            rect,
        );
    }
}
