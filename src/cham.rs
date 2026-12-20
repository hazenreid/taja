//! Mirrored and optimized 참신세벌식 v18 for the 44-key Atreus in hazenreid/keeb.
//! These are raw US-QWERTY POSITION identifiers, not the English layout letters.
//! Space remains at physical L; ㅅ is at physical S, and ㅠ/ㅆ at C. No Shift is needed for
//! modern syllables; choose one supported low-repeat spelling for each jamo.
use crate::hangul;

pub const CHO_KEYS: [&str; 19] = [
    "d", "fd", "v", "e", "fe", "w", "r", "a", "fa", "s", "fs", "f", "x", "ds", "t",
    ",", "q", "b", "g",
];
pub const JUNG_KEYS: [&str; 21] = [
    "j", ".", ",", "p", "y", "o", "m", "/", "h", "wj", "w.", "wk", ";", "u",
    "zy", "zo", "zk", "c", "n", "i", "k",
];
pub const JONG_KEYS: [&str; 28] = [
    "", "o", "o;", "op", ".", ".y", ".n", "j", "i", "io", "i;", "i/", "ip", "iu",
    "ih", "in", ";", "/", "/p", "p", "c", "k", "y", "m", "o/", "u", "h", "n",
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
/// left-hand ㅗ/ㅜ and the v18 convenience coda ㄱ+ㅁ=ㄲ, ㄱ+ㅂ=ㅋ.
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
            "w" => 8, // auxiliary ㅗ
            "z" => 13, // auxiliary ㅜ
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
        'c' => "ㅠ/ㅆ", 'i' => "ㅢ/ㄹ", 'o' => "ㅔ/ㄱ", 'u' => "ㅜ/ㅌ", 'm' => "ㅕ/ㅊ",
        ';' => "ㅛ/ㅁ", '.' => "ㅐ/ㄴ", 'k' => "ㅣ/ㅇ", 'j' => "ㅏ/ㄷ", 'h' => "ㅗ/ㅍ",
        '/' => "ㅖ/ㅂ", 'p' => "ㅒ/ㅅ", 'n' => "ㅡ/ㅎ", 'y' => "ㅓ/ㅈ", ',' => "ㅑ/ㅋ",
        't' => "ㅊ", 'r' => "ㅁ", 'e' => "ㄷ", 'w' => "ㄹ/ㅗ", 'q' => "ㅌ",
        'g' => "ㅎ", 'f' => "ㅇ", 'd' => "ㄱ", 'a' => "ㅂ",
        'x' => "ㅈ", 'v' => "ㄴ", 's' => "ㅅ", 'z' => "./ㅜ", 'b' => "ㅍ",
        ' ' => "Space",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_words() {
        assert_eq!(word_keys("학교").as_deref(), Some("gjod;"));
        assert_eq!(word_keys("과일").as_deref(), Some("dwjfki"));
        assert_eq!(word_keys("까").as_deref(), Some("fdj"));
        assert_eq!(word_keys("있어").as_deref(), Some("fkcfy"));
        assert_eq!(word_keys("깎").as_deref(), Some("fdjo;"));
        assert_eq!(word_keys("부").as_deref(), Some("au"));
        assert_eq!(word_keys("사").as_deref(), Some("sj"));
        assert_eq!(word_keys("워").as_deref(), Some("fzy"));
        assert_eq!(word_keys("파").as_deref(), Some("bj"));
    }

    #[test]
    fn mirrored_roles_and_fixed_positions() {
        assert_eq!(key_label('s'), Some("ㅅ"));
        assert_eq!(key_label('c'), Some("ㅠ/ㅆ"));
        assert_eq!(key_label(' '), Some("Space"));
        assert_eq!(key_label('l'), None);
        assert_eq!(key_label('z'), Some("./ㅜ"));
        assert_eq!(key_label('.'), Some("ㅐ/ㄴ"));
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
