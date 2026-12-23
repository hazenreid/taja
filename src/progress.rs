//! 키별 속도/정확도 기록과 언락 판정.

use std::collections::{HashMap, VecDeque};
use crate::trigram::{LINE_WINDOW, TrigramSample, TrigramStats};

use serde::{Deserialize, Serialize};

use crate::layout::Layout;
use crate::layout::plan::Plan;

/// 키마다 최근 몇 번의 입력으로 평가할지.
pub const WINDOW: usize = 30;
/// 언락 판정에 필요한 최소 입력 횟수.
pub const MIN_SAMPLES: usize = 20;
/// 단어 첫 키가 평소 단어 첫 키 시간(중간값)의 이 배수보다 오래 걸렸으면 쉬었다 친 것으로 봅니다.
const REST_FACTOR: f64 = 2.0;
/// 약한 연결(앞 키 → 키)은 이만큼만 보관 (넘치면 점수가 가장 낮은 것부터 버림).
pub const MAX_WEAK_PAIRS: usize = 50;
/// 틀릴 때 더하는 점수와 최대 점수.
const WEAK_HIT: f64 = 1.0;
const WEAK_MAX: f64 = 5.0;
/// 한 번에 맞게 칠 때마다 곱하는 값, 이보다 낮아지면 목록에서 뺌.
const WEAK_DECAY: f64 = 0.8;
const WEAK_MIN: f64 = 0.3;
/// 기록을 이만큼만 보관.
const MAX_HISTORY: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Targets {
    pub wpm: f64,
    /// 0.0 ~ 1.0
    pub accuracy: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    /// 바로 앞 키를 친 뒤 이 키를 맞게 칠 때까지 걸린 시간. 너무 오래 쉬었으면 None.
    pub ms: Option<u32>,
    /// 한 번에 맞게 쳤는지.
    pub clean: bool,
    /// 단어 첫 키인지 (앞이 공백이거나 줄의 첫 키). 예전 진도 파일에는 없어서 기본값 false.
    #[serde(default)]
    pub word_start: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KeyStats {
    samples: VecDeque<Sample>,
}

impl KeyStats {
    pub fn record(&mut self, s: Sample) {
        self.samples.push_back(s);
        while self.samples.len() > WINDOW {
            self.samples.pop_front();
        }
    }

    pub fn count(&self) -> usize {
        self.samples.len()
    }

    pub fn accuracy(&self) -> Option<f64> {
        if self.samples.is_empty() {
            return None;
        }
        let clean = self.samples.iter().filter(|s| s.clean).count();
        Some(clean as f64 / self.samples.len() as f64)
    }

    /// 평균 키 간격을 WPM으로 (단어 = 5타). 한 번에 맞게 친 입력만 씁니다.
    ///
    /// - 틀렸다 고친 키: 정정하는 시간이 들어가므로 뺌 (틀린 것은 정확도에서 따로 셈)
    /// - 단어 첫 키: 평소 단어 첫 키 시간의 REST_FACTOR배보다 오래 걸렸으면 쉬었다 친 것으로 보고 뺌.
    ///   나머지는 평소 배율(`ws.ratio`)로 나눠서 셈. 다음 단어를 읽는 시간은 빠지고,
    ///   그 키를 찾느라 평소보다 더 걸린 만큼은 남음
    /// - 한 번에 맞게 친 입력이 없으면 시간을 잰 입력 전부로
    pub fn wpm(&self, ws: WordStarts) -> Option<f64> {
        let mut times: Vec<f64> = self
            .samples
            .iter()
            .filter(|s| s.clean)
            .filter_map(|s| {
                let ms = f64::from(s.ms?);
                match s.word_start {
                    false => Some(ms),
                    true if ms > ws.rest_ms => None,
                    true => Some(ms / ws.ratio),
                }
            })
            .collect();
        if times.is_empty() {
            times = self.samples.iter().filter_map(|s| s.ms).map(f64::from).collect();
        }
        if times.is_empty() {
            return None;
        }
        let avg = times.iter().sum::<f64>() / times.len() as f64;
        Some(60_000.0 / (avg.max(1.0) * 5.0))
    }

    /// 목표까지 얼마나 왔는지 0.0 ~ 1.0. 입력 횟수가 부족하면 그만큼 깎습니다.
    pub fn progress(&self, t: Targets, ws: WordStarts) -> f64 {
        let (Some(wpm), Some(acc)) = (self.wpm(ws), self.accuracy()) else {
            return 0.0;
        };
        let p = (wpm / t.wpm).min(acc / t.accuracy).min(1.0);
        let enough = (self.count() as f64 / MIN_SAMPLES as f64).min(1.0);
        p * enough
    }

    pub fn mastered(&self, t: Targets, ws: WordStarts) -> bool {
        self.count() >= MIN_SAMPLES
            && self.wpm(ws).is_some_and(|w| w >= t.wpm)
            && self.accuracy().is_some_and(|a| a >= t.accuracy)
    }
}

/// 단어 첫 키 보정. 단어 첫 키(공백 다음)에는 다음 단어를 읽는 시간이 더 들어가서, 같은 키라도
/// 단어 안에서보다 느립니다. 그 사람의 평소 배율(단어 첫 키 중간값 ÷ 단어 안 중간값)로 나눠서
/// 단어 안 입력과 같은 기준으로 맞춥니다. 열린 키들의 최근 기록(한 번에 맞게 친 것)으로 계산합니다.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WordStarts {
    /// 단어 첫 키가 단어 안보다 평소 몇 배 느린지 (1 이상).
    pub ratio: f64,
    /// 이보다 오래 걸린 단어 첫 키는 쉬었다 친 것으로 보고 속도에서 뺌.
    pub rest_ms: f64,
}

impl WordStarts {
    /// 보정 없음 (단어 첫 키 기록이 없을 때).
    pub const NONE: WordStarts = WordStarts {
        ratio: 1.0,
        rest_ms: f64::INFINITY,
    };

    pub fn from_stats<'a>(stats: impl IntoIterator<Item = &'a KeyStats>) -> Self {
        let (mut inside, mut starts) = (Vec::new(), Vec::new());
        for s in stats {
            for x in s.samples.iter().filter(|x| x.clean) {
                match (x.ms, x.word_start) {
                    (Some(ms), true) => starts.push(ms),
                    (Some(ms), false) => inside.push(ms),
                    (None, _) => {}
                }
            }
        }
        if starts.is_empty() {
            return Self::NONE;
        }
        let start = median(&starts);
        let ratio = if inside.is_empty() {
            1.0
        } else {
            (start / median(&inside)).max(1.0)
        };
        WordStarts {
            ratio,
            rest_ms: start * REST_FACTOR,
        }
    }
}

fn median(values: &[u32]) -> f64 {
    let mut v = values.to_vec();
    v.sort_unstable();
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2] as f64
    } else {
        (v[n / 2 - 1] as f64 + v[n / 2] as f64) / 2.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineRecord {
    /// 유닉스 시간(초).
    pub time: u64,
    pub wpm: f64,
    pub accuracy: f64,
    pub unlocked: usize,
}

/// 레이아웃 하나에 대한 진도. 레이아웃마다 파일 하나로 저장됩니다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub layout_rows: Vec<String>,
    pub order: Vec<char>,
    pub unlocked: usize,
    /// `order`와 같은 순서.
    pub stats: Vec<KeyStats>,
    pub history: Vec<LineRecord>,
    /// 약한 연결: 바로 앞 키 → 이 키를 칠 때 틀린 기록. 공백은 단어 경계.
    #[serde(default)]
    pub weak_pairs: Vec<WeakPair>,
    /// 새 학습 단계와 단어 내부 입력 패턴 기록 (이전 JSON과 호환).
    #[serde(default)]
    pub pattern_training: bool,
    // Read older optimized-Korean profiles without resetting phase 3.
    #[serde(default)]
    pub general_training: bool,
    #[serde(default)]
    pub trigrams: HashMap<String, TrigramStats>,
    #[serde(default)]
    pub pattern_lines: VecDeque<[f64; 2]>,
    /// Previously unlocked keys whose physical position/layer changed.
    #[serde(default)]
    pub relearn_keys: Vec<char>,
    /// 시작 키 개수 (`order`의 앞부분). 이전 진도 파일과 호환됩니다.
    /// 예전 진도 파일에는 없어서 0이면 불러올 때 다시 계산합니다.
    #[serde(default)]
    pub start_len: usize,
    /// 패턴 연습에서 사용 중인 목표 속도 (WPM).
    /// 없으면(아직 한 번도 다 통과하지 못했으면) 시작 목표 `--target-wpm`을 씁니다.
    #[serde(default)]
    pub target_wpm: Option<f64>,
    /// 예전 진도 파일에 있던 "시작 목표에 더한 양". 불러올 때 `target_wpm`으로 옮기고 다시 저장하지 않습니다.
    #[serde(default, skip_serializing)]
    pub wpm_raise: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeakPair {
    /// [앞 키, 키]. 예: `the`에서 h를 틀리면 ['t', 'h'], 단어 첫 글자면 [' ', 't'].
    pub pair: [char; 2],
    pub score: f64,
}

impl Profile {
    pub fn new(layout: &Layout, plan: &Plan) -> Self {
        Profile {
            layout_rows: layout.rows_as_strings(),
            order: plan.order.clone(),
            unlocked: plan.start_len,
            stats: vec![KeyStats::default(); plan.order.len()],
            history: Vec::new(),
            weak_pairs: Vec::new(),
            pattern_training: false,
            general_training: false,
            trigrams: HashMap::new(),
            pattern_lines: VecDeque::new(),
            relearn_keys: Vec::new(),
            start_len: plan.start_len,
            target_wpm: None,
            wpm_raise: 0.0,
        }
    }

    /// 저장된 프로필이 이 레이아웃용이고 내용이 망가지지 않았는지.
    pub fn is_valid_for(&self, layout: &Layout) -> bool {
        self.layout_rows == layout.rows_as_strings()
            && self.stats.len() == self.order.len()
            && self.unlocked <= self.order.len()
            && self.start_len <= self.order.len()
            && self
                .order
                .iter()
                .all(|&c| layout.position(c.to_ascii_lowercase()).is_some())
    }

    /// Keep compatible progress when a layout changes, comparing the full
    /// (layer, row, column) identity of each letter, including shifted variants.
    /// Do not migrate corrupt profiles or a changed letter inventory.
    pub fn migrate_layout(&mut self, layout: &Layout) -> Option<Vec<char>> {
        let old = Layout::parse("previous", &self.layout_rows.join("\n")).ok()?;
        if !self.is_valid_for(&old) || old.missing_letters() != layout.missing_letters() {
            return None;
        }
        let unique: std::collections::HashSet<_> = self.order.iter().copied().collect();
        if unique.len() != self.order.len()
            || layout.iter().any(|(_, _, c)| !unique.contains(&c)) {
            return None;
        }
        let moved: Vec<_> = ('a'..='z')
            .filter(|&c| old.location(c) != layout.location(c))
            .collect();
        let changed = |c: char| moved.contains(&c.to_ascii_lowercase());
        for (i, &c) in self.order.iter().enumerate() {
            if changed(c) {
                self.stats[i] = KeyStats::default();
                if i < self.unlocked && !self.relearn_keys.contains(&c) {
                    self.relearn_keys.push(c);
                }
            }
        }
        self.trigrams.retain(|keys, _| !keys.chars().any(changed));
        self.weak_pairs.retain(|w| !w.pair.iter().copied().any(changed));
        if !moved.is_empty() {
            // Mixed line aggregates cannot be attributed to specific letters.
            self.pattern_lines.clear();
        }
        self.layout_rows = layout.rows_as_strings();
        Some(moved)
    }

    pub fn relearn_focus(&self, t: Targets) -> Option<char> {
        let ws = self.word_starts();
        self.relearn_keys.iter().copied()
            .find(|&c| self.is_unlocked(c) && self.stats(c).is_some_and(|s| !s.mastered(t, ws)))
    }

    pub fn finish_relearning(&mut self, t: Targets) {
        let ws = self.word_starts();
        let done: Vec<_> = self.relearn_keys.iter().copied()
            .filter(|&c| self.stats(c).is_some_and(|s| s.mastered(t, ws))).collect();
        self.relearn_keys.retain(|c| !done.contains(c));
    }

    pub fn unlocked_keys(&self) -> &[char] {
        &self.order[..self.unlocked]
    }

    pub fn is_unlocked(&self, ch: char) -> bool {
        self.unlocked_keys().contains(&ch)
    }

    pub fn next_locked(&self) -> Option<char> {
        self.order.get(self.unlocked).copied()
    }

    pub fn stats(&self, ch: char) -> Option<&KeyStats> {
        let i = self.order.iter().position(|&c| c == ch)?;
        self.stats.get(i)
    }

    pub fn record(&mut self, ch: char, s: Sample) {
        if let Some(i) = self.order.iter().position(|&c| c == ch) {
            self.stats[i].record(s);
        }
    }

    /// 열린 키들의 기록으로 계산한 단어 첫 키 보정.
    pub fn word_starts(&self) -> WordStarts {
        WordStarts::from_stats(&self.stats[..self.unlocked])
    }

    /// 집중 키: 열린 키 중 가장 연습이 필요한 키.
    /// 1. 아직 MIN_SAMPLES번을 못 친 키 (새로 열린 키는 기록이 없어서 먼저)
    /// 2. 정확도가 목표 미달인 키 중 정확도가 가장 낮은 키
    /// 3. 속도가 목표 미달인 키 중 속도가 가장 느린 키
    /// 4. 모두 목표를 넘었으면 정확도가 가장 낮은 키 (같으면 느린 키)
    ///
    /// 같은 단계에서 값이 같으면 나중에 열린 키.
    pub fn focus(&self, t: Targets) -> Option<char> {
        let ws = self.word_starts();
        // (단계, 첫째 기준, 둘째 기준): 모두 작을수록 먼저.
        let rank = |s: &KeyStats| {
            let acc = s.accuracy().unwrap_or(0.0);
            let wpm = s.wpm(ws).unwrap_or(0.0);
            if s.count() < MIN_SAMPLES {
                (0, 0.0, 0.0)
            } else if acc < t.accuracy {
                (1, acc, wpm)
            } else if wpm < t.wpm {
                (2, wpm, acc)
            } else {
                (3, acc, wpm)
            }
        };
        self.unlocked_keys()
            .iter()
            .enumerate()
            .rev()
            .min_by(|a, b| {
                let (ta, xa, ya) = rank(&self.stats[a.0]);
                let (tb, xb, yb) = rank(&self.stats[b.0]);
                ta.cmp(&tb).then(xa.total_cmp(&xb)).then(ya.total_cmp(&yb))
            })
            .map(|(_, &c)| c)
    }

    /// 열린 키가 모두 목표를 넘었으면 다음 키를 열고 그 키를 돌려줍니다.
    pub fn try_unlock(&mut self, t: Targets) -> Option<char> {
        let next = self.next_locked()?;
        let ws = self.word_starts();
        if self.stats[..self.unlocked].iter().all(|s| s.mastered(t, ws)) {
            self.unlocked += 1;
            Some(next)
        } else {
            None
        }
    }

    /// 전체 키를 유지하면서 패턴 연습 단계로 전환하거나 목표 속도를 올립니다.
    pub fn enter_pattern_training(&mut self, wpm: f64) {
        self.pattern_training = true;
        self.general_training = false;
        self.target_wpm = Some(wpm);
        self.unlocked = self.order.len();
        self.pattern_lines.clear();
    }

    pub fn record_trigram(&mut self, keys: String, sample: TrigramSample) {
        self.trigrams.entry(keys).or_default().record(sample);
    }

    pub fn record_pattern_line(&mut self, wpm: f64, accuracy: f64) {
        self.pattern_lines.push_back([wpm, accuracy]);
        while self.pattern_lines.len() > LINE_WINDOW {
            self.pattern_lines.pop_front();
        }
    }

    pub fn pattern_lines_pass(&self, t: Targets) -> bool {
        let n = self.pattern_lines.len();
        n >= LINE_WINDOW
            && self.pattern_lines.iter().map(|s| s[0]).sum::<f64>() / n as f64 >= t.wpm
            && self.pattern_lines.iter().map(|s| s[1]).sum::<f64>() / n as f64 >= t.accuracy
    }

    /// 예전 진도 파일은 시작 목표에 더한 양(`wpm_raise`)만 저장했습니다.
    /// 지금 시작 목표에 더해서 목표 속도(`target_wpm`)로 옮깁니다.
    pub fn migrate_wpm_raise(&mut self, start_wpm: f64) {
        if self.target_wpm.is_none() && self.wpm_raise > 0.0 {
            self.target_wpm = Some(start_wpm + self.wpm_raise);
        }
        self.wpm_raise = 0.0;
    }

    /// 키 하나를 맞게 쳤을 때 (`prev` → `ch`). 이 자리에서 틀렸었으면 그 연결의 점수를 올리고,
    /// 한 번에 맞혔으면 점수를 깎아서 충분히 낮아지면 목록에서 뺍니다.
    pub fn record_pair(&mut self, prev: char, ch: char, clean: bool) {
        let pair = [prev, ch];
        let i = self.weak_pairs.iter().position(|w| w.pair == pair);
        match (i, clean) {
            (Some(i), true) => {
                self.weak_pairs[i].score *= WEAK_DECAY;
                if self.weak_pairs[i].score < WEAK_MIN {
                    self.weak_pairs.remove(i);
                }
            }
            (Some(i), false) => {
                let w = &mut self.weak_pairs[i];
                w.score = (w.score + WEAK_HIT).min(WEAK_MAX);
            }
            (None, true) => {}
            (None, false) => {
                self.weak_pairs.push(WeakPair {
                    pair,
                    score: WEAK_HIT,
                });
                if self.weak_pairs.len() > MAX_WEAK_PAIRS {
                    let lowest = (0..self.weak_pairs.len())
                        .min_by(|&a, &b| self.weak_pairs[a].score.total_cmp(&self.weak_pairs[b].score))
                        .unwrap();
                    self.weak_pairs.remove(lowest);
                }
            }
        }
    }

    pub fn push_history(&mut self, r: LineRecord) {
        self.history.push(r);
        if self.history.len() > MAX_HISTORY {
            let extra = self.history.len() - MAX_HISTORY;
            self.history.drain(..extra);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::plan::make_plan;
    use crate::words::WordList;

    const T: Targets = Targets {
        wpm: 25.0,
        accuracy: 0.95,
    };

    fn fast() -> Sample {
        // 200ms = 60 WPM
        Sample {
            ms: Some(200),
            clean: true,
            word_start: false,
        }
    }

    fn profile() -> Profile {
        let l = Layout::qwerty();
        Profile::new(&l, &make_plan(&l, &WordList::english()))
    }

    #[test]
    fn migrate_keeps_unchanged_keys_and_patterns() {
        let old = Layout::parse("mine", "buof.zmlgv\nrien.jat.d\nwxys.qhkcp").unwrap();
        let new = Layout::load("mine", None).unwrap();
        let mut p = Profile::new(&old, &make_plan(&old, &WordList::korean()));
        p.enter_pattern_training(35.0);
        p.general_training = true;
        for c in ['b', 'q', 'j', 'z', 'Q', 'T'] {
            p.record(c, fast());
        }
        for tri in ["bui", "qub", "jab", "zab", "Qab", "Tab"] {
            p.record_trigram(tri.into(), TrigramSample { ms: Some(200), clean: true });
        }
        p.record_pair('b', 'q', false);
        p.record_pair('b', 'u', false);
        p.record_pattern_line(35.0, 1.0);
        let old_order = p.order.clone();
        assert_eq!(p.migrate_layout(&new), Some(vec!['j', 'q', 'z']));
        assert!(p.is_valid_for(&new));
        assert_eq!(p.order, old_order);
        assert_eq!(p.unlocked, p.order.len());
        assert_eq!(p.target_wpm, Some(35.0));
        assert!(p.pattern_training && p.general_training);
        for c in ['q', 'j', 'z', 'Q'] {
            assert_eq!(p.stats(c).unwrap().count(), 0);
            assert!(p.relearn_keys.contains(&c));
        }
        for c in ['b', 'T'] {
            assert_eq!(p.stats(c).unwrap().count(), 1);
        }
        assert_eq!(p.trigrams.len(), 2);
        assert!(p.trigrams.contains_key("bui") && p.trigrams.contains_key("Tab"));
        assert_eq!(p.weak_pairs.len(), 1);
        assert_eq!(p.weak_pairs[0].pair, ['b', 'u']);
        assert!(p.pattern_lines.is_empty());
        assert!(p.relearn_focus(T).is_some());
        let key = p.relearn_focus(T).unwrap();
        for _ in 0..MIN_SAMPLES { p.record(key, fast()); }
        p.finish_relearning(T);
        assert!(!p.relearn_keys.contains(&key));
        assert!(p.is_valid_for(&new));
    }

    #[test]
    fn older_profile_defaults_to_trigram_training() {
        let mut value = serde_json::to_value(profile()).unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.remove("general_training");
        let p: Profile = serde_json::from_value(value).unwrap();
        assert!(!p.general_training);
        let saved = serde_json::to_value(p).unwrap();
        assert_eq!(saved["general_training"], serde_json::json!(false));
    }

    #[test]
    fn wpm_and_accuracy() {
        let mut s = KeyStats::default();
        s.record(Sample {
            ms: Some(480),
            clean: true,
            word_start: false,
        }); // 25 WPM
        s.record(Sample {
            ms: None,
            clean: false,
            word_start: false,
        });
        assert_eq!(s.wpm(WordStarts::NONE), Some(25.0));
        assert_eq!(s.accuracy(), Some(0.5));
    }

    #[test]
    fn speed_skips_corrections_and_rests_and_scales_word_starts() {
        let sample = |ms, clean, word_start| Sample {
            ms: Some(ms),
            clean,
            word_start,
        };
        // 평소: 단어 안 300ms, 단어 첫 키 600ms → 배율 2, 600 × 2 = 1200ms가 넘으면 쉰 것.
        let mut usual = KeyStats::default();
        for i in 0..WINDOW {
            let start = i % 2 == 1;
            usual.record(sample(if start { 600 } else { 300 }, true, start));
        }
        let ws = WordStarts::from_stats([&usual]);
        assert_eq!(
            ws,
            WordStarts {
                ratio: 2.0,
                rest_ms: 1200.0
            }
        );
        // 단어 첫 키를 평소처럼 치는 키는 단어 안과 같은 속도 (300ms = 40 WPM).
        assert_eq!(usual.wpm(ws), Some(40.0));

        // 단어 안 300ms + 틀렸다 고친 1500ms + 단어 첫 키 `start_ms`.
        let key = |start_ms| {
            let mut s = KeyStats::default();
            for i in 0..WINDOW {
                s.record(match i % 3 {
                    0 => sample(start_ms, true, true),
                    1 => sample(1500, false, false),
                    _ => sample(300, true, false),
                });
            }
            s
        };
        // 이 키만 단어 첫 키에서 900ms (평소보다 찾는 데 오래 걸림): 900 / 2 = 450ms로 셈
        // → (300 + 450) / 2 = 375ms = 32 WPM. 틀렸다 고친 1500ms는 뺌.
        assert_eq!(key(900).wpm(ws), Some(32.0));
        // 1500ms는 평소 단어 첫 키의 2배를 넘으므로 쉰 것으로 보고 뺌 → 단어 안 속도만.
        assert_eq!(key(1500).wpm(ws), Some(40.0));
        // 보정이 없으면 그대로 셈 → (300 + 900) / 2 = 600ms = 20 WPM.
        assert_eq!(key(900).wpm(WordStarts::NONE), Some(20.0));
        // 틀린 것은 정확도에서만.
        assert!((key(900).accuracy().unwrap() - 2.0 / 3.0).abs() < 1e-9);
        // 기록이 없으면 보정 없음.
        assert_eq!(WordStarts::from_stats([&KeyStats::default()]), WordStarts::NONE);
    }

    #[test]
    fn old_samples_without_word_start_still_load() {
        let s: Sample = serde_json::from_str(r#"{"ms":200,"clean":true}"#).unwrap();
        assert!(!s.word_start);
    }

    #[test]
    fn keeps_only_window() {
        let mut s = KeyStats::default();
        for _ in 0..WINDOW + 10 {
            s.record(fast());
        }
        assert_eq!(s.count(), WINDOW);
    }

    #[test]
    fn needs_min_samples_to_master() {
        let mut s = KeyStats::default();
        for _ in 0..MIN_SAMPLES - 1 {
            s.record(fast());
        }
        assert!(!s.mastered(T, WordStarts::NONE));
        s.record(fast());
        assert!(s.mastered(T, WordStarts::NONE));
    }

    #[test]
    fn unlocks_only_when_all_keys_mastered() {
        let mut p = profile();
        let keys: Vec<char> = p.unlocked_keys().to_vec();
        for &k in &keys[..keys.len() - 1] {
            for _ in 0..MIN_SAMPLES {
                p.record(k, fast());
            }
        }
        assert_eq!(p.try_unlock(T), None);
        // 아직 안 친 마지막 키가 집중 키.
        assert_eq!(p.focus(T), keys.last().copied());
        for _ in 0..MIN_SAMPLES {
            p.record(*keys.last().unwrap(), fast());
        }
        let next = p.next_locked();
        assert_eq!(p.try_unlock(T), next);
        assert_eq!(p.focus(T), next);
    }

    #[test]
    fn slow_or_sloppy_keys_block_unlock() {
        let mut p = profile();
        let keys: Vec<char> = p.unlocked_keys().to_vec();
        for &k in &keys {
            for _ in 0..MIN_SAMPLES {
                p.record(k, fast());
            }
        }
        let slow = keys[1];
        for _ in 0..WINDOW {
            p.record(
                slow,
                Sample {
                    ms: Some(1000),
                    clean: true,
                    word_start: false,
                },
            ); // 12 WPM
        }
        assert_eq!(p.try_unlock(T), None);
        assert_eq!(p.focus(T), Some(slow));
    }

    #[test]
    fn json_roundtrip() {
        let mut p = profile();
        p.record('a', fast());
        let json = serde_json::to_string(&p).unwrap();
        let back: Profile = serde_json::from_str(&json).unwrap();
        assert_eq!(p, back);
        assert!(back.is_valid_for(&Layout::qwerty()));
    }

    #[test]
    fn old_profiles_still_load() {
        let mut json: serde_json::Value = serde_json::to_value(profile()).unwrap();
        let obj = json.as_object_mut().unwrap();
        for field in ["weak_pairs", "start_len", "target_wpm"] {
            obj.remove(field);
        }
        // 예전에 저장하던 틀린 단어 목록은 읽을 때 무시합니다.
        obj.insert(
            "missed".into(),
            serde_json::json!([{"text": "sad", "keys": "sad", "real": true}]),
        );
        let p: Profile = serde_json::from_value(json).unwrap();
        assert!(p.weak_pairs.is_empty());
        assert_eq!(p.start_len, 0);
        assert_eq!(p.target_wpm, None);
    }

    #[test]
    fn old_raise_amount_becomes_a_target_once() {
        let mut json: serde_json::Value = serde_json::to_value(profile()).unwrap();
        let obj = json.as_object_mut().unwrap();
        obj.remove("target_wpm");
        obj.insert("wpm_raise".into(), serde_json::json!(5.0));
        let mut p: Profile = serde_json::from_value(json).unwrap();
        assert_eq!(p.wpm_raise, 5.0);
        p.migrate_wpm_raise(30.0);
        assert_eq!(p.target_wpm, Some(35.0));
        // 옮긴 뒤에는 시작 목표가 바뀌어도 그대로이고, 예전 값은 다시 저장하지 않음.
        p.migrate_wpm_raise(40.0);
        assert_eq!(p.target_wpm, Some(35.0));
        let saved = serde_json::to_value(&p).unwrap();
        assert!(saved.get("wpm_raise").is_none(), "{saved}");
        assert_eq!(saved["target_wpm"], 35.0);
    }

    #[test]
    fn focus_picks_unmet_accuracy_then_unmet_speed() {
        let mut p = profile();
        let keys: Vec<char> = p.unlocked_keys().to_vec();
        let (a, b, c) = (keys[0], keys[1], keys[2]);
        for &k in &keys {
            for _ in 0..WINDOW {
                p.record(k, fast());
            }
        }
        let set = |p: &mut Profile, k: char, ms: u32, wrong_every: usize| {
            for i in 0..WINDOW {
                p.record(
                    k,
                    Sample {
                        ms: Some(ms),
                        clean: wrong_every == 0 || i % wrong_every != 0,
                        word_start: false,
                    },
                );
            }
        };
        // a: 정확도 96.7%(목표 95% 넘음)지만 다른 키보다 낮음, b: 느림(목표 미달), 나머지: 완벽.
        set(&mut p, a, 200, 30);
        set(&mut p, b, 1000, 0);
        // 목표를 넘은 a가 아니라, 목표 미달인 b가 집중 키.
        assert_eq!(p.focus(T), Some(b));
        // c가 정확도 미달이 되면, 속도 미달인 b보다 c가 먼저.
        set(&mut p, c, 200, 5); // 80%
        assert_eq!(p.focus(T), Some(c));
        // 모두 목표를 넘으면 정확도가 가장 낮은 키.
        set(&mut p, b, 200, 0);
        set(&mut p, c, 200, 0);
        assert_eq!(p.focus(T), Some(a));
    }

    #[test]
    fn weak_pairs_grow_on_errors_and_fade_on_clean_hits() {
        let mut p = profile();
        p.record_pair('t', 'h', false);
        p.record_pair('t', 'h', false);
        p.record_pair(' ', 't', false);
        p.record_pair('h', 'e', true); // 기록 없는 연결을 맞힌 건 무시
        assert_eq!(p.weak_pairs.len(), 2);
        assert_eq!(p.weak_pairs[0].pair, ['t', 'h']);
        assert_eq!(p.weak_pairs[0].score, 2.0);
        for _ in 0..10 {
            p.record_pair('t', 'h', false);
        }
        assert_eq!(p.weak_pairs[0].score, WEAK_MAX);
        // 한 번에 맞게 치면 점점 줄다가 빠짐.
        let mut n = 0;
        while p.weak_pairs.iter().any(|w| w.pair == ['t', 'h']) {
            p.record_pair('t', 'h', true);
            n += 1;
        }
        assert!((5..30).contains(&n), "{n}");
    }

    #[test]
    fn weak_pairs_are_capped() {
        let mut p = profile();
        p.record_pair('a', 'b', false);
        p.record_pair('a', 'b', false); // 점수 2라 안 버려짐
        for i in 0..MAX_WEAK_PAIRS + 5 {
            p.record_pair('x', char::from(b'a' + (i % 26) as u8), false);
            p.record_pair('y', char::from(b'a' + (i % 26) as u8), false);
        }
        assert_eq!(p.weak_pairs.len(), MAX_WEAK_PAIRS);
        assert!(p.weak_pairs.iter().any(|w| w.pair == ['a', 'b']));
    }
}
