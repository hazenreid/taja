//! 연습할 한 줄: 누를 키 순서와, 화면에 보여줄 글자 단위(영어 글자, 한글 음절, 띄어쓰기).

use crate::layout::Layout;
use crate::words::Lang;
use crate::words::line::Item;

/// 화면 글자 하나와 그 글자를 치는 키의 범위 `[start, end)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub ch: char,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    lang: Lang,
    pub keys: Vec<char>,
    pub units: Vec<Unit>,
}

impl Target {
    #[cfg(test)]
    pub fn from_items(items: &[Item]) -> Self {
        let lang = if items.iter().any(|i| i.text.chars().any(crate::hangul::is_syllable)) {
            Lang::Ko
        } else {
            Lang::En
        };
        Self::from_items_for(lang, items)
    }

    pub fn from_items_for(lang: Lang, items: &[Item]) -> Self {
        let mut t = Target { lang, ..Target::default() };
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                t.push(' ', " ");
            }
            let mut keys = item.keys.as_str();
            for ch in item.text.chars() {
                let n = lang.syllable_keys(ch).map_or(1, |k| k.chars().count());
                let split = keys.char_indices().nth(n).map_or(keys.len(), |(i, _)| i);
                let (head, rest) = keys.split_at(split);
                t.push(ch, head);
                keys = rest;
            }
        }
        t
    }

    fn push(&mut self, ch: char, keys: &str) {
        let start = self.keys.len();
        self.keys.extend(keys.chars());
        self.units.push(Unit {
            ch,
            start,
            end: self.keys.len(),
        });
    }

    #[cfg(test)]
    pub fn width(&self) -> usize {
        self.units.iter().map(|u| crate::words::char_width(u.ch)).sum()
    }

    /// Whether this keystroke belongs to a Hangul syllable, not literal ASCII.
    pub fn is_hangul_at(&self, pos: usize) -> bool {
        self.lang == Lang::Ko && self.units.iter().any(|unit| {
            unit.start <= pos && pos < unit.end && crate::hangul::is_syllable(unit.ch)
        })
    }

    /// Keep lesson targets and statistics in native two-set keys. Only map
    /// incoming English-layer characters when practicing a Hangul syllable.
    pub fn input_key(&self, layout: &Layout, pos: usize, key: char) -> char {
        if self.is_hangul_at(pos) {
            layout.map_atreus_english_key(key)
        } else {
            key
        }
    }

    /// 키를 `pos`개 쳤을 때 이 글자가 어떻게 보이는지. 아직 시작 전이면 None.
    pub fn typed_form(&self, unit: &Unit, pos: usize) -> Option<char> {
        if pos <= unit.start {
            return None;
        }
        if pos >= unit.end {
            return Some(unit.ch);
        }
        self.lang.partial(unit.ch, pos - unit.start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(text: &str, keys: &str) -> Item {
        Item {
            text: text.into(),
            keys: keys.into(),
            real: true,
        }
    }

    #[test]
    fn optimized_korean_remaps_hangul_but_not_literal_ascii() {
        let layout = Layout::atreus_ko();
        let t = Target::from_items_for(Lang::Ko, &[item("하까 A,", "gkRk A,")]);
        let typed: String = "riTi A,".chars().enumerate()
            .map(|(pos, key)| t.input_key(&layout, pos, key))
            .collect();
        assert_eq!(typed, "gkRk A,");
        assert_eq!(t.input_key(&Layout::qwerty(), 0, 'g'), 'g');
        let english = Target::from_items_for(Lang::En, &[item("ri", "ri")]);
        assert_eq!(english.input_key(&layout, 0, 'r'), 'r');
    }

    #[test]
    fn english_units_are_letters() {
        let t = Target::from_items(&[item("ask", "ask"), item("dad", "dad")]);
        assert_eq!(t.keys.iter().collect::<String>(), "ask dad");
        assert_eq!(t.units.len(), 7);
        assert_eq!(t.width(), 7);
    }

    #[test]
    fn korean_units_use_shift_and_compound_vowels() {
        let t = Target::from_items_for(Lang::Ko, &[item("까워", "Rkdnj"), item("사", "tk")]);
        assert_eq!(t.keys.iter().collect::<String>(), "Rkdnj tk");
        assert_eq!((t.units[1].start, t.units[1].end), (2, 5));
        assert_eq!(t.typed_form(&t.units[0], 1), Some('ㄲ'));
        assert_eq!(t.typed_form(&t.units[1], 4), Some('우'));
        assert_eq!(t.typed_form(&t.units[1], 5), Some('워'));
        assert_eq!(t.typed_form(&t.units[3], 7), Some('ㅅ'));
    }

    #[test]
    fn korean_units_are_syllables() {
        let t = Target::from_items(&[item("학교", "gkrry"), item("과일", "rhkdlf")]);
        assert_eq!(t.keys.iter().collect::<String>(), "gkrry rhkdlf");
        let chars: String = t.units.iter().map(|u| u.ch).collect();
        assert_eq!(chars, "학교 과일");
        assert_eq!((t.units[0].start, t.units[0].end), (0, 3));
        assert_eq!((t.units[3].start, t.units[3].end), (6, 9));
        assert_eq!(t.width(), 9);
        // '과'를 두 키(r h)까지 치면 '고'로 보입니다.
        assert_eq!(t.typed_form(&t.units[3], 8), Some('고'));
        assert_eq!(t.typed_form(&t.units[3], 6), None);
        assert_eq!(t.typed_form(&t.units[0], 5), Some('학'));
    }
}
