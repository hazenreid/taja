//! 한 줄 연습. 틀린 키를 누르면 맞는 키를 칠 때까지 커서가 멈춥니다.

use std::time::{Duration, Instant};

use crate::progress::Sample;
use crate::trigram::TrigramSample;

/// 이보다 오래 쉬고 친 키는 속도 측정에서 뺍니다.
const PAUSE: Duration = Duration::from_millis(2000);

pub struct Lesson {
    pub text: Vec<char>,
    pub pos: usize,
    /// 자리마다 틀린 적이 있는지.
    pub had_error: Vec<bool>,
    intervals: Vec<Option<u32>>,
    started: Option<Instant>,
    last_hit: Option<Instant>,
    finished: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// 맞게 쳤음. `ch`는 친 글자, `prev`는 바로 앞 글자 (줄 첫 글자면 공백 = 단어 시작).
    Correct {
        ch: char,
        prev: char,
        sample: Sample,
    },
    Wrong,
    /// 이미 끝난 줄.
    Ignored,
}

impl Lesson {
    pub fn new(text: &str) -> Self {
        let text: Vec<char> = text.chars().collect();
        let n = text.len();
        Lesson {
            text,
            pos: 0,
            had_error: vec![false; n],
            intervals: vec![None; n],
            started: None,
            last_hit: None,
            finished: None,
        }
    }

    pub fn is_done(&self) -> bool {
        self.pos >= self.text.len()
    }

    /// 지금 쳐야 하는 글자.
    pub fn current(&self) -> Option<char> {
        self.text.get(self.pos).copied()
    }

    /// 지금 자리에서 틀린 키를 눌러 멈춰 있는지.
    pub fn is_blocked(&self) -> bool {
        !self.is_done() && self.had_error[self.pos]
    }

    /// 머뭇거림 힌트를 띄울 시각: 바로 앞 키를 맞게 친 뒤 `delay`가 지났을 때.
    /// 줄 첫 키(줄 사이에 쉬는 시간), 띄어쓰기, 이미 틀린 자리에는 없습니다.
    pub fn hint_deadline(&self, delay: Duration) -> Option<Instant> {
        let target = self.current()?;
        if target == ' ' || self.had_error[self.pos] {
            return None;
        }
        self.last_hit.map(|t| t + delay)
    }

    /// 힌트 시각이 지났으면 지금 자리를 틀린 것으로 표시합니다 (틀린 키를 누른 것과 같음:
    /// 커서가 빨개지고 칠 키가 화면 키보드에 보이며, 한 번에 맞힌 것으로 치지 않음).
    pub fn mark_stuck(&mut self, now: Instant, delay: Duration) -> bool {
        match self.hint_deadline(delay) {
            Some(t) if now >= t => {
                self.had_error[self.pos] = true;
                true
            }
            _ => false,
        }
    }

    pub fn type_char(&mut self, c: char, now: Instant) -> Outcome {
        let Some(target) = self.current() else {
            return Outcome::Ignored;
        };
        self.started.get_or_insert(now);
        if c != target {
            self.had_error[self.pos] = true;
            return Outcome::Wrong;
        }
        let ms = self
            .last_hit
            .map(|t| now.saturating_duration_since(t))
            .filter(|d| *d <= PAUSE)
            .map(|d| d.as_millis() as u32);
        let prev = if self.pos == 0 {
            ' '
        } else {
            self.text[self.pos - 1]
        };
        let sample = Sample {
            ms,
            clean: !self.had_error[self.pos],
            word_start: prev == ' ',
        };
        self.intervals[self.pos] = ms;
        self.last_hit = Some(now);
        self.pos += 1;
        if self.is_done() {
            self.finished = Some(now);
        }
        Outcome::Correct {
            ch: target,
            prev,
            sample,
        }
    }

    /// 방금 완성한 단어 내부 트라이그램. 공백과 줄 경계는 포함하지 않습니다.
    pub fn trigram_sample(&self) -> Option<(String, TrigramSample)> {
        let start = self.pos.checked_sub(3)?;
        let keys = &self.text[start..self.pos];
        if keys.iter().any(|c| c.is_whitespace()) {
            return None;
        }
        let ms = self.intervals[start + 1].zip(self.intervals[start + 2])
            .map(|(a, b)| a + b);
        let clean = !self.had_error[start..self.pos].iter().any(|&e| e);
        Some((keys.iter().collect(), TrigramSample { ms, clean }))
    }

    /// 첫 키부터 지금(또는 끝난 시점)까지의 WPM.
    pub fn wpm(&self, now: Instant) -> Option<f64> {
        let start = self.started?;
        let end = self.finished.unwrap_or(now);
        let secs = end.saturating_duration_since(start).as_secs_f64();
        // 첫 글자는 시작 시점이라 간격이 없으므로 하나 뺍니다.
        let typed = self.pos.saturating_sub(1);
        (secs > 0.5 && typed > 0).then(|| typed as f64 / 5.0 / (secs / 60.0))
    }

    /// 친 자리 중 한 번에 맞힌 비율.
    pub fn accuracy(&self) -> Option<f64> {
        let typed = self.pos + self.is_blocked() as usize;
        if typed == 0 {
            return None;
        }
        let errors = self.had_error[..typed].iter().filter(|&&e| e).count();
        Some(1.0 - errors as f64 / typed as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_key_blocks_until_correct() {
        let t0 = Instant::now();
        let mut l = Lesson::new("ab");
        assert!(matches!(l.type_char('a', t0), Outcome::Correct { ch: 'a', .. }));
        assert_eq!(l.type_char('x', t0 + Duration::from_millis(100)), Outcome::Wrong);
        assert!(l.is_blocked());
        assert_eq!(l.pos, 1);
        let out = l.type_char('b', t0 + Duration::from_millis(300));
        assert_eq!(
            out,
            Outcome::Correct {
                ch: 'b',
                prev: 'a',
                sample: Sample {
                    ms: Some(300),
                    clean: false,
                    word_start: false,
                }
            }
        );
        assert!(l.is_done());
        assert_eq!(l.type_char('b', t0), Outcome::Ignored);
        assert_eq!(l.accuracy(), Some(0.5));
    }

    #[test]
    fn first_key_and_long_pause_have_no_time() {
        let t0 = Instant::now();
        let mut l = Lesson::new("abc");
        let Outcome::Correct { sample, .. } = l.type_char('a', t0) else {
            panic!()
        };
        assert_eq!(
            sample,
            Sample {
                ms: None,
                clean: true,
                word_start: true,
            }
        );
        let Outcome::Correct { sample, .. } = l.type_char('b', t0 + Duration::from_secs(5)) else {
            panic!()
        };
        assert_eq!(sample.ms, None);
    }

    #[test]
    fn marks_word_starts() {
        let t0 = Instant::now();
        let mut l = Lesson::new("ab cd");
        let starts: Vec<bool> = "ab cd"
            .chars()
            .map(|c| match l.type_char(c, t0) {
                Outcome::Correct { sample, .. } => sample.word_start,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(starts, [true, false, false, true, false]);
    }

    #[test]
    fn hesitating_mid_line_marks_the_key_as_missed() {
        let t0 = Instant::now();
        let delay = Duration::from_millis(1500);
        let mut l = Lesson::new("ab c");
        // 줄 첫 키는 시간을 재지 않음 (줄 사이에 쉬어도 됨).
        assert_eq!(l.hint_deadline(delay), None);
        assert!(!l.mark_stuck(t0 + Duration::from_secs(10), delay));
        l.type_char('a', t0);
        assert_eq!(l.hint_deadline(delay), Some(t0 + delay));
        assert!(!l.mark_stuck(t0 + Duration::from_millis(1400), delay));
        assert!(!l.is_blocked());
        assert!(l.mark_stuck(t0 + delay, delay));
        assert!(l.is_blocked());
        // 이미 틀린 자리라 더 표시할 것 없음.
        assert_eq!(l.hint_deadline(delay), None);
        let Outcome::Correct { sample, .. } = l.type_char('b', t0 + Duration::from_secs(2)) else {
            panic!()
        };
        assert!(!sample.clean);
        // 띄어쓰기에서는 힌트 없음.
        assert_eq!(l.hint_deadline(delay), None);
        assert!(!l.mark_stuck(t0 + Duration::from_secs(10), delay));
        l.type_char(' ', t0 + Duration::from_secs(10));
        assert_eq!(l.hint_deadline(delay), Some(t0 + Duration::from_secs(10) + delay));
    }

    #[test]
    fn trigram_uses_actual_intervals_and_never_crosses_spaces() {
        let t = Instant::now();
        let mut l = Lesson::new("the ing");
        for (i, c) in "the ".chars().enumerate() {
            l.type_char(c, t + Duration::from_millis(150 * i as u64));
            if i == 2 {
                let (keys, sample) = l.trigram_sample().unwrap();
                assert_eq!(keys, "the");
                assert_eq!(sample, TrigramSample { ms: Some(300), clean: true });
            } else {
                assert!(l.trigram_sample().is_none());
            }
        }
        l.type_char('i', t + Duration::from_millis(600));
        l.type_char('x', t + Duration::from_millis(700));
        l.type_char('n', t + Duration::from_millis(750));
        l.type_char('g', t + Duration::from_millis(900));
        let (keys, sample) = l.trigram_sample().unwrap();
        assert_eq!(keys, "ing");
        assert_eq!(sample, TrigramSample { ms: Some(300), clean: false });
    }

    #[test]
    fn wpm_of_line() {
        let t0 = Instant::now();
        let mut l = Lesson::new("aaaaaa");
        for i in 0..6 {
            l.type_char('a', t0 + Duration::from_millis(240 * i));
        }
        // 240ms 간격 = 50 WPM
        let w = l.wpm(t0 + Duration::from_secs(100)).unwrap();
        assert!((w - 50.0).abs() < 0.01, "{w}");
    }
}
