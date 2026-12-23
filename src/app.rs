//! 앱 상태: 지금 줄, 다음 줄, 진도, 알림 메시지.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rand::SeedableRng;
use rand::rngs::StdRng;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::hangul;
use crate::corpus::Ngrams;
use crate::trigram::{Review, Stage, LINE_WINDOW, Trainer, MASTERY_GOAL, MAX_COVERAGE, next_coverage, normalize_coverage};
use crate::layout::Layout;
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
    pub stage: Stage,
    pub review_target: Option<String>,
}

fn unix_time() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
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
        profile.pattern_coverage = normalize_coverage(profile.pattern_coverage);
        let mut trainer = Trainer::new(&words, &profile.order, ngrams);
        trainer.set_coverage(profile.pattern_coverage);
        // 이전 버전에서 기록했던 최대 범위 밖의 통계만 정리합니다.
        profile.trigrams.retain(|keys, _| trainer.tracks(keys));
        profile.initial_trigrams.retain(|keys| trainer.tracks(keys));
        profile.reviews.retain(|keys, _| trainer.tracks(keys));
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
            stage: Stage::Focus,
            review_target: None,
        };
        app.regenerate();
        app
    }

    pub fn lang(&self) -> Lang {
        self.words.lang
    }

    pub fn focus(&self) -> Option<char> {
        if self.profile.pattern_training {
            None
        } else {
            self.profile.focus(self.targets)
        }
    }

    pub fn pattern_keys(&self) -> impl Iterator<Item = &str> {
        self.trainer.pattern_keys()
    }

    pub fn pattern_mastery(&self) -> f64 {
        self.trainer.mastery(&self.profile.trigrams, self.targets)
    }

    pub fn initial_pattern_progress(&self) -> (usize, usize) {
        self.trainer.initial_progress(&self.profile.initial_trigrams)
    }

    fn refresh_initial_patterns(&mut self) {
        self.trainer.refresh_initial(&mut self.profile.initial_trigrams, &self.profile.trigrams, self.targets);
        let now = unix_time();
        for keys in &self.profile.initial_trigrams {
            if !self.profile.reviews.contains_key(keys) {
                self.profile.reviews.insert(keys.clone(), Review::new(now));
            }
        }
    }

    fn at_limit(&self) -> bool {
        self.targets.wpm >= MAX_TARGET_WPM && self.profile.pattern_coverage >= MAX_COVERAGE
    }

    fn make_line(&mut self) -> Target {
        let focus = self.focus();
        self.focus_trigrams.clear();
        self.review_target = None;
        if self.profile.pattern_training {
            self.refresh_initial_patterns();
            let (completed, total) = self.initial_pattern_progress();
            self.stage = if completed < total {
                self.profile.test_lines = None;
                Stage::Focus
            } else if !self.at_limit() && self.profile.mixed_remaining == 0
                && (self.profile.test_lines.is_some() || self.pattern_mastery() >= MASTERY_GOAL)
            {
                self.profile.test_lines.get_or_insert_with(Vec::new);
                Stage::Test
            } else {
                Stage::Mixed
            };
            if self.stage != Stage::Test {
                self.focus_trigrams = self.trainer.training_focus(&self.profile.initial_trigrams, &self.profile.trigrams, self.targets);
                if self.stage == Stage::Mixed {
                    self.review_target = self.trainer.mix_review(&mut self.focus_trigrams, &self.profile.reviews, unix_time());
                }
            }
            let items = self.trainer.build_line(&mut self.rng, &self.words, &self.focus_trigrams, self.stage, self.line_width);
            if !items.is_empty() {
                return Target::from_items(&items);
            }
        }
        let keys = self.profile.unlocked_keys().to_vec();
        let weak: Vec<([char; 2], f64)> = if self.profile.pattern_training {
            Vec::new()
        } else {
            self.profile.weak_pairs.iter().map(|w| (w.pair, w.score)).collect()
        };
        Target::from_items(&build_line(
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
    /// 승급에는 별도 평가에서 완료한 줄만 사용합니다.
    fn raise_if_all_passed(&mut self) -> Option<String> {
        if !self.profile.pattern_training {
            if !self.all_passed() {
                return None;
            }
            self.profile.enter_pattern_training(self.targets.wpm);
            return Some("All keys passed! Trigram training started".into());
        }
        if self.profile.test_lines.as_ref()?.len() < LINE_WINDOW || self.at_limit() {
            return None;
        }
        let (completed, total) = self.initial_pattern_progress();
        if completed < total || self.pattern_mastery() < MASTERY_GOAL || !self.profile.test_passed(self.targets) {
            self.profile.test_lines = None;
            self.profile.mixed_remaining = LINE_WINDOW;
            return Some(format!("Test failed · practice {LINE_WINDOW} mixed lines"));
        }
        let wpm = (self.targets.wpm + WPM_STEP).min(MAX_TARGET_WPM);
        self.profile.enter_pattern_training(wpm);
        self.targets.wpm = wpm;
        self.profile.pattern_coverage = next_coverage(self.profile.pattern_coverage);
        self.trainer.set_coverage(self.profile.pattern_coverage);
        self.refresh_initial_patterns();
        Some(format!("Target raised to {} · coverage {}%", self.speed(wpm), self.profile.pattern_coverage))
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
            if !self.profile.pattern_training {
                self.profile.record(ch, sample);
                // 키 학습 단계에서만 약한 바이그램을 갱신합니다.
                self.profile.record_pair(prev, ch, sample.clean);
            }
            // Phase 1에서도 Phase 2의 최대 범위에 속하는 트라이그램을 미리 기록합니다.
            if let Some((keys, trigram)) = self.lesson.trigram_sample().filter(|(keys, _)| self.trainer.tracks(keys)) {
                self.profile.record_trigram(keys.clone(), trigram);
                if let Some(review) = self.profile.reviews.get_mut(&keys) {
                    review.observe(trigram, self.targets, unix_time());
                }
                if self.profile.pattern_training
                    && !self.profile.initial_trigrams.contains(&keys)
                    && self.profile.trigrams.get(&keys).is_some_and(|s| s.mastered(self.targets))
                    && self.trainer.pattern_keys().any(|k| k == keys.as_str())
                {
                    self.profile.initial_trigrams.insert(keys);
                }
            }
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
            match self.stage {
                Stage::Test => self.profile.test_lines.get_or_insert_with(Vec::new).push([wpm, acc]),
                Stage::Mixed => self.profile.mixed_remaining = self.profile.mixed_remaining.saturating_sub(1),
                Stage::Focus => {}
            }
        }
        let time = unix_time();
        self.profile.push_history(LineRecord {
            time,
            wpm,
            accuracy: acc,
            unlocked: self.profile.unlocked,
        });

        self.message = if self.profile.pattern_training {
            None
        } else {
            self.profile.try_unlock(self.targets)
                .map(|k| format!("New key unlocked: {}", self.describe_key(k)))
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
        match self.layout.position(base) {
            Some((r, c)) => format!("'{}' ({press}{}, {})", self.label(k), finger_name(c), row_name(r)),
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
    fn test_only_counts_completed_test_lines_and_retries_after_five_mixed_lines() {
        let (mut app, dir) = app_for(WordList::english(), "mixed-retry");
        app.profile.enter_pattern_training(app.targets.wpm);
        for k in app.pattern_keys().map(str::to_owned).collect::<Vec<_>>() {
            for _ in 0..30 {
                app.profile.record_trigram(k.clone(), crate::trigram::TrigramSample { ms: Some(160), clean: true });
            }
        }
        app.regenerate();
        let mut old = serde_json::to_value(&app.profile).unwrap();
        for k in ["reviews", "test_lines", "mixed_remaining"] { old.as_object_mut().unwrap().remove(k); }
        old["pattern_lines"] = serde_json::json!(vec![[100.0, 1.0]; LINE_WINDOW]);
        app.profile = serde_json::from_value(old).unwrap();
        app.regenerate();
        assert_eq!(app.profile.test_lines, Some(vec![]));
        assert!(!app.profile.reviews.is_empty());
        let mut now = Instant::now();
        let mut type_line = |app: &mut App, interval| {
            for c in app.target.keys.clone() {
                now += Duration::from_millis(interval);
                app.type_char(c, now);
            }
        };
        for n in 0..LINE_WINDOW {
            assert_eq!(app.stage, Stage::Test);
            assert!(app.focus_trigrams.is_empty());
            assert_eq!(app.profile.test_lines.as_ref().unwrap().len(), n);
            type_line(&mut app, 600);
            if n == 1 {
                let profile = crate::storage::load_profile(&app.save_path).unwrap().unwrap();
                app = App::new(app.layout, WordList::english(), profile, app.targets, app.save_path, None);
            }
        }
        assert_eq!(app.targets.wpm, 25.0);
        for left in (1..=LINE_WINDOW).rev() {
            app.regenerate();
            assert_eq!(app.stage, Stage::Mixed);
            assert_eq!(app.profile.mixed_remaining, left);
            assert!(app.profile.test_lines.is_none());
            type_line(&mut app, 100);
        }
        assert_eq!(app.profile.test_lines, Some(vec![]));
        for _ in 0..LINE_WINDOW {
            assert_eq!(app.stage, Stage::Test);
            type_line(&mut app, 100);
        }
        assert_eq!(app.targets.wpm, 30.0);
        assert_eq!(app.profile.pattern_coverage, 35);
        let _ = std::fs::remove_dir_all(dir);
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
        assert!(app.raise_if_all_passed().is_none());
        // 이전 키 통계가 새 목표를 통과하지 못해도 패턴 단계는 진행됩니다.
        app.profile.stats.iter_mut().for_each(|s| *s = Default::default());
        assert!(!app.all_passed());
        let patterns: Vec<String> = app.pattern_keys().map(str::to_owned).collect();
        for keys in patterns {
            for _ in 0..30 {
                app.profile.record_trigram(keys.clone(), crate::trigram::TrigramSample {
                    ms: Some(200), clean: true,
                });
            }
        }
        assert!(app.raise_if_all_passed().is_none());
        app.regenerate();
        assert_eq!(app.stage, Stage::Test);
        app.profile.test_lines = Some(vec![[60.0, 1.0]; LINE_WINDOW]);
        assert!(app.raise_if_all_passed().unwrap().contains("Target raised to 30 WPM"));
        assert_eq!(app.targets.wpm, 30.0);
        assert_eq!(app.profile.unlocked, app.profile.order.len());
        assert!(app.profile.test_lines.is_none());
        app.save();
        let loaded = crate::storage::load_profile(&app.save_path).unwrap().unwrap();
        assert!(loaded.pattern_training);
        assert_eq!(loaded.target_wpm, Some(30.0));
        assert_eq!(loaded.trigrams, app.profile.trigrams);
        assert_eq!(loaded.initial_trigrams, app.profile.initial_trigrams);
        assert_eq!(loaded.pattern_coverage, 35);
        let (completed, total) = app.initial_pattern_progress();
        assert_eq!(completed, app.profile.initial_trigrams.len());
        assert!(total >= completed);
        let resumed = App::new(app.layout, WordList::english(), loaded, app.targets, app.save_path.clone(), None);
        assert_eq!(resumed.initial_pattern_progress(), (completed, total));
        assert_eq!(resumed.profile.pattern_coverage, 35);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn initial_pattern_pass_blocks_early_speed_raise() {
        let (mut app, dir) = app_for(WordList::english(), "initial-pattern-pass");
        app.profile.enter_pattern_training(app.targets.wpm);
        let patterns: Vec<String> = app.pattern_keys().map(str::to_owned).collect();
        assert!(patterns.len() > 1);
        for keys in &patterns[..patterns.len() - 1] {
            for _ in 0..30 {
                app.profile.record_trigram(keys.clone(), crate::trigram::TrigramSample {
                    ms: Some(200), clean: true,
                });
            }
        }

        assert!(app.pattern_mastery() >= MASTERY_GOAL);
        assert!(app.raise_if_all_passed().is_none());
        app.regenerate();
        assert_eq!(app.focus_trigrams, vec![patterns.last().unwrap().clone()]);
        for _ in 0..30 {
            app.profile.record_trigram(patterns.last().unwrap().clone(), crate::trigram::TrigramSample {
                ms: Some(200), clean: true,
            });
        }
        assert!(app.raise_if_all_passed().is_none());
        app.regenerate();
        assert_eq!(app.profile.test_lines, Some(vec![]));
        app.profile.test_lines = Some(vec![[60.0, 1.0]; LINE_WINDOW]);
        assert!(app.raise_if_all_passed().is_some());
        assert_eq!(app.profile.pattern_coverage, 35);
        assert!(patterns.iter().all(|k| app.profile.initial_trigrams.contains(k)));
        assert!(app.pattern_keys().count() >= patterns.len());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn records_maximum_coverage_trigrams_in_both_phases() {
        let (old, dir) = app_for(WordList::english(), "tracked-trigrams");
        let mut profile = old.profile;
        let sample = crate::trigram::TrigramSample { ms: Some(200), clean: true };
        profile.record_trigram("and".into(), sample);
        profile.initial_trigrams.insert("and".into());
        profile.record_trigram("ing".into(), sample);
        let saved_ing = profile.trigrams["ing"].clone();
        let ngrams = Ngrams { letters: std::collections::HashMap::new(), trigrams: vec![
            (['t', 'h', 'e'], 50.0), (['i', 'n', 'g'], 30.0), (['a', 'n', 'd'], 20.0),
        ]};
        let mut app = App::new_with_ngrams(old.layout, old.words, profile, old.targets, old.save_path, None, &ngrams);
        assert_eq!(app.pattern_keys().collect::<Vec<_>>(), vec!["the"]);
        assert_eq!(app.profile.trigrams["ing"], saved_ing);
        assert!(!app.profile.trigrams.contains_key("and"));
        assert!(!app.profile.initial_trigrams.contains("and"));
        for phase2 in [false, true] {
            if phase2 {
                app.profile.enter_pattern_training(app.targets.wpm);
            }
            let before = app.profile.trigrams["ing"].clone();
            let items: Vec<_> = ["the", "bring", "and", "the"].iter().map(|word| crate::words::line::Item {
                text: (*word).into(), keys: (*word).into(), real: true,
            }).collect();
            app.start(Target::from_items(&items));
            let mut now = Instant::now();
            for ch in "the bring and".chars() {
                now += Duration::from_millis(100);
                app.type_char(ch, now);
            }
            assert!(app.profile.trigrams.contains_key("the"));
            assert_ne!(app.profile.trigrams["ing"], before);
            assert!(!app.profile.trigrams.contains_key("and"));
            assert!(!app.profile.trigrams.contains_key("bri"));
            assert_eq!(app.profile.pattern_training, phase2);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pattern_training_freezes_key_and_pair_stats() {
        let (mut app, dir) = app_for(WordList::english(), "pattern-freeze");
        app.profile.enter_pattern_training(app.targets.wpm);
        app.profile.record_pair('t', 'h', false);
        let keys_before = app.profile.stats.clone();
        let pairs_before = app.profile.weak_pairs.clone();
        app.start(Target::from_items(&[crate::words::line::Item {
            text: "the".into(), keys: "the".into(), real: true,
        }]));
        let t = Instant::now();
        app.type_char('t', t);
        app.type_char('x', t + Duration::from_millis(100));
        app.type_char('h', t + Duration::from_millis(200));
        app.type_char('e', t + Duration::from_millis(400));
        assert_eq!(app.profile.stats, keys_before);
        assert_eq!(app.profile.weak_pairs, pairs_before);
        assert!(app.profile.trigrams.contains_key("the"));
        assert!(app.focus().is_none());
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
