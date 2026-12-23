//! 화면 그리기.

use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout as Split, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Padding, Paragraph};

use crate::app::{App, HINT_DELAY};
use crate::layout::COLS;
use crate::progress::WordStarts;
use crate::trigram::{Stage, LINE_WINDOW, MASTERY_GOAL};
use crate::words::{Lang, char_width, display_width};

const BAR: usize = 8;
const ENTRY_WIDTH: usize = 22;

pub fn draw(f: &mut Frame, app: &App) {
    // 연습 칸: 테두리 2 + 위아래 여백 2 + 목표 줄 + (한글만) 조합 줄. 알림은 맨 아래 상태 줄에.
    let practice_height = match app.lang() {
        Lang::En => 5,
        Lang::Ko => 6,
    };
    let h = Heights::fit(f.area().height, practice_height);
    let [header, practice, keyboard, progress, footer] = Split::vertical([
        Constraint::Length(h.header),
        Constraint::Length(h.practice),
        Constraint::Length(h.keyboard),
        Constraint::Length(h.progress),
        Constraint::Length(h.footer),
    ])
    .areas(f.area());

    // 높이가 0인 칸은 그리지 않음.
    for (area, draw) in [
        (header, draw_header as fn(&mut Frame, &App, Rect)),
        (practice, draw_practice),
        (keyboard, draw_keyboard),
        (progress, draw_progress),
        (footer, draw_status),
    ] {
        if area.height > 0 {
            draw(f, app, area);
        }
    }
}

/// 화면 키보드 칸 높이 (테두리 2 + 키 3줄). 다 안 들어가면 아예 뺌.
const KEYBOARD_HEIGHT: u16 = 5;
/// 진행 칸이 이만큼은 있어야 키보드를 보여 줌 (테두리 2 + 2줄).
const PROGRESS_MIN: u16 = 4;

/// 칸마다의 높이. 화면이 낮으면 연습 칸 → 위아래 상태 줄 → 진행 칸 → 키보드 순으로 자리를 줍니다.
#[derive(Debug, PartialEq, Eq)]
struct Heights {
    header: u16,
    practice: u16,
    keyboard: u16,
    progress: u16,
    footer: u16,
}

impl Heights {
    fn fit(total: u16, practice_height: u16) -> Self {
        let mut left = total;
        fn take(left: &mut u16, want: u16) -> u16 {
            let got = want.min(*left);
            *left -= got;
            got
        }
        let practice = take(&mut left, practice_height);
        let footer = take(&mut left, 1);
        let header = take(&mut left, 1);
        // 진행 칸이 최소 높이를 갖고도 남으면 키보드, 나머지는 모두 진행 칸.
        let keyboard = if left >= PROGRESS_MIN + KEYBOARD_HEIGHT {
            take(&mut left, KEYBOARD_HEIGHT)
        } else {
            0
        };
        let progress = left;
        Heights {
            header,
            practice,
            keyboard,
            progress,
            footer,
        }
    }
}

/// 맨 아래 상태 줄: 단축키, 알림(새 키, 시작 키 등), 저장 오류.
fn draw_status(f: &mut Frame, app: &App, area: Rect) {
    const HELP: &str = " Esc quit · Tab new line";
    let error = app
        .save_error
        .as_deref()
        .map(|e| format!("   {e}"))
        .unwrap_or_default();
    let mut spans = vec![Span::styled(HELP, Style::new().fg(Color::DarkGray))];
    if let Some(m) = &app.message {
        // 저장 오류가 있으면 그 자리는 남기고, 넘치는 알림은 `…`로 자름.
        let room = (area.width as usize).saturating_sub(display_width(HELP) + display_width(&error));
        spans.push(Span::styled(
            fit_width(&format!("   {m}"), room),
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        ));
    }
    if !error.is_empty() {
        spans.push(Span::styled(error, Style::new().fg(Color::Red)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// 화면 폭(칸)에 맞게 자르고, 잘랐으면 끝에 `…`.
fn fit_width(text: &str, width: usize) -> String {
    let total: usize = text.chars().map(char_width).sum();
    if total <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = char_width(c);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let dim = Style::new().fg(Color::DarkGray);
    let mut spans = vec![
        Span::styled(
            " taja ",
            Style::new()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(" {} · {}  ", app.layout.name, app.lang().name())),
        if app.profile.pattern_training {
            Span::styled(format!("trigrams {}%  ", app.profile.pattern_coverage), dim)
        } else {
            Span::styled("keys ", dim)
        },
        Span::raw(if app.profile.pattern_training {
            String::new()
        } else {
            format!("{}/{}  ", app.profile.unlocked, app.profile.order.len())
        }),
        Span::styled("target ", dim),
        Span::raw(format!(
            "{} · {:.0}%  ",
            app.speed(app.targets.wpm),
            app.targets.accuracy * 100.0
        )),
    ];
    if let Some(wpm) = app.lesson.wpm(Instant::now()) {
        spans.push(Span::styled("now ", dim));
        spans.push(Span::raw(format!("{}  ", app.speed(wpm))));
    }
    if let Some((wpm, acc)) = app.last_line {
        spans.push(Span::styled("last line ", dim));
        spans.push(Span::raw(format!("{} · {:.0}%", app.speed(wpm), acc * 100.0)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_practice(f: &mut Frame, app: &App, area: Rect) {
    let lesson = &app.lesson;
    let pos = lesson.pos;
    let blocked = lesson.is_blocked();

    let target: Vec<Span> = app
        .target
        .units
        .iter()
        .map(|u| {
            let style = if u.end <= pos {
                let error = lesson.had_error[u.start..u.end].iter().any(|&e| e);
                Style::new().fg(if error { Color::Red } else { Color::Green })
            } else if u.start <= pos {
                let bg = if blocked { Color::Red } else { Color::White };
                let fg = if blocked { Color::White } else { Color::Black };
                Style::new().fg(fg).bg(bg).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(Color::White)
            };
            Span::styled(u.ch.to_string(), style)
        })
        .collect();

    let mut text = vec![Line::from(target)];
    // 한글: 친 키가 조합된 모습을 목표 줄 바로 아래에 같은 폭으로 보여줍니다 (영어는 이 줄이 없음).
    if app.lang() == Lang::Ko {
        text.push(Line::from(
            app.target
                .units
                .iter()
                .map(|u| match app.target.typed_form(u, pos) {
                    Some(c) if pos < u.end => Span::styled(c.to_string(), Style::new().fg(Color::Cyan)),
                    Some(c) => Span::styled(c.to_string(), Style::new().fg(Color::DarkGray)),
                    None => Span::raw(" ".repeat(char_width(u.ch))),
                })
                .collect::<Vec<_>>(),
        ));
    }

    let focus = if app.profile.pattern_training {
        let patterns: Vec<String> = app.focus_trigrams.iter().map(|s| {
            let label = s.chars().map(|c| app.label(c)).collect::<String>();
            if app.review_target.as_ref() == Some(s) { format!("{label} (review)") } else { label }
        }).collect();
        match app.stage {
            Stage::Focus => {
                let (done, total) = app.initial_pattern_progress();
                format!(" Focus · {done}/{total}  {} ", patterns.join(", "))
            }
            Stage::Mixed => {
                let remaining = app.profile.mixed_remaining;
                let retry = if remaining > 0 { format!(" · {remaining} left") } else { String::new() };
                format!(" Mixed · {:.1}% / {:.0}%{retry}  {} ", app.pattern_mastery() * 100.0,
                    MASTERY_GOAL * 100.0, patterns.join(", "))
            }
            Stage::Test => format!(" Test · {}/{} ", app.profile.test_lines.as_ref().map_or(0, Vec::len) + 1, LINE_WINDOW),
        }
    } else {
        app.focus().map(|c| format!(" focus: {} ", app.label(c))).unwrap_or_default()
    };
    let block = Block::new()
        .borders(Borders::ALL)
        .padding(Padding::vertical(1))
        .title(if app.profile.pattern_training { " Trigram Practice " } else { " Practice " })
        .title_bottom(Line::from(focus).right_aligned());
    f.render_widget(
        Paragraph::new(text).alignment(Alignment::Center).block(block),
        area,
    );
}

fn draw_keyboard(f: &mut Frame, app: &App, area: Rect) {
    // 칠 키는 틀렸거나 머뭇거렸을 때만 강조합니다 (색을 보고 찾는 대신 먼저 떠올려 보도록).
    let next = app.hint();
    let focus = app.focus();
    let ws = app.profile.word_starts();

    let mut lines: Vec<Line> = Vec::new();
    for (r, row) in app.layout.keys.iter().enumerate() {
        // 격자(오소리니어) 배열: 줄마다 들여쓰지 않아서 키가 세로로 맞춰집니다.
        let mut spans = Vec::new();
        for c in 0..row.len() {
            if c == COLS / 2 {
                spans.push(Span::raw("  "));
            }
            match app.layout.key_at(r, c) {
                Some(ch) => {
                    let label = app.label(ch);
                    // 칸 폭을 3으로 맞춤 (한글 자모는 2칸).
                    let cell = if char_width(label.chars().next().unwrap_or(' ')) == 2 {
                        format!(" {label}")
                    } else {
                        format!(" {label} ")
                    };
                    spans.push(Span::styled(cell, key_style(app, ch, next, focus, ws)));
                }
                None => spans.push(Span::styled(" · ", Style::new().fg(Color::DarkGray))),
            }
            spans.push(Span::raw(" "));
        }
        lines.push(Line::from(spans));
    }

    let title = format!(" Keyboard (hint after {}s) ", HINT_DELAY.as_secs_f64());
    let block = Block::new().borders(Borders::ALL).title(title);
    f.render_widget(
        Paragraph::new(lines).alignment(Alignment::Center).block(block),
        area,
    );
}

/// `next`: 강조할 칠 키 (힌트가 떴을 때만 있음).
fn key_style(app: &App, ch: char, next: Option<char>, focus: Option<char>, ws: WordStarts) -> Style {
    if Some(ch) == next {
        return Style::new()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD);
    }
    // Shift 글자(예: ㅆ = Shift + t)를 칠 차례면 다른 색으로.
    if next.is_some_and(|n| n.is_ascii_uppercase() && n.to_ascii_lowercase() == ch) {
        return Style::new()
            .fg(Color::Black)
            .bg(Color::Magenta)
            .add_modifier(Modifier::BOLD);
    }
    if app.profile.pattern_training {
        // 패턴 학습에는 키별 숙련도 색상을 표시하지 않습니다. 힌트는 유지합니다.
        return Style::new().fg(Color::White);
    }
    if !app.profile.is_unlocked(ch) {
        return Style::new().fg(Color::DarkGray);
    }
    if Some(ch) == focus {
        return Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    }
    let mastered = app.profile.stats(ch).is_some_and(|s| s.mastered(app.targets, ws));
    Style::new().fg(if mastered { Color::Green } else { Color::White })
}

fn draw_progress(f: &mut Frame, app: &App, area: Rect) {
    if app.profile.pattern_training {
        draw_pattern_progress(f, app, area);
        return;
    }
    let inner_width = area.width.saturating_sub(2) as usize;
    let rows = area.height.saturating_sub(2) as usize;
    let per_row = (inner_width / ENTRY_WIDTH).max(1);
    let focus = app.focus();
    let ws = app.profile.word_starts();
    let speed_factor = match app.lang() {
        Lang::En => 1.0,
        Lang::Ko => 5.0,
    };
    let passed = |k: char| app.profile.stats(k).is_some_and(|s| s.mastered(app.targets, ws));

    // 키 하나: 이름, 막대, 속도, 정확도.
    let entry = |k: char| -> Vec<Span<'static>> {
        let stats = app.profile.stats(k).cloned().unwrap_or_default();
        let p = stats.progress(app.targets, ws);
        // 내림: 막대가 꽉 차는 건 목표를 넘었을 때뿐 (반올림하면 목표의 94%만 돼도 꽉 차 보임).
        let filled = (p * BAR as f64).floor() as usize;
        let color = if stats.mastered(app.targets, ws) {
            Color::Green
        } else if Some(k) == focus {
            Color::Yellow
        } else {
            Color::White
        };
        // 목표에 못 미치는 값은 빨간색.
        let below = |low: bool| {
            if low {
                Style::new().fg(Color::Red)
            } else {
                Style::new()
            }
        };
        let speed = stats
            .wpm(ws)
            .map(|w| format!("{:>4.0}", w * speed_factor))
            .unwrap_or_else(|| "   -".into());
        let speed_style = below(stats.wpm(ws).is_some_and(|w| w < app.targets.wpm));
        let acc = stats
            .accuracy()
            .map(|a| format!(" {:>3.0}%", a * 100.0))
            .unwrap_or_else(|| "    -".into());
        let acc_style = below(stats.accuracy().is_some_and(|a| a < app.targets.accuracy));
        let label = app.label(k);
        let pad = if char_width(label.chars().next().unwrap_or(' ')) == 2 {
            ""
        } else {
            " "
        };
        vec![
            Span::styled(
                format!("{label}{pad} "),
                Style::new().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled("█".repeat(filled), Style::new().fg(color)),
            Span::styled("░".repeat(BAR - filled), Style::new().fg(Color::DarkGray)),
            Span::styled(speed, speed_style),
            Span::styled(acc, acc_style),
            Span::raw("  "),
        ]
    };
    let to_lines = |keys: &[char]| -> Vec<Line<'static>> {
        keys.chunks(per_row)
            .map(|row| Line::from(row.iter().flat_map(|&k| entry(k)).collect::<Vec<_>>()))
            .collect()
    };

    let keys = app.profile.unlocked_keys();
    let lines = if keys.len().div_ceil(per_row) <= rows {
        // 다 들어가면 열린 순서대로 전부.
        to_lines(keys)
    } else {
        // 자리가 모자라면 아직 통과 못 한 키를 먼저 보여 주고, 통과한 키는 마지막 한 줄로 줄입니다.
        let (done, todo): (Vec<char>, Vec<char>) = keys.iter().copied().partition(|&k| passed(k));
        let room = rows.saturating_sub(1) * per_row;
        let shown = todo.len().min(room);
        let mut lines = to_lines(&todo[..shown]);
        let mut summary = String::new();
        if shown < todo.len() {
            summary += &format!("+{} more  ", todo.len() - shown);
        }
        if !done.is_empty() {
            let labels: Vec<String> = done.iter().map(|&k| app.label(k)).collect();
            summary += &format!("✓ {} passed: {}", done.len(), labels.join(" "));
        }
        lines.push(Line::styled(
            fit_width(&summary, inner_width),
            Style::new().fg(Color::Green),
        ));
        lines
    };

    let title = match app.lang() {
        Lang::En => " Per-key progress (WPM · accuracy) ",
        Lang::Ko => " Per-key progress (KPM · accuracy) ",
    };
    let block = Block::new().borders(Borders::ALL).title(title);
    f.render_widget(Paragraph::new(lines).block(block), area);
}

/// 패턴 단계: 현재 집중 대상, 나머지 미숙달 패턴, 숙달 패턴 순서로 표시.
fn draw_pattern_progress(f: &mut Frame, app: &App, area: Rect) {
    let width = area.width.saturating_sub(2) as usize;
    let rows = area.height.saturating_sub(2) as usize;
    let mastery = app.pattern_mastery();
    let dim = Style::new().fg(Color::DarkGray);
    let mut lines = Vec::new();
    let (completed, total) = app.initial_pattern_progress();
    let initial = completed < total;
    let summary = if initial {
        format!("Mastery {completed}/{total} (initial)")
    } else {
        format!("Mastery {:.1}% / {:.0}%", mastery * 100.0, MASTERY_GOAL * 100.0)
    };
    if rows > 0 {
        lines.push(Line::styled(fit_width(&summary, width), Style::new().fg(
            if !initial && mastery >= MASTERY_GOAL { Color::Green } else { Color::White }
        )));
    }
    let mut patterns: Vec<&str> = app.pattern_keys().collect();
    patterns.sort_by_key(|&k| {
        if let Some(i) = app.focus_trigrams.iter().position(|s| s.as_str() == k) {
            (0, i)
        } else if app.profile.trigrams.get(k).is_some_and(|s| s.mastered(app.targets)) {
            (2, 0)
        } else {
            (1, 0)
        }
    });
    let unit = match app.lang() { Lang::En => "WPM", Lang::Ko => "KPM" };
    let factor = match app.lang() { Lang::En => 1.0, Lang::Ko => 5.0 };
    let room = rows.saturating_sub(1);
    let shown = if patterns.len() > room { room.saturating_sub(1) } else { patterns.len() };
    for &keys in patterns.iter().take(shown) {
        let stats = app.profile.trigrams.get(keys);
        let p = stats.map_or(0.0, |s| s.progress(app.targets));
        let filled = (p * BAR as f64).floor() as usize;
        let color = if app.review_target.as_deref() == Some(keys) { Color::Cyan }
            else if p >= 1.0 { Color::Green }
            else if app.focus_trigrams.iter().any(|s| s.as_str() == keys) { Color::Yellow }
            else { Color::White };
        let label = keys.chars().map(|c| app.label(c)).collect::<Vec<_>>().join("");
        let padding = " ".repeat(7usize.saturating_sub(display_width(&label)));
        let speed = stats.map(|s| format!("{:>4.0}", s.wpm() * factor)).unwrap_or_else(|| "   -".into());
        let acc = stats.map(|s| format!("{:>3.0}%", s.accuracy() * 100.0)).unwrap_or_else(|| "   -".into());
        lines.push(Line::from(vec![
            Span::styled(format!("{label}{padding}"), Style::new().fg(color)),
            Span::styled("█".repeat(filled), Style::new().fg(color)),
            Span::styled("░".repeat(BAR - filled), dim),
            Span::raw(format!(" {speed} {acc}")),
        ]));
    }
    if shown < patterns.len() && room > shown {
        lines.push(Line::styled(fit_width(&format!("+{} patterns", patterns.len() - shown), width), dim));
    }
    let block = Block::new().borders(Borders::ALL)
        .title(format!(" Trigram progress ({unit} · accuracy) "));
    f.render_widget(Paragraph::new(lines).block(block), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Layout;
    use crate::layout::plan::make_plan;
    use crate::progress::{Profile, Sample, Targets};
    use crate::words::WordList;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// 키 `unlocked`개를 열고, 그중 앞의 `passed`개는 목표를 넘게 기록한 앱.
    fn app_with(unlocked: usize, passed: usize) -> App {
        let layout = Layout::qwerty();
        let words = WordList::english();
        let mut profile = Profile::new(&layout, &make_plan(&layout, &words));
        profile.unlocked = unlocked;
        let fast = Sample {
            ms: Some(200),
            clean: true,
            word_start: false,
        };
        let keys: Vec<char> = profile.unlocked_keys()[..passed].to_vec();
        for k in keys {
            for _ in 0..30 {
                profile.record(k, fast);
            }
        }
        let targets = Targets {
            wpm: 30.0,
            accuracy: 0.90,
        };
        let path = std::env::temp_dir().join("taja-ui-test-never-saved.json");
        App::new(layout, words, profile, targets, path, None)
    }

    #[test]
    fn pattern_stage_shows_trigram_progress_instead_of_key_progress() {
        let mut app = app_with(26, 20);
        app.profile.enter_pattern_training(app.targets.wpm);
        app.regenerate();
        let lines = screen(&app, 100, 40);
        assert!(lines.iter().any(|l| l.contains("Trigram progress")));
        assert!(lines.iter().any(|l| l.contains("Mastery")));
        assert!(!lines.iter().any(|l| l.contains("Per-key progress")));
        assert!(app.focus().is_none());
        assert!(lines.iter().any(|l| l.contains("Focus · 0/")));
        app.profile.initial_trigrams = app.pattern_keys().map(str::to_owned).collect();
        app.regenerate();
        assert!(screen(&app, 100, 40).iter().any(|l| l.contains("Mixed ·")));
        app.profile.test_lines = Some(vec![[50.0, 1.0]; 2]);
        app.regenerate();
        assert!(screen(&app, 100, 40).iter().any(|l| l.contains("Test · 3/5")));
        assert!(app.focus_trigrams.is_empty());
    }

    fn screen(app: &App, w: u16, h: u16) -> Vec<String> {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, app)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect()
    }

    /// 화면에 그 키의 막대 칸이 있는지 (`e  ███…`).
    fn has_entry(lines: &[String], key: char) -> bool {
        let head = format!("{key}  ");
        lines.iter().any(|l| {
            l.match_indices(&head)
                .any(|(i, _)| l[i + head.len()..].starts_with(['█', '░']))
        })
    }

    #[test]
    fn progress_shows_every_key_in_order_when_it_fits() {
        let app = app_with(26, 20);
        let lines = screen(&app, 100, 40);
        assert!(app.profile.unlocked_keys().iter().all(|&k| has_entry(&lines, k)));
        assert!(!lines.iter().any(|l| l.contains("passed")));
        assert!(!lines.iter().any(|l| l.contains("Next unlock")));
    }

    #[test]
    fn progress_puts_unpassed_keys_first_when_space_is_short() {
        let app = app_with(26, 20);
        // 80×20: 진행 칸 안쪽이 6줄, 한 줄에 3개 → 26개(9줄)는 안 들어감.
        let lines = screen(&app, 80, 20);
        let keys = app.profile.unlocked_keys();
        assert!(keys[20..].iter().all(|&k| has_entry(&lines, k)), "{lines:#?}");
        assert!(!keys[..20].iter().any(|&k| has_entry(&lines, k)), "{lines:#?}");
        let summary = lines
            .iter()
            .find(|l| l.contains("✓ 20 passed:"))
            .expect("summary line");
        assert!(summary.contains(&format!("{} {}", keys[0], keys[1])), "{summary}");
    }

    #[test]
    fn practice_box_has_one_blank_line_above_and_below() {
        for (words, inner_rows) in [(WordList::english(), 1), (WordList::korean(), 2)] {
            let layout = Layout::qwerty();
            let profile = Profile::new(&layout, &make_plan(&layout, &words));
            let targets = Targets {
                wpm: 30.0,
                accuracy: 0.90,
            };
            let path = std::env::temp_dir().join("taja-ui-test-never-saved.json");
            let mut app = App::new(layout, words, profile, targets, path, None);
            app.message = Some("New key unlocked: 'x'".into());
            let lines = screen(&app, 80, 24);
            let top = lines.iter().position(|l| l.contains("Practice")).unwrap();
            let bottom = top + inner_rows + 3;
            let blank = |l: &str| l.trim_matches(['│', ' ']).is_empty();
            // 빈 줄 하나, 목표 줄(한글은 그 아래 조합 줄), 빈 줄 하나, 아래 테두리.
            assert!(blank(&lines[top + 1]), "{lines:#?}");
            assert!(!blank(&lines[top + 2]), "{lines:#?}");
            assert!(blank(&lines[bottom - 1]), "{lines:#?}");
            assert!(lines[bottom].starts_with('└'), "{lines:#?}");
            // 아래 테두리에는 focus만, 알림은 맨 아래 상태 줄에.
            assert!(lines[bottom].contains("focus:"), "{}", lines[bottom]);
            assert!(!lines[bottom].contains("New key"), "{}", lines[bottom]);
            let status = lines.last().unwrap();
            assert!(status.contains("Esc quit"), "{status}");
            assert!(status.contains("New key unlocked: 'x'"), "{status}");
        }
    }

    #[test]
    fn short_screens_keep_practice_then_progress_then_keyboard() {
        let h = |total| {
            let x = Heights::fit(total, 5);
            [x.header, x.practice, x.keyboard, x.progress, x.footer]
        };
        assert_eq!(h(3), [0, 3, 0, 0, 0]);
        assert_eq!(h(6), [0, 5, 0, 0, 1]);
        assert_eq!(h(11), [1, 5, 0, 4, 1]);
        assert_eq!(h(15), [1, 5, 0, 8, 1]);
        assert_eq!(h(16), [1, 5, 5, 4, 1]);
        assert_eq!(h(30), [1, 5, 5, 18, 1]);
    }

    #[test]
    fn short_screen_shows_practice_line_first() {
        let app = app_with(26, 20);
        let lines = screen(&app, 80, 12);
        assert!(lines.iter().any(|l| l.contains("Practice")), "{lines:#?}");
        assert!(lines.iter().any(|l| l.contains("Per-key progress")), "{lines:#?}");
        assert!(!lines.iter().any(|l| l.contains("Keyboard")), "{lines:#?}");
        let lines = screen(&app, 80, 6);
        assert!(lines.iter().any(|l| l.contains("Practice")), "{lines:#?}");
        // 어떤 높이에서도 그리다가 멈추지 않음.
        for h in 1..=20 {
            screen(&app, 80, h);
        }
    }

    /// 화면 키보드의 키 세 줄(제목 바로 아래)에 보이는 글자와, 그중 하늘색으로 강조된 글자.
    fn keyboard_cells(app: &App) -> (Vec<char>, Vec<char>) {
        let (w, h) = (100, 30);
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, app)).unwrap();
        let buf = t.backend().buffer().clone();
        let row = |y: u16| {
            (0..w)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect::<String>()
        };
        let top = (0..h).find(|&y| row(y).contains("Keyboard")).expect("keyboard");
        let (mut letters, mut lit) = (Vec::new(), Vec::new());
        for y in top + 1..=top + 3 {
            for x in 0..w {
                let cell = &buf[(x, y)];
                let Some(c) = cell.symbol().chars().next().filter(|c| c.is_ascii_alphabetic()) else {
                    continue;
                };
                letters.push(c);
                if cell.bg == Color::Cyan {
                    lit.push(c);
                }
            }
        }
        (letters, lit)
    }

    #[test]
    fn keyboard_highlights_the_key_only_on_a_hint() {
        let mut app = app_with(26, 20);
        app.regenerate();
        // 글자는 평소에도 모두 보이고, 칠 키 강조만 없음.
        let (letters, lit) = keyboard_cells(&app);
        assert_eq!(letters.len(), 26, "{letters:?}");
        assert_eq!(lit, Vec::<char>::new());
        // 줄 중간에서 머뭇거리면 칠 키를 강조.
        let keys = app.target.keys.clone();
        let t0 = Instant::now();
        app.type_char(keys[0], t0);
        assert_eq!(keyboard_cells(&app).1, Vec::<char>::new());
        app.tick(t0 + HINT_DELAY);
        assert_eq!(keyboard_cells(&app).1, vec![keys[1]]);
        // 맞게 치면 강조가 사라짐.
        app.type_char(keys[1], t0 + HINT_DELAY);
        assert_eq!(keyboard_cells(&app).1, Vec::<char>::new());
    }

    #[test]
    fn fit_width_cuts_with_ellipsis() {
        assert_eq!(fit_width("abc", 3), "abc");
        assert_eq!(fit_width("abcdef", 4), "abc…");
        assert_eq!(fit_width("ㄱㄴㄷ", 5), "ㄱㄴ…");
    }
}
