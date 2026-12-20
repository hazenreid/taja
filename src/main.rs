mod app;
mod book;
mod cham;
mod corpus;
mod hangul;
mod layout;
mod lesson;
mod progress;
mod storage;
mod target;
mod trigram;
mod ui;
mod words;

use std::io;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, ValueEnum};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind};

use app::App;
use corpus::Ngrams;
use layout::Layout;
use layout::plan::{Plan, make_plan_with};
use progress::{Profile, Targets};
use storage::{Paths, load_profile};
use words::{Lang, WordList};

#[derive(Clone, Copy, ValueEnum)]
enum LangArg {
    /// English
    En,
    /// Korean (native dubeolsik; default: optimized Atreus Korean layout)
    Ko,
    /// Legacy Atreus mirrored 참신세벌식 v18 (requires old firmware)
    Cham,
}

/// 기본 레이아웃: 저장소의 layouts/mine.txt (빌드할 때 저장소 경로가 들어감).
const DEFAULT_LAYOUT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/layouts/mine.txt");

/// Terminal keyboard trainer: start with a few frequent keys and unlock the next key
/// once every open key reaches the target speed and accuracy.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Layout: "qwerty", a name (<name>.txt in the layouts folder) or a file path
    /// [default: mine for English, atreus-ko for Korean]
    #[arg(short, long)]
    layout: Option<String>,

    /// Language to practice
    #[arg(long, value_enum, default_value = "en")]
    lang: LangArg,

    /// Practice a local DRM-free EPUB instead of adaptive lessons
    #[arg(long, value_name = "FILE")]
    epub: Option<std::path::PathBuf>,

    /// Inspect EPUB extraction and saved progress without starting practice
    #[arg(long, value_name = "FILE", conflicts_with_all = ["epub", "reset", "paths"])]
    epub_info: Option<std::path::PathBuf>,

    /// Starting per-key target speed to unlock the next key (WPM; Korean shows it x5 as keystrokes
    /// per minute). Once every key passes, the passed target + 5 is saved and used instead
    #[arg(long, default_value_t = 30.0)]
    target_wpm: f64,

    /// Per-key target accuracy to unlock the next key (%)
    #[arg(long, default_value_t = 90.0)]
    target_acc: f64,

    /// Erase progress for this layout and language and start over
    #[arg(long)]
    reset: bool,

    /// Print the layouts and progress folders and exit
    #[arg(long)]
    paths: bool,

    /// Letter/trigram stats (corpus.bin) for English key unlocks and pattern training
    /// [default: assets/corpus.bin in the taja source folder, if it exists]
    #[arg(long)]
    corpus: Option<String>,
}

fn main() -> ExitCode {
    match run_app(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_app(args: Args) -> Result<(), String> {
    let paths = Paths::detect();
    let lang = match args.lang {
        LangArg::En => Lang::En,
        LangArg::Ko => Lang::Ko,
        LangArg::Cham => Lang::Cham,
    };
    if let Some(path) = &args.epub_info {
        return book::info(path, lang, &paths.profiles.join("books"));
    }
    if args.paths {
        match &paths.layouts {
            Some(dir) => println!("Layouts folder:  {}", dir.display()),
            None => println!("Layouts folder:  (not found; pass a file path instead)"),
        }
        println!("Progress folder: {}", paths.profiles.display());
        println!("EPUB progress:   {}", paths.profiles.join("books").display());
        println!("Corpus file:     {}", corpus::DEFAULT_CORPUS);
        return Ok(());
    }
    if !(1.0..=300.0).contains(&args.target_wpm) {
        return Err("--target-wpm must be between 1 and 300".into());
    }
    if !(1.0..=100.0).contains(&args.target_acc) {
        return Err("--target-acc must be between 1 and 100".into());
    }
    let targets = Targets {
        wpm: args.target_wpm,
        accuracy: args.target_acc / 100.0,
    };

    let layout = if lang == Lang::Cham {
        // The raw firmware protocol is tied to this physical Atreus layout.
        // Reject an unrelated explicit layout rather than corrupt measurements.
        if args.layout.as_deref().is_some_and(|arg| arg != "atreus-cham-v18-mirror") {
            return Err("--lang cham uses the built-in atreus-cham-v18-mirror layout".into());
        }
        Layout::cham()
    } else if lang == Lang::Ko && args.layout.is_none() {
        Layout::atreus_ko()
    } else {
        Layout::load(args.layout.as_deref().unwrap_or(DEFAULT_LAYOUT), paths.layouts.as_deref())?
    };
    if let Some(path) = &args.epub {
        return book::run(path, layout, lang, &paths.profiles.join("books"), args.reset);
    }
    // 영어 말뭉치(corpus.bin): 시작 키와 언락 순서 계산에 씀.
    // 직접 지정한 파일은 꼭 있어야 하고, 기본 위치는 있을 때만 씀.
    let corpus: Option<Ngrams> = match lang {
        Lang::Ko | Lang::Cham => None,
        Lang::En => {
            let default = std::path::Path::new(corpus::DEFAULT_CORPUS);
            let path = match &args.corpus {
                Some(p) => Some(std::path::PathBuf::from(p)),
                None if default.is_file() => Some(default.to_path_buf()),
                None => None,
            };
            match path {
                Some(p) => {
                    let bytes = std::fs::read(&p)
                        .map_err(|e| format!("cannot read corpus ({}): {e}", p.display()))?;
                    let n = Ngrams::parse_corpus(&bytes)
                        .map_err(|e| format!("invalid corpus ({}): {e}", p.display()))?;
                    Some(n)
                }
                None => None,
            }
        }
    };

    // 영어는 내장 SCOWL 단어, 한글은 내장 단어 목록.
    let words = match lang {
        Lang::En => WordList::english(),
        Lang::Ko => WordList::korean(),
        Lang::Cham => WordList::cham(),
    };
    // 진도는 레이아웃과 언어마다 따로.
    let save_path = match lang {
        Lang::En => paths.profile_file(&layout.name),
        Lang::Ko => paths.profile_file(&format!("{}-ko", layout.name)),
        Lang::Cham => paths.profile_file(&format!("{}-ko", layout.name)),
    };

    // 언락 순서는 새 진도를 만들 때만 계산합니다.
    // 영어: corpus.bin의 트라이그램 (없으면 단어 목록으로 셈), 한글: 내장 단어 빈도.
    let new_plan = || -> Result<(Plan, Option<String>), String> {
        let (ngrams, note) = match (&corpus, lang) {
            (Some(n), _) => (n.clone(), None),
            (None, Lang::Ko | Lang::Cham) => (Ngrams::from_words(&words), None),
            (None, Lang::En) => (
                Ngrams::from_words(&words),
                Some("no corpus.bin, unlock order from word list".to_string()),
            ),
        };
        Ok((make_plan_with(&layout, &words, &ngrams), note))
    };

    let (profile, message) = match (args.reset, load_profile(&save_path)) {
        (false, Ok(Some(mut p))) if p.is_valid_for(&layout) => {
            // 예전 진도 파일에는 시작 키 개수가 없어서 다시 계산합니다.
            if p.start_len == 0 {
                p.start_len = new_plan()?.0.start_len.min(p.order.len());
            }
            (p, None)
        }
        (false, Ok(Some(_))) => (
            Profile::new(&layout, &new_plan()?.0),
            Some("Layout changed, starting progress over".to_string()),
        ),
        (false, Err(e)) => {
            return Err(format!(
                "cannot read progress file ({}): {e}",
                save_path.display()
            ));
        }
        _ => {
            let (plan, note) = new_plan()?;
            let p = Profile::new(&layout, &plan);
            let keys: Vec<String> = p.unlocked_keys().iter().map(|&k| lang.key_label(k)).collect();
            let mut msg = format!("Start keys: {}", keys.join(" "));
            if let Some(n) = note {
                msg = format!("{msg} ({n})");
            }
            (p, Some(msg))
        }
    };
    let missing = if lang == Lang::Cham { Vec::new() } else { layout.missing_letters() };
    let message = match (message, missing.is_empty()) {
        (m, true) => m,
        (m, false) => {
            let list: String = missing.iter().collect();
            Some(format!(
                "{}Letters missing from layout: {list}",
                m.map(|m| m + " · ").unwrap_or_default()
            ))
        }
    };

    let ngrams = corpus.unwrap_or_else(|| Ngrams::from_words(&words));
    let mut app = App::new_with_ngrams(layout, words, profile, targets, save_path, message, &ngrams);
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut app);
    ratatui::restore();
    app.save();
    if let Some(e) = app.save_error {
        eprintln!("{e}");
    }
    result.map_err(|e| e.to_string())
}

fn event_loop(terminal: &mut DefaultTerminal, app: &mut App) -> io::Result<()> {
    let size = terminal.size()?;
    app.set_width(size.width);
    app.regenerate();
    const REDRAW: Duration = Duration::from_millis(250);
    while !app.quit {
        let now = Instant::now();
        app.tick(now);
        terminal.draw(|f| ui::draw(f, app))?;
        // 실시간 WPM이 갱신되도록 입력이 없어도 주기적으로 다시 그리고, 힌트 시각에는 바로 깨어남.
        let wait = app.until_hint(now).map_or(REDRAW, |d| d.min(REDRAW));
        if !event::poll(wait)? {
            continue;
        }
        match event::read()? {
            // Windows에서 키를 뗄 때도 이벤트가 오므로 누를 때만 처리.
            Event::Key(key) if key.kind == KeyEventKind::Press => app.on_key(key),
            Event::Resize(w, _) => app.set_width(w),
            _ => {}
        }
    }
    Ok(())
}
