//! Cased WordPiece tokenizer matching Hugging Face `tokenizers 0.23.3` for
//! `openmasq/ner-multilingual` (Node's `Model/WordPieceTokenizer.ts`).
//!
//! Offsets (`start`, `end`) are UTF-16 code unit indices in the input text, matching
//! [`crate::recognized_entity::RecognizedEntity`] and JavaScript `String.slice`.

use std::collections::HashMap;
use std::sync::LazyLock;

/// One token produced by [`WordPieceTokenizer::tokenize`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WordPieceToken {
    /// Vocabulary index.
    pub id: u32,
    /// Inclusive UTF-16 start offset in the input text.
    pub start: usize,
    /// Exclusive UTF-16 end offset in the input text.
    pub end: usize,
    /// Pre-tokenized word index shared by all pieces of the same word.
    pub word: usize,
}

/// The longest word (in Unicode scalar values) WordPiece splits; longer words map to `[UNK]`.
pub const MAX_CHARACTERS_PER_WORD: usize = 100;

/// Special tokens matched verbatim before normalization/splitting.
pub const SPECIAL_TOKENS: [&str; 5] = ["[PAD]", "[UNK]", "[CLS]", "[SEP]", "[MASK]"];

const CONTINUING_PREFIX: &str = "##";

const REMOVED_RANGES: &[u32] = &[
    0x0000, 0x0008, 0x000b, 0x000c, 0x000e, 0x001f, 0x007f, 0x009f, 0x00ad, 0x00ad, 0x0600, 0x0605,
    0x061c, 0x061c, 0x06dd, 0x06dd, 0x070f, 0x070f, 0x180e, 0x180e, 0x200b, 0x200f, 0x202a, 0x202e,
    0x2060, 0x2064, 0x2066, 0x206f, 0xd800, 0xf8ff, 0xfeff, 0xfeff, 0xfff9, 0xfffb, 0xfffd, 0xfffd,
    0x110bd, 0x110bd, 0x1bca0, 0x1bca3, 0x1d173, 0x1d17a, 0xe0001, 0xe0001, 0xe0020, 0xe007f,
    0xf0000, 0xffffd, 0x100000, 0x10fffd,
];

const SEPARATOR_RANGES: &[u32] = &[
    0x0009, 0x000a, 0x000d, 0x000d, 0x0020, 0x0020, 0x00a0, 0x00a0, 0x1680, 0x1680, 0x2000, 0x200a,
    0x2028, 0x2029, 0x202f, 0x202f, 0x205f, 0x205f, 0x3000, 0x3000,
];

const CJK_RANGES: &[u32] = &[
    0x3400, 0x4dbf, 0x4e00, 0x9fff, 0xf900, 0xfaff, 0x20000, 0x2a6df, 0x2a700, 0x2b81f, 0x2b920,
    0x2ceaf, 0x2f800, 0x2fa1f,
];

const PUNCTUATION_RANGES: &[u32] = &[
    0x0021, 0x002f, 0x003a, 0x0040, 0x005b, 0x0060, 0x007b, 0x007e, 0x00a1, 0x00a1, 0x00a7, 0x00a7,
    0x00ab, 0x00ab, 0x00b6, 0x00b7, 0x00bb, 0x00bb, 0x00bf, 0x00bf, 0x037e, 0x037e, 0x0387, 0x0387,
    0x055a, 0x055f, 0x0589, 0x058a, 0x05be, 0x05be, 0x05c0, 0x05c0, 0x05c3, 0x05c3, 0x05c6, 0x05c6,
    0x05f3, 0x05f4, 0x0609, 0x060a, 0x060c, 0x060d, 0x061b, 0x061b, 0x061e, 0x061f, 0x066a, 0x066d,
    0x06d4, 0x06d4, 0x0700, 0x070d, 0x07f7, 0x07f9, 0x0830, 0x083e, 0x085e, 0x085e, 0x0964, 0x0965,
    0x0970, 0x0970, 0x0af0, 0x0af0, 0x0df4, 0x0df4, 0x0e4f, 0x0e4f, 0x0e5a, 0x0e5b, 0x0f04, 0x0f12,
    0x0f14, 0x0f14, 0x0f3a, 0x0f3d, 0x0f85, 0x0f85, 0x0fd0, 0x0fd4, 0x0fd9, 0x0fda, 0x104a, 0x104f,
    0x10fb, 0x10fb, 0x1360, 0x1368, 0x1400, 0x1400, 0x166d, 0x166e, 0x169b, 0x169c, 0x16eb, 0x16ed,
    0x1735, 0x1736, 0x17d4, 0x17d6, 0x17d8, 0x17da, 0x1800, 0x180a, 0x1944, 0x1945, 0x1a1e, 0x1a1f,
    0x1aa0, 0x1aa6, 0x1aa8, 0x1aad, 0x1b5a, 0x1b60, 0x1bfc, 0x1bff, 0x1c3b, 0x1c3f, 0x1c7e, 0x1c7f,
    0x1cc0, 0x1cc7, 0x1cd3, 0x1cd3, 0x2010, 0x2027, 0x2030, 0x2043, 0x2045, 0x2051, 0x2053, 0x205e,
    0x207d, 0x207e, 0x208d, 0x208e, 0x2308, 0x230b, 0x2329, 0x232a, 0x2768, 0x2775, 0x27c5, 0x27c6,
    0x27e6, 0x27ef, 0x2983, 0x2998, 0x29d8, 0x29db, 0x29fc, 0x29fd, 0x2cf9, 0x2cfc, 0x2cfe, 0x2cff,
    0x2d70, 0x2d70, 0x2e00, 0x2e2e, 0x2e30, 0x2e42, 0x3001, 0x3003, 0x3008, 0x3011, 0x3014, 0x301f,
    0x3030, 0x3030, 0x303d, 0x303d, 0x30a0, 0x30a0, 0x30fb, 0x30fb, 0xa4fe, 0xa4ff, 0xa60d, 0xa60f,
    0xa673, 0xa673, 0xa67e, 0xa67e, 0xa6f2, 0xa6f7, 0xa874, 0xa877, 0xa8ce, 0xa8cf, 0xa8f8, 0xa8fa,
    0xa8fc, 0xa8fc, 0xa92e, 0xa92f, 0xa95f, 0xa95f, 0xa9c1, 0xa9cd, 0xa9de, 0xa9df, 0xaa5c, 0xaa5f,
    0xaade, 0xaadf, 0xaaf0, 0xaaf1, 0xabeb, 0xabeb, 0xfd3e, 0xfd3f, 0xfe10, 0xfe19, 0xfe30, 0xfe52,
    0xfe54, 0xfe61, 0xfe63, 0xfe63, 0xfe68, 0xfe68, 0xfe6a, 0xfe6b, 0xff01, 0xff03, 0xff05, 0xff0a,
    0xff0c, 0xff0f, 0xff1a, 0xff1b, 0xff1f, 0xff20, 0xff3b, 0xff3d, 0xff3f, 0xff3f, 0xff5b, 0xff5b,
    0xff5d, 0xff5d, 0xff5f, 0xff65, 0x10100, 0x10102, 0x1039f, 0x1039f, 0x103d0, 0x103d0, 0x1056f,
    0x1056f, 0x10857, 0x10857, 0x1091f, 0x1091f, 0x1093f, 0x1093f, 0x10a50, 0x10a58, 0x10a7f,
    0x10a7f, 0x10af0, 0x10af6, 0x10b39, 0x10b3f, 0x10b99, 0x10b9c, 0x11047, 0x1104d, 0x110bb,
    0x110bc, 0x110be, 0x110c1, 0x11140, 0x11143, 0x11174, 0x11175, 0x111c5, 0x111c9, 0x111cd,
    0x111cd, 0x111db, 0x111db, 0x111dd, 0x111df, 0x11238, 0x1123d, 0x112a9, 0x112a9, 0x114c6,
    0x114c6, 0x115c1, 0x115d7, 0x11641, 0x11643, 0x1173c, 0x1173e, 0x12470, 0x12474, 0x16a6e,
    0x16a6f, 0x16af5, 0x16af5, 0x16b37, 0x16b3b, 0x16b44, 0x16b44, 0x1bc9f, 0x1bc9f, 0x1da87,
    0x1da8b,
];

/// Character class assigned by the BERT normalizer and pre-tokenizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharacterKind {
    Ordinary = 0,
    Removed = 1,
    Separator = 2,
    Cjk = 3,
    Punctuation = 4,
}

#[derive(Debug, Clone, Copy)]
struct KindRange {
    first: u32,
    last: u32,
    kind: CharacterKind,
}

static KIND_RANGES: LazyLock<Vec<KindRange>> = LazyLock::new(|| {
    let mut ranges = Vec::new();
    let mut add = |pairs: &[u32], kind: CharacterKind| {
        for pair in pairs.as_chunks::<2>().0 {
            ranges.push(KindRange {
                first: pair[0],
                last: pair[1],
                kind,
            });
        }
    };
    add(REMOVED_RANGES, CharacterKind::Removed);
    add(SEPARATOR_RANGES, CharacterKind::Separator);
    add(CJK_RANGES, CharacterKind::Cjk);
    add(PUNCTUATION_RANGES, CharacterKind::Punctuation);
    ranges.sort_by_key(|r| r.first);
    ranges
});

static ASCII_KINDS: LazyLock<[CharacterKind; 128]> = LazyLock::new(|| {
    let mut table = [CharacterKind::Ordinary; 128];
    for (code, slot) in table.iter_mut().enumerate() {
        *slot = search_kind(code as u32);
    }
    table
});

fn search_kind(code: u32) -> CharacterKind {
    let ranges = &*KIND_RANGES;
    let mut low = 0usize;
    let mut high = ranges.len();
    while low < high {
        let mid = low + (high - low) / 2;
        let range = ranges[mid];
        if code < range.first {
            high = mid;
        } else if code > range.last {
            low = mid + 1;
        } else {
            return range.kind;
        }
    }
    CharacterKind::Ordinary
}

/// Returns the BERT normalizer/pre-tokenizer class for a Unicode code point.
pub fn get_character_kind(code: u32) -> CharacterKind {
    if code < 128 {
        ASCII_KINDS[code as usize]
    } else {
        search_kind(code)
    }
}

struct Word {
    characters: Vec<char>,
    starts: Vec<usize>,
    ends: Vec<usize>,
}

/// Cased WordPiece tokenizer loaded from a BERT `vocab.txt` file.
#[derive(Debug, Clone)]
pub struct WordPieceTokenizer {
    vocabulary: HashMap<String, u32>,
    pub unknown_id: u32,
    pub cls_id: u32,
    pub sep_id: u32,
    pub pad_id: u32,
    special_ids: [(Vec<u16>, u32); 5],
}

impl WordPieceTokenizer {
    /// Parses `vocab.txt` (one piece per line, 0-based id). Fails if any special token is absent.
    pub fn from_vocab_text(vocabulary_text: &str) -> Result<Self, String> {
        let mut vocabulary: HashMap<String, u32> = HashMap::new();
        let mut lines: Vec<&str> = vocabulary_text.split('\n').collect();
        if lines.last() == Some(&"") {
            lines.pop();
        }
        for (index, line) in lines.into_iter().enumerate() {
            let piece = line.strip_suffix('\r').unwrap_or(line);
            let id = u32::try_from(index)
                .map_err(|_| "The vocabulary exceeds maximum token id.".to_string())?;
            vocabulary.entry(piece.to_string()).or_insert(id);
        }
        let id_of = |piece: &str| -> Result<u32, String> {
            vocabulary
                .get(piece)
                .copied()
                .ok_or_else(|| format!("The vocabulary has no {piece} token."))
        };
        let unknown_id = id_of("[UNK]")?;
        let cls_id = id_of("[CLS]")?;
        let sep_id = id_of("[SEP]")?;
        let pad_id = id_of("[PAD]")?;
        let mask_id = id_of("[MASK]")?;

        let special_ids = [
            (SPECIAL_TOKENS[0].encode_utf16().collect(), pad_id),
            (SPECIAL_TOKENS[1].encode_utf16().collect(), unknown_id),
            (SPECIAL_TOKENS[2].encode_utf16().collect(), cls_id),
            (SPECIAL_TOKENS[3].encode_utf16().collect(), sep_id),
            (SPECIAL_TOKENS[4].encode_utf16().collect(), mask_id),
        ];
        Ok(Self {
            vocabulary,
            unknown_id,
            cls_id,
            sep_id,
            pad_id,
            special_ids,
        })
    }

    /// Number of unique pieces in the vocabulary.
    pub fn size(&self) -> usize {
        self.vocabulary.len()
    }

    /// Tokenizes a UTF-8 string into WordPiece tokens with UTF-16 code unit offsets.
    pub fn tokenize(&self, text: &str) -> Vec<WordPieceToken> {
        let units: Vec<u16> = text.encode_utf16().collect();
        self.tokenize_utf16(&units)
    }

    /// Tokenizes UTF-16 code units (including lone surrogates, which are dropped like JS).
    pub fn tokenize_utf16(&self, units: &[u16]) -> Vec<WordPieceToken> {
        let mut tokens: Vec<WordPieceToken> = Vec::new();
        let mut word_count = 0usize;
        let mut segment_start = 0usize;
        let mut index = 0usize;

        while index < units.len() {
            if units[index] == u16::from(b'[') {
                if let Some((special_len, special_id)) = self.special_at(units, index) {
                    word_count =
                        self.tokenize_segment(units, segment_start, index, &mut tokens, word_count);
                    tokens.push(WordPieceToken {
                        id: special_id,
                        start: index,
                        end: index + special_len,
                        word: word_count,
                    });
                    word_count += 1;
                    index += special_len;
                    segment_start = index;
                    continue;
                }
            }
            index += 1;
        }
        self.tokenize_segment(units, segment_start, units.len(), &mut tokens, word_count);
        tokens
    }

    fn special_at(&self, units: &[u16], index: usize) -> Option<(usize, u32)> {
        let tail = units.get(index..)?;
        for (pattern, id) in &self.special_ids {
            if tail.starts_with(pattern.as_slice()) {
                return Some((pattern.len(), *id));
            }
        }
        None
    }

    fn tokenize_segment(
        &self,
        units: &[u16],
        from: usize,
        to: usize,
        tokens: &mut Vec<WordPieceToken>,
        mut word_count: usize,
    ) -> usize {
        let mut word: Option<Word> = None;
        let mut index = from;

        while index < to {
            let unit = units[index];
            let (code, width) = if (0xd800..=0xdbff).contains(&unit)
                && index + 1 < to
                && (0xdc00..=0xdfff).contains(&units[index + 1])
            {
                let high = u32::from(unit - 0xd800);
                let low = u32::from(units[index + 1] - 0xdc00);
                (0x10000 + (high << 10) + low, 2)
            } else {
                (u32::from(unit), 1)
            };

            let kind = get_character_kind(code);
            match kind {
                CharacterKind::Removed => {}
                CharacterKind::Separator => {
                    if let Some(current) = word.take() {
                        if !current.characters.is_empty() {
                            self.add_word_pieces(&current, word_count, tokens);
                            word_count += 1;
                        }
                    }
                }
                CharacterKind::Cjk | CharacterKind::Punctuation => {
                    if let Some(current) = word.take() {
                        if !current.characters.is_empty() {
                            self.add_word_pieces(&current, word_count, tokens);
                            word_count += 1;
                        }
                    }
                    if let Some(ch) = char::from_u32(code) {
                        let single = Word {
                            characters: vec![ch],
                            starts: vec![index],
                            ends: vec![index + width],
                        };
                        self.add_word_pieces(&single, word_count, tokens);
                        word_count += 1;
                    }
                }
                CharacterKind::Ordinary => {
                    if let Some(ch) = char::from_u32(code) {
                        let current = word.get_or_insert_with(|| Word {
                            characters: Vec::new(),
                            starts: Vec::new(),
                            ends: Vec::new(),
                        });
                        current.characters.push(ch);
                        current.starts.push(index);
                        current.ends.push(index + width);
                    }
                }
            }
            index += width;
        }

        if let Some(current) = word.take() {
            if !current.characters.is_empty() {
                self.add_word_pieces(&current, word_count, tokens);
                word_count += 1;
            }
        }
        word_count
    }

    fn add_word_pieces(&self, word: &Word, word_index: usize, tokens: &mut Vec<WordPieceToken>) {
        let length = word.characters.len();
        let word_start = word.starts[0];
        let word_end = word.ends[length - 1];

        if length > MAX_CHARACTERS_PER_WORD {
            tokens.push(WordPieceToken {
                id: self.unknown_id,
                start: word_start,
                end: word_end,
                word: word_index,
            });
            return;
        }

        let mut pieces: Vec<WordPieceToken> = Vec::new();
        let mut start = 0usize;
        let mut scratch = String::new();

        while start < length {
            let mut end = length;
            let mut found: Option<u32> = None;

            while end > start {
                scratch.clear();
                if start > 0 {
                    scratch.push_str(CONTINUING_PREFIX);
                }
                for &ch in &word.characters[start..end] {
                    scratch.push(ch);
                }
                if let Some(&id) = self.vocabulary.get(scratch.as_str()) {
                    found = Some(id);
                    break;
                }
                end -= 1;
            }

            let Some(id) = found else {
                tokens.push(WordPieceToken {
                    id: self.unknown_id,
                    start: word_start,
                    end: word_end,
                    word: word_index,
                });
                return;
            };

            pieces.push(WordPieceToken {
                id,
                start: word.starts[start],
                end: word.ends[end - 1],
                word: word_index,
            });
            start = end;
        }

        tokens.extend(pieces);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL_VOCAB: &[&str] = &[
        "[PAD]", "[UNK]", "[CLS]", "[SEP]", "[MASK]", "Maria", "Gon", "##za", "##lez", ",", "'",
        "1", "##4", "14", "Calle", "May", "##or", "日", "本", "😀", "a", "##b", "b", "x", "##a",
    ];

    fn small_tokenizer() -> Result<WordPieceTokenizer, String> {
        WordPieceTokenizer::from_vocab_text(&format!("{}\n", SMALL_VOCAB.join("\n")))
    }

    fn pieces_of(tok: &WordPieceTokenizer, text: &str) -> Vec<&'static str> {
        tok.tokenize(text)
            .into_iter()
            .map(|t| SMALL_VOCAB[t.id as usize])
            .collect()
    }

    #[test]
    fn wordpiece_rules_match_node_suite() -> Result<(), String> {
        let tok = small_tokenizer()?;
        assert_eq!(tok.size(), 25);
        assert_eq!(tok.pad_id, 0);
        assert_eq!(tok.unknown_id, 1);
        assert_eq!(tok.cls_id, 2);
        assert_eq!(tok.sep_id, 3);
        let crlf = WordPieceTokenizer::from_vocab_text(&SMALL_VOCAB.join("\r\n"))?;
        assert_eq!(crlf.sep_id, 3);
        assert_eq!(
            WordPieceTokenizer::from_vocab_text("a\nb\n")
                .err()
                .as_deref(),
            Some("The vocabulary has no [UNK] token.")
        );

        assert_eq!(
            pieces_of(&tok, "Maria Gonzalez"),
            vec!["Maria", "Gon", "##za", "##lez"]
        );
        assert_eq!(pieces_of(&tok, "Calle Mayor"), vec!["Calle", "May", "##or"]);

        let tokens = tok.tokenize("Gonzalez, 14 Calle");
        let words: Vec<usize> = tokens.iter().map(|t| t.word).collect();
        assert_eq!(words, vec![0, 0, 0, 1, 2, 3]);
        assert_eq!(
            pieces_of(&tok, "Gonzalez,14"),
            vec!["Gon", "##za", "##lez", ",", "14"]
        );

        // UTF-16 offsets with astral emoji and CJK.
        let astral_tokens = tok.tokenize("😀 Maria, 日本");
        assert_eq!(
            astral_tokens[0],
            WordPieceToken {
                id: 19,
                start: 0,
                end: 2,
                word: 0
            }
        );
        assert_eq!(pieces_of(&tok, "日本"), vec!["日", "本"]);

        // Unknown piece makes whole word [UNK].
        let unk = tok.tokenize("Mariaz x");
        assert_eq!(
            unk[0],
            WordPieceToken {
                id: 1,
                start: 0,
                end: 6,
                word: 0
            }
        );
        assert_eq!(unk[1].id, 23);

        // > 100 chars -> [UNK].
        assert!(!tok
            .tokenize(&"a".repeat(MAX_CHARACTERS_PER_WORD))
            .iter()
            .any(|t| t.id == 1));
        assert_eq!(
            tok.tokenize(&"a".repeat(MAX_CHARACTERS_PER_WORD + 1))
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>(),
            vec![1]
        );

        // Control & format characters dropped; tab/LF/CR split; lone surrogates dropped.
        assert_eq!(
            pieces_of(&tok, "Ma\u{200b}ria Gon\u{00ad}za\u{feff}lez"),
            vec!["Maria", "Gon", "##za", "##lez"]
        );
        assert_eq!(pieces_of(&tok, "a\tb\na\rb"), vec!["a", "b", "a", "b"]);
        assert_eq!(pieces_of(&tok, "a\u{000b}b"), vec!["a", "##b"]);
        assert_eq!(pieces_of(&tok, "a\u{000c}b"), vec!["a", "##b"]);
        assert_eq!(pieces_of(&tok, "a\u{0085}b"), vec!["a", "##b"]);
        assert_eq!(pieces_of(&tok, "a\u{00a0}b\u{3000}a"), vec!["a", "b", "a"]);
        assert_eq!(
            tok.tokenize("\u{200b}Maria"),
            vec![WordPieceToken {
                id: 5,
                start: 1,
                end: 6,
                word: 0
            }]
        );
        let lone_surrogate: Vec<&str> = tok
            .tokenize_utf16(&[u16::from(b'a'), 0xd800, u16::from(b'b')])
            .into_iter()
            .map(|t| SMALL_VOCAB[t.id as usize])
            .collect();
        assert_eq!(lone_surrogate, vec!["a", "##b"]);

        // Special tokens matched verbatim anywhere.
        assert_eq!(
            pieces_of(&tok, "a[SEP]b [MASK]x[cls]"),
            vec!["a", "[SEP]", "b", "[MASK]", "x", "[UNK]", "[UNK]", "[UNK]"]
        );
        assert_eq!(
            tok.tokenize("a[CLS]b"),
            vec![
                WordPieceToken {
                    id: 20,
                    start: 0,
                    end: 1,
                    word: 0
                },
                WordPieceToken {
                    id: 2,
                    start: 1,
                    end: 6,
                    word: 1
                },
                WordPieceToken {
                    id: 22,
                    start: 6,
                    end: 7,
                    word: 2
                },
            ]
        );
        assert!(tok.tokenize("").is_empty());
        assert!(tok.tokenize(" \t\n\u{200b} ").is_empty());
        Ok(())
    }

    #[test]
    fn character_kinds_match_huggingface_tables() {
        let cases = [
            (0x0041, CharacterKind::Ordinary),
            (0x00e9, CharacterKind::Ordinary),
            (0x0020, CharacterKind::Separator),
            (0x0009, CharacterKind::Separator),
            (0x00a0, CharacterKind::Separator),
            (0x2003, CharacterKind::Separator),
            (0x3000, CharacterKind::Separator),
            (0x0000, CharacterKind::Removed),
            (0x000b, CharacterKind::Removed),
            (0x0085, CharacterKind::Removed),
            (0x00ad, CharacterKind::Removed),
            (0x200b, CharacterKind::Removed),
            (0xfeff, CharacterKind::Removed),
            (0xe000, CharacterKind::Removed),
            (0x10fffd, CharacterKind::Removed),
            (0x4e00, CharacterKind::Cjk),
            (0x9fff, CharacterKind::Cjk),
            (0x2b81f, CharacterKind::Cjk),
            (0x2b820, CharacterKind::Ordinary),
            (0x2b920, CharacterKind::Cjk),
            (0x0021, CharacterKind::Punctuation),
            (0x007e, CharacterKind::Punctuation),
            (0x00ab, CharacterKind::Punctuation),
            (0x2014, CharacterKind::Punctuation),
            (0x3001, CharacterKind::Punctuation),
            (0x20ac, CharacterKind::Ordinary),
            (0x00b0, CharacterKind::Ordinary),
            (0x1f600, CharacterKind::Ordinary),
        ];
        for (code, expected) in cases {
            assert_eq!(get_character_kind(code), expected, "U+{code:04X}");
        }
    }
}
