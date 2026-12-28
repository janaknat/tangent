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
            Focus::Main | Focus::Vim | Focus::Tangerine | Focus::Dispatch => self.areas.main_input,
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
            Focus::Main | Focus::Vim | Focus::Tangerine | Focus::Dispatch => self.areas.main_input,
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
}
