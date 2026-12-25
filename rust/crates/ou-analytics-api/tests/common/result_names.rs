//! Finds a statement whose WHERE reads one of its own results in place of a column (#16951):
//! ClickHouse looks for a name among the results first, so a chart that called its bars `time`
//! kept the bars that start in the window, and not the rows in it.

use ou_schema_ir::find_ch_table;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    text: String,
    /// In how many brackets it stands; an opening bracket counts as standing in itself.
    depth: usize,
}

/// The words and signs of a statement, without its texts in quotes.
fn tokens(statement: &str) -> Vec<Token> {
    let mut found = Vec::new();
    let mut depth = 0_usize;
    let mut chars = statement.chars().peekable();
    while let Some(ch) = chars.next() {
        let mut text = ch.to_string();
        match ch {
            '\'' => {
                while let Some(quoted) = chars.next() {
                    match quoted {
                        '\\' => {
                            chars.next();
                        }
                        '\'' => break,
                        _ => {}
                    }
                }
                text = "''".to_string();
            }
            '(' | '[' => depth += 1,
            ')' | ']' => {
                found.push(Token { text, depth });
                depth = depth.saturating_sub(1);
                continue;
            }
            '`' | '"' => {
                text = chars.by_ref().take_while(|quoted| *quoted != ch).collect();
            }
            _ if ch.is_alphanumeric() || ch == '_' => {
                while let Some(next) = chars.next_if(|c| c.is_alphanumeric() || *c == '_') {
                    text.push(next);
                }
            }
            _ if ch.is_whitespace() => continue,
            _ => {}
        }
        found.push(Token { text, depth });
    }
    found
}

fn is_any(token: &Token, words: &[&str]) -> bool {
    words
        .iter()
        .any(|word| token.text.eq_ignore_ascii_case(word))
}

/// Where the first of `words` stands in `tokens` at `depth`, before their bracket closes.
fn place_of(tokens: &[Token], depth: usize, words: &[&str]) -> Option<usize> {
    tokens
        .iter()
        .take_while(|token| token.depth >= depth)
        .position(|token| token.depth == depth && is_any(token, words))
}

/// The name of each result, and whether it is worked out rather than a column as it is.
fn results(select: &[Token], depth: usize) -> Vec<(String, bool)> {
    let is_distinct = select
        .first()
        .is_some_and(|word| is_any(word, &["distinct"]));
    select[usize::from(is_distinct)..]
        .split(|token| token.depth == depth && token.text == ",")
        .filter_map(|result| {
            let name = result.last()?.text.clone();
            let value = match result {
                [value @ .., word, _] if is_any(word, &["as"]) => value,
                value => value,
            };
            // `time`, or `l.time` of a table that is called `l`.
            let is_column = match value {
                [column] => column.text == name,
                [_, dot, column] => dot.text == "." && column.text == name,
                _ => false,
            };
            Some((name, !is_column))
        })
        .collect()
}

/// The results of `statement`, or of a statement in it, that its WHERE reads though the table it
/// reads has a column of that name.
pub fn results_read_as_columns(statement: &str) -> Vec<String> {
    let tokens = tokens(statement);
    let mut shadowed = BTreeSet::new();
    for (start, select) in tokens.iter().enumerate() {
        if !is_any(select, &["select"]) {
            continue;
        }
        let depth = select.depth;
        let rest = &tokens[start + 1..];
        let Some(from) = place_of(rest, depth, &["from"]) else {
            continue;
        };
        let source = &rest[from + 1..];
        let ends = ["group", "order", "limit", "having", "union", "settings"];
        let end = place_of(source, depth, &ends).unwrap_or_else(|| {
            source
                .iter()
                .position(|token| token.depth < depth)
                .unwrap_or(source.len())
        });
        let Some(filter) = place_of(&source[..end], depth, &["where", "prewhere"]) else {
            continue;
        };
        let columns: BTreeSet<String> = match source.first() {
            // What another statement answers.
            Some(open) if open.text == "(" => {
                let inner = &source[1..];
                let inner =
                    &inner[usize::from(inner.first().is_some_and(|t| is_any(t, &["select"])))..];
                let end = place_of(inner, open.depth, &["from"]).unwrap_or(0);
                results(&inner[..end], open.depth)
                    .into_iter()
                    .map(|(name, _)| name)
                    .collect()
            }
            _ => source[..filter]
                .iter()
                .filter_map(|word| find_ch_table(&word.text))
                .flat_map(|table| table.columns().iter().map(|column| column.key.to_string()))
                .collect(),
        };
        // A statement in the filter reads its own columns.
        let mut read = BTreeSet::new();
        let mut inside = None;
        let filter = &source[filter + 1..end];
        for (place, word) in filter.iter().enumerate() {
            if inside.is_some_and(|within| word.depth < within) {
                inside = None;
            }
            if inside.is_none() && is_any(word, &["select"]) && word.depth > depth {
                inside = Some(word.depth);
            }
            let is_called = filter.get(place + 1).is_some_and(|next| next.text == "(");
            // `LogItemV3.time` is the table's column, whatever a result is called.
            let is_of_table = place > 0 && filter[place - 1].text == ".";
            if inside.is_none() && !is_called && !is_of_table {
                read.insert(word.text.clone());
            }
        }
        for (name, is_worked_out) in results(&rest[..from], depth) {
            if is_worked_out && columns.contains(&name) && read.contains(&name) {
                shadowed.insert(name);
            }
        }
    }
    shadowed.into_iter().collect()
}

#[test]
fn a_result_named_like_a_column_the_filter_reads_is_found() {
    let bar = "toStartOfInterval(time, INTERVAL 5 MINUTE)";
    for (statement, found) in [
        (
            format!("SELECT {bar} AS time, count() AS count FROM ou.LogItemV3 WHERE time >= 1 GROUP BY time"),
            &["time"][..],
        ),
        (
            format!("SELECT {bar} AS bucket FROM ou.LogItemV3 WHERE time >= 1 AND body = 'time'"),
            &[],
        ),
        // The spans' time has another name, and a column as it is stays one.
        (
            format!("SELECT {bar} AS time, name FROM ou.SpanItemV3 WHERE startTime >= 1 AND name = 'a'"),
            &[],
        ),
        (
            "SELECT ifNull(body, '') AS body, `spanId` AS spanId FROM ou.LogItemV3 \
             WHERE positionCaseInsensitive(body, 'x') > 0 AND spanId != '' ORDER BY time"
                .to_string(),
            &["body"],
        ),
        (
            format!("SELECT {bar} AS time FROM ou.LogItemV3 WHERE LogItemV3.time >= 1"),
            &[],
        ),
        // A statement in the filter reads its own columns; one that is read from has its results.
        (
            "SELECT ifNull(body, '') AS body FROM ou.LogItemV3 WHERE time IN \
             (SELECT time FROM ou.LogItemV3 WHERE body = 'x')"
                .to_string(),
            &[],
        ),
        (
            "SELECT DISTINCT body FROM ou.LogItemV3 AS l WHERE body != ''".to_string(),
            &[],
        ),
        (
            "SELECT l.body AS body, l.time FROM ou.LogItemV3 AS l WHERE time >= 1 AND body != ''"
                .to_string(),
            &[],
        ),
        (
            "SELECT max(at) AS at, n FROM (SELECT argMax(time, version) AS at, n FROM \
             ou.MutableMetricItem WHERE name = 'a' GROUP BY n) WHERE at >= 1"
                .to_string(),
            &["at"],
        ),
    ] {
        assert_eq!(results_read_as_columns(&statement), found, "{statement}");
    }
}
