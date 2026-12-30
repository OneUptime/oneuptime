//! Splits a PostgreSQL script into the statements a server runs one at a time.
//!
//! The script is read the way PostgreSQL's own lexer reads it, so a `;` ends a
//! statement only outside string constants (`'…'`, with `''` inside, and
//! `E'…'`, with backslash escapes), quoted identifiers (`"…"`), dollar-quoted
//! bodies (`$$…$$`, `$fn$…$fn$`), `--` comments and nested `/* … */`
//! comments. Comments outside statements are dropped, as are statements with
//! nothing but whitespace in them; everything inside a statement is kept as
//! written.

/// The statements of `sql`, in order, each without its terminating `;`.
pub fn split_statements(sql: &str) -> Vec<String> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut chars = sql.char_indices().peekable();
    // The character before the one being read, outside quotes and comments.
    let mut previous: Option<char> = None;

    while let Some((index, ch)) = chars.next() {
        match ch {
            ';' => {
                push_statement(&mut statements, &mut current);
                previous = None;
                continue;
            }
            '-' if matches!(chars.peek(), Some((_, '-'))) => {
                // A comment to the end of the line; the line break stays, so
                // the code after it does not join the code before it.
                for (_, next) in chars.by_ref() {
                    if next == '\n' {
                        current.push('\n');
                        break;
                    }
                }
                previous = Some('\n');
                continue;
            }
            '/' if matches!(chars.peek(), Some((_, '*'))) => {
                chars.next();
                skip_block_comment(&mut chars);
                current.push(' ');
                previous = Some(' ');
                continue;
            }
            '\'' => {
                let backslash_escapes = matches!(previous, Some('E' | 'e'))
                    && !is_identifier_char(char_before(&current, 1));
                current.push(ch);
                copy_quoted(&mut chars, &mut current, '\'', backslash_escapes);
            }
            '"' => {
                current.push(ch);
                copy_quoted(&mut chars, &mut current, '"', false);
            }
            '$' if !previous.is_some_and(is_identifier_char_strict) => {
                match dollar_tag(&sql[index..]) {
                    Some(tag) => {
                        copy_dollar_quoted(sql, index, &tag, &mut chars, &mut current);
                    }
                    None => current.push(ch),
                }
            }
            _ => current.push(ch),
        }
        previous = Some(ch);
    }
    push_statement(&mut statements, &mut current);
    statements
}

/// `statement` with its string constants and dollar-quoted bodies emptied
/// (each becomes `''`), so a check of its keywords does not read what they
/// say. Quoted identifiers are kept.
pub fn without_literals(statement: &str) -> String {
    let mut out = String::with_capacity(statement.len());
    let mut chars = statement.char_indices().peekable();
    let mut previous: Option<char> = None;
    while let Some((index, ch)) = chars.next() {
        match ch {
            '\'' => {
                let backslash_escapes = matches!(previous, Some('E' | 'e'))
                    && !is_identifier_char(char_before(&out, 1));
                copy_quoted(&mut chars, &mut String::new(), '\'', backslash_escapes);
                out.push_str("''");
            }
            '"' => {
                out.push(ch);
                copy_quoted(&mut chars, &mut out, '"', false);
            }
            '$' if !previous.is_some_and(is_identifier_char_strict) => {
                match dollar_tag(&statement[index..]) {
                    Some(tag) => {
                        copy_dollar_quoted(statement, index, &tag, &mut chars, &mut String::new());
                        out.push_str("''");
                    }
                    None => out.push(ch),
                }
            }
            _ => out.push(ch),
        }
        previous = Some(ch);
    }
    out
}

fn push_statement(statements: &mut Vec<String>, current: &mut String) {
    let statement = current.trim();
    if !statement.is_empty() {
        statements.push(statement.to_string());
    }
    current.clear();
}

/// Whether `ch` can continue an identifier (`$` included, as PostgreSQL allows).
fn is_identifier_char(ch: Option<char>) -> bool {
    ch.is_some_and(is_identifier_char_strict)
}

fn is_identifier_char_strict(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

/// The character `back` places before the end of `text` (1 is the last one).
fn char_before(text: &str, back: usize) -> Option<char> {
    text.chars().rev().nth(back)
}

type Chars<'a> = std::iter::Peekable<std::str::CharIndices<'a>>;

fn skip_block_comment(chars: &mut Chars<'_>) {
    let mut depth = 1_usize;
    while let Some((_, ch)) = chars.next() {
        match ch {
            '*' if matches!(chars.peek(), Some((_, '/'))) => {
                chars.next();
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
            '/' if matches!(chars.peek(), Some((_, '*'))) => {
                chars.next();
                depth += 1;
            }
            _ => {}
        }
    }
}

/// Copies a quoted constant or identifier up to and with its closing quote.
/// A doubled quote stands for one; with `backslash_escapes` a backslash keeps
/// the character after it from ending the constant.
fn copy_quoted(chars: &mut Chars<'_>, out: &mut String, quote: char, backslash_escapes: bool) {
    while let Some((_, ch)) = chars.next() {
        out.push(ch);
        if backslash_escapes && ch == '\\' {
            if let Some((_, escaped)) = chars.next() {
                out.push(escaped);
            }
            continue;
        }
        if ch == quote {
            if let Some((_, doubled)) = chars.next_if(|(_, next)| *next == quote) {
                out.push(doubled);
                continue;
            }
            return;
        }
    }
}

/// The tag of a dollar quote starting at the beginning of `rest` (`$$` or
/// `$name$`), if it starts one: matches PostgreSQL `scan.l` (`dolq_start` /
/// `dolq_cont`), so non-ASCII bytes are valid tag characters and `$1` is a
/// parameter rather than a quote.
fn dollar_tag(rest: &str) -> Option<String> {
    let body = rest.strip_prefix('$')?;
    let end = body.find('$')?;
    let tag = &body[..end];
    let valid = tag
        .chars()
        .next()
        .is_none_or(|first| first.is_ascii_alphabetic() || first == '_' || !first.is_ascii())
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii());
    valid.then(|| format!("${tag}$"))
}

/// Copies a dollar-quoted body, from its opening tag at `start` to its closing
/// tag, or to the end of the script if it is never closed.
fn copy_dollar_quoted(sql: &str, start: usize, tag: &str, chars: &mut Chars<'_>, out: &mut String) {
    let body_start = start + tag.len();
    let end = sql[body_start..]
        .find(tag)
        .map_or(sql.len(), |at| body_start + at + tag.len());
    out.push_str(&sql[start..end]);
    while chars.peek().is_some_and(|(index, _)| *index < end) {
        chars.next();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_end_at_semicolons_outside_quotes() {
        assert_eq!(
            split_statements("SELECT 1; SELECT 'a;b'; SELECT \"x;y\" FROM t;"),
            vec!["SELECT 1", "SELECT 'a;b'", "SELECT \"x;y\" FROM t"]
        );
    }

    #[test]
    fn doubled_quotes_stay_inside_their_constant() {
        assert_eq!(
            split_statements("SELECT 'it''s; fine'; SELECT \"we\"\"ird;\";"),
            vec!["SELECT 'it''s; fine'", "SELECT \"we\"\"ird;\""]
        );
    }

    #[test]
    fn escape_strings_take_backslashes() {
        assert_eq!(
            split_statements(r"SELECT E'a\';b'; SELECT e'\\'; SELECT 'c\'; SELECT 2;"),
            vec![
                r"SELECT E'a\';b'",
                r"SELECT e'\\'",
                r"SELECT 'c\'",
                "SELECT 2"
            ]
        );
        // An identifier ending in E before a quote is not an escape string.
        assert_eq!(
            split_statements(r"SELECT typE'\'; SELECT 3;"),
            vec![r"SELECT typE'\'", "SELECT 3"]
        );
        // A backslash at the very end of the script.
        assert_eq!(split_statements("SELECT E'\\"), vec!["SELECT E'\\"]);
    }

    #[test]
    fn dollar_quoted_bodies_keep_their_semicolons() {
        let sql = "CREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS $$\nBEGIN\n  NEW.a := 1;\n  RETURN NEW;\nEND;\n$$;\nCREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW EXECUTE FUNCTION f();";
        let statements = split_statements(sql);
        assert_eq!(statements.len(), 2);
        assert!(statements[0].ends_with("END;\n$$"));
        assert!(statements[1].starts_with("CREATE TRIGGER"));
    }

    #[test]
    fn tagged_dollar_quotes_nest_other_tags() {
        let sql = "DO $outer$ BEGIN EXECUTE $q$SELECT 1;$q$; END $outer$; SELECT 2";
        assert_eq!(
            split_statements(sql),
            vec![
                "DO $outer$ BEGIN EXECUTE $q$SELECT 1;$q$; END $outer$",
                "SELECT 2"
            ]
        );
    }

    #[test]
    fn non_ascii_dollar_quote_tags_keep_semicolons() {
        let sql = "SELECT $é$a;b$é$; SELECT $§$c;d$§$; SELECT 3";
        assert_eq!(
            split_statements(sql),
            vec!["SELECT $é$a;b$é$", "SELECT $§$c;d$§$", "SELECT 3"]
        );
    }

    #[test]
    fn parameters_and_identifiers_with_dollars_are_not_quotes() {
        assert_eq!(
            split_statements("SELECT $1; SELECT a$b$ FROM t; SELECT $ ;"),
            vec!["SELECT $1", "SELECT a$b$ FROM t", "SELECT $"]
        );
        // An unclosed body runs to the end of the script.
        assert_eq!(
            split_statements("SELECT $x$ never; closed"),
            vec!["SELECT $x$ never; closed"]
        );
        // A `$` with no second `$` after it.
        assert_eq!(split_statements("SELECT $abc"), vec!["SELECT $abc"]);
    }

    #[test]
    fn comments_are_dropped_and_nest() {
        let sql = "-- a header; with a semicolon\nSELECT 1; /* a; /* nested; */ comment */ SELECT 2 -- trailing;\n; /* only a comment */;";
        assert_eq!(split_statements(sql), vec!["SELECT 1", "SELECT 2"]);
        // A comment with no line break or close before the end of the script.
        assert_eq!(split_statements("SELECT 3 -- to the end"), vec!["SELECT 3"]);
        assert_eq!(
            split_statements("SELECT 4 /* never closed"),
            vec!["SELECT 4"]
        );
        // Code on both sides of a comment stays apart.
        assert_eq!(split_statements("SELECT--x\n5"), vec!["SELECT\n5"]);
        assert_eq!(split_statements("SELECT/*x*/6"), vec!["SELECT 6"]);
    }

    #[test]
    fn a_lone_minus_or_slash_is_an_operator() {
        assert_eq!(
            split_statements("SELECT 7 - 1; SELECT 8 / 2"),
            vec!["SELECT 7 - 1", "SELECT 8 / 2"]
        );
    }

    #[test]
    fn unclosed_quotes_run_to_the_end() {
        assert_eq!(split_statements("SELECT 'open; x"), vec!["SELECT 'open; x"]);
        assert_eq!(
            split_statements("SELECT \"open; x"),
            vec!["SELECT \"open; x"]
        );
    }

    #[test]
    fn literals_are_emptied_for_keyword_checks() {
        assert_eq!(
            without_literals("ALTER TABLE \"t\" ADD COLUMN c text DEFAULT ' SET NOT NULL'"),
            "ALTER TABLE \"t\" ADD COLUMN c text DEFAULT ''"
        );
        assert_eq!(
            without_literals("CREATE FUNCTION f() AS $b$ CREATE INDEX i ON t (c) $b$ LANGUAGE sql"),
            "CREATE FUNCTION f() AS '' LANGUAGE sql"
        );
        assert_eq!(
            without_literals(r"SELECT E'it\'s', $1, a$b"),
            "SELECT E'', $1, a$b"
        );
        assert_eq!(without_literals("SELECT 'it''s'"), "SELECT ''");
    }

    #[test]
    fn blank_scripts_have_no_statements() {
        assert!(split_statements("").is_empty());
        assert!(split_statements(" ;\n; -- nothing\n").is_empty());
    }

    #[test]
    fn non_ascii_text_is_kept_whole() {
        assert_eq!(
            split_statements("SELECT 'é;ü'; SELECT $é$ ; $é$; SELECT 'ok'"),
            vec!["SELECT 'é;ü'", "SELECT $é$ ; $é$", "SELECT 'ok'"]
        );
    }
}
