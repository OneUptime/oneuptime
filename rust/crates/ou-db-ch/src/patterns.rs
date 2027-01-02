//! A pattern that somebody wrote, as ClickHouse is asked it.
//!
//! ClickHouse compiles a pattern when it comes to the first row that is to match it. One it cannot
//! compile then fails the read or does not, by what the rows hold, so none may get that far.

use std::borrow::Cow;

use crate::statement::{
    any_kept_out_of_plan, escape_ilike_pattern, glob_to_like_pattern, is_kept_out_of_plan,
    ParamOptions, Statement,
};
use crate::ClickHouseError;
use ou_schema_ir::ChColumnDescriptor;

/// The most characters that the patterns of one filter may have together.
///
/// ClickHouse compiles up to about 700,000 steps (64 MiB), and a character of a wildcard pattern
/// takes it 12 at most, so it compiles whatever is within this limit. 50 host names of the greatest
/// length there is (253) have 12,650.
pub const MAX_PATTERN_CHARACTERS: usize = 20_000;

/// The patterns of one filter have more characters than [`MAX_PATTERN_CHARACTERS`] together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "The patterns of one filter cannot have more than 20,000 characters together. Use fewer or \
     shorter ones."
)]
pub struct PatternsTooLong;

impl From<PatternsTooLong> for ClickHouseError {
    fn from(error: PatternsTooLong) -> Self {
        Self::BadQuery(error.to_string())
    }
}

/// Refuses `patterns`, those of one filter, if they have too many characters together.
///
/// # Errors
///
/// [`PatternsTooLong`] when they do.
pub fn check_pattern_length<'a>(
    patterns: impl IntoIterator<Item = &'a str>,
) -> Result<(), PatternsTooLong> {
    let characters = patterns.into_iter().map(|text| text.chars().count());
    if characters.sum::<usize>() > MAX_PATTERN_CHARACTERS {
        return Err(PatternsTooLong);
    }
    Ok(())
}

/// `condition`, on part of what a column's texts say, as it is asked of the rows and of no index:
/// together with the project, which is in none, and is ignored. An `OR` between the two would not
/// do: of one, ClickHouse asks an index each side that it can.
///
/// An index says what the rows of every project in a part of the table hold. Were it asked how a
/// text begins, whether that part is read at all would tell it of somebody else's texts, by how
/// long the read takes and by whether it is too large. An index is asked for a whole value alone,
/// which whoever looks for it has to know.
pub fn not_by_index(condition: &Statement, table_alias: Option<&str>) -> Statement {
    let mut statement = Statement::from_sql("bitOr(");
    statement.append(condition);
    statement.push_sql(", ignore(");
    statement.push_column_ref("projectId", table_alias);
    statement.push_sql("))");
    statement
}

/// The text column `column` as each row has it, to search it or hold it to a pattern.
///
/// ClickHouse keeps a list of the different values of a column that has few (`LowCardinality`), and
/// works a condition out on all of that list, whatever was asked before: on what only the rows of
/// other projects hold as well. How long it took would tell of them. Once cast, it has no list.
pub fn text_of_row(column: &ChColumnDescriptor, table_alias: Option<&str>) -> Statement {
    let mut statement = Statement::new();
    if !column.is_low_cardinality {
        statement.push_column_ref(column.key, table_alias);
        return statement;
    }
    statement.push_sql("CAST(");
    statement.push_column_ref(column.key, table_alias);
    statement.push_sql(if column.required {
        ", 'String')"
    } else {
        ", 'Nullable(String)')"
    });
    statement
}

/// How many bytes of its beginning a text that is found fast may have again further on in it.
///
/// ClickHouse compares the first bytes of a text all at once, and the others one by one. To search
/// 10 MB that were made to take the longest, it took 0.1 seconds for a text with up to 28 bytes of
/// its beginning again, as for one with none, and 3.5 for one with 32.
const MOST_REPEATED_BYTES: usize = 16;

/// Whether a search for `text` takes about as long on any text of the same length.
///
/// ClickHouse compares the two wherever one may begin. Of a text that begins again within itself,
/// such as a row of the same letter, much is then compared at every letter of one that was made
/// for it, and to search a single long one takes seconds.
pub fn is_found_fast(text: &str) -> bool {
    let text = text.to_lowercase();
    let text = text.as_bytes();
    match text.get(..=MOST_REPEATED_BYTES) {
        Some(beginning) => !text[1..]
            .windows(beginning.len())
            .any(|again| again == beginning),
        None => true,
    }
}

/// The `ILIKE` pattern of the texts that `operator` finds with `text`: those that begin with it
/// (`StartsWith`), end with it (`EndsWith`), or have it anywhere. The last are found without a
/// pattern to compile, so `text` may have any length then.
pub(crate) fn text_operator_pattern(operator: &str, text: &str) -> Result<String, ClickHouseError> {
    let escaped = escape_ilike_pattern(text);
    let pattern = match operator {
        "StartsWith" => format!("{escaped}%"),
        "EndsWith" => format!("%{escaped}"),
        _ => return Ok(format!("%{escaped}%")),
    };
    check_pattern_length([text])?;
    Ok(pattern)
}

/// What finds the texts that are as one of several patterns has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnyPattern {
    /// The right side of an `ILIKE`.
    Like(String),
    /// The pattern of a `match()`.
    Regex(String),
}

impl AnyPattern {
    /// Of `globs`, whatever the case of their letters.
    ///
    /// Several are one regular expression. As a condition each, ClickHouse keeps every row's text
    /// once for each of them: 50 on the attributes of 8 million rows take it more than 20 GiB, and
    /// the one expression 2.
    ///
    /// # Errors
    ///
    /// [`PatternsTooLong`] when they have too many characters together.
    pub fn of_globs(globs: &[String]) -> Result<Self, PatternsTooLong> {
        check_pattern_length(globs.iter().map(String::as_str))?;
        if let [glob] = globs {
            return Ok(Self::Like(glob_to_like_pattern(glob)));
        }
        let alternatives: Vec<String> = globs
            .iter()
            .map(|glob| like_as_regex(&glob_to_like_pattern(glob)))
            .collect();
        Ok(Self::Regex(format!("(?is){}", alternatives.join("|"))))
    }
}

/// Appends that `text` is as one of `globs` has it, whatever the case of its letters.
pub(crate) fn append_is_like_any(
    statement: &mut Statement,
    text: &Statement,
    globs: &[String],
) -> Result<(), ClickHouseError> {
    let keep = any_kept_out_of_plan(globs)
        || globs
            .iter()
            .any(|glob| is_kept_out_of_plan(&glob_to_like_pattern(glob)));
    let options = if keep {
        ParamOptions::keep_out_of_plan()
    } else {
        ParamOptions::plain()
    };
    match AnyPattern::of_globs(globs)? {
        AnyPattern::Like(like) => {
            statement.append(text);
            statement.push_sql(" ILIKE ");
            statement.push_text_param(&like, options);
        }
        AnyPattern::Regex(regex) => {
            statement.push_sql("match(");
            statement.append(text);
            statement.push_sql(", ");
            statement.push_text_param(&regex, options);
            statement.push_sql(")");
        }
    }
    Ok(())
}

/// The regular expression that matches what the `LIKE` pattern `like` does.
fn like_as_regex(like: &str) -> String {
    let mut regex = String::with_capacity(like.len() + 4);
    // Whether any text may stand here.
    let mut is_open = false;
    let mut is_begun = false;
    let mut characters = like.chars();
    while let Some(character) = characters.next() {
        if character == '%' {
            is_open = true;
            continue;
        }
        regex.push_str(match (is_begun, is_open) {
            (false, false) => "\\A",
            (true, true) => ".*",
            _ => "",
        });
        is_begun = true;
        is_open = false;
        match character {
            '_' => regex.push('.'),
            '\\' => push_literal(&mut regex, characters.next().unwrap_or('\\')),
            other => push_literal(&mut regex, other),
        }
    }
    regex.push_str(match (is_begun, is_open) {
        (_, true) => "",
        (true, false) => "\\z",
        (false, false) => "\\A\\z",
    });
    regex
}

/// Appends `character`, as itself.
fn push_literal(regex: &mut String, character: char) {
    match character {
        '\0' => regex.push_str("\\x00"),
        other => {
            if other.is_ascii() && !other.is_ascii_alphanumeric() && other != '_' {
                regex.push('\\');
            }
            regex.push(other);
        }
    }
}

/// `pattern` as `match()` and `extract()` are asked it.
///
/// Before it runs a pattern, ClickHouse searches for a text that every match has. It takes a wrong
/// one from brackets that begin with `]`, and where a repeat follows a quote or a character of
/// several bytes (`caf\u{e9}?`), and then finds too little. It takes none if there is an
/// alternative, even one that nothing matches. That one stands in front: so a pattern with a
/// mistake in it stays one, and is refused.
pub fn pattern_for_clickhouse(pattern: &str) -> Cow<'_, str> {
    let is_misread = ["[]", "[^]", "\\Q"]
        .iter()
        .any(|part| pattern.contains(part));
    if pattern.is_ascii() && !is_misread {
        return Cow::Borrowed(pattern);
    }
    Cow::Owned(format!("[^\\s\\S]|{pattern}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What they find is asked of ClickHouse in `tests/integration/patterns_live.rs`.
    #[test]
    fn several_patterns_are_one_expression_and_one_is_not() -> Result<(), PatternsTooLong> {
        let any_of = |globs: &[&str]| {
            let globs: Vec<String> = globs.iter().map(ToString::to_string).collect();
            AnyPattern::of_globs(&globs)
        };
        assert_eq!(any_of(&["web-*"])?, AnyPattern::Like("web-%".to_string()));
        for (globs, regex) in [
            (&["web-*", "*.db"][..], r"(?is)\Aweb\-|\.db\z"),
            (&["a*b", "a?"], r"(?is)\Aa.*b\z|\Aa.\z"),
            (&["", "*"], r"(?is)\A\z|"),
            (&[r"\*\?\\", "50%_\0"], r"(?is)\A\*\?\\\z|\A50\%_\x00\z"),
        ] {
            assert_eq!(any_of(globs)?, AnyPattern::Regex(regex.to_string()));
        }
        Ok(())
    }

    #[test]
    fn the_patterns_of_one_filter_have_a_length_together() -> Result<(), ClickHouseError> {
        let most = "\u{1f600}".repeat(MAX_PATTERN_CHARACTERS);
        let one_more = format!("{most}a");
        for operator in ["StartsWith", "EndsWith"] {
            text_operator_pattern(operator, &most)?;
            let refused = text_operator_pattern(operator, &one_more);
            assert!(
                matches!(&refused, Err(ClickHouseError::BadQuery(said))
                    if said == "The patterns of one filter cannot have more than 20,000 characters together. Use fewer or shorter ones."),
                "{refused:?}"
            );
        }
        // A text that may stand anywhere is searched, and not compiled.
        for operator in ["Search", "NotContains"] {
            text_operator_pattern(operator, &one_more)?;
        }
        assert!(AnyPattern::of_globs(std::slice::from_ref(&most)).is_ok());
        assert_eq!(
            AnyPattern::of_globs(&[most, "a".to_string()]),
            Err(PatternsTooLong)
        );
        Ok(())
    }

    #[test]
    fn a_text_that_begins_again_within_itself_is_not_found_fast() {
        let line = "Connection refused by 10.0.12.7:5432, retry 3 of 10. ";
        let [again, in_capitals] = [line.repeat(2), format!("{line}{}", line.to_uppercase())];
        let (seventeen, eighteen) = ("=".repeat(17), "=".repeat(18));
        for fast in [
            "",
            "timeout",
            "order 77777 in",
            "127.0.0.1",
            line,
            &seventeen,
        ] {
            assert!(is_found_fast(fast), "{fast}");
        }
        for slow in [&eighteen, &again, &in_capitals, "жжжжжжжжжж"] {
            assert!(!is_found_fast(slow), "{slow}");
        }
    }

    #[test]
    fn clickhouse_is_asked_in_a_form_it_does_not_misread() {
        for (pattern, asked) in [
            (r#"{"level":"error""#, r#"{"level":"error""#),
            (r"[\w-.]+", r"[\w-.]+"),
            ("caf\u{e9}?", "[^\\s\\S]|caf\u{e9}?"),
            ("[]a]x", r"[^\s\S]|[]a]x"),
            ("[^]a]x", r"[^\s\S]|[^]a]x"),
            (r"\Qa.b\E?", r"[^\s\S]|\Qa.b\E?"),
        ] {
            assert_eq!(pattern_for_clickhouse(pattern), asked);
        }
    }
}
