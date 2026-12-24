//! The texts that code is read from. A text and the code made of it count towards the memory of
//! the script until the last function of it is gone.

use crate::error::SandboxError;
use crate::js::heap::{self, Charged};
use crate::js::lexer::{tokenize, TokenKind, Tokens, TOKEN_BYTES};
use parking_lot::Mutex;
use std::ops::Range;
use std::sync::Arc;

/// Bytes the code takes for each token of its text, beside the texts in it.
const CODE_BYTES_PER_TOKEN: usize = 128;

/// A text of code, shared by the functions and the classes written in it.
#[derive(Debug, Default)]
pub struct Source {
    text: String,
    /// What the text and its code take. None for the engine's own, which all scripts share.
    charged: Option<Mutex<Charged>>,
}

impl Source {
    /// A text of a script's.
    pub fn new(text: String) -> Arc<Self> {
        let charged = Some(Mutex::new(Charged::new(text.capacity())));
        Arc::new(Self { text, charged })
    }

    /// A text of the engine's own.
    pub fn of_the_engine(text: String) -> Arc<Self> {
        Arc::new(Self {
            text,
            charged: None,
        })
    }

    /// Where all of the text stands.
    pub fn all(&self) -> Range<usize> {
        0..self.text.len()
    }

    /// Reads the tokens of a part of the text. The code made of them counts with the text from
    /// now on, and the tokens themselves until what comes with them is dropped.
    pub fn read(&self, part: Range<usize>) -> Result<(Tokens, Charged), SandboxError> {
        let text = self.text.get(part).unwrap_or_default();
        let Some(charged) = &self.charged else {
            return Ok((tokenize(text)?, Charged::default()));
        };
        // A template literal keeps its text twice.
        heap::ensure_room(text.len().saturating_mul(2))?;
        let tokens = tokenize(text)?;
        let count = tokens.kinds.len();
        let texts: usize = tokens.kinds.iter().map(TokenKind::text_bytes).sum();
        let code = count.saturating_mul(CODE_BYTES_PER_TOKEN);
        charged.lock().add(code.saturating_add(texts));
        let being_read = count.saturating_mul(TOKEN_BYTES);
        let being_read = Charged::new(being_read.saturating_add(texts));
        heap::ensure_room(0)?;
        Ok((tokens, being_read))
    }
}

/// The text of a function or a class: a part of the text it was read from.
#[derive(Debug, Clone, Default)]
pub struct SourceText {
    source: Arc<Source>,
    part: Range<usize>,
}

impl SourceText {
    /// The text that stands at `part` of `source`.
    pub fn new(source: Arc<Source>, part: Range<usize>) -> Self {
        Self { source, part }
    }

    /// The text, as it is written.
    pub fn as_str(&self) -> &str {
        self.source.text.get(self.part.clone()).unwrap_or_default()
    }
}
