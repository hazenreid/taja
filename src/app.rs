//! 앱 상태: 지금 줄, 다음 줄, 진도, 알림 메시지.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rand::SeedableRng;
use rand::rngs::StdRng;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::hangul;
use crate::corpus::Ngrams;
use crate::trigram::{Trainer, KO_MASTERY_GOAL, MASTERY_GOAL};
use crate::layout::{Layer, Layout};
use crate::layout::cost::{finger_name, row_name};
use crate::lesson::{Lesson, Outcome};
use crate::progress::{LineRecord, Profile, Targets};
use crate::storage::save_profile;
use crate::target::Target;
use crate::words::line::build_line;
use crate::words::{Lang, WordList};

pub const MIN_LINE: usize = 20;
pub const MAX_LINE: usize = 56;
/// 패턴 연습 목표를 통과하면 목표 속도를 이만큼 올립니다 (한글은 ×5 = 25 KPM).
pub const WPM_STEP: f64 = 5.0;
/// 올린 목표 속도의 상한 (`--target-wpm`의 상한과 같음).
pub const MAX_TARGET_WPM: f64 = 300.0;
/// 줄 중간에서 이만큼 다음 키를 못 치면 화면 키보드에 칠 키를 보여 주고, 그 키는 틀린 것으로 셉니다.
/// 화면 키보드는 평소에 글자를 가려서, 보고 찾는 대신 떠올리도록 합니다.
pub const HINT_DELAY: Duration = Duration::from_millis(1500);

/// 상태 줄에 들어가도록 짧게 (taja가 한글을 직접 조합한다는 설명은 README에).
const IME_WARNING: &str = "Switch the OS input to English (Han/Yeong key)";

pub struct App {
    pub layout: Layout,
    pub words: WordList,
    pub profile: Profile,
    /// 지금 목표: 진도 파일에 올린 목표 속도가 있으면 그것, 없으면 시작 목표(`--target-wpm`).
    pub targets: Targets,
    pub target: Target,
    pub lesson: Lesson,
    pub message: Option<String>,
    pub last_line: Option<(f64, f64)>,
    pub save_path: PathBuf,
    pub save_error: Option<String>,
    pub line_width: usize,
    pub quit: bool,
    rng: StdRng,
    trainer: Trainer,
    pub focus_trigrams: Vec<String>,
}

impl App {
    /// `targets.wpm`은 시작 목표. 모든 키를 통과해서 올린 목표가 진도 파일에 있으면 그것을 씁니다.
    #[cfg(test)]
    pub fn new(
        layout: Layout,
        words: WordList,
        profile: Profile,
        targets: Targets,
        save_path: PathBuf,
        message: Option<String>,
    ) -> Self {
        let ngrams = Ngrams::from_words(&words);
        Self::new_with_ngrams(layout, words, profile, targets, save_path, message, &ngrams)
    }

    pub fn new_with_ngrams(
        layout: Layout,
        words: WordList,
        mut profile: Profile,
        targets: Targets,
        save_path: PathBuf,
        message: Option<String>,
        ngrams: &Ngrams,
    ) -> Self {
        profile.migrate_wpm_raise(targets.wpm);
        // 이전 버전에서 목표를 올린 프로필은 이미 전체 키를 숙달한 적이 있습니다.
        if profile.pattern_training || profile.target_wpm.is_some() {
            profile.pattern_training = true;
            profile.unlocked = profile.order.len();
        }
        let trainer = if words.lang == Lang::Ko {
            Trainer::with_general(&words, &profile.order, ngrams, true)
        } else {
            Trainer::new(&words, &profile.order, ngrams)
        };
        let mut app = App {
            layout,
            words,
            targets: Targets {
                wpm: profile.target_wpm.unwrap_or(targets.wpm).min(MAX_TARGET_WPM),
                ..targets
            },
            profile,
            target: Target::default(),
            lesson: Lesson::new(""),
            message,
            last_line: None,
            save_path,
            save_error: None,
            line_width: MAX_LINE,
            quit: false,
            rng: StdRng::from_os_rng(),
            trainer,
            focus_trigrams: Vec::new(),
        };
        app.regenerate();
        app
    }

    pub fn lang(&self) -> Lang {
        self.words.lang
    }

    pub fn focus(&self) -> Option<char> {
        if self.profile.pattern_training { None } else { self.profile.focus(self.targets) }
    }

    pub fn uses_three_phase(&self) -> bool {
        self.lang() == Lang::Ko
    }

    pub fn pattern_goal(&self) -> f64 {
        if self.uses_three_phase() { KO_MASTERY_GOAL } else { MASTERY_GOAL }
    }

    pub fn pattern_mastery(&self) -> f64 {
        self.trainer.mastery(&self.profile.trigrams, self.targets)
    }

    pub fn pattern_progress(&self) -> f64 {
        self.trainer.learning_progress(&self.profile.trigrams, self.targets)
    }

    fn make_line(&mut self) -> Target {
        let focus = self.focus();
        self.focus_trigrams.clear();
        if self.profile.pattern_training {
            let items = if self.uses_three_phase() {
                let general = self.profile.general_training;
                self.focus_trigrams = if general {
                    self.trainer.weakest_focus(&self.profile.trigrams, self.targets)
                } else {
                    self.trainer.common_focus(&self.profile.trigrams, self.targets)
                };
                let share = if general { 0.35 } else { 1.0 };
                self.trainer.build_line_with_share(&mut self.rng, &self.words,
                    &self.focus_trigrams, None, self.line_width, share)
            } else {
                self.focus_trigrams = self.trainer.focus(&self.profile.trigrams, self.targets);
                self.trainer.build_line(&mut self.rng, &self.words, &self.focus_trigrams, None, self.line_width)
            };
            if !items.is_empty() {
                return Target::from_items_for(self.words.lang, &items);
            }
        }
        let keys = self.profile.unlocked_keys().to_vec();
        let weak: Vec<([char; 2], f64)> = if self.profile.pattern_training {
            Vec::new()
        } else {
            self.profile.weak_pairs.iter().map(|w| (w.pair, w.score)).collect()
        };
        Target::from_items_for(self.words.lang, &build_line(
            &mut self.rng,
            &self.words,
            &keys,
            focus,
            &weak,
            self.line_width,
        ))
    }

    fn start(&mut self, target: Target) {
        self.lesson = Lesson::new(&target.keys.iter().collect::<String>());
        self.target = target;
    }

    /// 최초 전체 키 통과 후에는 키를 다시 잠그지 않습니다.
    /// 패턴 단계에서는 빈도 가중 숙련도와 최근 혼합 연습 줄 성적도 확인합니다.
    fn raise_if_all_passed(&mut self) -> Option<String> {
        if !self.profile.pattern_training {
            if !self.all_passed() {
                return None;
            }
            self.profile.enter_pattern_training(self.targets.wpm);
            return Some("All keys passed! Trigram training started".into());
        }
        if self.uses_three_phase() {
            if !self.profile.general_training {
                if self.pattern_mastery() >= self.pattern_goal() {
                    self.profile.general_training = true;
                    self.profile.pattern_lines.clear();
                    return Some("Core trigram goal reached! General practice started".into());
                }
                return None;
            }
        }
        // For every language, individual-key gates are only for phase 1.
        // Once all keys are unlocked, only trigram mastery and recent lines count.
        if self.targets.wpm >= MAX_TARGET_WPM
            || self.pattern_mastery() < self.pattern_goal()
            || !self.profile.pattern_lines_pass(self.targets)
        {
            return None;
        }
        let wpm = (self.targets.wpm + WPM_STEP).min(MAX_TARGET_WPM);
        self.profile.enter_pattern_training(wpm);
        self.targets.wpm = wpm;
        Some(format!("Target raised to {} · all keys remain open", self.speed(wpm)))
    }

    /// 모든 키를 열었고, 모든 키가 목표 속도·정확도를 넘었는지.
    pub fn all_passed(&self) -> bool {
        let ws = self.profile.word_starts();
        self.profile.next_locked().is_none()
            && self.profile.unlocked_keys().iter().all(|&k| {
                self.profile
                    .stats(k)
                    .is_some_and(|s| s.mastered(self.targets, ws))
            })
    }

    /// 머뭇거린 지 HINT_DELAY가 지났으면 힌트를 띄웁니다. 화면을 그리기 직전에 부릅니다.
    pub fn tick(&mut self, now: Instant) {
        self.lesson.mark_stuck(now, HINT_DELAY);
    }

    /// 다음 힌트까지 남은 시간 (그때 바로 다시 그리도록).
    pub fn until_hint(&self, now: Instant) -> Option<Duration> {
        self.lesson
            .hint_deadline(HINT_DELAY)
            .map(|t| t.saturating_duration_since(now))
    }

    /// 화면 키보드에 보여 줄 칠 키. 틀린 키를 눌렀거나 머뭇거렸을 때만 있습니다.
    pub fn hint(&self) -> Option<char> {
        self.lesson.is_blocked().then(|| self.lesson.current()).flatten()
    }

    /// 줄을 새로 만듭니다.
    pub fn regenerate(&mut self) {
        let line = self.make_line();
        self.start(line);
    }

    pub fn set_width(&mut self, terminal_width: u16) {
        self.line_width = (terminal_width as usize)
            .saturating_sub(8)
            .clamp(MIN_LINE, MAX_LINE);
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.quit = true,
            KeyCode::Char('c') if ctrl => self.quit = true,
            KeyCode::Tab => self.regenerate(),
            KeyCode::Char(c) if !ctrl => self.type_char(c, Instant::now()),
            _ => {}
        }
    }

    pub fn type_char(&mut self, c: char, now: Instant) {
        if hangul::is_hangul_input(c) {
            self.message = Some(IME_WARNING.to_string());
            return;
        }
        if self.message.as_deref() == Some(IME_WARNING) {
            self.message = None;
        }
        if let Outcome::Correct { ch, prev, sample } = self.lesson.type_char(c, now) {
            self.profile.record(ch, sample);
            if let Some((keys, trigram)) = self.lesson.trigram_sample() {
                self.profile.record_trigram(keys, trigram);
            }
            // 앞 키 → 이 키 연결이 약한지 기록 (틀렸으면 점수 올림, 한 번에 맞히면 깎음).
            self.profile.record_pair(prev, ch, sample.clean);
            if self.lesson.is_done() {
                self.finish_line(now);
            }
        }
    }

    fn finish_line(&mut self, now: Instant) {
        let wpm = self.lesson.wpm(now).unwrap_or(0.0);
        let acc = self.lesson.accuracy().unwrap_or(0.0);
        self.last_line = Some((wpm, acc));
        if self.profile.pattern_training {
            self.profile.record_pattern_line(wpm, acc);
        }
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.profile.push_history(LineRecord {
            time,
            wpm,
            accuracy: acc,
            unlocked: self.profile.unlocked,
        });

        self.message = if self.profile.pattern_training {
            None
        } else {
            self.profile.try_unlock(self.targets).map(|k| format!("New key unlocked: {}", self.describe_key(k)))
        };
        if let Some(m) = self.raise_if_all_passed() {
            self.message = Some(m);
        }
        // 방금 틀린 연결과 새 집중 키가 바로 반영되도록 다음 줄은 지금 만듭니다.
        self.regenerate();
        self.save();
    }

    /// 키 이름 (한글이면 자모).
    pub fn label(&self, key: char) -> String {
        self.lang().key_label(key)
    }

    /// 예: `'e' (왼손 중지, 윗줄)`, `'ㅆ' (Shift + t, 왼손 검지, 윗줄)`.
    pub fn describe_key(&self, k: char) -> String {
        let base = k.to_ascii_lowercase();
        let press = match (self.lang(), k.is_ascii_uppercase()) {
            (Lang::En, _) => String::new(),
            (Lang::Ko, true) => format!("Shift + {base}, "),
            (Lang::Ko, false) => format!("{base}, "),
        };
        match self.layout.location(base) {
            Some((layer, r, c)) => {
                let layer_hint = if layer == Layer::Base { String::new() } else { format!("{} → ", layer.name()) };
                format!("'{}' ({layer_hint}{press}{}, {})", self.label(k), finger_name(c), row_name(r))
            },
            None => format!("'{}'", self.label(k)),
        }
    }

    /// 속도 표시. 영어는 WPM, 한글은 분당 타수(= WPM × 5).
    pub fn speed(&self, wpm: f64) -> String {
        match self.lang() {
            Lang::En => format!("{wpm:.0} WPM"),
            Lang::Ko => format!("{:.0} KPM", wpm * 5.0),
        }
    }

    pub fn save(&mut self) {
        self.save_error = save_profile(&self.save_path, &self.profile)
            .err()
            .map(|e| format!("Save failed: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::plan::make_plan;
    use std::time::Duration;

    fn app_for(words: WordList, name: &str) -> (App, PathBuf) {
        let layout = Layout::qwerty();
        let profile = Profile::new(&layout, &make_plan(&layout, &words));
        let dir = std::env::temp_dir().join(format!("taja-app-{name}-{}", std::process::id()));
        let targets = Targets {
            wpm: 25.0,
            accuracy: 0.95,
        };
        (
            App::new(layout, words, profile, targets, dir.join("p.json"), None),
            dir,
        )
    }

    /// 150ms 간격으로 완벽하게 계속 쳐서 다음 키가 열릴 때까지.
    fn type_until_unlock(app: &mut App) {
        let start = app.profile.unlocked;
        let mut now = Instant::now();
        for _ in 0..300 {
            if app.profile.unlocked > start {
                return;
            }
            for c in app.target.keys.clone() {
                now += Duration::from_millis(150);
                app.type_char(c, now);
            }
        }
        panic!("다음 키가 열리지 않음");
    }

    #[test]
    fn typing_lines_unlocks_next_key() {
        let (mut app, dir) = app_for(WordList::english(), "en");
        type_until_unlock(&mut app);
        let next = app.profile.order[app.profile.unlocked - 1];
        assert_eq!(app.profile.unlocked_keys().last(), Some(&next));
        assert!(app.message.as_deref().unwrap().contains(&format!("'{next}'")));
        assert!(app.save_error.is_none(), "{:?}", app.save_error);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn korean_typing_unlocks_next_key() {
        let (mut app, dir) = app_for(WordList::korean(), "ko");
        let before = app.profile.unlocked;
        type_until_unlock(&mut app);
        assert_eq!(app.profile.unlocked, before + 1);
        let new_key = *app.profile.unlocked_keys().last().unwrap();
        assert!(app.message.as_deref().unwrap().contains(&app.label(new_key)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn warns_when_korean_ime_is_on() {
        let (mut app, dir) = app_for(WordList::korean(), "ime");
        let pos = app.lesson.pos;
        app.type_char('ㅎ', Instant::now());
        assert_eq!(app.lesson.pos, pos);
        assert_eq!(app.message.as_deref(), Some(IME_WARNING));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 단어 안에서는 300ms(40 WPM, 목표 30 WPM보다 빠름)로 치고, 단어 첫 키는 그보다 느린 사람.
    /// 단어 첫 키에는 다음 단어를 읽는 시간이 들어가므로, 이 때문에 키가 막히면 안 됩니다
    /// (단어 첫 키가 평소의 1.8배, 2배, 3배인 경우 모두).
    #[test]
    fn slow_word_starts_do_not_block_unlocking() {
        for (ko, start_ms) in [
            (false, 540),
            (false, 600),
            (false, 900),
            (true, 540),
            (true, 600),
            (true, 900),
        ] {
            let words = if ko {
                WordList::korean()
            } else {
                WordList::english()
            };
            let lang = words.lang.name();
            let (mut app, dir) = app_for(words, &format!("word-starts-{lang}-{start_ms}"));
            app.targets = Targets {
                wpm: 30.0,
                accuracy: 0.90,
            };
            let start = app.profile.unlocked;
            // 모든 키를 열면 목표가 오르고 처음부터 다시 하므로, 가장 많이 열린 개수를 봅니다.
            let mut most = start;
            let mut now = Instant::now();
            for _ in 0..150 {
                let keys = app.target.keys.clone();
                for (i, &c) in keys.iter().enumerate() {
                    let word_start = i == 0 || keys[i - 1] == ' ';
                    now += Duration::from_millis(if word_start { start_ms } else { 300 });
                    app.type_char(c, now);
                    most = most.max(app.profile.unlocked);
                }
            }
            assert!(
                most >= start + 3,
                "{lang}, word starts {start_ms}ms: {start} -> {most} keys",
            );
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn all_keys_stay_open_and_pattern_mastery_gates_speed() {
        let (mut app, dir) = app_for(WordList::english(), "raise");
        let fast = crate::progress::Sample { ms: Some(100), clean: true, word_start: false };
        app.profile.unlocked = app.profile.order.len();
        for k in app.profile.order.clone() {
            for _ in 0..30 {
                app.profile.record(k, fast);
            }
        }
        assert!(app.raise_if_all_passed().unwrap().contains("Trigram training"));
        assert_eq!(app.targets.wpm, 25.0);
        assert!(app.profile.pattern_training);
        assert_eq!(app.profile.unlocked, app.profile.order.len());
        // Even if an individual key falls below the target after phase 1,
        // it must not become a focus key or block the next speed goal.
        let key = app.profile.order[0];
        for _ in 0..30 {
            app.profile.record(key, crate::progress::Sample { ms: Some(500), clean: false, word_start: false });
        }
        assert!(!app.all_passed());
        assert_eq!(app.focus(), None);
        assert!(app.raise_if_all_passed().is_none());
        let patterns: Vec<String> = app.trainer.pattern_keys().map(str::to_owned).collect();
        for keys in patterns {
            for _ in 0..30 {
                app.profile.record_trigram(keys.clone(), crate::trigram::TrigramSample {
                    ms: Some(200), clean: true,
                });
            }
        }
        assert!(app.raise_if_all_passed().is_none());
        for _ in 0..crate::trigram::LINE_WINDOW {
            app.profile.record_pattern_line(60.0, 1.0);
        }
        assert!(app.raise_if_all_passed().unwrap().contains("Target raised to 30 WPM"));
        assert_eq!(app.targets.wpm, 30.0);
        assert_eq!(app.profile.unlocked, app.profile.order.len());
        assert!(app.profile.pattern_lines.is_empty());
        app.save();
        let loaded = crate::storage::load_profile(&app.save_path).unwrap().unwrap();
        assert!(loaded.pattern_training);
        assert_eq!(loaded.target_wpm, Some(30.0));
        assert_eq!(loaded.trigrams, app.profile.trigrams);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn korean_accepts_standard_dubeolsik_on_english_layout() {
        let layout = Layout::load("mine", None).unwrap();
        let words = WordList::korean();
        let profile = Profile::new(&layout, &make_plan(&layout, &words));
        let mut app = App::new(layout, words, profile,
            Targets { wpm: 25.0, accuracy: 0.95 }, PathBuf::new(), None);
        app.start(Target::from_items_for(Lang::Ko, &[crate::words::line::Item {
            text: "하까하".into(), keys: "gkRkgk".into(), real: true,
        }]));
        let now = Instant::now();
        for (i, key) in "gkRk".chars().enumerate() {
            app.type_char(key, now + Duration::from_millis(100 * i as u64));
        }
        assert_eq!(app.lesson.pos, 4);
        assert_eq!(app.lesson.accuracy(), Some(1.0));
        assert!(app.profile.stats('g').is_some());
        app.type_char('t', now + Duration::from_millis(500)); // ㅅ, not ㅎ
        assert_eq!(app.lesson.pos, 4);
        assert!(app.lesson.is_blocked());
    }

    #[test]
    fn korean_keeps_three_phase_progress() {
        let layout = Layout::load("mine", None).unwrap();
        let words = WordList::korean();
        let mut profile = Profile::new(&layout, &make_plan(&layout, &words));
        profile.enter_pattern_training(25.0);
        let dir = std::env::temp_dir().join(format!("taja-ko-phases-{}", std::process::id()));
        let mut app = App::new(layout, words, profile,
            Targets { wpm: 25.0, accuracy: 0.95 }, dir.join("p.json"), None);
        assert!(app.uses_three_phase());
        assert_eq!(app.pattern_goal(), 0.30);
        assert!(!app.profile.general_training);
        assert!(app.raise_if_all_passed().is_none());
        let patterns: Vec<String> = app.trainer.pattern_keys().map(str::to_owned).collect();
        for keys in patterns {
            for _ in 0..30 {
                app.profile.record_trigram(keys.clone(), crate::trigram::TrigramSample {
                    ms: Some(200), clean: true,
                });
            }
        }
        assert!(app.raise_if_all_passed().unwrap().contains("General practice"));
        assert!(app.profile.general_training);
        assert_eq!(app.profile.unlocked, app.profile.order.len());
        app.save();
        let loaded = crate::storage::load_profile(&app.save_path).unwrap().unwrap();
        assert!(loaded.general_training);
        assert_eq!(loaded.trigrams, app.profile.trigrams);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hesitating_shows_the_key_and_counts_as_a_miss() {
        let (mut app, dir) = app_for(WordList::english(), "hint");
        let keys = app.target.keys.clone();
        let t0 = Instant::now();
        // 줄 첫 키 전에는 쉬어도 힌트 없음.
        app.tick(t0 + Duration::from_secs(10));
        assert_eq!(app.hint(), None);
        app.type_char(keys[0], t0);
        assert_eq!(app.until_hint(t0), Some(HINT_DELAY));
        app.tick(t0 + HINT_DELAY - Duration::from_millis(1));
        assert_eq!(app.hint(), None);
        app.tick(t0 + HINT_DELAY);
        assert_eq!(app.hint(), Some(keys[1]));
        assert_eq!(app.until_hint(t0 + HINT_DELAY), None);
        // 힌트를 보고 친 키는 한 번에 맞힌 것으로 치지 않음.
        app.type_char(keys[1], t0 + Duration::from_secs(2));
        assert_eq!(app.hint(), None);
        assert!(app.lesson.had_error[1]);
        let acc = app.profile.stats(keys[1]).and_then(|s| s.accuracy());
        assert!(acc.is_some_and(|a| a < 1.0), "{acc:?}");
        // 틀린 키를 눌러도 바로 힌트.
        if keys[2] != ' ' {
            app.type_char('Q', t0 + Duration::from_secs(2));
            assert_eq!(app.hint(), Some(keys[2]));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mistakes_record_weak_pairs() {
        let (mut app, dir) = app_for(WordList::english(), "weak");
        let keys = app.target.keys.clone();
        let mut now = Instant::now();
        // 첫 키는 맞게, 두 번째 키에서 한 번 틀린 뒤 맞게 → 바로 (첫 키 → 둘째 키) 연결이 기록됨.
        app.type_char(keys[0], now);
        now += Duration::from_millis(150);
        app.type_char('Q', now);
        app.type_char(keys[1], now);
        let pair = [keys[0], keys[1]];
        let score = app
            .profile
            .weak_pairs
            .iter()
            .find(|w| w.pair == pair)
            .map(|w| w.score);
        assert_eq!(score, Some(1.0), "{:?}", app.profile.weak_pairs);
        let _ = std::fs::remove_dir_all(dir);
    }
}
