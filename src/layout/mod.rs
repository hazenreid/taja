//! 10×3 키보드 레이아웃.
//!
//! 레이아웃 파일은 텍스트 3줄이고, 줄마다 글자 10개입니다 (공백은 무시).
//! 기존 단일 레이어 파일은 글자만 읽습니다. BASE/RAISE/LOWER[/ADJUST] 형식은 모든 물리 키를 읽습니다.
//! 손가락, 시작 키, 언락 순서는 모두 위치로부터 자동 계산합니다.

pub mod cost;
pub mod plan;

use std::fmt;
use std::path::Path;

pub const ROWS: usize = 3;
pub const COLS: usize = 10;

const QWERTY: &str = include_str!("../../assets/layouts/qwerty.txt");

/// 빈 칸을 문자열로 보여줄 때 쓰는 글자.
const EMPTY_MARK: char = '.';
/// 내부에서 빈 칸을 나타내는 값 (파일에서 공백은 무시되므로 실제 키와 겹치지 않음).
const BLANK: char = ' ';

/// 레이아웃에 최소한 있어야 하는 영어 글자 수.
const MIN_LETTERS: usize = 5;

pub type Grid = [[char; COLS]; ROWS];

// Non-printing layer keys use distinct internal IDs; serialize the original
// names and render short labels without treating these keys as letters.
const NAMED_KEYS: [(char, &str, &str); 28] = [
    ('\u{e000}', "HOME", "Hom"),
    ('\u{e001}', "PGDN", "PgD"),
    ('\u{e002}', "PGUP", "PgU"),
    ('\u{e003}', "END", "End"),
    ('\u{e004}', "INS", "Ins"),
    ('\u{e005}', "CAPS", "Cap"),
    ('\u{e006}', "DEL", "Del"),
    ('\u{e007}', "MEDIA", "Med"),
    ('\u{e008}', "F1", "F1"),
    ('\u{e009}', "F2", "F2"),
    ('\u{e00a}', "F3", "F3"),
    ('\u{e00b}', "F4", "F4"),
    ('\u{e00c}', "F5", "F5"),
    ('\u{e00d}', "F6", "F6"),
    ('\u{e00e}', "F7", "F7"),
    ('\u{e00f}', "F8", "F8"),
    ('\u{e010}', "F9", "F9"),
    ('\u{e011}', "F10", "F10"),
    ('\u{e012}', "F11", "F11"),
    ('\u{e013}', "F12", "F12"),
    ('\u{e014}', "MUTE", "Mut"),
    ('\u{e015}', "BRID", "Br-"),
    ('\u{e016}', "BRIU", "Br+"),
    ('\u{e017}', "MPLY", "Ply"),
    ('\u{e018}', "MRWD", "Rew"),
    ('\u{e019}', "VOLD", "V-"),
    ('\u{e01a}', "VOLU", "V+"),
    ('\u{e01b}', "MFFD", "Fwd"),
];

pub fn named_key_label(ch: char) -> Option<&'static str> {
    NAMED_KEYS.iter().find(|(id, _, _)| *id == ch).map(|(_, _, label)| *label)
}

fn key_token(ch: char) -> String {
    if ch == BLANK {
        "·".to_owned()
    } else if let Some((_, token, _)) = NAMED_KEYS.iter().find(|(id, _, _)| *id == ch) {
        (*token).to_owned()
    } else {
        ch.to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Base,
    Raise,
    Lower,
    Adjust,
}

impl Layer {
    pub fn name(self) -> &'static str {
        match self {
            Self::Base => "BASE",
            Self::Raise => "RAISE",
            Self::Lower => "LOWER",
            Self::Adjust => "ADJUST",
        }
    }
}

const LAYERS: [Layer; 4] = [Layer::Base, Layer::Raise, Layer::Lower, Layer::Adjust];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub name: String,
    keys: Grid,
    raise: Option<Grid>,
    lower: Option<Grid>,
    adjust: Option<Grid>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    RowCount(usize),
    RowLength {
        row: usize,
        len: usize,
    },
    Duplicate {
        ch: char,
        first: (usize, usize),
        second: (usize, usize),
    },
    TooFewLetters(usize),
    InvalidLayer(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::RowCount(n) => {
                write!(f, "expected {ROWS} rows, found {n}")
            }
            ParseError::RowLength { row, len } => {
                write!(f, "row {}: expected {COLS} keys, found {len}", row + 1)
            }
            ParseError::Duplicate { ch, first, second } => write!(
                f,
                "'{ch}' appears twice (row {} col {}, row {} col {})",
                first.0 + 1,
                first.1 + 1,
                second.0 + 1,
                second.1 + 1
            ),
            ParseError::InvalidLayer(message) => write!(f, "{message}"),
            ParseError::TooFewLetters(n) => {
                write!(f, "only {n} letters (need at least {MIN_LETTERS})")
            }
        }
    }
}

impl std::error::Error for ParseError {}

impl Layout {
    pub fn parse(name: &str, text: &str) -> Result<Self, ParseError> {
        if text.lines().find(|line| !line.trim().is_empty()).is_some_and(|line| line.trim() == "BASE") {
            return Self::parse_layers(name, text);
        }
        let rows: Vec<Vec<char>> = text
            .lines()
            .map(|l| l.chars().filter(|c| !c.is_whitespace()).collect::<Vec<_>>())
            .filter(|r| !r.is_empty())
            .collect();
        if rows.len() != ROWS {
            return Err(ParseError::RowCount(rows.len()));
        }

        let mut keys = [[' '; COLS]; ROWS];
        for (r, row) in rows.iter().enumerate() {
            if row.len() != COLS {
                return Err(ParseError::RowLength {
                    row: r,
                    len: row.len(),
                });
            }
            for (c, &ch) in row.iter().enumerate() {
                let ch = ch.to_ascii_lowercase();
                keys[r][c] = if is_letter(ch) { ch } else { BLANK };
            }
        }

        let layout = Layout {
            name: name.to_string(),
            keys,
            raise: None,
            lower: None,
            adjust: None,
        };
        let positions: Vec<_> = layout.iter().collect();
        for (i, &(r1, c1, a)) in positions.iter().enumerate() {
            if let Some(&(r2, c2, _)) = positions[i + 1..].iter().find(|p| p.2 == a) {
                return Err(ParseError::Duplicate {
                    ch: a,
                    first: (r1, c1),
                    second: (r2, c2),
                });
            }
        }

        let letters = layout.iter().filter(|p| is_letter(p.2)).count();
        if letters < MIN_LETTERS {
            return Err(ParseError::TooFewLetters(letters));
        }
        Ok(layout)
    }

    /// p2anut layers.txt: three or four named layers, three rows of ten space-separated keys each.
    /// Dot is a printable period; middle dot is the only empty slot.
    fn parse_layers(name: &str, text: &str) -> Result<Self, ParseError> {
        let lines: Vec<_> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if !matches!(lines.len(), 12 | 16) {
            return Err(ParseError::InvalidLayer("expected BASE, RAISE, LOWER and optional ADJUST, each with 3 rows".into()));
        }
        let layer_count = lines.len() / 4;
        let mut grids = [[[BLANK; COLS]; ROWS]; LAYERS.len()];
        let mut seen = std::collections::HashMap::new();
        for (i, layer) in LAYERS.into_iter().take(layer_count).enumerate() {
            if lines[i * 4] != layer.name() {
                return Err(ParseError::InvalidLayer(format!("expected {}", layer.name())));
            }
            for r in 0..ROWS {
                let row: Vec<_> = lines[i * 4 + r + 1].split_whitespace().collect();
                if row.len() != COLS {
                    return Err(ParseError::InvalidLayer(format!("{} row {}: expected {COLS} keys, found {}", layer.name(), r + 1, row.len())));
                }
                for (c, token) in row.into_iter().enumerate() {
                    let ch = match token {
                        "·" => BLANK,
                        "␣" => '␣',
                        "LEFT" | "←" => '←',
                        "DOWN" | "↓" => '↓',
                        "UP" | "↑" => '↑',
                        "RIGHT" | "→" => '→',
                        "TAB" | "⇥" => '⇥',
                        "BSPC" | "⌫" => '⌫',
                        "ESC" | "⎋" => '⎋',
                        "ENT" | "↵" => '↵',
                        _ if token.len() == 1 && token.as_bytes()[0].is_ascii_graphic() => {
                            token.as_bytes()[0].to_ascii_lowercase() as char
                        }
                        _ => NAMED_KEYS.iter().find(|(_, name, _)| *name == token)
                            .map(|(id, _, _)| *id)
                            .ok_or_else(|| ParseError::InvalidLayer(format!("{} row {}: unknown key {token}", layer.name(), r + 1)))?,
                    };
                    // The numeric pad repeats five RAISE symbols. Lookup prefers RAISE.
                    if ch != BLANK
                        && let Some(previous) = seen.insert(ch, layer)
                        && !(previous == Layer::Raise && layer == Layer::Lower && "+-*/.".contains(ch))
                    {
                        return Err(ParseError::InvalidLayer(format!("duplicate key {ch} across layers")));
                    }
                    grids[i][r][c] = ch;
                }
            }
        }
        let layout = Self {
            name: name.into(),
            keys: grids[0],
            raise: Some(grids[1]),
            lower: Some(grids[2]),
            adjust: (layer_count == 4).then_some(grids[3]),
        };
        let letters = layout.iter().count();
        if letters < MIN_LETTERS {
            return Err(ParseError::TooFewLetters(letters));
        }
        Ok(layout)
    }

    pub fn qwerty() -> Self {
        Self::parse("qwerty", QWERTY).expect("built-in QWERTY layout is invalid")
    }

    /// `arg`가 "qwerty"면 내장 레이아웃, 존재하는 파일 경로면 그 파일,
    /// 아니면 `layouts_dir/<arg>.txt`를 읽습니다.
    pub fn load(arg: &str, layouts_dir: Option<&Path>) -> Result<Self, String> {
        if arg.eq_ignore_ascii_case("qwerty") {
            return Ok(Self::qwerty());
        }
        let direct = Path::new(arg);
        let path = if direct.is_file() {
            direct.to_path_buf()
        } else if arg == "mine" && !layouts_dir.is_some_and(|dir| dir.join("mine.txt").is_file()) {
            std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/layouts/mine.txt"))
        } else if let Some(dir) = layouts_dir {
            dir.join(format!("{arg}.txt"))
        } else {
            direct.to_path_buf()
        };
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read layout file ({}): {e}", path.display()))?;
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or(arg);
        Self::parse(name, &text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn is_layered(&self) -> bool {
        self.raise.is_some()
    }

    pub fn grid(&self, layer: Layer) -> Option<&Grid> {
        match layer {
            Layer::Base => Some(&self.keys),
            Layer::Raise => self.raise.as_ref(),
            Layer::Lower => self.lower.as_ref(),
            Layer::Adjust => self.adjust.as_ref(),
        }
    }

    /// All letters across layers; punctuation and controls do not enter adaptive practice.
    pub fn iter(&self) -> impl Iterator<Item = (usize, usize, char)> + '_ {
        LAYERS.into_iter()
            .filter_map(|layer| self.grid(layer))
            .flat_map(|grid| grid.iter().enumerate().flat_map(|(r, row)| {
                row.iter().enumerate().map(move |(c, &ch)| (r, c, ch))
            }))
            .filter(|p| is_letter(p.2))
    }

    /// Actual physical location, including the layer (uppercase letters use Shift).
    pub fn location(&self, ch: char) -> Option<(Layer, usize, usize)> {
        let key = if ch == ' ' { '␣' } else { ch.to_ascii_lowercase() };
        for layer in LAYERS {
            if let Some(grid) = self.grid(layer) {
                for (r, row) in grid.iter().enumerate() {
                    if let Some(c) = row.iter().position(|&c| c == key && c != BLANK) {
                        return Some((layer, r, c));
                    }
                }
            }
        }
        None
    }

    pub fn position(&self, ch: char) -> Option<(usize, usize)> {
        self.location(ch).map(|(_, r, c)| (r, c))
    }

    /// With no hint, never reveal the next layer in advance.
    pub fn hint_layer(&self, hint: Option<char>) -> Layer {
        hint.and_then(|ch| self.location(ch)).map_or(Layer::Base, |p| p.0)
    }

    pub fn layer_key_at(&self, layer: Layer, row: usize, col: usize) -> Option<char> {
        self.grid(layer).map(|grid| grid[row][col]).filter(|&c| c != BLANK)
    }

    /// a~z 중 레이아웃에 없는 글자.
    pub fn missing_letters(&self) -> Vec<char> {
        ('a'..='z').filter(|&c| self.position(c).is_none()).collect()
    }

    /// Canonical profile signature. Preserve the old 3-row format for single-layer layouts.
    pub fn rows_as_strings(&self) -> Vec<String> {
        if !self.is_layered() {
            return self.keys.iter().map(|row| row.iter()
                .map(|&c| if c == BLANK { EMPTY_MARK } else { c }).collect()).collect();
        }
        let mut lines = Vec::new();
        for layer in LAYERS {
            let Some(grid) = self.grid(layer) else { continue; };
            lines.push(layer.name().to_owned());
            for row in grid {
                lines.push(row.iter().copied().map(key_token).collect::<Vec<_>>().join(" "));
            }
        }
        lines
    }

}

pub fn is_letter(ch: char) -> bool {
    ch.is_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_mine_layout_has_all_letters_and_printable_keys() {
        let layout = Layout::load("mine", None).unwrap();
        assert!(layout.missing_letters().is_empty());
        assert_eq!(layout.iter().count(), 26);
        assert_eq!(layout.location('p'), Some((Layer::Base, 0, 8)));
        assert_eq!(layout.location('x'), Some((Layer::Base, 0, 9)));
        assert_eq!(layout.location('k'), Some((Layer::Base, 2, 1)));
        assert_eq!(layout.location('v'), Some((Layer::Base, 2, 7)));
        assert_eq!(layout.location('g'), Some((Layer::Base, 2, 9)));
        assert_eq!(layout.location('q'), Some((Layer::Base, 2, 5)));
        assert_eq!(layout.location('j'), Some((Layer::Base, 1, 5)));
        assert_eq!(layout.location('z'), Some((Layer::Base, 0, 5)));
        assert_eq!(layout.location('Q'), layout.location('q'));
        assert_eq!(layout.location('5'), Some((Layer::Lower, 1, 7)));
        assert_eq!(layout.location('.'), Some((Layer::Raise, 1, 7)));
        assert_eq!(layout.location(' '), Some((Layer::Base, 1, 8)));
        assert_eq!(layout.location('%'), Some((Layer::Raise, 1, 4)));
        assert_eq!(layout.location('0'), Some((Layer::Lower, 2, 9)));
        assert_eq!(layout.location('1'), Some((Layer::Lower, 2, 6)));
        assert_eq!(layout.location('3'), Some((Layer::Lower, 2, 8)));
        assert_eq!(layout.location('7'), Some((Layer::Lower, 0, 6)));
        assert_eq!(layout.location('9'), Some((Layer::Lower, 0, 8)));
        assert_eq!(layout.location('^'), Some((Layer::Base, 0, 4)));
        assert_eq!(layout.location('`'), Some((Layer::Base, 1, 4)));
        assert_eq!(layout.location('~'), Some((Layer::Raise, 0, 5)));
        assert_eq!(layout.location('\\'), Some((Layer::Raise, 0, 9)));
        assert_eq!(layout.location('/'), Some((Layer::Raise, 0, 8)));
        assert_eq!(layout.hint_layer(Some('@')), Layer::Raise);
        assert_eq!(layout.layer_key_at(Layer::Base, 2, 4), None);
        assert_eq!(named_key_label(layout.layer_key_at(Layer::Lower, 0, 0).unwrap()), Some("Hom"));
        assert_eq!(named_key_label(layout.layer_key_at(Layer::Adjust, 0, 0).unwrap()), Some("Mut"));
        for (ch, r, c) in [('/',0,5), ('-',0,9), ('*',1,5), ('+',1,9), ('.',2,5)] {
            assert_eq!(layout.layer_key_at(Layer::Lower, r, c), Some(ch));
            assert_eq!(layout.hint_layer(Some(ch)), Layer::Raise);
        }
        assert_eq!(layout.hint_layer(None), Layer::Base);
        assert_eq!(layout.hint_layer(Some('q')), Layer::Base);
        assert_eq!(layout.hint_layer(Some('5')), Layer::Lower);
        assert_eq!(layout, Layout::parse("mine", &layout.rows_as_strings().join("\n")).unwrap());
    }

    #[test]
    fn legacy_three_layer_files_still_roundtrip() {
        let old = "BASE\nb u o f % ^ m l g v\nr i e n + ~ a t ␣ d\nw x y s @ · h k c p\nRAISE\n? < > q · · & = ' $\nz ( ) j · · _ . \" ,\n! { } ; · · : / \\ |\nLOWER\n# [ - ] · · 7 8 9 `\nLEFT DOWN UP RIGHT · · 4 5 6 0\nTAB BSPC ESC ENT · · 1 2 3 *";
        let old = Layout::parse("old", old).unwrap();
        assert!(old.grid(Layer::Adjust).is_none());
        assert_eq!(old.location('%'), Some((Layer::Base, 0, 4)));
        assert_eq!(old.rows_as_strings().len(), 12);
        assert_eq!(old, Layout::parse("old", &old.rows_as_strings().join("\n")).unwrap());
    }

    #[test]
    fn rejects_bad_layer_file() {
        let text = include_str!("../../layouts/mine.txt");
        assert!(Layout::parse("bad", &text.replace("q h", "b h")).is_err());
        assert!(Layout::parse("bad", &text.replace("LOWER", "ADJUST")).is_err());
        assert!(Layout::parse("bad", &text.replace("7 8 9", "7 8")).is_err());
        assert!(Layout::parse("bad", &text.replace("HOME", "UNKNOWN")).is_err());
        assert!(Layout::parse("bad", &text.replace("7 8 9", "7 8 /")).is_err());
        assert!(Layout::parse("bad", &text.replace("7 8 9", "7 8 @")).is_err());
        assert!(Layout::parse("bad", &text.replace("HOME", "END")).is_err());
    }

    #[test]
    fn parses_qwerty() {
        let l = Layout::qwerty();
        assert_eq!(l.keys[1][0], 'a');
        assert_eq!(l.layer_key_at(Layer::Base, 1, 9), None);
        assert_eq!(l.iter().count(), 26);
        assert_eq!(l.position('e'), Some((0, 2)));
        assert!(l.missing_letters().is_empty());
    }

    #[test]
    fn ignores_spaces_and_uppercase() {
        let l = Layout::parse("t", "Q W E R T Y U I O P\nasdfghjkl;\n\nzxcvbnm,./\n").unwrap();
        assert_eq!(l.keys[0][0], 'q');
    }

    #[test]
    fn non_letters_are_empty_slots() {
        let l = Layout::parse("mine", "pmal.zbfjy\ninerqxot.s\nkvgd..hcuw").unwrap();
        assert_eq!(l.iter().count(), 26);
        assert_eq!(l.layer_key_at(Layer::Base, 0, 4), None);
        assert_eq!(l.layer_key_at(Layer::Base, 0, 3), Some('l'));
        assert_eq!(l.position('.'), None);
        assert!(l.missing_letters().is_empty());
        assert_eq!(l.rows_as_strings()[2], "kvgd..hcuw");
    }

    #[test]
    fn rejects_bad_files() {
        assert_eq!(
            Layout::parse("t", "qwertyuiop\nasdfghjkl;"),
            Err(ParseError::RowCount(2))
        );
        assert_eq!(
            Layout::parse("t", "qwertyuiop\nasdfghjkl\nzxcvbnm,./"),
            Err(ParseError::RowLength { row: 1, len: 9 })
        );
        assert!(matches!(
            Layout::parse("t", "qwertyuiop\nasdfghjkla\nzxcvbnm,./"),
            Err(ParseError::Duplicate { ch: 'a', .. })
        ));
        assert_eq!(
            Layout::parse("t", "1234567890\n!@#$%^&*()\nabcd,./;'["),
            Err(ParseError::TooFewLetters(4))
        );
    }
}
