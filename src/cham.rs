//! 참신세벌식 v18 adapted to the 44-key Atreus in hazenreid/keeb.
//! These are raw US-QWERTY POSITION identifiers, not the English layout letters.
//! Space remains at physical L; ㅅ moves to comma. No Shift is needed for
//! modern syllables; choose one supported low-repeat spelling for each jamo.
use crate::hangul;

pub const CHO_KEYS: [&str; 19] = [
    "k", "jk", "m", "i", "ji", "o", "u", ";", "j;", ",", "j,", "j", "n", "k,", "y",
    "b", "p", "/", "h",
];
pub const JUNG_KEYS: [&str; 21] = [
    "f", "s", "b", "x", "v", "e", "t", "z", "g", "of", "os", "od", "a", "r",
    ".v", ".e", ".d", "q", "c", "w", "d",
];
pub const JONG_KEYS: [&str; 28] = [
    "", "e", "ea", "ex", "s", "sv", "sc", "f", "w", "we", "wa", "wz", "wx", "wr",
    "wg", "wc", "a", "z", "zx", "x", "q", "d", "v", "t", "ez", "r", "g", "c",
];

const CHO_JAMO: [char; 19] = [
    'ㄱ', 'ㄲ', 'ㄴ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ',
    'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ',
];

pub fn syllable_keys(c: char) -> Option<String> {
    let (cho, jung, jong) = hangul::split(c)?;
    Some(format!("{}{}{}", CHO_KEYS[cho], JUNG_KEYS[jung], JONG_KEYS[jong]))
}

pub fn word_keys(s: &str) -> Option<String> {
    s.chars().map(syllable_keys).collect()
}

/// The rendering is based on the physical keys already accepted by the lesson.
/// It mirrors the canonical composer, including a two-key initial, the auxiliary
/// right-hand ㅗ/ㅜ and the v18 convenience coda ㄱ+ㅁ=ㄲ, ㄱ+ㅂ=ㅋ.
pub fn partial(c: char, typed: usize) -> Option<char> {
    let (cho, jung, jong) = hangul::split(c)?;
    let a = CHO_KEYS[cho];
    let v = JUNG_KEYS[jung];
    let f = JONG_KEYS[jong];
    if typed == 0 { return None; }
    if typed <= a.len() {
        let i = CHO_KEYS.iter().position(|s| *s == &a[..typed])?;
        return Some(CHO_JAMO[i]);
    }
    if typed <= a.len() + v.len() {
        let prefix = &v[..typed - a.len()];
        let i = match prefix {
            "o" => 8, // auxiliary ㅗ
            "." => 13, // auxiliary ㅜ
            _ => JUNG_KEYS.iter().position(|s| *s == prefix)?,
        };
        return Some(hangul::make_syllable(cho, i, 0));
    }
    let prefix = &f[..(typed - a.len() - v.len()).min(f.len())];
    let i = JONG_KEYS.iter().position(|s| *s == prefix)?;
    Some(hangul::make_syllable(cho, jung, i))
}

pub fn key_label(key: char) -> Option<&'static str> {
    Some(match key {
        'q' => "ㅠ/ㅆ", 'w' => "ㅢ/ㄹ", 'e' => "ㅔ/ㄱ", 'r' => "ㅜ/ㅌ", 't' => "ㅕ/ㅊ",
        'a' => "ㅛ/ㅁ", 's' => "ㅐ/ㄴ", 'd' => "ㅣ/ㅇ", 'f' => "ㅏ/ㄷ", 'g' => "ㅗ/ㅍ",
        'z' => "ㅖ/ㅂ", 'x' => "ㅒ/ㅅ", 'c' => "ㅡ/ㅎ", 'v' => "ㅓ/ㅈ", 'b' => "ㅑ/ㅋ",
        'y' => "ㅊ", 'u' => "ㅁ", 'i' => "ㄷ", 'o' => "ㄹ/ㅗ", 'p' => "ㅌ",
        'h' => "ㅎ", 'j' => "ㅇ", 'k' => "ㄱ", ';' => "ㅂ",
        'n' => "ㅈ", 'm' => "ㄴ", ',' => "ㅅ", '.' => "./ㅜ", '/' => "ㅍ",
        ' ' => "Space",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_words() {
        assert_eq!(word_keys("학교").as_deref(), Some("hfeka"));
        assert_eq!(word_keys("과일").as_deref(), Some("kofjdw"));
        assert_eq!(word_keys("까").as_deref(), Some("jkf"));
        assert_eq!(word_keys("있어").as_deref(), Some("jdqjv"));
        assert_eq!(word_keys("깎").as_deref(), Some("jkfea"));
        assert_eq!(word_keys("부").as_deref(), Some(";r"));
        assert_eq!(word_keys("사").as_deref(), Some(",f"));
        assert_eq!(word_keys("워").as_deref(), Some("j.v"));
        assert_eq!(word_keys("파").as_deref(), Some("/f"));
    }

    #[test]
    fn every_syllable_has_a_complete_partial_path() {
        for code in 0xAC00..=0xD7A3 {
            let c = char::from_u32(code).unwrap();
            let keys = syllable_keys(c).unwrap();
            assert_eq!(partial(c, keys.len()), Some(c), "{c}");
            for n in 1..keys.len() {
                assert!(partial(c, n).is_some(), "{c} {n}");
            }
        }
        assert_eq!(partial('까', 1), Some('ㅇ'));
        assert_eq!(partial('까', 2), Some('ㄲ'));
        assert_eq!(partial('과', 2), Some('고'));
        assert_eq!(partial('워', 2), Some('우'));
        assert_eq!(partial('깎', 4), Some('깍'));
    }
}
