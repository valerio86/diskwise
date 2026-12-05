//! Drawing. Everything here reads `App`; nothing changes state.
//!
//! The look follows Claude Code's own dialogs: brand and tabs on one line with
//! the active tab filled in the accent color, bold headings with muted detail
//! lines instead of boxes, and bars drawn as an accent fill on a slate track.

use std::time::Duration;

use diskwise_core::rules::Safety;
use diskwise_core::scan::ScanProgress;
use diskwise_core::{Finding, NodeKind, human_bytes};
use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Clear, HighlightSpacing, Paragraph, Row, Table, TableState,
    Wrap,
};

use super::app::{
    AiState, App, DupeState, Modal, NOT_A_SUGGESTION, OtRow, SETTING_ROWS, SRow, Section, Tab,
};
use super::theme::th;
use diskwise_core::dupes::Action as DupeAction;
use diskwise_core::overtime::signed;

const DETAILS_HEIGHT: u16 = 8;
const BAR_WIDTH: usize = 12;

pub fn safety_style(s: Safety) -> Style {
    Style::new().fg(match s {
        Safety::Safe => th().safe,
        Safety::Caution => th().caution,
        Safety::Review => th().review,
    })
}

fn muted() -> Style {
    Style::new().fg(th().muted)
}

fn accent() -> Style {
    Style::new().fg(th().accent)
}

/// A section separator with a bold heading: `── Details ─────`.
fn section(title: &str) -> Block<'static> {
    Block::new()
        .borders(Borders::TOP)
        .border_type(BorderType::Plain)
        .border_style(Style::new().fg(th().rule))
        .title(Span::styled(format!(" {title} "), Style::new().bold()))
        .title_style(Style::new().fg(ratatui::style::Color::Reset))
        .padding(ratatui::widgets::Padding::horizontal(1))
}

/// Key hints: the key in the accent color, its label muted.
fn key_hints(pairs: &[(&str, &str)]) -> Vec<Span<'static>> {
    let mut spans = vec![Span::raw(" ")];
    for (i, (key, label)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled(key.to_string(), accent().bold()));
        spans.push(Span::styled(format!(" {label}"), muted()));
    }
    spans
}

pub fn draw(f: &mut Frame, app: &App) {
    // A message (an error, what an action did) gets rows of its own above the
    // key hints, wrapped, so the hints stay and nothing is cut off.
    let status = app
        .status
        .as_deref()
        .map(|s| status_lines(s, f.area().width.saturating_sub(2) as usize))
        .unwrap_or_default();
    let [tabs, _, location, main, details, status_area, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Min(4),
        Constraint::Length(DETAILS_HEIGHT),
        Constraint::Length(status.len() as u16),
        Constraint::Length(1),
    ])
    .areas(f.area());

    draw_tabs(f, app, tabs);
    draw_location(f, app, location);
    match app.tab {
        Tab::Browse => {
            draw_browser(f, app, main);
            draw_entry_details(f, app, details);
        }
        Tab::Suggestions => {
            // What changed over time, in short, above the list.
            let lines = app.overtime_lines();
            let [summary, list] = Layout::vertical([
                Constraint::Length(if lines.is_empty() {
                    0
                } else {
                    lines.len() as u16 + 1
                }),
                Constraint::Min(2),
            ])
            .areas(main);
            draw_overtime_summary(f, &lines, summary);
            draw_suggestions(f, app, list);
            draw_suggestion_details(f, app, details);
        }
        Tab::Duplicates => {
            draw_dupes(f, app, main);
            draw_dupe_details(f, app, details);
        }
        Tab::OverTime => {
            draw_overtime(f, app, main);
            draw_ot_details(f, app, details);
        }
        Tab::Settings => {
            draw_settings(f, app, main);
            draw_setting_details(f, app, details);
        }
    }
    let caution = Style::new().fg(th().caution);
    let text: Vec<Line> = status
        .into_iter()
        .map(|l| Line::from(Span::styled(format!(" {l}"), caution)))
        .collect();
    f.render_widget(Paragraph::new(text), status_area);
    draw_footer(f, app, footer);
    if let Some(m) = &app.modal {
        draw_modal(f, m);
    }
}

/// `diskwise   Browse   Suggestions · 24          20.5 GB cleanable now`
fn draw_tabs(f: &mut Frame, app: &App, area: Rect) {
    let tab = |label: String, active: bool| {
        if active {
            Span::styled(format!(" {label} "), th().filled(th().accent))
        } else {
            Span::styled(format!(" {label} "), Style::new().bold())
        }
    };
    let cleanable: u64 = app
        .findings
        .iter()
        .filter(|f| f.reclaimable() && f.safety != Safety::Review)
        .map(|f| f.bytes)
        .sum();
    let [left, right] =
        Layout::horizontal([Constraint::Min(30), Constraint::Length(30)]).areas(area);
    f.render_widget(
        Line::from(vec![
            Span::styled(" diskwise ", accent().bold()),
            Span::raw("  "),
            tab(
                format!("Suggestions · {}", app.findings.len()),
                app.tab == Tab::Suggestions,
            ),
            Span::raw("  "),
            tab("Browse".into(), app.tab == Tab::Browse),
            Span::raw("  "),
            tab(
                match &app.dupe_state {
                    DupeState::Ready { .. } => format!("Duplicates · {}", app.dupe_groups.len()),
                    DupeState::Checking { .. } => "Duplicates …".into(),
                    _ => "Duplicates".into(),
                },
                app.tab == Tab::Duplicates,
            ),
            Span::raw("  "),
            tab("Over time".into(), app.tab == Tab::OverTime),
            Span::raw("  "),
            tab("Settings".into(), app.tab == Tab::Settings),
        ]),
        left,
    );
    f.render_widget(
        Line::from(vec![
            Span::styled(human_bytes(cleanable), Style::new().fg(th().safe).bold()),
            Span::styled(" cleanable now ", muted()),
        ])
        .right_aligned(),
        right,
    );
}

/// Bold heading (where we are) with a muted line under it (what's here), plus the
/// disk's fill level on the right as a bar, like Claude Code's usage meters.
fn draw_location(f: &mut Frame, app: &App, area: Rect) {
    let [left, right] = Layout::horizontal([
        Constraint::Min(20),
        Constraint::Length(BAR_WIDTH as u16 + 28),
    ])
    .areas(area);
    let (title, subtitle) = match app.tab {
        Tab::Browse => {
            let dir = app.current_dir();
            (
                app.current_path(),
                format!(
                    "{} · {} files · sorted by {}",
                    human_bytes(dir.allocated),
                    dir.files,
                    app.sort.label()
                ),
            )
        }
        Tab::Suggestions => (
            "What you could clean up".to_string(),
            "Safest first · ⏎ shows an item in the browser".to_string(),
        ),
        Tab::Duplicates => (
            "Copies of the same folders and files".to_string(),
            match &app.dupe_state {
                DupeState::Checking { progress, .. } => {
                    use std::sync::atomic::Ordering::Relaxed;
                    let (done, total) = (
                        progress.done_bytes.load(Relaxed),
                        progress.total_bytes.load(Relaxed),
                    );
                    if total == 0 {
                        "Looking for files with the same size …".to_string()
                    } else {
                        format!(
                            "Comparing contents: {} of {} …",
                            human_bytes(done),
                            human_bytes(total)
                        )
                    }
                }
                DupeState::Ready { shared, kept } => {
                    let mut s = format!(
                        "{} reclaimable · folders first · the first copy is kept",
                        human_bytes(app.dupes_reclaimable())
                    );
                    if *kept > 0 {
                        s.push_str(&format!(" · {kept} kept as they are"));
                    }
                    if *shared > 0 {
                        s.push_str(&format!(" · {shared} already shared"));
                    }
                    s
                }
                DupeState::Unavailable(why) => why.clone(),
                DupeState::NotStarted => String::new(),
            },
        ),
        Tab::Settings => (
            "Settings".to_string(),
            match &app.settings_problem {
                Some(_) => {
                    "Your settings file couldn't be read: nothing is saved over it".to_string()
                }
                None => {
                    "Saved as you change them · ←→ or space to change · ⏎ on an action".to_string()
                }
            },
        ),
        Tab::OverTime => (
            "What changed over time".to_string(),
            match app.ot.as_ref().and_then(|o| o.growth.as_ref()) {
                Some(g) => format!(
                    "Compared with the scan of {} · information only · ⏎ shows an item in the browser",
                    crate::date_time(g.since)
                ),
                None => "Information only · ⏎ shows an item in the browser".to_string(),
            },
        ),
    };
    f.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(format!(" {title}"), Style::new().bold())),
            Line::from(Span::styled(format!(" {subtitle}"), muted())),
        ]),
        left,
    );

    let disk = app.snap.system.as_ref().and_then(|s| match &s.container {
        Some(c) => Some((c.capacity, c.free)),
        None => s.filesystem.map(|u| (u.capacity, u.free)),
    });
    if let Some((cap, free)) = disk {
        let used = cap.saturating_sub(free);
        let frac = used as f64 / cap.max(1) as f64;
        let mut bar_line = bar(frac, BAR_WIDTH);
        bar_line.push(Span::styled(
            format!(" {:.0}% full", frac * 100.0),
            Style::new().bold(),
        ));
        f.render_widget(
            Paragraph::new(vec![
                Line::from(bar_line).right_aligned(),
                Line::from(Span::styled(
                    format!("{} free of {} ", human_bytes(free), human_bytes(cap)),
                    muted(),
                ))
                .right_aligned(),
            ]),
            right,
        );
    }
}

/// A bar as an accent fill on a slate track, with eighth-block precision at the
/// edge. Colors are set per span (including background), so the bar looks the
/// same on the selected row.
fn bar(fraction: f64, width: usize) -> Vec<Span<'static>> {
    const PARTS: [&str; 8] = [" ", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    if !th().has_color() {
        let full = (fraction.clamp(0.0, 1.0) * width as f64).round() as usize;
        return vec![Span::raw(format!(
            "{}{}",
            "█".repeat(full),
            "░".repeat(width - full)
        ))];
    }
    let eighths = (fraction.clamp(0.0, 1.0) * (width * 8) as f64).round() as usize;
    let full = eighths / 8;
    let mut spans = vec![Span::styled(" ".repeat(full), Style::new().bg(th().accent))];
    let mut used = full;
    if !eighths.is_multiple_of(8) {
        spans.push(Span::styled(
            PARTS[eighths % 8],
            Style::new().fg(th().accent).bg(th().track),
        ));
        used += 1;
    }
    spans.push(Span::styled(
        " ".repeat(width.saturating_sub(used)),
        Style::new().bg(th().track),
    ));
    spans
}

/// Selection is drawn as the selected row's base style (see `Theme::selected`),
/// so the highlight itself only adds the pointer.
fn selection_table<'a>(table: Table<'a>) -> Table<'a> {
    table
        .row_highlight_style(Style::new())
        .highlight_symbol(Span::styled("❯ ", accent().bold()))
        .highlight_spacing(HighlightSpacing::Always)
        .column_spacing(2)
}

fn draw_browser(f: &mut Frame, app: &App, area: Rect) {
    let total = app.current_dir().allocated.max(1);
    let rows: Vec<Row> = app
        .entries()
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let frac = e.allocated as f64 / total as f64;
            let name = match e.kind {
                NodeKind::Dir => {
                    Line::from(Span::styled(format!("{}/", e.name), Style::new().bold()))
                }
                NodeKind::File => Line::from(e.name.clone()),
                NodeKind::Rest => Line::from(Span::styled(
                    format!("({} smaller items)", e.files + e.dirs),
                    muted(),
                )),
                // Links: italic and muted, with where they point.
                NodeKind::Link => Line::from(vec![
                    Span::styled(e.name.clone(), muted().italic()),
                    Span::styled(
                        format!(" → {}", e.target.as_deref().unwrap_or("?")),
                        muted().italic(),
                    ),
                ]),
            };
            let tag = app
                .entry_path(e)
                .map(|p| tag_for(app, &p, e.kind))
                .unwrap_or_default();
            Row::new(vec![
                Cell::from(Line::from(human_bytes(e.allocated)).right_aligned()),
                Cell::from(Line::from(bar(frac, BAR_WIDTH))),
                Cell::from(Line::from(format!("{:.1}%", frac * 100.0)).right_aligned())
                    .style(muted()),
                Cell::from(name),
                Cell::from(tag),
            ])
            .style(if i == app.selected {
                th().selected()
            } else {
                Style::new()
            })
        })
        .collect();
    let table = Table::new(
        rows,
        [
            Constraint::Length(9),
            Constraint::Length(BAR_WIDTH as u16),
            Constraint::Length(6),
            Constraint::Fill(3),
            Constraint::Fill(2),
        ],
    );
    let mut state = TableState::default().with_selected(Some(app.selected));
    f.render_stateful_widget(selection_table(table), area, &mut state);
}

/// Right-hand tag for a browser row: the suggestion covering it, or how much is
/// cleanable inside a folder.
fn tag_for(app: &App, path: &str, kind: NodeKind) -> Line<'static> {
    if let Some(c) = app.coverage(path).filter(|c| c.direct) {
        let style = safety_style(c.finding.safety);
        return Line::from(vec![
            Span::styled("● ", style),
            Span::styled(c.finding.title.clone(), style),
        ]);
    }
    let inside = app.cleanable_below(path);
    if kind == NodeKind::Dir && inside > 0 {
        return Line::from(vec![
            Span::styled(human_bytes(inside), Style::new().fg(th().safe)),
            Span::styled(" cleanable inside", muted()),
        ]);
    }
    Line::default()
}

fn age(newest_mtime: i64, now: i64) -> String {
    if newest_mtime <= 0 {
        return "unknown".into();
    }
    let days = (now - newest_mtime).max(0) / 86_400;
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        2..=60 => format!("{days} days ago"),
        61..=730 => format!("{} months ago", days / 30),
        _ => format!("{} years ago", days / 365),
    }
}

/// Text with `commands` in backticks: commands drawn in the accent color (bold,
/// which also shows without color), backticks dropped. A terminal can't offer a
/// Copy button, but the command stands out and can be selected.
fn rich(text: &str, base: Style) -> Vec<Span<'static>> {
    text.split('`')
        .enumerate()
        .filter(|(_, part)| !part.is_empty())
        .map(|(i, part)| {
            if i % 2 == 1 {
                Span::styled(part.to_string(), accent().bold())
            } else {
                Span::styled(part.to_string(), base)
            }
        })
        .collect()
}

fn finding_lines(f: &Finding) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(vec![
            Span::styled(format!("● {} ", f.safety), safety_style(f.safety).bold()),
            Span::styled(f.title.clone(), Style::new().bold()),
            Span::styled(format!("   {} · {}", f.category, f.action), muted()),
        ]),
        Line::from(f.why.clone()),
        Line::from(
            [
                vec![Span::styled("→ ", accent().bold())],
                rich(&f.how, Style::new()),
            ]
            .concat(),
        ),
    ];
    if let Some(p) = &f.prevent {
        lines.push(Line::from(
            [vec![Span::styled("Prevent: ", muted())], rich(p, muted())].concat(),
        ));
    }
    lines
}

fn draw_entry_details(f: &mut Frame, app: &App, area: Rect) {
    let block = section("Details");
    let Some(e) = app.selected_node() else {
        f.render_widget(Paragraph::new(" Empty folder.").block(block), area);
        return;
    };
    let now = app.snap.scanned_at;
    let mut lines = Vec::new();
    match app.entry_path(e) {
        Some(path) => {
            let mut facts = format!("{} on disk", human_bytes(e.allocated));
            if e.kind == NodeKind::Dir {
                facts.push_str(&format!(" · {} files · {} folders", e.files, e.dirs));
            }
            facts.push_str(&format!(" · last changed {}", age(e.newest_mtime, now)));
            if e.incomplete {
                facts.push_str(" · partly unreadable");
            }
            lines.push(Line::from(Span::styled(path.clone(), Style::new().bold())));
            if e.kind == NodeKind::Link {
                lines.push(Line::from(Span::styled(
                    format!(
                        "Link to {}",
                        e.target.as_deref().unwrap_or("an unknown target")
                    ),
                    muted().italic(),
                )));
                lines.push(Line::from(
                    "What it points to is stored (and counted) there, not here. ⏎ follows the link.",
                ));
                f.render_widget(
                    Paragraph::new(lines).wrap(Wrap { trim: true }).block(block),
                    area,
                );
                return;
            }
            lines.push(Line::from(Span::styled(facts, muted())));
            match app.coverage(&path) {
                Some(c) if c.direct => lines.extend(finding_lines(c.finding)),
                Some(c) => lines.push(Line::from(
                    [
                        vec![
                            Span::raw("Inside "),
                            Span::styled(c.finding.title.clone(), safety_style(c.finding.safety)),
                            Span::styled(format!(" ({}): ", c.finding.safety), muted()),
                        ],
                        rich(&c.finding.how, muted()),
                    ]
                    .concat(),
                )),
                None => lines.push(Line::from(Span::styled(
                    "No suggestion covers this item.",
                    muted(),
                ))),
            }
        }
        None => lines.push(Line::from(Span::styled(
            format!(
                "{} files and {} folders, each smaller than {}.",
                e.files,
                e.dirs,
                human_bytes(app.snap.min_node_size)
            ),
            muted(),
        ))),
    }
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: true }).block(block),
        area,
    );
}

/// `~` for the home folder wherever it appears in a sentence.
fn tilde_all(text: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if home.len() > 1 => text.replace(&format!("{home}/"), "~/"),
        _ => text.to_string(),
    }
}

fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && path.starts_with(&home) => {
            let rest = &path[home.len()..];
            if rest.is_empty() || rest.starts_with('/') {
                format!("~{rest}")
            } else {
                path.into()
            }
        }
        _ => path.into(),
    }
}

fn draw_suggestions(f: &mut Frame, app: &App, area: Rect) {
    let mut rows: Vec<Row> = app
        .findings
        .iter()
        .enumerate()
        .map(|(i, fd)| {
            let size = if fd.size_known {
                human_bytes(fd.bytes)
            } else {
                "size ?".into()
            };
            let location = match fd.items.as_slice() {
                [] => String::new(),
                [one] => tilde(&one.path),
                [first, rest @ ..] => format!("{} (+{} more)", tilde(&first.path), rest.len()),
            };
            Row::new(vec![
                Cell::from(Line::from(size).right_aligned()),
                Cell::from(Line::from(vec![
                    Span::styled("● ", safety_style(fd.safety)),
                    Span::styled(fd.safety.to_string(), safety_style(fd.safety)),
                ])),
                Cell::from(fd.title.clone()),
                Cell::from(Span::styled(fd.action.to_string(), muted())),
                Cell::from(Span::styled(location, muted())),
            ])
            .style(if i == app.suggestion {
                th().selected()
            } else {
                Style::new()
            })
        })
        .collect();
    // Unrecognized folders, under a heading row of their own: guesses, never
    // suggestions, so no safety level and no action.
    let mut selected = app.suggestion;
    if !app.ai_rows.is_empty() || matches!(app.ai_state, AiState::Unavailable(_)) {
        let (title, status) = app.ai_heading();
        rows.push(Row::new(vec![
            Cell::from(""),
            Cell::from(""),
            Cell::from(Span::styled(title, accent().bold())),
            Cell::from(""),
            Cell::from(Span::styled(status, accent())),
        ]));
        if selected >= app.findings.len() {
            selected += 1;
        }
        let asking = app.ai_current();
        for (i, r) in app.ai_rows.iter().enumerate() {
            let (owner, note) = match &r.answer {
                Some(Ok(e)) => (format!("Probably {}", e.owner), "AI guess".to_string()),
                Some(Err(_)) => ("No answer".to_string(), "AI guess".to_string()),
                None if asking == Some(i) => ("Asking…".to_string(), String::new()),
                None if matches!(app.ai_state, AiState::Unavailable(_)) => {
                    ("Not asked".to_string(), String::new())
                }
                None => ("Waiting".to_string(), String::new()),
            };
            rows.push(
                Row::new(vec![
                    Cell::from(Line::from(human_bytes(r.request.bytes)).right_aligned()),
                    Cell::from(Span::styled("○ guess", muted())),
                    Cell::from(owner),
                    Cell::from(Span::styled(note, muted())),
                    Cell::from(Span::styled(tilde(&r.request.path), muted())),
                ])
                .style(if app.findings.len() + i == app.suggestion {
                    th().selected()
                } else {
                    Style::new()
                }),
            );
        }
    }
    let table = Table::new(
        rows,
        [
            Constraint::Length(9),
            Constraint::Length(9),
            Constraint::Length(36),
            Constraint::Length(20),
            Constraint::Fill(1),
        ],
    );
    let mut state = TableState::default().with_selected(Some(selected));
    f.render_stateful_widget(selection_table(table), area, &mut state);
}

fn draw_guess_details(f: &mut Frame, app: &App, row: &super::app::AiRow, area: Rect) {
    let r = &row.request;
    let mut lines = vec![
        Line::from(Span::styled(
            format!("  {}  {}", human_bytes(r.bytes), tilde(&r.path)),
            Style::new().bold(),
        )),
        Line::from(""),
    ];
    let model = app.ai_model.as_deref().unwrap_or("local model");
    match &row.answer {
        Some(Ok(e)) => {
            lines.push(Line::from(vec![
                Span::styled("  Probably: ", muted()),
                Span::raw(e.owner.clone()),
            ]));
            lines.push(Line::from(vec![
                Span::styled("  What it may be: ", muted()),
                Span::raw(e.what.clone()),
            ]));
            lines.push(Line::from(Span::styled(
                format!(
                    "  Guessed by the {model} on this machine, which says {} confidence.",
                    e.confidence
                ),
                muted(),
            )));
        }
        Some(Err(why)) => lines.push(Line::from(Span::styled(
            format!("  The {model} gave no usable answer: {why}"),
            muted(),
        ))),
        None => lines.push(Line::from(Span::styled(
            match &app.ai_state {
                AiState::Unavailable(why) => format!("  {why}"),
                _ => format!("  Asking the {model}…"),
            },
            muted(),
        ))),
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!("  {NOT_A_SUGGESTION}"),
        Style::new().fg(th().caution),
    )));
    lines.push(Line::from(""));
    let names: Vec<&str> = r.items.iter().map(|c| c.name.as_str()).collect();
    lines.push(Line::from(Span::styled(
        format!(
            "  Sent to the model (on this machine, never file contents): {}, its size, when it last changed{}",
            r.shown,
            if names.is_empty() {
                String::new()
            } else {
                format!(", and the names of its largest items: {}", names.join(", "))
            }
        ),
        muted(),
    )));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(section("Unrecognized folder · AI guess")),
        area,
    );
}

fn draw_suggestion_details(f: &mut Frame, app: &App, area: Rect) {
    let block = section("Details");
    if let Some(row) = app.selected_ai_row() {
        return draw_guess_details(f, app, row, area);
    }
    if let AiState::Unavailable(why) = &app.ai_state
        && app.suggestion >= app.findings.len()
    {
        f.render_widget(
            Paragraph::new(format!(" {why}"))
                .wrap(Wrap { trim: false })
                .block(block),
            area,
        );
        return;
    }
    let Some(fd) = app.selected_finding() else {
        f.render_widget(Paragraph::new(" No suggestions.").block(block), area);
        return;
    };
    let mut lines = finding_lines(fd);
    for item in fd.items.iter().take(3) {
        let from = item
            .source
            .as_ref()
            .map(|h| format!("  (from {h})"))
            .unwrap_or_default();
        lines.push(Line::from(Span::styled(
            format!(
                "  {:>9}  {}{from}",
                human_bytes(item.bytes),
                tilde(&item.path)
            ),
            muted(),
        )));
    }
    if fd.items.len() > 3 {
        lines.push(Line::from(Span::styled(
            format!("  … and {} more", fd.items.len() - 3),
            muted(),
        )));
    }
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block),
        area,
    );
}

fn draw_settings(f: &mut Frame, app: &App, area: Rect) {
    // Headings are full-width lines; items are label + value.
    let lines: Vec<Line> = SETTING_ROWS
        .iter()
        .enumerate()
        .map(|(i, r)| match *r {
            SRow::Heading(t) => Line::from(Span::styled(format!("  {t}"), accent().bold())),
            SRow::Item(k) => {
                let (label, value, _) = app.setting_text(k);
                let selected = i == app.settings_sel;
                let line = Line::from(vec![
                    Span::styled(if selected { "❯ " } else { "  " }, accent().bold()),
                    Span::raw(format!("  {label:<26}")),
                    Span::styled(
                        value,
                        if selected {
                            Style::new().bold()
                        } else {
                            muted()
                        },
                    ),
                ]);
                if selected {
                    line.style(th().selected())
                } else {
                    line
                }
            }
        })
        .collect();
    // Keep the selection in view.
    let h = area.height as usize;
    let top = app.settings_sel.saturating_sub(h.saturating_sub(2));
    f.render_widget(Paragraph::new(lines).scroll((top as u16, 0)), area);
}

fn draw_setting_details(f: &mut Frame, app: &App, area: Rect) {
    let Some(k) = app.settings_row() else {
        f.render_widget(Paragraph::new("").block(section("About")), area);
        return;
    };
    let (label, _, help) = app.setting_text(k);
    let mut lines = vec![Line::from(Span::styled(format!("  {help}"), muted()))];
    if k == super::app::SKey::RunNow
        && let Some(r) = &app.schedule.last
    {
        for fo in &r.folders {
            lines.push(Line::from(Span::styled(
                format!(
                    "  {}: {}",
                    tilde(&fo.root),
                    fo.error.clone().unwrap_or_else(|| human_bytes(fo.bytes))
                ),
                muted(),
            )));
        }
        if r.full_disk_access == Some(false) {
            lines.push(Line::from(Span::styled(
                format!(
                    "  The job had no Full Disk Access: add {} in System Settings → Privacy & Security → Full Disk Access.",
                    app.schedule.program.as_deref().unwrap_or("the program")
                ),
                Style::new().fg(th().caution),
            )));
        }
    }
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(section(label)),
        area,
    );
}

/// The Suggestions tab's "over time" lines, with where to see more.
fn draw_overtime_summary(f: &mut Frame, lines: &[String], area: Rect) {
    if lines.is_empty() {
        return;
    }
    let mut out: Vec<Line> = lines
        .iter()
        .map(|l| Line::from(vec![Span::styled(" ◷ ", accent()), Span::raw(tilde_all(l))]))
        .collect();
    if let Some(last) = out.last_mut() {
        last.push_span(Span::styled("   4 shows more", muted()));
    }
    f.render_widget(Paragraph::new(out), area);
}

fn draw_overtime(f: &mut Frame, app: &App, area: Rect) {
    let Some(ot) = &app.ot else {
        return;
    };
    let path_width = area.width.saturating_sub(10 + 12 + 28 + 2 * 3 + 2) as usize;
    // Headings span the whole width: drawn over their (empty) table rows below.
    let heading = |s: Section| -> Line<'static> {
        let (title, empty) = match s {
            Section::Growth if ot.trend.is_some() => {
                let t = ot.trend.as_ref().unwrap();
                let (first, last) = (t.total[0], *t.total.last().unwrap());
                return Line::from(vec![
                    Span::styled(
                        format!(
                            "Over {} days: {} → {} ({})  ",
                            (t.at.last().unwrap() - t.at[0] + 43_200) / 86_400,
                            human_bytes(first),
                            human_bytes(last),
                            signed(last as i64 - first as i64)
                        ),
                        accent().bold(),
                    ),
                    Span::styled(sparkline(&t.total, 30), accent()),
                    Span::styled(
                        if t.series.is_empty() {
                            "  Nothing grew by enough to list."
                        } else {
                            ""
                        },
                        muted(),
                    ),
                    Span::styled(
                        diskwise_core::overtime::readable_short(
                            t.unseen,
                            diskwise_core::history::DEFAULT_MIN_CHANGE,
                        )
                        .map(|n| format!("  ({n})"))
                        .unwrap_or_default(),
                        muted(),
                    ),
                ]);
            }
            Section::Growth => (
                match &ot.growth {
                    Some(g) => format!(
                        "Grew since {}: {} → {} ({})",
                        diskwise_core::overtime::short_date(g.since, g.now),
                        human_bytes(g.before),
                        human_bytes(g.after),
                        signed(g.delta())
                    ),
                    None => "Growth".into(),
                },
                match &ot.growth {
                    None => {
                        " No earlier scan of this folder yet: the next scan will show what grew."
                            .to_string()
                    }
                    Some(g) => {
                        let mut s = if g.grew.is_empty() {
                            " Nothing grew by 100 MB or more.".to_string()
                        } else {
                            String::new()
                        };
                        let net = g.now_readable_bytes as i64 - g.not_readable_bytes as i64;
                        if let Some(n) =
                            diskwise_core::overtime::readable_short(net, app.settings.min_change())
                        {
                            s.push_str(&format!("  ({n})"));
                        }
                        s
                    }
                },
            ),
            Section::Versions => (
                format!("Older versions · {}", human_bytes(ot.versions.older())),
                if ot.versions.groups.is_empty() {
                    " None found."
                } else {
                    ""
                }
                .to_string(),
            ),
            Section::Cold => (
                format!(
                    "Unchanged for {}+ years · {}",
                    ot.min_age_days / 365,
                    human_bytes(ot.cold.total())
                ),
                if ot.cold.items.is_empty() {
                    " Nothing big."
                } else {
                    ""
                }
                .to_string(),
            ),
        };
        Line::from(vec![
            Span::styled(title, accent().bold()),
            Span::styled(empty, muted()),
        ])
    };
    let rows: Vec<Row> = app
        .ot_rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let row = match *r {
                OtRow::Heading(_) => return Row::new(vec![Cell::from("")]),
                OtRow::Grew(j) => {
                    let c = &ot.growth.as_ref().unwrap().grew[j];
                    let what = if c.before == 0 {
                        "new".to_string()
                    } else {
                        format!("was {}", human_bytes(c.before))
                    };
                    Row::new(vec![
                        Cell::from(Line::from(signed(c.delta())).right_aligned()),
                        Cell::from(Span::styled(what, muted())),
                        Cell::from(middle_ellipsis(&tilde(&c.path), path_width)),
                        Cell::from(Span::styled(
                            format!("now {}", human_bytes(c.after)),
                            muted(),
                        )),
                    ])
                }
                OtRow::Trend(j) => {
                    let s = &ot.trend.as_ref().unwrap().series[j];
                    let first = s.sizes[0];
                    Row::new(vec![
                        Cell::from(Line::from(signed(s.delta())).right_aligned()),
                        Cell::from(Span::styled(
                            if first == 0 {
                                "new".to_string()
                            } else {
                                format!("was {}", human_bytes(first))
                            },
                            muted(),
                        )),
                        Cell::from(middle_ellipsis(&tilde(&s.path), path_width)),
                        Cell::from(Span::styled(sparkline(&s.sizes, 26), accent())),
                    ])
                }
                OtRow::Versions(j) => {
                    let g = &ot.versions.groups[j];
                    Row::new(vec![
                        Cell::from(Line::from(human_bytes(g.older)).right_aligned()),
                        Cell::from(Span::styled(
                            format!("{} versions", g.versions.len()),
                            muted(),
                        )),
                        Cell::from(middle_ellipsis(&tilde(&g.versions[0].path), path_width)),
                        Cell::from(Span::styled(
                            format!("newest: {}", g.versions[0].label),
                            muted(),
                        )),
                    ])
                }
                OtRow::Cold(j) => {
                    let c = &ot.cold.items[j];
                    let what = if c.is_dir {
                        format!("{} files", c.files)
                    } else {
                        "file".into()
                    };
                    Row::new(vec![
                        Cell::from(Line::from(human_bytes(c.allocated)).right_aligned()),
                        Cell::from(Span::styled(what, muted())),
                        Cell::from(middle_ellipsis(
                            &format!("{}{}", tilde(&c.path), if c.is_dir { "/" } else { "" }),
                            path_width,
                        )),
                        Cell::from(Span::styled(
                            format!(
                                "last change {}{}",
                                crate::local(c.newest_mtime, "%Y-%m"),
                                if c.synced { " · synced" } else { "" }
                            ),
                            muted(),
                        )),
                    ])
                }
            };
            if i == app.ot_sel {
                row.style(th().selected())
            } else {
                row
            }
        })
        .collect();
    let table = Table::new(
        rows,
        [
            Constraint::Length(10),
            Constraint::Length(12),
            Constraint::Fill(1),
            Constraint::Length(28),
        ],
    );
    let sel = app.ot_row().map(|_| app.ot_sel);
    let mut state = TableState::default().with_selected(sel);
    f.render_stateful_widget(selection_table(table), area, &mut state);
    for (i, r) in app.ot_rows.iter().enumerate() {
        let OtRow::Heading(s) = *r else { continue };
        let Some(y) = i.checked_sub(state.offset()) else {
            continue;
        };
        if y as u16 >= area.height {
            break;
        }
        // A blank line before every heading but the first, when there's room.
        let row = Rect::new(
            area.x + 2,
            area.y + y as u16,
            area.width.saturating_sub(2),
            1,
        );
        f.render_widget(Clear, row);
        f.render_widget(heading(s), row);
    }
}

fn draw_ot_details(f: &mut Frame, app: &App, area: Rect) {
    let (Some(ot), Some(row)) = (&app.ot, app.ot_row()) else {
        f.render_widget(Paragraph::new("").block(section("Details")), area);
        return;
    };
    let mut lines = Vec::new();
    let title = match row {
        OtRow::Heading(_) => "Details",
        OtRow::Grew(j) => {
            let c = &ot.growth.as_ref().unwrap().grew[j];
            lines.push(Line::from(format!(
                "  {} {} since the earlier scan ({} → {}).",
                tilde(&c.path),
                if c.before == 0 { "is new" } else { "grew" },
                human_bytes(c.before),
                human_bytes(c.after)
            )));
            for p in &c.parts {
                lines.push(Line::from(Span::styled(
                    format!("  {:>10}  {}", signed(p.delta()), tilde(&p.path)),
                    muted(),
                )));
            }
            "Grew"
        }
        OtRow::Trend(j) => {
            let t = ot.trend.as_ref().unwrap();
            let s = &t.series[j];
            let (first, last) = (s.sizes[0], *s.sizes.last().unwrap());
            lines.push(Line::from(format!(
                "  {}: {} → {} ({}) from {} to {}.",
                tilde(&s.path),
                human_bytes(first),
                human_bytes(last),
                signed(s.delta()),
                crate::date(t.at[0]),
                crate::date(*t.at.last().unwrap())
            )));
            let width = area.width.saturating_sub(6) as usize;
            lines.push(Line::from(Span::styled(
                format!("  {}", sparkline(&s.sizes, width.min(s.sizes.len() * 3))),
                accent(),
            )));
            lines.push(Line::from(Span::styled(
                format!(
                    "  One point per day with a scan ({} scans). Lowest {}, highest {}.",
                    s.sizes.len(),
                    human_bytes(*s.sizes.iter().min().unwrap()),
                    human_bytes(*s.sizes.iter().max().unwrap())
                ),
                muted(),
            )));
            "Trend"
        }
        OtRow::Versions(j) => {
            let g = &ot.versions.groups[j];
            let room = area.height.saturating_sub(3) as usize;
            let start = app
                .version_sel
                .saturating_sub(room.saturating_sub(1))
                .min(g.versions.len().saturating_sub(room));
            for (i, v) in g.versions.iter().enumerate().skip(start).take(room) {
                let (label, style) = if i < g.newest {
                    ("newest", accent().bold())
                } else if v.kept {
                    ("kept", muted())
                } else {
                    ("older", Style::new().fg(th().review))
                };
                let pointer = if i == app.version_sel { "❯ " } else { "  " };
                let mut notes = Vec::new();
                if v.synced {
                    notes.push("synced");
                }
                if v.reference.is_some() {
                    notes.push("may be referred to");
                }
                let row = Line::from(vec![
                    Span::styled(pointer, accent().bold()),
                    Span::styled(format!("{label:<8}"), style),
                    Span::styled(
                        format!(
                            "{}  {:>9}  ",
                            crate::date(v.mtime),
                            human_bytes(v.allocated)
                        ),
                        muted(),
                    ),
                    Span::raw(tilde(&v.path)),
                    Span::styled(
                        if notes.is_empty() {
                            String::new()
                        } else {
                            format!("  ({})", notes.join(", "))
                        },
                        muted(),
                    ),
                ]);
                lines.push(if i == app.version_sel {
                    row.style(Style::new().bold())
                } else {
                    row
                });
            }
            lines.push(Line::from(Span::styled(
                match g.by {
                    diskwise_core::versions::NewestBy::Number => {
                        "  Newest = highest version. Older ones are your call: one may be the only copy of something. p keeps one as it is."
                    }
                    diskwise_core::versions::NewestBy::Changed => {
                        "  Newest = changed last. Older ones are your call: one may be the only copy of something. p keeps one as it is."
                    }
                },
                muted(),
            )));
            "Versions"
        }
        OtRow::Cold(j) => {
            let c = &ot.cold.items[j];
            lines.push(Line::from(format!(
                "  Nothing in {} has changed since {}.",
                tilde(&c.path),
                crate::date(c.newest_mtime)
            )));
            lines.push(Line::from(Span::styled(
                "  If you don't need it on this disk, it could live on another drive. \"Unchanged\" means not modified: opening files doesn't count.",
                muted(),
            )));
            lines.push(Line::from(Span::styled(
                "  If an app such as Lightroom or Photos manages these files, move them from inside the app so it keeps track.",
                muted(),
            )));
            if c.synced {
                lines.push(Line::from(Span::styled(
                    "  It's in (or holds) a synced folder: moving it removes it from the sync everywhere.",
                    Style::new().fg(th().caution),
                )));
            }
            lines.push(Line::from(Span::styled(
                "  p: it belongs here (never listed again; m to undo).",
                muted(),
            )));
            "Unchanged"
        }
    };
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(section(title)),
        area,
    );
}

/// Values as a block sparkline `width` cells wide (each value stretched over
/// whole cells; the latest values if there are more than cells), scaled from
/// the lowest to the highest value.
fn sparkline(values: &[u64], width: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if values.is_empty() || width == 0 {
        return String::new();
    }
    let values = &values[values.len().saturating_sub(width)..];
    let (lo, hi) = (*values.iter().min().unwrap(), *values.iter().max().unwrap());
    let per = (width / values.len()).max(1);
    values
        .iter()
        .flat_map(|&v| {
            let i = if hi == lo {
                0
            } else {
                ((v - lo) as f64 / (hi - lo) as f64 * 7.0).round() as usize
            };
            std::iter::repeat_n(BARS[i], per)
        })
        .collect()
}

/// What a duplicate copy's action is called, and its color.
fn dupe_label(i: usize, action: Option<DupeAction>) -> (&'static str, Style) {
    let Some(a) = action.filter(|_| i > 0) else {
        return ("keep", accent().bold());
    };
    let style = match a {
        DupeAction::Trash => Style::new().fg(th().caution),
        DupeAction::StoreOnce => Style::new().fg(th().safe),
        DupeAction::Review => Style::new().fg(th().review),
        DupeAction::Keep | DupeAction::Nothing => muted(),
    };
    (a.label(), style)
}

/// Shorten a path to `width` characters by cutting out the middle, so both
/// where it is and what it's called stay visible.
fn middle_ellipsis(path: &str, width: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= width || width < 5 {
        return path.to_string();
    }
    let tail = (width - 1) * 3 / 5;
    let head = width - 1 - tail;
    let mut s: String = chars[..head].iter().collect();
    s.push('…');
    s.extend(&chars[chars.len() - tail..]);
    s
}

fn draw_dupes(f: &mut Frame, app: &App, area: Rect) {
    const PLAN_WIDTH: u16 = 24;
    // Size, copies, kind and plan columns, spacing, and the selection pointer.
    let path_width = area
        .width
        .saturating_sub(9 + 9 + 18 + PLAN_WIDTH + 2 * 4 + 2) as usize;
    if app.dupe_rows() == 0 {
        let msg = match &app.dupe_state {
            DupeState::Ready { .. } => " No duplicates that would free space.",
            DupeState::Checking { .. } => " Checking …",
            _ => "",
        };
        f.render_widget(Paragraph::new(Span::styled(msg, muted())), area);
        return;
    }
    let rows: Vec<Row> = app
        .dupe_groups
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let mut counts: Vec<(&str, usize)> = Vec::new();
            for (j, c) in g.copies.iter().enumerate().skip(1) {
                let (label, _) = dupe_label(j, c.action);
                match counts.iter_mut().find(|(l, _)| *l == label) {
                    Some((_, n)) => *n += 1,
                    None => counts.push((label, 1)),
                }
            }
            let plan = counts
                .iter()
                .map(|(l, n)| format!("{n} {l}"))
                .collect::<Vec<_>>()
                .join(" · ");
            let what = match &g.near {
                Some(n) => n.short(),
                None if g.folder => format!("folder · {} files", g.files),
                None => format!("file · {}", human_bytes(g.size)),
            };
            let marked = app.dupe_marked.contains(&g.id);
            Row::new(vec![
                Cell::from(Line::from(human_bytes(g.reclaimable)).right_aligned()),
                Cell::from(format!("{} copies", g.copies.len())),
                Cell::from(Span::styled(what, muted())),
                Cell::from(Line::from(vec![
                    if marked {
                        Span::styled("✓ ", accent().bold())
                    } else {
                        Span::raw("  ")
                    },
                    Span::raw(middle_ellipsis(
                        &tilde(&g.copies[0].path),
                        path_width.saturating_sub(2),
                    )),
                ])),
                Cell::from(Span::styled(plan, muted())),
            ])
            .style(if i == app.dupe_sel {
                th().selected()
            } else {
                Style::new()
            })
        })
        .collect();
    let table = Table::new(
        rows,
        [
            Constraint::Length(9),
            Constraint::Length(9),
            Constraint::Length(18),
            Constraint::Fill(1),
            Constraint::Length(PLAN_WIDTH),
        ],
    );
    let mut state = TableState::default().with_selected(Some(app.dupe_sel));
    f.render_stateful_widget(selection_table(table), area, &mut state);
}

fn draw_near_details(f: &mut Frame, app: &App, n: &diskwise_core::dupes::NearFolders, area: Rect) {
    let title = n.title();
    let folder = |i: usize, label: &str, path: &str, size: u64, files: u64| {
        let pointer = if app.copy_sel == i { "❯ " } else { "  " };
        Line::from(vec![
            Span::styled(pointer, accent().bold()),
            Span::styled(format!("{label:<11}"), muted()),
            Span::raw(format!("{}/", tilde(path))),
            Span::styled(format!("  {} · {files} files", human_bytes(size)), muted()),
        ])
    };
    let list = |names: &[String], count: u64| {
        if count == 0 {
            return "nothing".to_string();
        }
        let shown: Vec<String> = names.iter().take(3).cloned().collect();
        let mut s = shown.join(", ");
        if count > shown.len() as u64 {
            s.push_str(&format!(" … ({count} in all)"));
        }
        s
    };
    let (la, lb) = if n.contained {
        ("has it all", "partial")
    } else {
        ("folder", "folder")
    };
    let second = app
        .selected_group()
        .and_then(|g| g.copies.get(1))
        .and_then(|c| c.action);
    let action_line = match second {
        Some(DupeAction::StoreOnce) => {
            "  The second: store once. Files it shares become clones (names and places stay). space to change."
        }
        Some(DupeAction::Trash) => {
            "  The second: to the Trash. All of it is in the first (under the first's names). space to change."
        }
        Some(DupeAction::Keep) => "  The second: kept as it is, and remembered. space to change.",
        Some(DupeAction::Nothing) => {
            "  The second's shared files already share storage with the first."
        }
        _ => "  The second: your call (space to choose).",
    };
    let lines = vec![
        folder(0, la, &n.a, n.size_a, n.files_a),
        folder(1, lb, &n.b, n.size_b, n.files_b),
        Line::from(Span::styled(action_line, muted())),
        Line::from(Span::styled(
            format!("  Only in the first: {}", list(&n.only_a, n.only_a_count)),
            muted(),
        )),
        Line::from(Span::styled(
            format!("  Only in the second: {}", list(&n.only_b, n.only_b_count)),
            muted(),
        )),
        Line::from(Span::styled(
            format!(
                "  {}{}.",
                if n.contained {
                    format!(
                        "Everything in the second is also in the first ({})",
                        human_bytes(n.same_bytes)
                    )
                } else if n.overlap {
                    format!(
                        "{} files ({}) are in both: store once or keep, never the Trash",
                        n.same_files,
                        human_bytes(n.same_bytes)
                    )
                } else {
                    format!("{} the same", human_bytes(n.same_bytes))
                },
                if n.moved > 0 {
                    format!(", {} files renamed or moved", n.moved)
                } else {
                    String::new()
                }
            ),
            muted(),
        )),
    ];
    f.render_widget(Paragraph::new(lines).block(section(title)), area);
}

fn draw_dupe_details(f: &mut Frame, app: &App, area: Rect) {
    if let Some(n) = app.selected_near() {
        return draw_near_details(f, app, n, area);
    }
    let block = section("Copies");
    let Some(g) = app.selected_group() else {
        f.render_widget(Paragraph::new("").block(block), area);
        return;
    };
    // One line per copy around the selected one, then what its action means.
    let room = area.height.saturating_sub(3) as usize;
    let start = app
        .copy_sel
        .saturating_sub(room.saturating_sub(1))
        .min(g.copies.len().saturating_sub(room));
    let mut lines = Vec::new();
    for (i, c) in g.copies.iter().enumerate().skip(start).take(room) {
        let (label, style) = dupe_label(i, c.action);
        let pointer = if i == app.copy_sel { "❯ " } else { "  " };
        let note = match c.shared {
            _ if c.synced && i > 0 => "  (synced folder)",
            _ if c.reference.is_some() && i > 0 => "  (may be referred to)",
            _ if c.compressed => "  (compressed .gz)",
            Some(diskwise_core::dupes::Shared::HardLink) => "  (hard link)",
            Some(diskwise_core::dupes::Shared::Clone) => "  (partly shared)",
            None => "",
        };
        let row = Line::from(vec![
            Span::styled(pointer, accent().bold()),
            Span::styled(format!("{label:<11}"), style),
            Span::raw(format!(
                "{}{}",
                tilde(&c.path),
                if g.folder { "/" } else { "" }
            )),
            Span::styled(note, muted()),
        ]);
        lines.push(if i == app.copy_sel {
            row.style(Style::new().bold())
        } else {
            row
        });
    }
    let sel = &g.copies[app.copy_sel.min(g.copies.len() - 1)];
    let explain = match sel.action.filter(|_| app.copy_sel > 0) {
        None => "This copy stays as it is. p on another copy keeps that one instead.".to_string(),
        Some(a @ DupeAction::Nothing) => a.explain().to_string(),
        Some(a) => format!("{} space to change.", a.explain()),
    };
    let explain = match (&sel.reference, app.copy_sel) {
        (Some(r), i) if i > 0 => format!("{r} {explain}"),
        _ => explain,
    };

    lines.push(Line::from(Span::styled(format!("  {explain}"), muted())));
    f.render_widget(Paragraph::new(lines).block(block), area);
}

/// The most rows a message takes; longer ones end in "…".
const STATUS_MAX_ROWS: usize = 4;

/// `s` word-wrapped to `width` columns, at most [`STATUS_MAX_ROWS`] rows.
/// A word longer than a row (a path) breaks after a `/` where it can, else
/// anywhere.
fn status_lines(s: &str, width: usize) -> Vec<String> {
    let width = width.max(10);
    let w = |t: &str| Span::raw(t).width();
    let mut rows: Vec<String> = Vec::new();
    let mut row = String::new();
    for word in s.split_whitespace() {
        if !row.is_empty() && w(&row) + 1 + w(word) > width {
            rows.push(std::mem::take(&mut row));
        }
        if !row.is_empty() {
            row.push(' ');
        }
        for piece in word.split_inclusive('/') {
            if w(&row) + w(piece) > width && !row.trim().is_empty() && w(piece) <= width {
                rows.push(std::mem::take(&mut row));
            }
            for ch in piece.chars() {
                if w(&row) + w(ch.encode_utf8(&mut [0; 4])) > width {
                    rows.push(std::mem::take(&mut row));
                }
                row.push(ch);
            }
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }
    if rows.len() > STATUS_MAX_ROWS {
        rows.truncate(STATUS_MAX_ROWS);
        let last = &mut rows[STATUS_MAX_ROWS - 1];
        while !last.is_empty() && w(last) + 1 > width {
            last.pop();
        }
        last.push('…');
    }
    rows
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let line = Line::from(match app.tab {
        Tab::Browse => key_hints(&[
            ("↑↓", "move"),
            ("⏎", "open"),
            ("←", "up"),
            ("d", "trash"),
            ("s", "sort"),
            ("r", "rescan"),
            ("?", "help"),
            ("q", "quit"),
        ]),
        // A guess offers nothing to do but look.
        Tab::Suggestions if app.selected_ai_row().is_some() => key_hints(&[
            ("↑↓", "move"),
            ("⏎", "show in browser"),
            ("r", "rescan"),
            ("?", "help"),
            ("q", "quit"),
        ]),
        Tab::Suggestions => key_hints(&[
            ("↑↓", "move"),
            ("⏎", "show in browser"),
            ("d", "trash all"),
            ("r", "rescan"),
            ("?", "help"),
            ("q", "quit"),
        ]),
        Tab::Duplicates => {
            let marked = app.dupe_marked.len();
            let do_label = if marked > 0 {
                format!("do {marked} marked")
            } else {
                "do it".to_string()
            };
            key_hints(&[
                ("↑↓", "group"),
                ("←→", "copy"),
                ("space", "change"),
                ("x", "mark"),
                ("f", "mark similar"),
                ("p", "keep this"),
                ("i", "intentional"),
                ("d", &do_label),
                ("?", "help"),
            ])
        }
        Tab::Settings => key_hints(&[
            ("↑↓", "move"),
            ("←→ space", "change"),
            ("⏎", "run / open"),
            ("m", "remembered"),
            ("?", "help"),
            ("q", "quit"),
        ]),
        Tab::OverTime => key_hints(&[
            ("↑↓", "move"),
            ("←→", "version"),
            ("⏎", "show in browser"),
            ("p", "keep / belongs here"),
            ("m", "remembered"),
            ("r", "rescan"),
            ("?", "help"),
        ]),
    });
    f.render_widget(line, area);
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let [h] = Layout::horizontal([Constraint::Length(width.min(area.width))])
        .flex(Flex::Center)
        .areas(area);
    let [v] = Layout::vertical([Constraint::Length(height.min(area.height))])
        .flex(Flex::Center)
        .areas(h);
    v
}

fn key_pill(key: &str, bg: ratatui::style::Color) -> Span<'static> {
    Span::styled(format!(" {key} "), th().filled(bg))
}

fn draw_modal(f: &mut Frame, modal: &Modal) {
    let (title, text, border) = match modal {
        Modal::Help => {
            let row = |keys: &str, what: &str| {
                Line::from(vec![
                    Span::styled(format!("{keys:<16}"), accent().bold()),
                    Span::raw(what.to_string()),
                ])
            };
            (
                "Keys".to_string(),
                Text::from(vec![
                    row(
                        "tab  1 … 5",
                        "switch between Suggestions, Browse, Duplicates, Over time, Settings (also ,)",
                    ),
                    row("↑ ↓  j k", "move (PgUp / PgDn move faster)"),
                    row("⏎ → l", "open folder · show suggestion in the browser"),
                    row("← h ⌫", "up one folder"),
                    row("d", "move to Trash (asks first, never deletes outright)"),
                    row("s", "sort: size → name → oldest first"),
                    row("r", "rescan"),
                    row("q esc", "quit"),
                    Line::from(""),
                    Line::from(Span::styled("Duplicates", Style::new().bold())),
                    row("← →", "pick a copy (the first one is kept)"),
                    row(
                        "space",
                        "change what happens to it: trash, store once, keep as is",
                    ),
                    row(
                        "p",
                        "keep this copy instead (and maybe always prefer its folder)",
                    ),
                    row("i", "mark a folder's duplicates as intentional"),
                    row("x", "mark a group (a: mark or clear all)"),
                    row(
                        "f",
                        "mark every group with copies in the same folders as this one",
                    ),
                    row(
                        "d",
                        "do what's chosen for the marked groups, or this one (asks first)",
                    ),
                    row("m", "what's remembered (x forgets a choice)"),
                    Line::from(""),
                    Line::from(Span::styled("Over time", Style::new().bold())),
                    row("← →", "pick a version of a file"),
                    row(
                        "p",
                        "keep an older version as it is · a cold folder belongs here",
                    ),
                    Line::from(""),
                    Line::from(vec![
                        Span::styled("● safe", safety_style(Safety::Safe)),
                        Span::styled(" nothing is lost    ", muted()),
                        Span::styled("● caution", safety_style(Safety::Caution)),
                        Span::styled(" safe after a quick step    ", muted()),
                        Span::styled("● review", safety_style(Safety::Review)),
                        Span::styled(" your call", muted()),
                    ]),
                ]),
                th().accent,
            )
        }
        Modal::Message { title, body } => (
            title.clone(),
            Text::from(
                body.lines()
                    .map(|l| Line::from(rich(l, Style::new())))
                    .collect::<Vec<_>>(),
            ),
            th().accent,
        ),
        Modal::ConfirmTrash { targets, warning } => {
            let total: u64 = targets.iter().map(|t| t.bytes).sum();
            let mut lines = Vec::new();
            for t in targets.iter().take(8) {
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("{:>9}  ", human_bytes(t.bytes)),
                        Style::new().bold(),
                    ),
                    Span::raw(t.path.clone()),
                ]));
            }
            if targets.len() > 8 {
                lines.push(Line::from(Span::styled(
                    format!("           … and {} more", targets.len() - 8),
                    muted(),
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("{} in total", human_bytes(total)),
                Style::new().bold(),
            )));
            if let Some(w) = warning {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    w.clone(),
                    Style::new().fg(th().caution),
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                key_pill("y", th().caution),
                Span::raw(" move to Trash     "),
                key_pill("n", th().muted),
                Span::raw(" cancel"),
            ]));
            (
                "Move to Trash?".to_string(),
                Text::from(lines),
                th().caution,
            )
        }
        Modal::ConfirmDupes {
            plan,
            groups,
            warning,
        } => {
            let total: u64 = plan.iter().map(|p| p.bytes).sum();
            let mut lines = Vec::new();
            if *groups > 1 {
                let count = |how| plan.iter().filter(|p| p.how == how).count();
                let (trash, store) = (
                    count(diskwise_core::dupes::act::How::Trash),
                    count(diskwise_core::dupes::act::How::StoreOnce),
                );
                let parts: Vec<String> = [(trash, "to the Trash"), (store, "stored once")]
                    .iter()
                    .filter(|(n, _)| *n > 0)
                    .map(|(n, what)| format!("{n} {what}"))
                    .collect();
                lines.push(Line::from(Span::styled(
                    format!(
                        "{groups} groups: {}. The first copy of each stays.",
                        parts.join(", ")
                    ),
                    Style::new().bold(),
                )));
            } else if let Some(first) = plan.first() {
                lines.push(Line::from(vec![
                    Span::styled(format!("{:>11}  ", "keep"), accent().bold()),
                    Span::raw(tilde(&first.target.keeper)),
                ]));
            }
            for p in plan.iter().take(8) {
                let (label, style) = match p.how {
                    diskwise_core::dupes::act::How::Trash => {
                        ("trash", Style::new().fg(th().caution))
                    }
                    diskwise_core::dupes::act::How::StoreOnce => {
                        ("store once", Style::new().fg(th().safe))
                    }
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("{label:>11}  "), style.bold()),
                    Span::raw(tilde(&p.target.copy)),
                    Span::styled(format!("  {}", human_bytes(p.bytes)), muted()),
                ]));
            }
            if plan.len() > 8 {
                lines.push(Line::from(Span::styled(
                    format!("             … and {} more", plan.len() - 8),
                    muted(),
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("{} freed in total", human_bytes(total)),
                Style::new().bold(),
            )));
            lines.push(Line::from(Span::styled(
                "Each copy is checked again first: it must still match the kept one exactly.",
                muted(),
            )));
            if let Some(w) = warning {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    w.clone(),
                    Style::new().fg(th().caution),
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                key_pill("y", th().caution),
                Span::raw(" go ahead     "),
                key_pill("n", th().muted),
                Span::raw(" cancel"),
            ]));
            (
                "Deal with these copies?".to_string(),
                Text::from(lines),
                th().caution,
            )
        }
        Modal::PreferFolder { prefer, over } => (
            "Remember this?".to_string(),
            Text::from(vec![
                Line::from("Always keep copies in"),
                Line::from(Span::styled(
                    format!("  {}", tilde(prefer)),
                    Style::new().bold(),
                )),
                Line::from("over copies in"),
                Line::from(Span::styled(
                    format!("  {}", tilde(over)),
                    Style::new().bold(),
                )),
                Line::from(""),
                Line::from(vec![
                    key_pill("y", th().accent),
                    Span::raw(" always     "),
                    key_pill("n", th().muted),
                    Span::raw(" just this time"),
                ]),
            ]),
            th().accent,
        ),
        Modal::Remembered { items, selected } => {
            let mut lines = vec![
                Line::from("Choices diskwise remembers about duplicates:"),
                Line::from(""),
            ];
            for (i, r) in items.iter().enumerate() {
                let pointer = if i == *selected { "❯ " } else { "  " };
                let style = if i == *selected {
                    Style::new().bold()
                } else {
                    Style::new()
                };
                lines.push(Line::from(vec![
                    Span::styled(pointer, accent().bold()),
                    Span::styled(tilde_all(&r.text), style),
                ]));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                key_pill("x", th().caution),
                Span::raw(" forget     "),
                key_pill("esc", th().muted),
                Span::raw(" close"),
            ]));
            ("Remembered".to_string(), Text::from(lines), th().accent)
        }
        Modal::ChooseFolder { options, selected } => {
            let mut lines = vec![
                Line::from("Which folder's duplicates are intentional? Copies inside it will be"),
                Line::from("kept as they are and no longer suggested."),
                Line::from(""),
            ];
            for (i, o) in options.iter().enumerate() {
                let pointer = if i == *selected { "❯ " } else { "  " };
                let style = if i == *selected {
                    Style::new().bold()
                } else {
                    Style::new()
                };
                lines.push(Line::from(vec![
                    Span::styled(pointer, accent().bold()),
                    Span::styled(tilde(o), style),
                ]));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                key_pill("⏎", th().accent),
                Span::raw(" choose     "),
                key_pill("esc", th().muted),
                Span::raw(" cancel"),
            ]));
            (
                "Intentional duplicates".to_string(),
                Text::from(lines),
                th().accent,
            )
        }
    };
    // Size the dialog to its wrapped text, so the last line (often the y/n
    // prompt) is never cut off.
    let width = 90.min(f.area().width);
    let body = Paragraph::new(text).wrap(Wrap { trim: false });
    let height = body.line_count(width.saturating_sub(2)) as u16 + 2;
    let area = centered(f.area(), width, height);
    f.render_widget(Clear, area);
    f.render_widget(
        body.block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(border))
                .title(Span::styled(
                    format!(" {title} "),
                    Style::new().fg(border).bold(),
                )),
        ),
        area,
    );
}

pub fn draw_scanning(f: &mut Frame, root: &str, p: &ScanProgress, elapsed: Duration) {
    use std::sync::atomic::Ordering::Relaxed;
    let text = Text::from(vec![
        Line::from(vec![
            Span::styled("diskwise", accent().bold()),
            Span::raw("  scanning"),
        ]),
        Line::from(Span::styled(root.to_string(), Style::new().bold())),
        Line::from(""),
        Line::from(format!(
            "{} files · {} folders · {}",
            p.files.load(Relaxed),
            p.dirs.load(Relaxed),
            human_bytes(p.bytes.load(Relaxed))
        )),
        Line::from(Span::styled(
            format!("{:.0}s · q to quit", elapsed.as_secs_f64()),
            muted(),
        )),
    ]);
    let area = centered(f.area(), 60, 7);
    f.render_widget(
        Paragraph::new(text).centered().block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(th().rule)),
        ),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// Every cell as `[symbol, fg, bg, bold]`, for turning screens into images
    /// when checking colors (see `render_real_snapshot`).
    fn cells_json(app: &App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, app)).unwrap();
        let buf = t.backend().buffer();
        let rows: Vec<String> = (0..h)
            .map(|y| {
                let cells: Vec<String> = (0..w)
                    .map(|x| {
                        let c = &buf[(x, y)];
                        format!(
                            "[{:?},\"{:?}\",\"{:?}\",{},{}]",
                            c.symbol(),
                            c.fg,
                            c.bg,
                            c.modifier.contains(ratatui::style::Modifier::BOLD),
                            c.modifier.contains(ratatui::style::Modifier::REVERSED)
                        )
                    })
                    .collect();
                format!("[{}]", cells.join(","))
            })
            .collect();
        format!("[{}]", rows.join(","))
    }

    fn render(app: &App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, app)).unwrap();
        let buf = t.backend().buffer();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Visual check against a real snapshot (optionally DISKWISE_COLOR=16 etc., and
    /// DISKWISE_RENDER_DIR to also write each screen's cells as JSON):
    /// DISKWISE_SNAPSHOT=snap.json cargo test -p diskwise-cli render_real -- --ignored --nocapture
    #[test]
    fn guesses_show_as_guesses() {
        use diskwise_core::explain::run::Update;
        let mut app = super::super::app::disk_app_for_ai();
        app.settings.llm.enabled = true;
        app.start_ai();
        app.ai_update(Update::Connected("ollama:qwen2.5:7b".into()));
        let answer = diskwise_core::explain::parse_reply(
            r#"{"what":"Settings and caches of the Foo tool.","owner":"Foo","category":"app_managed","regenerable":"no","confidence":"medium"}"#,
        )
        .map_err(|e| e.to_string());
        app.ai_update(Update::Answer {
            index: 0,
            answer,
            cached: false,
        });
        app.ai_update(Update::Done);
        app.suggestion = app.findings.len();
        let screen = render(&app, 140, 36);
        assert!(screen.contains("Unrecognized folders"), "{screen}");
        assert!(
            screen.contains("guesses by the ollama:qwen2.5:7b, not suggestions"),
            "{screen}"
        );
        assert!(
            !screen.contains("trash all"),
            "no Trash on a guess: {screen}"
        );
        assert!(screen.contains("○ guess"), "{screen}");
        assert!(screen.contains("Probably Foo"), "{screen}");
        assert!(
            screen.contains("What it may be: Settings and caches of the Foo tool."),
            "{screen}"
        );
        assert!(screen.contains("Not a suggestion"), "{screen}");
        assert!(screen.contains("/home/v/.foo"), "{screen}");
    }

    #[test]
    fn sparklines() {
        assert_eq!(sparkline(&[0, 7, 14], 3), "▁▅█");
        assert_eq!(sparkline(&[5, 5], 4), "▁▁▁▁");
        assert_eq!(sparkline(&[0, 1, 2, 3], 2), "▁█");
        assert_eq!(sparkline(&[], 4), "");
    }

    #[test]
    fn middle_ellipsis_keeps_both_ends() {
        let p = "~/Development/stilson-road/originals/frames/1VDJNC0020081.tif.gz";
        let s = middle_ellipsis(p, 40);
        assert_eq!(s.chars().count(), 40);
        assert!(
            s.starts_with("~/Devel") && s.ends_with("1VDJNC0020081.tif.gz"),
            "{s}"
        );
        assert_eq!(middle_ellipsis("short", 40), "short");
    }

    #[test]
    #[ignore]
    fn render_real_snapshot() {
        if let Ok(c) = std::env::var("DISKWISE_COLOR") {
            use clap::ValueEnum;
            super::super::theme::init(super::super::theme::ColorMode::from_str(&c, true).unwrap());
        }
        let path = std::env::var("DISKWISE_SNAPSHOT").expect("set DISKWISE_SNAPSHOT");
        let snap = crate::load_snapshot(std::path::Path::new(&path)).unwrap();
        let rules = crate::load_rules(snap.platform(), None).unwrap();
        let findings = diskwise_core::analyze(&snap, &rules, crate::now());
        let mut app = App::new(snap, findings);
        let home = std::env::var("HOME").unwrap();
        let out = std::env::var("DISKWISE_RENDER_DIR").ok();
        let show = |name: &str, app: &App| {
            println!("{}\n", render(app, 120, 32));
            if let Some(dir) = &out {
                std::fs::write(format!("{dir}/{name}.json"), cells_json(app, 120, 32)).unwrap();
            }
        };
        app.reveal(&format!(
            "{home}/Library/Application Support/Google/GoogleUpdater"
        ));
        show("browse", &app);
        app.toggle_tab_back();
        show("suggestions", &app);
        app.reveal(&format!("{home}/Library/Caches"));
        app.open();
        app.request_trash();
        show("confirm", &app);
        app.modal = None;
        let report = diskwise_core::dupes::find(&app.snap, None, None, &app.prefs.clone());
        app.set_dupes(report);
        app.tab = Tab::Duplicates;
        show("dupes", &app);
        app.move_dupe(1);
        app.move_copy(1);
        show("dupes-copy", &app);
        app.request_dupe_actions();
        show("dupes-confirm", &app);
        app.modal = None;
        if let Some(i) = app.dupe_groups.iter().position(|g| g.partial) {
            app.dupe_sel = i;
            app.copy_sel = 1;
            show("dupes-near", &app);
        }
        if let Some(i) = app
            .dupe_groups
            .iter()
            .position(|g| g.near.as_ref().is_some_and(|n| n.overlap))
        {
            app.dupe_sel = i;
            app.copy_sel = 0;
            show("dupes-overlap", &app);
        }
        // Marked groups, and the confirmation for them (only drawn: a saved
        // scan is never acted on).
        if let Some(i) = app.dupe_groups.iter().position(|g| !g.folder) {
            app.dupe_sel = i;
            app.mark_similar();
            show("dupes-marked", &app);
            app.live = true;
            app.request_dupe_actions();
            show("dupes-marked-confirm", &app);
            app.live = false;
            app.modal = None;
            app.dupe_marked.clear();
        }
        app.refresh_overtime();
        app.tab = Tab::Suggestions;
        show("suggestions-overtime", &app);
        app.tab = Tab::OverTime;
        show("overtime", &app);
        app.move_ot(1);
        app.move_version(1);
        show("overtime-version", &app);
        app.select_last();
        show("overtime-cold", &app);
        app.set_tab(Tab::Settings);
        show("settings", &app);
        app.move_ot(0);
        app.select_last();
        show("settings-last", &app);
    }

    #[test]
    fn messages_wrap_above_the_key_hints() {
        let mut app = super::super::app::sample_app("/r");
        let path = format!("/r/{}", "some-long-folder/".repeat(4));
        app.status = Some(format!(
            "Nothing was changed. 1 failed: {path}photo.jpg: Operation not permitted (os error 1). \
             Give your terminal Full Disk Access and try again."
        ));
        let rows: Vec<String> = render(&app, 80, 32).lines().map(String::from).collect();
        // The key hints keep the last row.
        assert!(rows[31].contains("help"), "{}", rows[31]);
        // The message wraps above them, whole, within the width.
        let msg: Vec<&String> = rows[..31]
            .iter()
            .rev()
            .take_while(|r| !r.trim().is_empty())
            .collect();
        let text = msg
            .iter()
            .rev()
            .map(|r| r.trim())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("Nothing was changed."), "{text}");
        assert!(text.ends_with("try again."), "{text}");
        assert!(msg.len() >= 2);
        // The path breaks after a "/", not inside a name.
        assert!(
            msg.iter().any(|r| r.trim().starts_with("photo.jpg:")),
            "{msg:?}"
        );
        assert!(rows.iter().all(|r| r.chars().count() <= 80));

        // Too long for the rows it may take: cut, with an ellipsis.
        let long = status_lines(&"word ".repeat(400), 40);
        assert_eq!(long.len(), STATUS_MAX_ROWS);
        assert!(long[STATUS_MAX_ROWS - 1].ends_with('…'));
        // A path longer than a row is broken, not lost.
        let p = status_lines(&format!("x {}", "a".repeat(25)), 10);
        assert_eq!(p.concat().replace(' ', ""), format!("x{}", "a".repeat(25)));
        assert!(p.iter().all(|r| r.chars().count() <= 10));
        // No message, no rows.
        app.status = None;
        assert!(
            render(&app, 80, 32)
                .lines()
                .last()
                .unwrap()
                .contains("help")
        );
    }

    #[test]
    fn dialog_never_cuts_off_the_prompt() {
        let mut app = super::super::app::sample_app("/r");
        let long = format!("/r/{}", "very-long-folder-name/".repeat(8));
        app.modal = Some(Modal::ConfirmTrash {
            targets: vec![super::super::app::TrashTarget {
                path: long,
                bytes: 1,
            }],
            warning: Some("A long caution that wraps. ".repeat(10)),
        });
        let screen = render(&app, 100, 40);
        assert!(
            screen.contains("move to Trash") && screen.contains("cancel"),
            "{screen}"
        );
    }

    #[test]
    fn commands_drop_backticks_and_stand_out() {
        let spans = rich("Run `sudo apt clean` now.", Style::new());
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "Run sudo apt clean now.");
        assert_eq!(spans[1].content, "sudo apt clean");
        assert!(
            spans[1]
                .style
                .add_modifier
                .contains(ratatui::style::Modifier::BOLD)
        );
    }

    #[test]
    fn renders_browser_and_suggestions() {
        let (mut app, r, dir) = super::super::app::disk_app("render");
        app.reveal(&format!("{r}/home/v/cache"));
        let screen = render(&app, 180, 30);
        assert!(screen.contains(&format!("{r}/home/v")), "{screen}");
        assert!(
            screen.contains("cache/") && screen.contains("● cache"),
            "{screen}"
        );
        app.toggle_tab_back();
        let screen = render(&app, 180, 30);
        assert!(
            screen.contains("Suggestions · 3") && screen.contains("safe"),
            "{screen}"
        );
        app.request_trash();
        let screen = render(&app, 180, 30);
        assert!(
            screen.contains("Move to Trash?") && screen.contains(&format!("{r}/home/v/cache")),
            "{screen}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
