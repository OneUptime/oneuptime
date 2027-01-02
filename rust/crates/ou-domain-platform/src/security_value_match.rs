//! How the security reads compare a column with a value somebody wrote (`SecurityValueMatch.ts`):
//! whatever its case, `*` standing for anything, an address with a range of addresses. The
//! values stay out of ClickHouse's query plans and logs.

use ou_db_ch::value_match::{canonical_ip_literal, canonical_ip_or_lower_sql, wildcard_to_like};
use ou_db_ch::{text_of_row, ParamOptions, Statement};
use ou_schema_ir::find_ch_table;

pub use ou_db_ch::value_match::{canonicalize_cidr_range, ip_in_any_range, or_all, WILDCARD};

/// The name an element of a list has in a comparison.
pub const LIST_ELEMENT: &str = "__element";

fn push_value(stmt: &mut Statement, value: &str) {
    stmt.push_text_param(value, ParamOptions::keep_out_of_plan());
}

/// The text column `name` of a security event, to search it or hold it to a pattern.
///
/// On some of those that have few different values ClickHouse has an index, which says what the
/// events of every project have. It is asked for none of this text, as it takes the project to work
/// it out, which is in no index (see [`ou_db_ch::not_by_index`]).
pub fn searched_column(name: &str) -> Statement {
    let of_few_values = find_ch_table("SecurityEventItemV1")
        .and_then(|events| events.find_column(name))
        .filter(|column| column.is_low_cardinality);
    let Some(column) = of_few_values else {
        return Statement::from_sql(name);
    };
    let mut text = Statement::from_sql("if(ignore(projectId), '', ");
    text.append(&text_of_row(column, None));
    text.push_sql(")");
    text
}

/// Whether `expression` is `value` (`buildTextMatchesValue`). Canonicalizes IPv4-mapped IPv6
/// addresses (`::ffff:a.b.c.d` -> `a.b.c.d`) so exceptions match both spellings identically.
pub fn text_matches_value(
    expression: &Statement,
    value: &str,
    is_address_range: bool,
) -> Statement {
    if is_address_range {
        return ip_in_any_range(expression, &[value.to_string()]);
    }
    if value.contains(WILDCARD) {
        let mut stmt = canonical_ip_or_lower_sql(expression);
        stmt.push_sql(" LIKE ");
        push_value(&mut stmt, &wildcard_to_like(value));
        return stmt;
    }
    if let Some(canon) = canonical_ip_literal(value) {
        let mut stmt = canonical_ip_or_lower_sql(expression);
        stmt.push_sql(" = ");
        push_value(&mut stmt, &canon);
        return stmt;
    }
    let mut stmt = Statement::from_sql("lowerUTF8(");
    stmt.append(expression);
    stmt.push_sql(") = ");
    push_value(&mut stmt, &value.to_lowercase());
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
