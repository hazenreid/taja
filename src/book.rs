//! Local EPUB transcription: no unlocks, no adaptive profile, no network access.
use std::fs;
use std::io::{self, Cursor, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use epub::doc::EpubDoc;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Padding, Paragraph};
use ratatui::{DefaultTerminal, Frame};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::app::{HINT_DELAY, KO_ENGLISH_WARNING};
use crate::hangul;
use crate::layout::{COLS, Layout};
use crate::lesson::{Lesson, Outcome};
use crate::target::Target;
use crate::words::line::Item;
use crate::words::{keyboard_cell, Lang, char_width};

const FORMAT_VERSION: u32 = 1;

fn book_id(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}


/// List only regular files, with ZIP-style paths relative to the EPUB root.
/// Do not follow symlinks or read macOS Finder metadata.
fn package_files(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("Cannot read EPUB directory: {e}"))? {
        let entry = entry.map_err(|e| format!("Cannot read EPUB directory entry: {e}"))?;
        let name = entry.file_name();
        let name = name.to_str().ok_or("EPUB contains a non-UTF-8 filename")?;
        if name == ".DS_Store" || name.starts_with("._") || name == "__MACOSX" { continue; }
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| format!("Cannot inspect EPUB entry: {e}"))?;
        if kind.is_symlink() { return Err("EPUB package contains a symbolic link".into()); }
        if kind.is_dir() {
            package_files(root, &path, files)?;
        } else if kind.is_file() {
            let relative = path.strip_prefix(root).map_err(|e| e.to_string())?;
            let parts = relative.iter().map(|part| {
                part.to_str().filter(|s| !s.contains('\\')).ok_or("Invalid EPUB entry name")
            }).collect::<Result<Vec<_>, _>>()?;
            files.push((parts.join("/"), path));
        } else {
            return Err("EPUB package contains a special file".into());
        }
    }
    Ok(())
}

/// Apple Books can store an EPUB as an expanded package. Build a standard
/// ZIP in memory for the same parser as ordinary EPUBs. Never alter the book.
/// The ID uses sorted relative filenames and bytes, not ZIP timestamps,
/// absolute paths, Finder metadata, or directory iteration order.
fn unpacked_epub(root: &Path) -> Result<(Vec<u8>, String), String> {
    if !root.join("META-INF/container.xml").is_file() {
        return Err("Not an EPUB directory: missing META-INF/container.xml".into());
    }
    let mut files = Vec::new();
    package_files(root, root, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hash = Sha256::new();
    hash.update(b"taja-unpacked-epub-v1\0");

    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    // The EPUB mimetype entry must be first and stored without compression.
    // Some expanded packages omit it; supply the standard value in memory.
    zip.start_file("mimetype", options).map_err(|e| e.to_string())?;
    zip.write_all(b"application/epub+zip").map_err(|e| e.to_string())?;
    for (name, path) in files {
        if name == "mimetype" { continue; }
        let bytes = fs::read(&path).map_err(|e| format!("Cannot read EPUB entry {name}: {e}"))?;
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
        zip.start_file(name, options).map_err(|e| e.to_string())?;
        zip.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    let bytes = zip.finish().map_err(|e| e.to_string())?.into_inner();
    Ok((bytes, format!("{:x}", hash.finalize())))
}

fn read_epub(path: &Path) -> Result<(Vec<u8>, String), String> {
    let metadata = fs::metadata(path).map_err(|e| format!("Cannot read EPUB: {e}"))?;
    if metadata.is_dir() {
        unpacked_epub(path)
    } else if metadata.is_file() {
        let bytes = fs::read(path).map_err(|e| format!("Cannot read EPUB: {e}"))?;
        let id = book_id(&bytes); // preserve existing progress for ordinary EPUB files
        Ok((bytes, id))
    } else {
        Err("EPUB path must be a file or an expanded EPUB directory".into())
    }
}

/// Keep inline markup contiguous; mark block boundaries and omit non-reading elements.
fn html_text(html: &str) -> String {
    let doc = Html::parse_document(html);
    let body = Selector::parse("body").expect("constant selector");
    let Some(body) = doc.select(&body).next() else { return String::new() };
    let excluded = |e: &scraper::node::Element| {
        matches!(e.name(), "script" | "style" | "nav" | "svg" | "math" | "rt" | "rp" | "noscript")
            || e.attr("hidden").is_some()
            || e.attr("aria-hidden") == Some("true")
    };
    let block = |name: &str| matches!(name,
        "p" | "div" | "section" | "article" | "blockquote" | "br" | "hr" |
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li" | "dt" | "dd" | "pre" | "tr");
    let mut out = String::new();
    // Block starts provide paragraph boundaries without splitting inline markup.
    for node in body.descendants() {
        if node.ancestors().any(|a| a.value().as_element().is_some_and(excluded)) {
            continue;
        }
        if let Some(e) = node.value().as_element() {
            if !excluded(e) && block(e.name()) { out.push('\n'); }
        } else if let Some(t) = node.value().as_text() {
            out.extend(t.chars().map(|c| if c.is_whitespace() { ' ' } else { c }));
        }
    }
    out
}

/// XHTML is XML, not HTML5. In particular, empty elements such as
/// <span aria-hidden="true"/> must not become ancestors of following prose.
fn xhtml_text(html: &str) -> Result<String, roxmltree::Error> {
    let options = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let doc = roxmltree::Document::parse_with_options(html, options)?;
    let Some(body) = doc.descendants().find(|n| n.has_tag_name("body")) else {
        return Ok(String::new());
    };
    let excluded = |n: roxmltree::Node<'_, '_>| {
        n.is_element() && (matches!(n.tag_name().name(),
            "script" | "style" | "nav" | "svg" | "math" | "rt" | "rp" | "noscript")
            || n.attribute("hidden").is_some()
            || n.attribute("aria-hidden") == Some("true"))
    };
    let block = |name: &str| matches!(name,
        "p" | "div" | "section" | "article" | "blockquote" | "br" | "hr" |
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li" | "dt" | "dd" | "pre" | "tr");
    let mut out = String::new();
    for node in body.descendants() {
        if node.ancestors().any(excluded) { continue; }
        if node.is_element() {
            if block(node.tag_name().name()) { out.push('\n'); }
        } else if node.is_text() {
            if let Some(text) = node.text() {
                out.extend(text.chars().map(|c| if c.is_whitespace() { ' ' } else { c }));
            }
        }
    }
    Ok(out)
}

/// Stable normalization. Newlines mark paragraph/chapter boundaries; ordinary
/// whitespace is collapsed. ASCII and modern Hangul are the supported input.
fn normalize(raw: &str, lang: Lang) -> Vec<char> {
    let mut mapped = String::new();
    for c in raw.nfc() {
        match c {
            '\n' | '\r' => mapped.push('\n'),
            '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{2032}' => mapped.push('\''),
            '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{2033}' => mapped.push('"'),
            '\u{2010}'..='\u{2015}' | '\u{2212}' => mapped.push('-'),
            '\u{2026}' => mapped.push_str("..."),
            '\u{00ad}' | '\u{200b}' | '\u{feff}' => {},
            c if c.is_whitespace() => mapped.push(' '),
            c if c.is_ascii_graphic() => mapped.push(c),
            c if lang.is_korean() && hangul::is_syllable(c) => mapped.push(c),
            c => {
                // Latin accented letters can usually be typed as their ASCII base.
                let decomposed: String = c.to_string().nfkd()
                    .filter(|d| d.is_ascii_graphic()).collect();
                if decomposed.is_empty() { mapped.push(' '); }
                else { mapped.push_str(&decomposed); }
            }
        }
    }
    let mut out = Vec::new();
    let mut pending = None;
    for c in mapped.chars() {
        if c == '\n' { pending = Some('\n'); }
        else if c == ' ' { if pending.is_none() { pending = Some(' '); } }
        else {
            if !out.is_empty() {
                if let Some(sep) = pending { out.push(sep); }
            }
            pending = None;
            out.push(c);
        }
    }
    out
}

struct Book {
    text: Vec<char>,
    id: String,
}

#[derive(Debug)]
struct ChapterReport {
    index: usize,
    resource: String,
    path: String,
    mime: String,
    source_bytes: usize,
    parser: &'static str,
    legacy_chars: usize,
    raw_chars: usize,
    range: Option<(usize, usize)>,
    status: &'static str,
}

impl Book {
    fn open(path: &Path, lang: Lang) -> Result<Self, String> {
        Self::scan(path, lang, |_| {})
    }

    /// Both practice and diagnostics use exactly the same extraction pipeline.
    fn scan(path: &Path, lang: Lang, mut report: impl FnMut(ChapterReport)) -> Result<Self, String> {
        let (bytes, id) = read_epub(path)?;
        let mut doc = EpubDoc::from_reader(Cursor::new(bytes))
            .map_err(|e| format!("Invalid EPUB: {e:?}"))?;
        let mut text = Vec::new();
        for i in 0..doc.get_num_chapters() {
            if !doc.set_current_chapter(i) {
                return Err(format!("Cannot select EPUB spine item {}", i + 1));
            }
            let mut row = ChapterReport {
                index: i + 1,
                resource: doc.get_current_id().unwrap_or_default(),
                path: doc.get_current_path().map(|p| format!("{p:?}")).unwrap_or_default(),
                mime: doc.get_current_mime().unwrap_or_default(),
                source_bytes: 0,
                parser: "-",
                legacy_chars: 0,
                raw_chars: 0,
                range: None,
                status: "unreadable",
            };
            let Some((html, mime)) = doc.get_current_str() else {
                // Preserve the normal reader's treatment of non-text items.
                if !row.mime.is_empty() && !row.mime.contains("html") {
                    row.status = "skipped: non-HTML";
                    report(row);
                    continue;
                }
                report(row);
                return Err(format!("Cannot read EPUB chapter {} (possibly encrypted)", i + 1));
            };
            row.mime = mime;
            if !row.mime.contains("html") {
                row.status = "skipped: non-HTML";
                report(row);
                continue;
            }
            row.source_bytes = html.len();
            let legacy = html_text(&html);
            row.legacy_chars = normalize(&legacy, lang).len();
            let raw = if row.mime.contains("xhtml") {
                match xhtml_text(&html) {
                    Ok(raw) => {
                        row.parser = "xml";
                        raw
                    }
                    Err(_) => {
                        row.parser = "html-fallback";
                        legacy
                    }
                }
            } else {
                row.parser = "html";
                legacy
            };
            row.raw_chars = raw.chars().count();
            let chapter = normalize(&raw, lang);
            if chapter.is_empty() {
                row.status = if row.raw_chars == 0 { "skipped: empty body" } else { "skipped: no supported text" };
                report(row);
                continue;
            }
            if !text.is_empty() { text.push('\n'); }
            let start = text.len();
            text.extend(chapter);
            row.range = Some((start, text.len()));
            row.status = "ok";
            report(row);
        }
        if text.is_empty() { return Err("No supported text in EPUB; check --lang".into()); }
        Ok(Self { text, id })
    }
}

/// Read-only diagnosis: no body text, no writes to the book or progress file.
pub fn info(path: &Path, lang: Lang, directory: &Path) -> Result<(), String> {
    println!("EPUB extraction report (language: {})", lang.name());
    println!("Spine indices are 1-based; character offsets are 0-based, end exclusive.");
    let mut reports = Vec::new();
    let result = Book::scan(path, lang, |row| {
        let (start, end, count) = match row.range {
            Some((s, e)) => (s.to_string(), e.to_string(), e - s),
            None => ("-".into(), "-".into(), 0),
        };
        println!("#{:03} {} id={:?} mime={:?} bytes={} parser={} old_chars={} raw={} chars={} range={}..{} status={}",
            row.index, row.path, row.resource, row.mime, row.source_bytes, row.parser, row.legacy_chars, row.raw_chars, count, start, end, row.status);
        reports.push(row);
    });
    let book = result?;
    let included = reports.iter().filter(|r| r.range.is_some()).count();
    println!("Spine items: {} | Included: {} | Skipped: {} | Total chars: {}",
        reports.len(), included, reports.len() - included, book.text.len());
    let changed = reports.iter().filter(|r| r.legacy_chars != r.range.map_or(0, |(s, e)| e - s)).count();
    println!("Items with changed character counts: {changed}");
    if changed > 0 {
        println!("Note: offsets saved before the XHTML parser update may refer to different text; consider --reset for this book.");
    }
    let save = directory.join(format!("{}-{}.json", book.id, lang.name()));
    let offset = load_position(&save, book.text.len())?;
    let resume = skip_breaks(&book.text, offset);
    let state = if save.exists() { "saved" } else { "no save file" };
    println!("Progress ({state}): offset={offset} resume={resume} total={} ({:.2}%)",
        book.text.len(), 100.0 * offset as f64 / book.text.len() as f64);
    if let Some(row) = reports.iter().find(|r| r.range.is_some_and(|(s, e)| s <= resume && resume < e)) {
        let (start, _) = row.range.expect("matched range");
        println!("Resume spine item: #{} {} | offset within item: {}", row.index, row.path, resume - start);
    } else if resume == book.text.len() {
        println!("Resume: end of book");
    }
    let mut lines = 0;
    let mut cursor = 0;
    let mut resume_line = None;
    while cursor < book.text.len() {
        let end = line_end(&book.text, cursor, 56);
        lines += 1;
        if cursor <= resume && resume < end { resume_line = Some(lines); }
        cursor = skip_breaks(&book.text, end);
    }
    println!("Practice lines at width 56: {lines} | Resume line: {}",
        resume_line.map(|n| n.to_string()).unwrap_or_else(|| "-".into()));
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
struct Position {
    version: u32,
    offset: usize,
}

fn load_position(path: &Path, total: usize) -> Result<usize, String> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("Cannot read EPUB progress: {e}")),
    };
    let p: Position = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid EPUB progress: {e}"))?;
    if p.version != FORMAT_VERSION || p.offset > total {
        return Err("Incompatible EPUB progress; use --reset to start over".into());
    }
    Ok(p.offset)
}

fn save_position(path: &Path, offset: usize) -> io::Result<()> {
    if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
    let json = serde_json::to_string(&Position { version: FORMAT_VERSION, offset })
        .map_err(io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json)?;
    fs::rename(tmp, path)
}

fn skip_breaks(text: &[char], mut offset: usize) -> usize {
    while text.get(offset).is_some_and(|c| c.is_whitespace()) { offset += 1; }
    offset
}

/// Return a line's exclusive end (character offsets, not bytes or terminal columns).
fn line_end(text: &[char], start: usize, width: usize) -> usize {
    let mut end = start;
    let mut used = 0;
    let mut last_space = None;
    while let Some(&c) = text.get(end) {
        if c == '\n' { break; }
        let w = char_width(c);
        if used + w > width && end > start {
            if c == ' ' { break; }
            return last_space.filter(|&s| s > start).unwrap_or(end);
        }
        if c == ' ' { last_space = Some(end); }
        used += w;
        end += 1;
    }
    end
}

fn make_target(lang: Lang, text: &[char]) -> Target {
    let mut keys = String::new();
    for &c in text {
        if let Some(k) = lang.syllable_keys(c) { keys.push_str(&k); }
        else { keys.push(c); }
    }
    Target::from_items_for(lang, &[Item { text: text.iter().collect(), keys, real: true }])
}

struct BookApp {
    book: Book,
    layout: Layout,
    lang: Lang,
    path: PathBuf,
    title: String,
    start: usize,
    end: usize,
    previous: Vec<(usize, usize)>,
    target: Target,
    lesson: Lesson,
    width: usize,
    last_line: Option<(f64, f64)>,
    message: Option<String>,
    quit: bool,
}

impl BookApp {
    fn new(book: Book, layout: Layout, lang: Lang, path: PathBuf, title: String, offset: usize) -> Self {
        Self {
            book, layout, lang, path, title, start: offset, end: offset,
            previous: Vec::new(),
            target: Target::default(), lesson: Lesson::new(""), width: 56,
            last_line: None, message: None, quit: false,
        }
    }

    fn start_line(&mut self, offset: usize) {
        let next = skip_breaks(&self.book.text, offset);
        if next > self.start && self.end > self.start && self.end <= next {
            self.previous.push((self.start, self.end));
            if self.previous.len() > MAX_CONTEXT_ROWS {
                self.previous.remove(0);
            }
        }
        let end = line_end(&self.book.text, next, self.width);
        self.set_line(next, end);
    }

    fn set_line(&mut self, start: usize, end: usize) {
        self.start = start;
        self.end = end;
        self.target = make_target(self.lang, &self.book.text[start..end]);
        self.lesson = Lesson::new(&self.target.keys.iter().collect::<String>());
    }

    /// Use the actual previous lesson boundary when possible, including after
    /// a manual skip. Otherwise recover the preceding line from the book.
    fn previous_line(&self, before: usize, width: usize) -> Option<(usize, usize)> {
        self.previous.iter().rev().copied().find(|&(s, e)| {
            s < before && e <= before && skip_breaks(&self.book.text, e) == before
                && self.book.text[s..e].iter().map(|&c| char_width(c)).sum::<usize>() <= width
        }).or_else(|| preceding_line(&self.book.text, before, width))
    }

    /// Navigate without recording a completed lesson or an error.
    /// Return whether the resume position changed, so the caller can save it.
    fn move_line(&mut self, forward: bool) -> bool {
        if forward {
            let next = skip_breaks(&self.book.text, self.end);
            if next >= self.book.text.len() || next <= self.start { return false; }
            self.start_line(next);
        } else {
            let Some((start, end)) = self.previous_line(self.start, self.width) else {
                return false;
            };
            // Discard history at/after the destination; future forward moves
            // will record fresh boundaries rather than duplicate old entries.
            self.previous.retain(|&(_, e)| e <= start);
            self.set_line(start, end);
        }
        self.message = None;
        self.last_line = None;
        true
    }

    fn position(&self) -> usize {
        self.start + self.target.units.iter().take_while(|u| u.end <= self.lesson.pos).count()
    }

    fn done(&self) -> bool { self.start >= self.book.text.len() }

    fn save(&self) -> Result<(), String> {
        save_position(&self.path, self.position()).map_err(|e| format!("Cannot save EPUB progress: {e}"))
    }

    fn resize(&mut self, w: u16) {
        self.width = (w as usize).saturating_sub(8).clamp(4, 56);
        // Never discard an in-progress line. The UI wraps it if the terminal shrinks.
        if self.lesson.pos == 0 && !self.lesson.is_blocked() {
            self.start_line(self.start);
        }
    }

    fn tick(&mut self, now: Instant) {
        self.lesson.mark_stuck(now, HINT_DELAY);
    }

    fn until_hint(&self, now: Instant) -> Option<Duration> {
        self.lesson.hint_deadline(HINT_DELAY).map(|t| t.saturating_duration_since(now))
    }

    fn type_char(&mut self, c: char, now: Instant) -> Result<(), String> {
        if self.done() { return Ok(()); }
        if hangul::is_hangul_input(c) {
            let warning = if self.lang == Lang::Ko && self.layout.is_atreus_ko() {
                KO_ENGLISH_WARNING
            } else {
                "Switch the OS input to English"
            };
            self.message = Some(warning.into());
            return Ok(());
        }
        self.message = None;
        let c = self.target.input_key(&self.layout, self.lesson.pos, c);
        if matches!(self.lesson.type_char(c, now), Outcome::Correct { .. }) && self.lesson.is_done() {
            self.last_line = Some((self.lesson.wpm(now).unwrap_or(0.0), self.lesson.accuracy().unwrap_or(0.0)));
            self.start_line(self.end);
            self.save()?;
        }
        Ok(())
    }

    fn speed(&self, wpm: f64) -> String {
        match self.lang {
            Lang::En => format!("{wpm:.0} WPM"),
            Lang::Ko => format!("{:.0} KPM", wpm * 5.0),
        }
    }
}

/// Stack the widgets at the top; unused terminal rows remain below the footer.
fn book_areas(area: Rect, practice_height: u16) -> [Rect; 4] {
    let practice = practice_height.min(area.height);
    let header = 2.min(area.height - practice);
    let footer = 1.min(area.height - practice - header);
    let keyboard = if area.height - practice - header - footer >= 5 { 5 } else { 0 };
    let mut y = area.y;
    [header, practice, keyboard, footer].map(|height| {
        let rect = Rect::new(area.x, y, area.width, height);
        y = y.saturating_add(height);
        rect
    })
}

const MAX_CONTEXT_ROWS: usize = 3;
const MAX_BOOK_ROWS: usize = MAX_CONTEXT_ROWS * 2 + 1;

/// Recover the line before the current offset when resuming a saved book.
/// Work from the preceding paragraph boundary, not from the beginning of the book.
fn preceding_line(text: &[char], before: usize, width: usize) -> Option<(usize, usize)> {
    let mut end = before.min(text.len());
    while end > 0 && text[end - 1].is_whitespace() { end -= 1; }
    if end == 0 { return None; }
    let paragraph = text[..end].iter().rposition(|&c| c == '\n').map_or(0, |i| i + 1);
    let mut start = skip_breaks(&text[..end], paragraph);
    let mut previous = None;
    while start < end {
        let stop = line_end(&text[..end], start, width);
        previous = Some((start, stop));
        start = skip_breaks(&text[..end], stop);
    }
    previous
}

/// Exactly one active visual row, with at most three rows on either side.
/// If a resize wraps the active lesson, keep the cursor's row visible.
fn book_rows(app: &BookApp, width: usize, limit: usize) -> Vec<(usize, usize)> {
    let width = width.max(2);
    let mut active = Vec::new();
    let mut start = app.start;
    let mut used = 0;
    for i in app.start..app.end {
        let w = char_width(app.book.text[i]);
        if used + w > width && i > start {
            active.push((start, i));
            start = i;
            used = 0;
        }
        used += w;
    }
    if start < app.end { active.push((start, app.end)); }
    let cursor = app.position();
    let Some(current) = active.iter().position(|&(s, e)| s <= cursor && cursor < e) else {
        return Vec::new();
    };
    let line_width = width.min(app.width);
    let limit = limit.clamp(1, MAX_BOOK_ROWS);
    let previous_limit = (limit - 1).min(MAX_CONTEXT_ROWS);
    let mut previous = Vec::new();
    // Walk backwards from the cursor, retaining the nearest previous rows.
    for &row in active[..current].iter().rev().take(previous_limit) {
        previous.push(row);
    }
    let mut before = previous.last().map_or(active[current].0, |r| r.0);
    while previous.len() < previous_limit {
        // Use exact completed lesson boundaries whenever they still fit.
        // For a resumed book or a narrowed window, recover from the text.
        let row = app.previous_line(before, line_width);
        let Some(row) = row else { break; };
        if row.0 >= before { break; }
        previous.push(row);
        before = row.0;
    }
    previous.reverse();
    let mut rows = previous;
    rows.push(active[current]);
    // Previous context has priority: as the terminal shrinks, remove the
    // farthest upcoming rows first, then the farthest previous rows.
    let next_limit = (limit - rows.len()).min(MAX_CONTEXT_ROWS);
    let mut next_count = 0;
    for &row in active[current + 1..].iter().take(next_limit) {
        rows.push(row);
        next_count += 1;
    }
    let mut next = skip_breaks(&app.book.text, app.end);
    while next_count < next_limit && next < app.book.text.len() {
        let end = line_end(&app.book.text, next, line_width);
        rows.push((next, end));
        next_count += 1;
        next = skip_breaks(&app.book.text, end);
    }
    rows
}

fn practice_lines(app: &BookApp, area: Rect) -> Vec<Line<'static>> {
    if app.done() {
        return vec![Line::styled("Book completed!", Style::new().fg(Color::Green))];
    }
    let korean = app.lang.is_korean();
    // Leave room for the header, keyboard, footer, and practice borders/padding.
    // A short terminal shows fewer preview lines rather than hiding the keyboard.
    let reserved = 12 + u16::from(korean);
    let limit = (area.height.saturating_sub(reserved) as usize).clamp(1, MAX_BOOK_ROWS);
    let width = area.width.saturating_sub(2) as usize;
    let pos = app.lesson.pos;
    let mut lines = Vec::new();
    for (start, end) in book_rows(app, width, limit) {
        if start < app.start || start >= app.end {
            let preview: String = app.book.text[start..end].iter().collect();
            lines.push(Line::styled(preview, Style::new().fg(Color::DarkGray)));
            continue;
        }
        let units = &app.target.units[start - app.start..end - app.start];
        // In a narrowed window, wrapped rows before/after the cursor are context.
        if !units.iter().any(|u| u.start <= pos && pos < u.end) {
            let context: String = app.book.text[start..end].iter().collect();
            lines.push(Line::styled(context, Style::new().fg(Color::DarkGray)));
            continue;
        }
        lines.push(Line::from(units.iter().map(|u| {
            let style = if u.end <= pos {
                let wrong = app.lesson.had_error[u.start..u.end].iter().any(|&e| e);
                Style::new().fg(if wrong { Color::Red } else { Color::Green })
            } else if u.start <= pos {
                if app.lesson.is_blocked() { Style::new().fg(Color::White).bg(Color::Red) }
                else { Style::new().fg(Color::Black).bg(Color::White).add_modifier(Modifier::BOLD) }
            } else { Style::new().fg(Color::White) };
            Span::styled(u.ch.to_string(), style)
        }).collect::<Vec<_>>()));
        if korean && units.iter().any(|u| u.start <= pos && pos < u.end) {
            lines.push(Line::from(units.iter().map(|u| {
                match app.target.typed_form(u, pos) {
                    Some(c) => Span::styled(c.to_string(), Style::new().fg(if pos < u.end { Color::Cyan } else { Color::DarkGray })),
                    None => Span::raw(" ".repeat(char_width(u.ch))),
                }
            }).collect::<Vec<_>>()));
        }
    }
    lines
}

fn draw(f: &mut Frame, app: &BookApp) {
    let area = f.area();
    let lines = practice_lines(app, area);
    let [header, practice, keyboard, footer] = book_areas(area, lines.len() as u16 + 4);
    let keyboard_height = keyboard.height;
    let percent = app.position() as f64 * 100.0 / app.book.text.len() as f64;
    let live = app.lesson.wpm(Instant::now()).map(|w| app.speed(w)).unwrap_or_else(|| "-".into());
    let last = app.last_line.map(|(w, a)| format!("  last {} · {:.0}%", app.speed(w), a * 100.0)).unwrap_or_default();
    f.render_widget(Paragraph::new(vec![
        Line::raw(format!(" taja · EPUB · {} · {}", app.layout.name, app.title)),
        Line::raw(format!(" Book {percent:.1}% ({}/{})  now {live}{last}", app.position(), app.book.text.len())),
    ]), header);

    f.render_widget(Paragraph::new(lines).alignment(Alignment::Center)
        .block(Block::new().borders(Borders::ALL).padding(Padding::vertical(1)).title(" Practice ")), practice);

    if keyboard_height > 0 {
        // Same ortholinear keyboard layout as the trainer. No locked/mastered colors.
        // Match adaptive practice: a wrong key or a timed hesitation reveals the hint.
        let hint = app.lesson.is_blocked().then(|| app.lesson.current()).flatten();
        // Hangul hints already use the optimized layout. For literal English
        // letters, highlight their physical position on the English firmware.
        let literal_english = app.lang == Lang::Ko && app.layout.is_atreus_ko()
            && !app.target.is_hangul_at(app.lesson.pos)
            && hint.is_some_and(|c| c.is_ascii_alphabetic());
        let physical_hint = if literal_english {
            hint.map(|c| app.layout.map_atreus_english_key(c))
        } else {
            hint
        };
        let mut rows = Vec::new();
        for (r, row) in app.layout.keys.iter().enumerate() {
            let mut spans = Vec::new();
            for c in 0..row.len() {
                if c == COLS / 2 { spans.push(Span::raw("  ")); }
                if let Some(ch) = app.layout.key_at(r, c) {
                    let label = app.lang.key_label(ch);
                    let cell = keyboard_cell(&label);
                    let style = if physical_hint == Some(ch) {
                        Style::new().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
                    } else if physical_hint.is_some_and(|h| h.is_ascii_uppercase() && h.to_ascii_lowercase() == ch) {
                        Style::new().fg(Color::Black).bg(Color::Magenta).add_modifier(Modifier::BOLD)
                    } else { Style::new().fg(Color::White) };
                    spans.push(Span::styled(cell, style));
                } else {
                    spans.push(Span::styled(keyboard_cell("·"), Style::new().fg(Color::DarkGray)));
                }
                spans.push(Span::raw(" "));
            }
            rows.push(Line::from(spans));
        }
        let title = match hint {
            Some(c) if literal_english || c.is_ascii_punctuation() || c.is_ascii_digit() => format!(" Keyboard · type {c} "),
            Some(c) if c.is_ascii_uppercase() => format!(" Keyboard · Shift + {} ", c.to_ascii_lowercase()),
            _ => format!(" Keyboard (hint after {}s) ", HINT_DELAY.as_secs_f64()),
        };
        f.render_widget(Paragraph::new(rows).alignment(Alignment::Center)
            .block(Block::new().borders(Borders::ALL).title(title)), keyboard);
    }
    let status = app.message.as_deref().unwrap_or(" PgUp/PgDn prev/next · Esc/Ctrl+C save & quit");
    f.render_widget(Paragraph::new(status), footer);
}

fn event_loop(terminal: &mut DefaultTerminal, app: &mut BookApp) -> Result<(), String> {
    app.resize(terminal.size().map_err(|e| e.to_string())?.width);
    const REDRAW: Duration = Duration::from_millis(250);
    while !app.quit {
        let now = Instant::now();
        app.tick(now);
        terminal.draw(|f| draw(f, app)).map_err(|e| e.to_string())?;
        let wait = app.until_hint(Instant::now()).map_or(REDRAW, |d| d.min(REDRAW));
        if !event::poll(wait).map_err(|e| e.to_string())? { continue; }
        match event::read().map_err(|e| e.to_string())? {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Esc => app.quit = true,
                    KeyCode::Char('c') if ctrl => app.quit = true,
                    KeyCode::PageDown | KeyCode::PageUp => {
                        if app.move_line(key.code == KeyCode::PageDown) {
                            app.save()?;
                        }
                    }
                    KeyCode::Char(c) if !ctrl => {
                        let now = Instant::now();
                        app.tick(now);
                        app.type_char(c, now)?;
                    }
                    _ => {}
                }
            }
            Event::Resize(w, _) => app.resize(w),
            _ => {}
        }
    }
    Ok(())
}

pub fn run(path: &Path, layout: Layout, lang: Lang, directory: &Path, reset: bool) -> Result<(), String> {
    let book = Book::open(path, lang)?;
    let save = directory.join(format!("{}-{}.json", book.id, lang.name()));
    let offset = if reset { 0 } else { load_position(&save, book.text.len())? };
    let title = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut app = BookApp::new(book, layout, lang, save, title, offset);
    app.start_line(offset);
    app.save()?;
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut app);
    ratatui::restore();
    let saved = app.save();
    result.and(saved)
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn page_navigation_moves_one_line_without_recording_errors() {
        let book = Book { text: "First.\nSecond.\nThird.".chars().collect(), id: "test".into() };
        let mut app = BookApp::new(book, Layout::qwerty(), Lang::En,
            PathBuf::new(), "Test".into(), 0);
        app.start_line(0);
        assert!(!app.move_line(false));
        app.type_char('F', Instant::now()).unwrap();
        assert_eq!(app.position(), 1);
        assert!(app.move_line(true));
        assert_eq!(app.position(), 7);
        assert_eq!(app.lesson.pos, 0);
        assert_eq!(app.lesson.accuracy(), None);
        assert!(app.last_line.is_none());
        assert!(app.move_line(true));
        assert_eq!(app.position(), 15);
        assert!(!app.move_line(true));
        assert!(app.move_line(false));
        assert_eq!(app.position(), 7);
        assert!(app.move_line(false));
        assert_eq!(app.position(), 0);
        assert!(!app.move_line(false));
        assert!(app.move_line(true));
        assert_eq!(app.position(), 7);
        assert_eq!(app.previous, vec![(0, 6)]);
    }

    #[test]
    fn page_up_from_resumed_offset_preserves_the_boundary() {
        let book = Book { text: "one two three four five".chars().collect(), id: "test".into() };
        let mut app = BookApp::new(book, Layout::qwerty(), Lang::En,
            PathBuf::new(), "Test".into(), 14);
        app.width = 8;
        app.start_line(14);
        assert!(app.move_line(false));
        assert_eq!((app.start, app.end), (8, 13));
        assert!(app.move_line(true));
        assert_eq!(app.position(), 14);
        assert!(app.move_line(false));
        assert!(app.move_line(false));
        assert_eq!((app.start, app.end), (0, 7));
    }

    #[test]
    fn book_shows_three_previous_current_three_next_in_priority_order() {
        let book = Book { text: "A\nB\nC\nD\nE\nF\nG\nH".chars().collect(), id: "test".into() };
        let mut app = BookApp::new(book, Layout::qwerty(), Lang::En,
            PathBuf::new(), "Test".into(), 0);
        app.start_line(0);
        assert_eq!(book_rows(&app, 56, 7), vec![(0, 1), (2, 3), (4, 5), (6, 7)]);
        for offset in [2, 4, 6] { app.start_line(offset); }
        let all = vec![(0, 1), (2, 3), (4, 5), (6, 7), (8, 9), (10, 11), (12, 13)];
        assert_eq!(book_rows(&app, 56, 7), all);
        for limit in 1..=7 {
            let previous = (limit - 1).min(3);
            let next = (limit - 1 - previous).min(3);
            let expected = &all[3 - previous..4 + next];
            assert_eq!(book_rows(&app, 56, limit).as_slice(), expected);
            assert_eq!(practice_lines(&app, Rect::new(0, 0, 80, 12 + limit as u16)).len(), limit);
        }
        for offset in [8, 10, 12, 14] { app.start_line(offset); }
        assert_eq!(book_rows(&app, 56, 7), vec![(8, 9), (10, 11), (12, 13), (14, 15)]);
    }

    #[test]
    fn previous_context_is_recovered_after_resume() {
        let book = Book { text: "First line.\nSecond line.\nThird line.".chars().collect(), id: "test".into() };
        let mut app = BookApp::new(book, Layout::qwerty(), Lang::En,
            PathBuf::new(), "Test".into(), 12);
        app.start_line(12);
        assert_eq!(book_rows(&app, 56, 3), vec![(0, 11), (12, 24), (25, 36)]);
        assert_eq!(preceding_line(&"one two three four".chars().collect::<Vec<_>>(), 14, 8), Some((8, 13)));
    }

    #[test]
    fn book_hints_match_adaptive_practice() {
        let book = Book { text: "ab cd".chars().collect(), id: "test".into() };
        let mut app = BookApp::new(book, Layout::qwerty(), Lang::En,
            PathBuf::new(), "Test".into(), 0);
        app.start_line(0);
        let now = Instant::now();
        app.tick(now + Duration::from_secs(10));
        assert!(!app.lesson.is_blocked()); // no hint before the first key
        app.type_char('a', now).unwrap();
        assert_eq!(app.until_hint(now), Some(HINT_DELAY));
        app.tick(now + HINT_DELAY - Duration::from_millis(1));
        assert!(!app.lesson.is_blocked());
        app.tick(now + HINT_DELAY);
        assert!(app.lesson.is_blocked());
        assert_eq!(app.lesson.current(), Some('b'));
        app.type_char('b', now + HINT_DELAY).unwrap();
        assert_eq!(app.lesson.accuracy(), Some(0.5));
        assert_eq!(app.lesson.current(), Some(' '));
        assert_eq!(app.until_hint(now + HINT_DELAY), None);
        app.tick(now + Duration::from_secs(10));
        assert!(!app.lesson.is_blocked()); // spaces have no timed hint
    }

    #[test]
    fn book_widgets_stay_together_on_tall_terminals() {
        for height in [14, 30, 100] {
            for practice_height in [5, 6] {
                let [header, practice, keyboard, footer] =
                    book_areas(Rect::new(0, 0, 80, height), practice_height);
                assert_eq!(header.height, 2);
                assert_eq!(practice.height, practice_height);
                assert_eq!(practice.y, 2);
                assert_eq!(keyboard.y, 2 + practice_height);
                assert_eq!(keyboard.height, 5);
                assert_eq!(footer.y, keyboard.y + keyboard.height);
                assert_eq!(footer.height, 1);
            }
        }
    }

    #[test]
    fn small_book_terminal_prioritizes_practice() {
        let [header, practice, keyboard, footer] = book_areas(Rect::new(0, 0, 80, 9), 6);
        assert_eq!(practice.height, 6);
        assert_eq!(header.height, 2);
        assert_eq!(keyboard.height, 0);
        assert_eq!(footer.y, 8);
        assert_eq!(footer.height, 1);
    }

    #[test]
    fn unpacked_package_opens_and_has_stable_id() {
        let base = std::env::temp_dir().join(format!("taja-unpacked-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let original = base.join("original.epub");
        fs::create_dir_all(original.join("META-INF")).unwrap();
        fs::create_dir_all(original.join("OEBPS")).unwrap();
        fs::write(original.join("META-INF/container.xml"), r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#).unwrap();
        fs::write(original.join("OEBPS/content.opf"), r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
<dc:identifier id="id">urn:test:book</dc:identifier><dc:title>Test</dc:title><dc:language>en</dc:language>
</metadata><manifest>
<item id="a" href="a.xhtml" media-type="application/xhtml+xml"/>
<item id="b" href="b.xhtml" media-type="application/xhtml+xml"/>
</manifest><spine><itemref idref="b"/><itemref idref="a"/></spine></package>"#).unwrap();
        fs::write(original.join("OEBPS/a.xhtml"), "<html><body><p>Second.</p></body></html>").unwrap();
        fs::write(original.join("OEBPS/b.xhtml"), "<html><body><p>First.</p></body></html>").unwrap();
        let book = Book::open(&original, Lang::En).unwrap();
        assert_eq!(book.text.iter().collect::<String>(), "First.\nSecond.");
        let mut reports = Vec::new();
        let diagnosed = Book::scan(&original, Lang::En, |row| reports.push(row)).unwrap();
        assert_eq!(diagnosed.text, book.text);
        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].index, 1);
        assert_eq!(reports[0].range, Some((0, 6)));
        assert_eq!(reports[1].range, Some((7, 14)));
        assert_eq!(reports[0].status, "ok");
        assert_eq!(reports[1].status, "ok");
        let id = book.id;
        let (bytes, _) = unpacked_epub(&original).unwrap();
        let archive = base.join("packed.epub");
        fs::write(&archive, &bytes).unwrap();
        let packed = Book::open(&archive, Lang::En).unwrap();
        assert_eq!(packed.text, book.text);
        assert_eq!(packed.id, book_id(&bytes));
        let renamed = base.join("renamed.epub");
        fs::rename(&original, &renamed).unwrap();
        fs::write(renamed.join(".DS_Store"), "ignored").unwrap();
        assert_eq!(Book::open(&renamed, Lang::En).unwrap().id, id);
        fs::write(renamed.join("OEBPS/a.xhtml"), "<html><body>Changed.</body></html>").unwrap();
        assert_ne!(Book::open(&renamed, Lang::En).unwrap().id, id);
        assert!(read_epub(&base).is_err());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn extracts_inline_text_and_omits_navigation() {
        let html = "<body><nav>skip</nav><p>Hello <em>world</em>!</p><p>Next &amp; last.</p><script>skip</script></body>";
        let text: String = normalize(&html_text(html), Lang::En).into_iter().collect();
        assert_eq!(text, "Hello world!\nNext & last.");
    }

    #[test]
    fn xhtml_empty_hidden_span_does_not_swallow_following_prose() {
        let html = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>3</h1><div><span aria-hidden="true"/><p>Visible <em>text</em>.</p><span hidden="hidden">Skip me</span><p>Next.</p></div></body></html>"#;
        let text: String = normalize(&xhtml_text(html).unwrap(), Lang::En).into_iter().collect();
        assert_eq!(text, "3\nVisible text.\nNext.");
    }

    #[test]
    fn xhtml_namespaces_and_entities_are_supported() {
        let html = r#"<h:html xmlns:h="http://www.w3.org/1999/xhtml"><h:body><h:p>A &amp; B &#160; C.</h:p></h:body></h:html>"#;
        let text: String = normalize(&xhtml_text(html).unwrap(), Lang::En).into_iter().collect();
        assert_eq!(text, "A & B C.");
    }

    #[test]
    fn normalizes_punctuation_and_keeps_korean() {
        let text: String = normalize("“Hello”—café… 한글!", Lang::Ko).into_iter().collect();
        assert_eq!(text, "\"Hello\"-cafe... 한글!");
        let target = make_target(Lang::Ko, &['한', '!', 'A']);
        assert_eq!(target.keys.iter().collect::<String>(), "gks!A");
        assert_eq!(target.units[0].end, 3);
    }

    #[test]
    fn wraps_without_losing_words() {
        let text: Vec<char> = "one two three\nfour".chars().collect();
        let end = line_end(&text, 0, 8);
        assert_eq!(text[..end].iter().collect::<String>(), "one two");
        let start = skip_breaks(&text, end);
        let end = line_end(&text, start, 8);
        assert_eq!(text[start..end].iter().collect::<String>(), "three");
        assert_eq!(skip_breaks(&text, end), 14);
    }

    #[test]
    fn hash_depends_only_on_bytes_and_position_roundtrips() {
        assert_eq!(book_id(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_ne!(book_id(b"abc"), book_id(b"abcd"));
        let dir = std::env::temp_dir().join(format!("taja-book-test-{}", std::process::id()));
        let path = dir.join("position.json");
        save_position(&path, 12).unwrap();
        assert_eq!(load_position(&path, 20).unwrap(), 12);
        assert!(load_position(&path, 5).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn korean_epub_accepts_english_layer_and_literal_ascii() {
        let book = Book { text: "하까 A,B".chars().collect(), id: "test".into() };
        let mut app = BookApp::new(book, Layout::atreus_ko(), Lang::Ko,
            PathBuf::new(), "Test".into(), 0);
        app.start_line(0);
        let now = Instant::now();
        for (i, key) in "riTi A,".chars().enumerate() {
            app.type_char(key, now + Duration::from_millis(100 * i as u64)).unwrap();
        }
        assert_eq!(app.lesson.pos, 7);
        assert_eq!(app.position(), 5);
        assert_eq!(app.lesson.accuracy(), Some(1.0));
        assert_eq!(app.lesson.current(), Some('B'));
    }

    #[test]
    fn korean_epub_target_uses_native_hangul_and_literal_ascii() {
        let t = make_target(Lang::Ko, &['까', '워', ' ', 'A', ',']);
        assert_eq!(t.keys.iter().collect::<String>(), "Rkdnj A,");
        assert_eq!(t.units.iter().map(|u| u.ch).collect::<String>(), "까워 A,");
        assert_eq!(t.typed_form(&t.units[1], 4), Some('우'));
    }

}
