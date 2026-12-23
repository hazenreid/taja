//! 단어 내부의 트라이그램 숙련도와 빈도 기반 집중 연습.
use std::collections::{HashMap, VecDeque};

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::corpus::Ngrams;
use crate::progress::Targets;
use crate::words::generator::pick_weighted;
use crate::words::line::Item;
use crate::words::{WordList, display_width, mask_of};

const WINDOW: usize = 30;
pub(crate) const MIN_SAMPLES: usize = 10;
const CORE_LIMIT: usize = 200;
const FOCUS_COUNT: usize = 3;
const FOCUS_SHARE: f64 = 0.6;
pub const MASTERY_GOAL: f64 = 0.95;
/// Optimized Korean starts general practice at 30% core mastery.
pub const KO_MASTERY_GOAL: f64 = 0.30;
pub const LINE_WINDOW: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrigramSample {
    /// 첫 키에서 세 번째 키까지의 두 입력 간격 합.
    pub ms: Option<u32>,
    /// 세 키 모두 한 번에 맞혔는지.
    pub clean: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrigramStats {
    samples: VecDeque<TrigramSample>,
}

impl TrigramStats {
    pub fn record(&mut self, sample: TrigramSample) {
        self.samples.push_back(sample);
        while self.samples.len() > WINDOW {
            self.samples.pop_front();
        }
    }

    pub fn accuracy(&self) -> f64 {
        if self.samples.is_empty() {
            return 0.0;
        }
        self.samples.iter().filter(|s| s.clean).count() as f64 / self.samples.len() as f64
    }

    pub(crate) fn timed_count(&self) -> usize {
        self.samples.iter().filter(|s| s.clean && s.ms.is_some()).count()
    }

    pub fn wpm(&self) -> f64 {
        let count = self.timed_count();
        if count == 0 {
            return 0.0;
        }
        let sum: f64 = self.samples.iter().filter(|s| s.clean)
            .filter_map(|s| s.ms.map(f64::from)).sum();
        // 세 키 사이에는 두 간격이 있습니다.
        24_000.0 / (sum / count as f64).max(2.0)
    }

    pub(crate) fn progress(&self, t: Targets) -> f64 {
        (self.wpm() / t.wpm)
            .min(self.accuracy() / t.accuracy)
            .min(self.timed_count() as f64 / MIN_SAMPLES as f64)
            .clamp(0.0, 1.0)
    }

    fn mastered(&self, t: Targets) -> bool {
        self.progress(t) >= 1.0
    }
}

struct Pattern {
    keys: String,
    frequency: f64,
    words: Vec<usize>,
}

pub struct Trainer {
    patterns: Vec<Pattern>,
    general: Vec<usize>,
    core_len: usize,
}

impl Trainer {
    /// 말뭉치 빈도 상위 200개 중 실제 사전 단어로 칠 수 있는 패턴만 사용.
    /// 공백 패턴은 새 학습 단계에서 제외하되 기존 언락 계획은 바꾸지 않습니다.
    pub fn new(words: &WordList, order: &[char], ngrams: &Ngrams) -> Self {
        Self::with_general(words, order, ngrams, false)
    }

    pub fn with_general(words: &WordList, order: &[char], ngrams: &Ngrams, general_training: bool) -> Self {
        let mask = mask_of(order.iter().copied());
        let mut general = Vec::new();
        let mut by_pattern: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, word) in words.words.iter().enumerate() {
            if word.mask & !mask != 0 {
                continue;
            }
            general.push(i);
            let keys: Vec<char> = word.keys.chars().collect();
            for tri in keys.windows(3) {
                if tri.iter().any(|c| c.is_whitespace()) {
                    continue;
                }
                let list = by_pattern.entry(tri.iter().collect()).or_default();
                if list.last() != Some(&i) {
                    list.push(i);
                }
            }
        }
        let mut candidates: Vec<_> = ngrams.trigrams.iter()
            .filter(|(tri, freq)| *freq > 0.0 && freq.is_finite() && !tri.iter().any(|c| c.is_whitespace()))
            .map(|(tri, freq)| (tri.iter().collect::<String>(), *freq))
            .filter(|(keys, _)| by_pattern.contains_key(keys))
            .collect();
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let core_len = candidates.len().min(CORE_LIMIT);
        // The first 200 patterns are the core. General practice also keeps
        // other patterns for weakest-first selection.
        if !general_training {
            candidates.truncate(CORE_LIMIT);
        }
        let patterns = candidates.into_iter().map(|(keys, frequency)| {
            let words = by_pattern.remove(&keys).unwrap_or_default();
            Pattern { keys, frequency, words }
        }).collect();
        Self { patterns, general, core_len }
    }

    pub fn mastery(&self, stats: &HashMap<String, TrigramStats>, t: Targets) -> f64 {
        let core = &self.patterns[..self.core_len];
        let total: f64 = core.iter().map(|p| p.frequency).sum();
        if total == 0.0 {
            return 1.0;
        }
        core.iter()
            .filter(|p| stats.get(&p.keys).is_some_and(|s| s.mastered(t)))
            .map(|p| p.frequency).sum::<f64>() / total
    }

    /// Frequency-weighted partial progress, unlike mastery which only counts completed patterns.
    /// For display only: the promotion gate continues to use mastery().
    pub fn learning_progress(&self, stats: &HashMap<String, TrigramStats>, t: Targets) -> f64 {
        let core = &self.patterns[..self.core_len];
        let total: f64 = core.iter().map(|p| p.frequency).sum();
        if total == 0.0 { return 1.0; }
        core.iter().map(|p| p.frequency * stats.get(&p.keys).map_or(0.0, |s| s.progress(t))).sum::<f64>() / total
    }

    pub fn focus(&self, stats: &HashMap<String, TrigramStats>, t: Targets) -> Vec<String> {
        let mut ranked: Vec<_> = self.patterns[..self.core_len].iter().filter_map(|p| {
            let deficit = 1.0 - stats.get(&p.keys).map_or(0.0, |s| s.progress(t));
            (deficit > 0.0).then_some((p, p.frequency.sqrt() * deficit))
        }).collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.keys.cmp(&b.0.keys)));
        ranked.into_iter().take(FOCUS_COUNT).map(|(p, _)| p.keys.clone()).collect()
    }

    /// Stage 2: select unmastered core patterns in descending frequency order.
    pub fn common_focus(&self, stats: &HashMap<String, TrigramStats>, t: Targets) -> Vec<String> {
        self.patterns[..self.core_len].iter()
            .filter(|p| !stats.get(&p.keys).is_some_and(|s| s.mastered(t)))
            .take(FOCUS_COUNT)
            .map(|p| p.keys.clone())
            .collect()
    }

    /// Stage 3: all recorded patterns are eligible, weakest first with
    /// frequency as a stable tiebreaker.
    pub fn weakest_focus(&self, stats: &HashMap<String, TrigramStats>, t: Targets) -> Vec<String> {
        let mut ranked: Vec<_> = self.patterns.iter()
            .map(|p| (p, stats.get(&p.keys).map_or(0.0, |s| s.progress(t))))
            .filter(|(_, progress)| *progress < 1.0)
            .collect();
        ranked.sort_by(|a,b| a.1.total_cmp(&b.1)
            .then(b.0.frequency.total_cmp(&a.0.frequency))
            .then(a.0.keys.cmp(&b.0.keys)));
        ranked.into_iter().take(FOCUS_COUNT).map(|(p,_)| p.keys.clone()).collect()
    }

    #[cfg(test)]
    pub fn pattern_keys(&self) -> impl Iterator<Item = &str> {
        self.patterns.iter().map(|p| p.keys.as_str())
    }

    /// 60% 확률로 취약 패턴 단어, 나머지는 사전 단어.
    /// 일반 연습의 절반은 약한 개별 키를 포함시켜 드문 키도 계속 연습합니다.
    pub fn build_line(
        &self,
        rng: &mut impl Rng,
        words: &WordList,
        focus: &[String],
        key_focus: Option<char>,
        max_width: usize,
    ) -> Vec<Item> {
        self.build_line_with_share(rng, words, focus, key_focus, max_width, FOCUS_SHARE)
    }

    pub fn build_line_with_share(
        &self,
        rng: &mut impl Rng,
        words: &WordList,
        focus: &[String],
        key_focus: Option<char>,
        max_width: usize,
        focus_share: f64,
    ) -> Vec<Item> {
        let pools: Vec<_> = focus.iter().filter_map(|k| {
            self.patterns.iter().find(|p| &p.keys == k).map(|p| p.words.as_slice())
        }).collect();
        let key_words: Vec<_> = self.general.iter().copied()
            .filter(|&i| key_focus.is_some_and(|c| words.words[i].uses(c))).collect();
        let mut used: HashMap<usize, usize> = HashMap::new();
        let mut last = None;
        let mut items = Vec::new();
        let mut width = 0;
        for _ in 0..200 {
            let extra = usize::from(!items.is_empty());
            let pick = |rng: &mut _, pool: &[usize]| {
                let options: Vec<_> = pool.iter().copied().filter(|&i| {
                    Some(i) != last && used.get(&i).copied().unwrap_or(0) < 2
                        && width + extra + display_width(&words.words[i].text) <= max_width
                }).map(|i| (i, words.words[i].weight)).collect();
                pick_weighted(rng, &options)
            };
            let choice = if !pools.is_empty() && rng.random_bool(focus_share) {
                let i = rng.random_range(0..pools.len());
                pick(rng, pools[i]).or_else(|| {
                    if focus_share == 1.0 {
                        pools.iter().find_map(|p| pick(rng, p))
                    } else {
                        None
                    }
                })
            } else if !key_words.is_empty() && rng.random_bool(0.5) {
                pick(rng, &key_words)
            } else {
                None
            };
            let choice = if focus_share == 1.0 && !pools.is_empty() {
                choice
            } else {
                choice.or_else(|| pick(rng, &self.general))
            };
            let Some(i) = choice else { break };
            let w = &words.words[i];
            width += extra + display_width(&w.text);
            *used.entry(i).or_default() += 1;
            last = Some(i);
            items.push(Item { text: w.text.clone(), keys: w.keys.clone(), real: true });
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::words::Lang;
    use rand::{SeedableRng, rngs::StdRng};

    #[test]
    fn uses_two_intervals_and_excludes_errors_from_speed() {
        let mut s = TrigramStats::default();
        s.record(TrigramSample { ms: Some(320), clean: true });
        s.record(TrigramSample { ms: Some(2000), clean: false });
        assert_eq!(s.wpm(), 75.0);
        assert_eq!(s.accuracy(), 0.5);
        assert!(!s.mastered(Targets { wpm: 60.0, accuracy: 0.9 }));
    }

    #[test]
    fn ignores_spaces_and_unavailable_patterns_and_prefers_weak_ones() {
        let words = WordList::from_sources(Lang::En, &[("the other their thing bring", 1.0)]);
        let ngrams = Ngrams { letters: HashMap::new(), trigrams: vec![
            ([' ', 't', 'h'], 1000.0), (['t', 'h', 'e'], 100.0),
            (['i', 'n', 'g'], 50.0), (['x', 'y', 'z'], 500.0),
        ]};
        let trainer = Trainer::new(&words, &"theoringb".chars().collect::<Vec<_>>(), &ngrams);
        let t = Targets { wpm: 60.0, accuracy: 0.9 };
        let mut stats = HashMap::new();
        assert_eq!(trainer.focus(&stats, t), vec!["the".to_string(), "ing".to_string()]);
        assert_eq!(trainer.mastery(&stats, t), 0.0);
        let mut s = TrigramStats::default();
        for _ in 0..MIN_SAMPLES / 2 {
            s.record(TrigramSample { ms: Some(300), clean: true });
        }
        stats.insert("the".to_string(), s.clone());
        assert_eq!(trainer.mastery(&stats, t), 0.0);
        assert!((trainer.learning_progress(&stats, t) - 1.0 / 3.0).abs() < 1e-9);
        for _ in MIN_SAMPLES / 2..MIN_SAMPLES {
            s.record(TrigramSample { ms: Some(300), clean: true });
        }
        stats.insert("the".to_string(), s);
        assert_eq!(trainer.focus(&stats, t), vec!["ing".to_string()]);
        assert!((trainer.mastery(&stats, t) - 2.0 / 3.0).abs() < 1e-9);
        let mut rng = StdRng::seed_from_u64(4);
        let line = trainer.build_line(&mut rng, &words, &["ing".to_string()], None, 40);
        assert!(!line.is_empty());
        assert!(line.iter().all(|w| w.real));
        assert!(line.iter().map(|w| display_width(&w.text)).sum::<usize>() + line.len() - 1 <= 40);
    }
    #[test]
    fn korean_trigrams_include_native_compound_vowels() {
        let words = WordList::from_sources(Lang::Ko, &[("워 사과 까", 1.0)]);
        let n = Ngrams::from_words(&words);
        let order = crate::layout::Layout::load("mine", None).unwrap().iter().map(|p| p.2).chain(crate::hangul::SHIFT_KEYS).collect::<Vec<_>>();
        let trainer = Trainer::with_general(&words, &order, &n, true);
        assert!(trainer.pattern_keys().any(|p| p == "dnj"));
        assert!(trainer.pattern_keys().any(|p| p == "rhk"));
        let target = Targets { wpm: 30.0, accuracy: 0.9 };
        let focus = trainer.common_focus(&HashMap::new(), target);
        assert_eq!(focus.len(), 3);
        let mut rng = StdRng::seed_from_u64(7);
        let items = trainer.build_line_with_share(&mut rng, &words, &focus, None, 40, 1.0);
        assert!(!items.is_empty());
        assert!(items.iter().all(|item| focus.iter().any(|p| item.keys.contains(p.as_str()))));
    }

}
