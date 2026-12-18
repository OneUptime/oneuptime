//! How the security reads compare a column with a value somebody wrote (`SecurityValueMatch.ts`):
//! whatever its case, `*` standing for anything, an address with a range of addresses. The
//! values stay out of ClickHouse's query plans and logs.

use ou_db_ch::{escape_ilike_pattern, ParamOptions, Statement};

/// What stands for any text.
pub const WILDCARD: &str = "*";

/// The name an element of a list has in a comparison.
pub const LIST_ELEMENT: &str = "__element";

fn push_value(stmt: &mut Statement, value: &str) {
    stmt.push_text_param(value, ParamOptions::keep_out_of_plan());
}

/// Any of `parts`, each in parentheses (`orAllStatements`).
pub fn or_all(parts: &[Statement]) -> Statement {
    let mut stmt = Statement::from_sql("(");
    for (index, part) in parts.iter().enumerate() {
        stmt.push_sql(if index > 0 { " OR (" } else { "(" });
        stmt.append(part);
        stmt.push_sql(")");
    }
    stmt.push_sql(")");
    stmt
}

/// Whether `expression` is an address in one of `ranges` (`buildIpInAnyRangeExpression`); text
/// that is no address is in none.
pub fn ip_in_any_range(expression: &Statement, ranges: &[String]) -> Statement {
    let mut is_address = Statement::from_sql("(isIPv4String(");
    is_address.append(expression);
    is_address.push_sql(") OR isIPv6String(");
    is_address.append(expression);
    is_address.push_sql("))");
    let parts: Vec<Statement> = ranges
        .iter()
        .map(|range| {
            let mut part = Statement::from_sql("isIPAddressInRange(if(");
            part.append(&is_address);
            part.push_sql(", ");
            part.append(expression);
            part.push_sql(", '::'), ");
            push_value(&mut part, range);
            part.push_sql(")");
            part
        })
        .collect();
    let mut stmt = Statement::from_sql("(");
    stmt.append(&is_address);
    stmt.push_sql(" AND ");
    stmt.append(&or_all(&parts));
    stmt.push_sql(")");
    stmt
}

/// A value holding `*` as `LIKE` reads it, in lower case (`wildcardValueToLikePattern`).
pub fn wildcard_to_like(value: &str) -> String {
    value
        .to_lowercase()
        .split(WILDCARD)
        .map(escape_ilike_pattern)
        .collect::<Vec<_>>()
        .join("%")
}

/// Whether `expression` is `value` (`buildTextMatchesValue`).
pub fn text_matches_value(
    expression: &Statement,
    value: &str,
    is_address_range: bool,
) -> Statement {
    if is_address_range {
        return ip_in_any_range(expression, &[value.to_string()]);
    }
    let mut stmt = Statement::from_sql("lowerUTF8(");
    stmt.append(expression);
    if value.contains(WILDCARD) {
        stmt.push_sql(") LIKE ");
        push_value(&mut stmt, &wildcard_to_like(value));
    } else {
        stmt.push_sql(") = ");
        push_value(&mut stmt, &value.to_lowercase());
    }
    stmt
}

/// Whether any element of the list `array` meets what `matches` asks of it.
pub fn any_element(array: &Statement, matches: impl FnOnce(&Statement) -> Statement) -> Statement {
    let mut stmt = Statement::from_sql(format!("arrayExists({LIST_ELEMENT} -> "));
    stmt.append(&matches(&Statement::from_sql(LIST_ELEMENT)));
    stmt.push_sql(", ");
    stmt.append(array);
    stmt.push_sql(")");
    stmt
}
