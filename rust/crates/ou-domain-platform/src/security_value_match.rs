//! How the security reads compare a column with a value somebody wrote (`SecurityValueMatch.ts`):
//! whatever its case, `*` standing for anything, an address with a range of addresses. The
//! values stay out of ClickHouse's query plans and logs.

use ou_db_ch::value_match::wildcard_to_like;
use ou_db_ch::{ParamOptions, Statement};

pub use ou_db_ch::value_match::{ip_in_any_range, or_all, WILDCARD};

/// The name an element of a list has in a comparison.
pub const LIST_ELEMENT: &str = "__element";

fn push_value(stmt: &mut Statement, value: &str) {
    stmt.push_text_param(value, ParamOptions::keep_out_of_plan());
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
