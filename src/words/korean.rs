//! 한글 가짜 단어 생성기: 열린 키로 만들 수 있는 올바른 음절을 이어 붙입니다.

use rand::Rng;

use super::{Lang, generator::pick_weighted};
use crate::hangul::{self, Parts};

/// 음절 수별 확률 (1, 2, 3음절).
const SYLLABLE_COUNTS: [(usize, f64); 3] = [(1, 1.0), (2, 3.0), (3, 2.0)];
/// 받침을 붙일 확률.
const JONG_RATE: f64 = 0.35;
/// 가짜 단어에 쓰는 받침 번호: ㄱ ㄴ ㄹ ㅁ ㅂ ㅅ ㅆ ㅇ (겹받침이나 드문 받침은 어색해서 뺌).
const COMMON_JONG: [usize; 8] = [1, 4, 8, 16, 17, 19, 20, 21];
/// 가짜 단어로 우연히 만들어지면 안 되는 글자 조합.
const BLOCKED: [&str; 8] = ["씨발", "시발", "개새", "새끼", "좆", "병신", "지랄", "섹스"];

/// (화면 글자, 누를 키). 자음이나 모음이 하나도 안 열렸으면 None.
pub fn generate(lang: Lang, rng: &mut impl Rng, allowed: &[char], focus: Option<char>) -> Option<(String, String)> {
    let parts = lang.parts(allowed);
    if parts.cho.is_empty() || parts.jung.is_empty() {
        return None;
    }
    let focus = focus.filter(|f| allowed.contains(f));
    for _ in 0..60 {
        let text = random_word(lang, rng, &parts);
        if BLOCKED.iter().any(|b| text.contains(b)) {
            continue;
        }
        let keys = lang.keys_of(&text)?;
        if focus.is_none_or(|f| keys.contains(f)) {
            return Some((text, keys));
        }
    }
    // 60번 안에 집중 키가 안 나오면, 집중 키로 음절을 직접 만듭니다.
    match focus {
        Some(f) => with_key(lang, rng, &parts, f),
        None => {
            let text = random_word(lang, rng, &parts);
            lang.keys_of(&text).map(|keys| (text, keys))
        }
    }
}

/// Find a constructible syllable containing the focus key in any role,
/// including a two-key initial/final or right-hand compound vowel.
fn with_key(lang: Lang, rng: &mut impl Rng, p: &Parts, key: char) -> Option<(String, String)> {
    let (cho, jung, jong) = lang.hangul_tables();
    let pick = |rng: &mut _, v: &[usize]| v[rand::Rng::random_range(rng, 0..v.len())];
    let c: Vec<_> = p.cho.iter().copied().filter(|&i| cho[i].contains(key)).collect();
    let v: Vec<_> = p.jung.iter().copied().filter(|&i| jung[i].contains(key)).collect();
    let f: Vec<_> = p.jong.iter().copied().filter(|&i| jong[i].contains(key)).collect();
    let syllable = if !c.is_empty() {
        hangul::make_syllable(pick(rng, &c), pick(rng, &p.jung), 0)
    } else if !v.is_empty() {
        hangul::make_syllable(pick(rng, &p.cho), pick(rng, &v), 0)
    } else if !f.is_empty() {
        hangul::make_syllable(pick(rng, &p.cho), pick(rng, &p.jung), pick(rng, &f))
    } else {
        return None;
    };
    let text = syllable.to_string();
    lang.keys_of(&text).map(|keys| (text, keys))
}

fn random_word(lang: Lang, rng: &mut impl Rng, p: &Parts) -> String {
    let (_, vowel_keys, _) = lang.hangul_tables();
    let n = pick_weighted(rng, &SYLLABLE_COUNTS).unwrap_or(2);
    (0..n)
        .map(|_| {
            let cho = p.cho[rng.random_range(0..p.cho.len())];
            // 겹모음(ㅘ ㅚ …)은 가짜 단어에서 어색해서 홑모음만 씀.
            let simple: Vec<usize> = p
                .jung
                .iter()
                .copied()
                .filter(|&j| vowel_keys[j].len() == 1)
                .collect();
            let jungs = if simple.is_empty() { &p.jung } else { &simple };
            let jung = jungs[rng.random_range(0..jungs.len())];
            let jongs: Vec<usize> = p
                .jong
                .iter()
                .copied()
                .filter(|j| COMMON_JONG.contains(j))
                .collect();
            let jong = if !jongs.is_empty() && rng.random_bool(JONG_RATE) {
                jongs[rng.random_range(0..jongs.len())]
            } else {
                0
            };
            hangul::make_syllable(cho, jung, jong)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    #[test]
    fn uses_only_allowed_keys() {
        let mut rng = StdRng::seed_from_u64(1);
        let allowed = ['f', 'j', 'd', 'k', 's', 'l'];
        for _ in 0..500 {
            let (text, keys) = generate(Lang::Ko, &mut rng, &allowed, Some('s')).unwrap();
            assert!(text.chars().all(hangul::is_syllable), "{text}");
            assert!(keys.chars().all(|k| allowed.contains(&k)), "{text} {keys}");
            assert!(keys.contains('s'), "{text} {keys}");
        }
    }

    #[test]
    fn cham_practices_mirrored_auxiliary_and_consonant_positions() {
        let mut rng = StdRng::seed_from_u64(3);
        let allowed = ['f', 'd', 'j', 'y', 'z', 's', 'a', 'b'];
        for focus in ['z', 's', 'a', 'b'] {
            for _ in 0..10 {
                let (text, keys) = generate(Lang::Cham, &mut rng, &allowed, Some(focus)).unwrap();
                assert_eq!(Lang::Cham.keys_of(&text).as_deref(), Some(keys.as_str()));
                assert!(keys.contains(focus));
                assert!(keys.chars().all(|k| allowed.contains(&k)));
            }
        }
    }

    #[test]
    fn needs_consonant_and_vowel() {
        let mut rng = StdRng::seed_from_u64(2);
        assert!(generate(Lang::Ko, &mut rng, &['k', 'j'], None).is_none());
        assert!(generate(Lang::Ko, &mut rng, &['r', 's'], None).is_none());
    }
}
