//! 앱 상태: 지금 줄, 다음 줄, 진도, 알림 메시지.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rand::SeedableRng;
use rand::rngs::StdRng;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::hangul;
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
/// 모든 키를 열고 모두 통과하면 목표 속도를 이만큼 올리고 처음부터 다시 (한글은 ×5 = 25 KPM).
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
    /// 지금 목표: `--target-wpm`에 진도 파일의 `wpm_raise`를 더한 값.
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
}

impl App {
    pub fn new(
        layout: Layout,
        words: WordList,
        profile: Profile,
        targets: Targets,
        save_path: PathBuf,
        message: Option<String>,
    ) -> Self {
        let mut app = App {
            layout,
            words,
            targets: Targets {
                wpm: (targets.wpm + profile.wpm_raise).min(MAX_TARGET_WPM),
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
        };
        app.regenerate();
        app
    }

    pub fn lang(&self) -> Lang {
        self.words.lang
    }

    pub fn focus(&self) -> Option<char> {
        self.profile.focus(self.targets)
    }

    fn make_line(&mut self) -> Target {
        let focus = self.focus();
        let keys = self.profile.unlocked_keys().to_vec();
        let weak: Vec<([char; 2], f64)> = self
            .profile
            .weak_pairs
            .iter()
            .map(|w| (w.pair, w.score))
            .collect();
        Target::from_items(&build_line(
            &mut self.rng,
            &self.words,
            &keys,
            focus,
            &self.profile.missed,
            &weak,
            self.line_width,
        ))
    }

    fn start(&mut self, target: Target) {
        self.lesson = Lesson::new(&target.keys.iter().collect::<String>());
        self.target = target;
    }

    /// 모든 키를 열고 모두 통과했으면 목표 속도를 올리고 시작 키부터 다시 엽니다.
    /// 줄을 다 쳤을 때만 확인합니다. 올렸으면 알림 메시지를 돌려줍니다.
    fn raise_if_all_passed(&mut self) -> Option<String> {
        if !self.all_passed() || self.targets.wpm >= MAX_TARGET_WPM {
            return None;
        }
        let step = WPM_STEP.min(MAX_TARGET_WPM - self.targets.wpm);
        self.profile.raise_and_restart(step);
        self.targets.wpm += step;
        let keys: Vec<String> = self
            .profile
            .unlocked_keys()
            .iter()
            .map(|&k| self.label(k))
            .collect();
        Some(format!(
            "All keys passed! Target raised to {}, starting over: {}",
            self.speed(self.targets.wpm),
            keys.join(" ")
        ))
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
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // 단어마다 틀렸는지 기록 (틀린 진짜 단어는 다음 줄들에 다시 나옴).
        for w in &self.target.words {
            let had_error = self.lesson.had_error[w.start..w.end].iter().any(|&e| e);
            self.profile.record_word(&w.item, had_error);
        }
        self.profile.push_history(LineRecord {
            time,
            wpm,
            accuracy: acc,
            unlocked: self.profile.unlocked,
        });

        self.message = self
            .profile
            .try_unlock(self.targets)
            .map(|k| format!("New key unlocked: {}", self.describe_key(k)));
        if let Some(m) = self.raise_if_all_passed() {
            self.message = Some(m);
        }
        // 방금 틀린 단어와 새 집중 키가 바로 반영되도록 다음 줄은 지금 만듭니다.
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

    #[test]
    fn missed_real_words_come_back_while_they_have_the_focus_key() {
        let (mut app, dir) = app_for(WordList::english(), "review");
        let mut now = Instant::now();
        // 줄 하나를 치되, 진짜 단어마다 첫 글자에서 한 번씩 틀립니다.
        let target = app.target.clone();
        let starts: Vec<usize> = target.words.iter().map(|w| w.start).collect();
        for (i, &c) in target.keys.iter().enumerate() {
            now += Duration::from_millis(150);
            if starts.contains(&i) {
                app.type_char('q', now);
            }
            app.type_char(c, now);
        }
        // 틀린 단어 목록 = 이 줄의 진짜 단어들 (가짜 단어는 안 들어감).
        use std::collections::HashSet;
        let missed: HashSet<&str> = app.profile.missed.iter().map(|m| m.text.as_str()).collect();
        let real: HashSet<&str> = target
            .words
            .iter()
            .filter(|w| w.item.real)
            .map(|w| w.item.text.as_str())
            .collect();
        assert_eq!(missed, real);
        assert!(app.profile.missed.iter().all(|m| m.real));

        // 다음 줄들에는 집중 키가 든 틀린 단어가 다시 나와야 합니다.
        let focus = app.focus().unwrap();
        let with_focus: Vec<String> = app
            .profile
            .missed
            .iter()
            .filter(|m| m.keys.contains(focus))
            .map(|m| m.text.clone())
            .collect();
        if !with_focus.is_empty() {
            let mut seen = false;
            for _ in 0..30 {
                app.regenerate();
                seen |= app.target.words.iter().any(|w| with_focus.contains(&w.item.text));
            }
            assert!(seen, "틀린 단어가 다시 안 나옴: {with_focus:?}");
        }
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
    fn passing_every_key_raises_the_target_and_starts_over() {
        let (mut app, dir) = app_for(WordList::english(), "raise");
        let fast = crate::progress::Sample {
            ms: Some(100),
            clean: true,
            word_start: false,
        };
        let pass_all = |app: &mut App| {
            for k in app.profile.unlocked_keys().to_vec() {
                for _ in 0..30 {
                    app.profile.record(k, fast);
                }
            }
        };
        let type_line = |app: &mut App| {
            let mut now = Instant::now();
            for c in app.target.keys.clone() {
                now += Duration::from_millis(100);
                app.type_char(c, now);
            }
        };
        let start_len = app.profile.start_len;
        assert!(start_len > 0);
        // 모든 키를 열고 모두 통과한 상태에서 한 줄을 다 치면, 목표가 오르고 시작 키부터 다시.
        app.profile.unlocked = app.profile.order.len();
        pass_all(&mut app);
        type_line(&mut app);
        assert_eq!(app.targets.wpm, 25.0 + WPM_STEP);
        assert_eq!(app.profile.unlocked, start_len);
        assert!(
            app.message
                .as_deref()
                .unwrap()
                .contains("Target raised to 30 WPM")
        );
        // 진도 파일에 저장돼서 다시 실행해도 올린 목표로.
        let loaded = crate::storage::load_profile(&app.save_path).unwrap().unwrap();
        assert_eq!(loaded.wpm_raise, WPM_STEP);
        let again = App::new(
            Layout::qwerty(),
            WordList::english(),
            loaded,
            Targets {
                wpm: 25.0,
                accuracy: 0.95,
            },
            app.save_path.clone(),
            None,
        );
        assert_eq!(again.targets.wpm, 25.0 + WPM_STEP);
        // 아직 잠긴 키가 있으면 올리지 않음.
        pass_all(&mut app);
        let unlocked = app.profile.unlocked;
        type_line(&mut app);
        assert_eq!(app.targets.wpm, 25.0 + WPM_STEP);
        assert!(app.profile.unlocked >= unlocked);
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
