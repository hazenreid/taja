//! 단어 내부의 트라이그램 숙련도와 빈도 기반 집중 연습.
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::corpus::Ngrams;
use crate::progress::Targets;
use crate::words::generator::pick_weighted;
use crate::words::line::Item;
use crate::words::{WordList, display_width, mask_of};

const WINDOW: usize = 30;
const MIN_SAMPLES: usize = 10;
pub const START_COVERAGE: u8 = 30;
pub const MAX_COVERAGE: u8 = 80;
pub const COVERAGE_STEP: u8 = 5;

pub fn normalize_coverage(coverage: u8) -> u8 {
    coverage.clamp(START_COVERAGE, MAX_COVERAGE)
}

pub fn next_coverage(coverage: u8) -> u8 {
    normalize_coverage(coverage).saturating_add(COVERAGE_STEP).min(MAX_COVERAGE)
}
const FOCUS_COUNT: usize = 3;
const FOCUS_SHARE: f64 = 0.9;
pub const MASTERY_GOAL: f64 = 0.80;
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

    fn timed_count(&self) -> usize {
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

    pub fn progress(&self, t: Targets) -> f64 {
        (self.wpm() / t.wpm)
            .min(self.accuracy() / t.accuracy)
            .min(self.timed_count() as f64 / MIN_SAMPLES as f64)
            .clamp(0.0, 1.0)
    }

    pub fn mastered(&self, t: Targets) -> bool {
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
    active_count: usize,
    total_frequency: f64,
    tracked_keys: HashSet<String>,
    general: Vec<usize>,
}

impl Trainer {
    /// 실제 사전 단어로 칠 수 있는 패턴을 준비하고 시작 누적 빈도 범위를 선택.
    /// 공백 패턴은 새 학습 단계에서 제외하되 기존 언락 계획은 바꾸지 않습니다.
    pub fn new(words: &WordList, order: &[char], ngrams: &Ngrams) -> Self {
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
        let total_frequency = candidates.iter().map(|(_, freq)| freq).sum::<f64>();
        let patterns = candidates.into_iter().map(|(keys, frequency)| {
            let words = by_pattern.remove(&keys).unwrap_or_default();
            Pattern { keys, frequency, words }
        }).collect();
        let mut trainer = Self {
            patterns, active_count: 0, total_frequency, tracked_keys: HashSet::new(), general,
        };
        // 최대 범위 밖의 패턴은 학습 및 통계 대상에서 제외합니다.
        trainer.set_coverage(MAX_COVERAGE);
        trainer.patterns.truncate(trainer.active_count);
        trainer.tracked_keys = trainer.patterns.iter().map(|p| p.keys.clone()).collect();
        trainer.set_coverage(START_COVERAGE);
        trainer
    }

    /// 동일한 빈도순 목록의 앞부분만 확장하므로 기존 패턴을 잃지 않습니다.
    pub fn set_coverage(&mut self, coverage: u8) {
        let cutoff = self.total_frequency * f64::from(normalize_coverage(coverage)) / 100.0;
        let mut covered = 0.0;
        self.active_count = 0;
        for p in &self.patterns {
            covered += p.frequency;
            self.active_count += 1;
            if covered >= cutoff {
                break;
            }
        }
    }

    /// 현재 범위와 관계없이 최대 누적 빈도 범위에 포함되는 패턴인지.
    pub fn tracks(&self, keys: &str) -> bool {
        self.tracked_keys.contains(keys)
    }

    fn active_patterns(&self) -> &[Pattern] {
        &self.patterns[..self.active_count]
    }

    pub fn mastery(&self, stats: &HashMap<String, TrigramStats>, t: Targets) -> f64 {
        let total: f64 = self.active_patterns().iter().map(|p| p.frequency).sum();
        if total == 0.0 {
            return 1.0;
        }
        self.active_patterns().iter()
            .filter(|p| stats.get(&p.keys).is_some_and(|s| s.mastered(t)))
            .map(|p| p.frequency).sum::<f64>() / total
    }

    /// 이미 숙달한 패턴은 다시 미달하더라도 최초 순회에서는 건너뜁니다.
    pub fn initial_progress(&self, completed: &BTreeSet<String>) -> (usize, usize) {
        (self.active_patterns().iter().filter(|p| completed.contains(&p.keys)).count(), self.active_count)
    }

    pub fn refresh_initial(&self, completed: &mut BTreeSet<String>, stats: &HashMap<String, TrigramStats>, t: Targets) {
        for p in self.active_patterns() {
            if !completed.contains(&p.keys) && stats.get(&p.keys).is_some_and(|s| s.mastered(t)) {
                completed.insert(p.keys.clone());
            }
        }
    }

    pub fn training_focus(&self, completed: &BTreeSet<String>, stats: &HashMap<String, TrigramStats>, t: Targets) -> Vec<String> {
        // patterns는 이미 말뭉치 빈도 내림차순으로 정렬되어 있습니다.
        if let Some(p) = self.active_patterns().iter().find(|p| !completed.contains(&p.keys)) {
            return vec![p.keys.clone()];
        }
        self.focus(stats, t)
    }

    pub fn focus(&self, stats: &HashMap<String, TrigramStats>, t: Targets) -> Vec<String> {
        let mut ranked: Vec<_> = self.active_patterns().iter().filter_map(|p| {
            let deficit = 1.0 - stats.get(&p.keys).map_or(0.0, |s| s.progress(t));
            (deficit > 0.0).then_some((p, p.frequency.sqrt() * deficit))
        }).collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.keys.cmp(&b.0.keys)));
        ranked.into_iter().take(FOCUS_COUNT).map(|(p, _)| p.keys.clone()).collect()
    }

    pub fn pattern_keys(&self) -> impl Iterator<Item = &str> {
        self.active_patterns().iter().map(|p| p.keys.as_str())
    }

    /// 90% 확률로 취약 패턴 단어, 나머지는 사전 단어.
    pub fn build_line(
        &self,
        rng: &mut impl Rng,
        words: &WordList,
        focus: &[String],
        max_width: usize,
    ) -> Vec<Item> {
        let pools: Vec<_> = focus.iter().filter_map(|k| {
            self.active_patterns().iter().find(|p| &p.keys == k).map(|p| p.words.as_slice())
        }).collect();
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
            let choice = if !pools.is_empty() && rng.random_bool(FOCUS_SHARE) {
                let i = rng.random_range(0..pools.len());
                pick(rng, pools[i])
            } else {
                None
            };
            let Some(i) = choice.or_else(|| pick(rng, &self.general)) else { break };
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
    fn selects_smallest_frequency_prefix_covering_eighty_percent() {
        let words = WordList::from_sources(Lang::En, &[("the ing and xyz", 1.0)]);
        let ngrams = Ngrams { letters: HashMap::new(), trigrams: vec![
            (['a', 'n', 'd'], 20.0), (['i', 'n', 'g'], 30.0),
            (['t', 'h', 'e'], 50.0), ([' ', 't', 'h'], 1000.0),
            (['x', 'y', 'z'], 1000.0), (['a', 'b', 'c'], 1000.0),
        ]};
        // Spaces, locked keys and patterns absent from the dictionary are excluded.
        let order: Vec<_> = "theingadbc".chars().collect();
        let mut trainer = Trainer::new(&words, &order, &ngrams);
        assert_eq!(trainer.pattern_keys().collect::<Vec<_>>(), vec!["the"]);
        assert!(trainer.tracks("the"));
        assert!(trainer.tracks("ing")); // Not active yet, but already tracked.
        assert!(!trainer.tracks("and"));
        assert!(!trainer.tracks("xyz"));
        assert!(!trainer.tracks(" th"));
        trainer.set_coverage(55);
        assert_eq!(trainer.pattern_keys().collect::<Vec<_>>(), vec!["the", "ing"]);
        trainer.set_coverage(MAX_COVERAGE);
        assert_eq!(trainer.pattern_keys().collect::<Vec<_>>(), vec!["the", "ing"]);
        assert_eq!(normalize_coverage(0), 30);
        assert_eq!(next_coverage(START_COVERAGE), 35);
        assert_eq!(next_coverage(75), 80);
        assert_eq!(next_coverage(80), 80);

        // Include the pattern that crosses the threshold, but no extra rare keys.
        let ngrams = Ngrams { letters: HashMap::new(), trigrams: vec![
            (['t', 'h', 'e'], 79.0), (['i', 'n', 'g'], 11.0),
            (['a', 'n', 'd'], 10.0),
        ]};
        let mut trainer = Trainer::new(&words, &order, &ngrams);
        trainer.set_coverage(MAX_COVERAGE);
        assert_eq!(trainer.pattern_keys().collect::<Vec<_>>(), vec!["the", "ing"]);

        let empty = Trainer::new(&words, &[], &ngrams);
        assert_eq!(empty.pattern_keys().count(), 0);
    }

    #[test]
    fn initial_training_follows_frequency_then_switches_to_adaptive() {
        let words = WordList::from_sources(Lang::En, &[("the other their thing bring", 1.0)]);
        let ngrams = Ngrams { letters: HashMap::new(), trigrams: vec![
            (['i', 'n', 'g'], 50.0), (['t', 'h', 'e'], 100.0),
        ]};
        let mut trainer = Trainer::new(&words, &"theoringb".chars().collect::<Vec<_>>(), &ngrams);
        trainer.set_coverage(MAX_COVERAGE);
        let t = Targets { wpm: 60.0, accuracy: 0.9 };
        let mut stats = HashMap::new();
        let mut completed = BTreeSet::new();
        let mut almost = TrigramStats::default();
        for _ in 0..MIN_SAMPLES - 1 {
            almost.record(TrigramSample { ms: Some(300), clean: true });
        }
        stats.insert("the".into(), almost);
        trainer.refresh_initial(&mut completed, &stats, t);
        assert_eq!(trainer.training_focus(&completed, &stats, t), vec!["the".to_string()]);
        stats.get_mut("the").unwrap().record(TrigramSample { ms: Some(300), clean: true });
        trainer.refresh_initial(&mut completed, &stats, t);
        assert_eq!(trainer.initial_progress(&completed), (1, 2));
        // A previously passed pattern becoming weak must not interrupt the first pass.
        stats.remove("the");
        assert_eq!(trainer.training_focus(&completed, &stats, t), vec!["ing".to_string()]);
        let mut mastered = TrigramStats::default();
        for _ in 0..MIN_SAMPLES {
            mastered.record(TrigramSample { ms: Some(300), clean: true });
        }
        stats.insert("ing".into(), mastered);
        trainer.refresh_initial(&mut completed, &stats, t);
        assert_eq!(trainer.initial_progress(&completed), (2, 2));
        assert_eq!(trainer.training_focus(&completed, &stats, t), trainer.focus(&stats, t));
        assert_eq!(trainer.training_focus(&completed, &stats, t), vec!["the".to_string()]);
    }

    #[test]
    fn ignores_spaces_and_unavailable_patterns_and_prefers_weak_ones() {
        let words = WordList::from_sources(Lang::En, &[("the other their thing bring", 1.0)]);
        let ngrams = Ngrams { letters: HashMap::new(), trigrams: vec![
            ([' ', 't', 'h'], 1000.0), (['t', 'h', 'e'], 100.0),
            (['i', 'n', 'g'], 50.0), (['x', 'y', 'z'], 500.0),
        ]};
        let mut trainer = Trainer::new(&words, &"theoringb".chars().collect::<Vec<_>>(), &ngrams);
        trainer.set_coverage(MAX_COVERAGE);
        let t = Targets { wpm: 60.0, accuracy: 0.9 };
        let mut stats = HashMap::new();
        assert_eq!(trainer.focus(&stats, t), vec!["the".to_string(), "ing".to_string()]);
        assert_eq!(trainer.mastery(&stats, t), 0.0);
        let mut s = TrigramStats::default();
        for _ in 0..MIN_SAMPLES {
            s.record(TrigramSample { ms: Some(300), clean: true });
        }
        stats.insert("the".to_string(), s);
        assert_eq!(trainer.focus(&stats, t), vec!["ing".to_string()]);
        assert!((trainer.mastery(&stats, t) - 2.0 / 3.0).abs() < 1e-9);
        let mut rng = StdRng::seed_from_u64(4);
        let line = trainer.build_line(&mut rng, &words, &["ing".to_string()], 40);
        assert!(!line.is_empty());
        assert!(line.iter().all(|w| w.real));
        assert!(line.iter().map(|w| display_width(&w.text)).sum::<usize>() + line.len() - 1 <= 40);
    }
}
