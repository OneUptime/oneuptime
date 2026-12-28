//! A statement's parameters, `@p0`, `@p1` and so on, as the driver numbers them.

/// Writes the first `count` parameters of `sql` as `@P1`, `@P2` and so on. What only looks like one
/// in a string, a quoted name or a comment stays as it is.
pub fn numbered_parameters(sql: &str, count: usize) -> String {
    let mut numbered = String::with_capacity(sql.len());
    let mut rest = sql;
    while let Some(next) = rest.chars().next() {
        if let Some((index, length)) = parameter(rest).filter(|(index, _)| *index < count) {
            numbered.push_str(&format!("@P{}", index + 1));
            rest = &rest[length..];
            continue;
        }
        let length = match next {
            '\'' | '"' => quoted_length(rest, next),
            '[' => quoted_length(rest, ']'),
            '-' if rest.starts_with("--") => rest.find('\n').unwrap_or(rest.len()),
            '/' if rest.starts_with("/*") => comment_length(rest),
            _ => next.len_utf8(),
        };
        numbered.push_str(&rest[..length]);
        rest = &rest[length..];
    }
    numbered
}

/// The index of the parameter that `text` begins with, and how long its name is.
fn parameter(text: &str) -> Option<(usize, usize)> {
    let digits = text.strip_prefix("@p")?;
    let length = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    let goes_on = digits[length..].starts_with(|c: char| c.is_alphanumeric() || c == '_');
    let index = digits[..length].parse().ok().filter(|_| !goes_on)?;
    Some((index, "@p".len() + length))
}

/// How long the quoted part is that `text` begins with. The quote that ends it is doubled where it
/// belongs to the text.
fn quoted_length(text: &str, close: char) -> usize {
    let mut length = 1;
    while let Some(at) = text[length..].find(close) {
        length += at + 1;
        if !text[length..].starts_with(close) {
            return length;
        }
        length += 1;
    }
    text.len()
}

/// How long the comment is that `text` begins with. One may hold others.
fn comment_length(text: &str) -> usize {
    let mut depth = 0;
    let mut length = 0;
    while let Some(at) = text[length..].find(['/', '*']) {
        length += at;
        if text[length..].starts_with("/*") {
            depth += 1;
            length += 2;
        } else if text[length..].starts_with("*/") {
            depth -= 1;
            length += 2;
            if depth == 0 {
                return length;
            }
        } else {
            length += 1;
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::numbered_parameters;

    #[test]
    fn parameters_are_numbered_and_nothing_else_is_touched() {
        for (sql, count, numbered) in [
            (
                "SELECT @p0, @p1 WHERE a=@p0",
                2,
                "SELECT @P1, @P2 WHERE a=@P1",
            ),
            ("SELECT @p1, @p10", 11, "SELECT @P2, @P11"),
            ("SELECT @p0", 0, "SELECT @p0"),
            (
                "SELECT @p5, @p0x, @p, @p0_",
                1,
                "SELECT @p5, @p0x, @p, @p0_",
            ),
            ("SELECT 'it''s @p0', @p0", 1, "SELECT 'it''s @p0', @P1"),
            ("SELECT \"a\"\"@p0\", @p0", 1, "SELECT \"a\"\"@p0\", @P1"),
            ("SELECT [it's]]@p0], @p0", 1, "SELECT [it's]]@p0], @P1"),
            (
                "-- don't break @p0\nSELECT @p0",
                1,
                "-- don't break @p0\nSELECT @P1",
            ),
            (
                "/* it's /* @p0 */ @p0 */ SELECT @p0",
                1,
                "/* it's /* @p0 */ @p0 */ SELECT @P1",
            ),
            (
                "SELECT 'größe', @p0 /* @p0",
                1,
                "SELECT 'größe', @P1 /* @p0",
            ),
            (
                "SELECT 4 / 2 * @p0 - 1 'open @p0",
                1,
                "SELECT 4 / 2 * @P1 - 1 'open @p0",
            ),
        ] {
            assert_eq!(numbered_parameters(sql, count), numbered, "{sql}");
        }
    }
}
