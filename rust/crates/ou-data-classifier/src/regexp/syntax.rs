//! The shape of a parsed pattern (Node's `LinearRegExp/Syntax.ts`).
//!
//! What [`super::parser`] reads a JavaScript regular expression into, [`super::program`]
//! compiles and the database's search is narrowed by (`detector_prefilter`). A part carries
//! whether it ignores case, since a modifier group - `(?i:...)` - can change that for part of a
//! pattern.

use super::character_set::CharacterSet;

/// A place in a text that a pattern asks for without reading a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assertion {
    /// `^`: the start of the text, or of a line with the `m` flag.
    Start {
        /// The `m` flag.
        multiline: bool,
    },
    /// `$`: the end of the text, or of a line with the `m` flag.
    End {
        /// The `m` flag.
        multiline: bool,
    },
    /// `\b`
    WordBoundary,
    /// `\B`
    NotWordBoundary,
}

/// A part of a pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyntaxNode {
    /// Nothing: an empty alternative.
    Empty,
    /// One character: a code unit, or a code point with the `u` flag.
    Character {
        /// The character.
        character: u32,
        /// The `i` flag.
        ignore_case: bool,
    },
    /// A character class, an escape such as `\d` or `\W`, or the dot.
    Set {
        /// The members as written; with `ignore_case` their case variants count too.
        set: CharacterSet,
        /// Written `[^...]`: it matches what the class would not.
        negate: bool,
        /// The `i` flag.
        ignore_case: bool,
    },
    /// `^`, `$`, `\b`, `\B`
    Assertion(Assertion),
    /// `(?=...)`, `(?!...)`, `(?<=...)`, `(?<!...)`
    Lookaround {
        /// Before the place rather than after it.
        behind: bool,
        /// Asks that the body does not match.
        negate: bool,
        /// What is looked for.
        body: Box<SyntaxNode>,
    },
    /// A capturing group, counted from 1, left to right. One that does not capture is its body
    /// alone.
    Group {
        /// The group's number.
        index: usize,
        /// Its body.
        body: Box<SyntaxNode>,
    },
    /// `\1`: the same text as that group matched.
    BackReference(usize),
    /// `body{min,max}`
    Repeat {
        /// The fewest times.
        min: u32,
        /// The most times; none for no limit.
        max: Option<u32>,
        /// As many times as it can first, rather than as few.
        greedy: bool,
        /// What is repeated.
        body: Box<SyntaxNode>,
    },
    /// `a|b`
    Alternation(Vec<SyntaxNode>),
    /// `ab`
    Sequence(Vec<SyntaxNode>),
}
