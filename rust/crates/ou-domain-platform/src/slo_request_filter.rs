//! Which of its services' requests a request SLO counts (#8444): its request filter, a traces
//! search written in the Traces explorer's own grammar (Node's `TelemetrySearchQuery`), read
//! as Node's `SloRequestFilter` reads it - each term an attribute or the span's name, and
//! every term must match - and compiled term by term by the span table's own statement
//! generator, as the explorer's query is (`SloRequestCounting.appendRequestFilterTerms`), so
//! a glob, a list, a comparison or a leading `-` means here what it means there, and every
//! value is a typed parameter.
//!
//! ```text
//! @http.route:/checkout*               an attribute, with a glob
//! -@http.route:/health                 leave these out
//! @http.request.method:[POST, PUT]     any of these
//! @http.response.status_code:>=200     a comparison
//! name:"POST /checkout"                the span's name: its operation
//! ```

use ou_db_ch::{ClickHouseError, Statement, StatementGenerator};
use ou_model_hooks::js;
use serde_json::{Map, Value};

/// The longest filter, in UTF-16 units as Node measures it (`SLO_REQUEST_FILTER_MAX_LENGTH`).
pub const SLO_REQUEST_FILTER_MAX_LENGTH: usize = 500;

/// The most terms a filter may have (`SLO_REQUEST_FILTER_MAX_TERMS`).
pub const SLO_REQUEST_FILTER_MAX_TERMS: usize = 10;

/// The span's own field a filter may name, besides its attributes
/// (`SLO_REQUEST_FILTER_NAME_FIELD`).
pub const SLO_REQUEST_FILTER_NAME_FIELD: &str = "name";

/// The Traces explorer's own fields (`SLO_REQUEST_FILTER_EXPLORER_FIELDS`). Of these a filter
/// takes only `name`: the others are what a request SLO already decides - its services, the
/// status that makes a request bad, the threshold that makes one slow, entry spans only - so
/// `status:error` copied from the explorer is refused, rather than read as an attribute named
/// "status" that no span has. `@status:` is still an attribute.
pub const SLO_REQUEST_FILTER_EXPLORER_FIELDS: [&str; 9] = [
    "service",
    "status",
    "name",
    "trace",
    "span",
    "kind",
    "hasexception",
    "statusmessage",
    "duration",
];

// The grammar itself is `ou_domain_core::telemetry_search`'s, the one copy every reader of a
// search shares (#15630).
pub use ou_domain_core::telemetry_search::{
    has_wildcard, parse_search_query, parse_search_value, predicate_to_wire_value,
    split_on_list_separators, strip_quotes, tokenize_search_query, unescape_wildcards, SearchToken,
    SearchTokenType, SearchValueOperator, SearchValuePredicate,
};

/// One term of a request filter (`SloRequestFilterTerm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SloRequestFilterTerm {
    /// The attribute's key (`http.route`), or `name` for the span's name.
    pub key: String,
    /// Whether it is an attribute rather than the span's name.
    pub is_attribute: bool,
    /// What it matches, already negated for a leading `-`.
    pub predicate: SearchValuePredicate,
}

impl SloRequestFilterTerm {
    /// The term as the span table's query (`toTermStatement`): `{attributes: {key: value}}`
    /// or `{name: value}`.
    pub fn to_query(&self) -> Map<String, Value> {
        let value = predicate_to_wire_value(&self.predicate);
        let mut query = Map::new();
        if self.is_attribute {
            let mut attributes = Map::new();
            attributes.insert(self.key.clone(), value);
            query.insert("attributes".to_string(), Value::Object(attributes));
        } else {
            query.insert(SLO_REQUEST_FILTER_NAME_FIELD.to_string(), value);
        }
        query
    }
}

/// Why a filter cannot be read (`SLO_REQUEST_FILTER_ERRORS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SloRequestFilterError {
    /// Longer than [`SLO_REQUEST_FILTER_MAX_LENGTH`].
    TooLong,
    /// More terms than [`SLO_REQUEST_FILTER_MAX_TERMS`].
    TooManyTerms,
    /// Free text, or an explorer field other than the name: the token as typed.
    FreeText(String),
}

impl SloRequestFilterError {
    /// What is wrong, in English (`getSloRequestFilterError`).
    pub fn message(&self) -> String {
        match self {
            Self::TooLong => format!(
                "The request filter can be at most {SLO_REQUEST_FILTER_MAX_LENGTH} characters long."
            ),
            Self::TooManyTerms => format!(
                "The request filter can have at most {SLO_REQUEST_FILTER_MAX_TERMS} terms."
            ),
            Self::FreeText(text) => format!(
                "The request filter takes span attributes and the span's name, such as @http.route:/checkout* or name:\"POST /checkout\". \"{text}\" is neither."
            ),
        }
    }
}

/// The filter as stored: trimmed, or `None` for no filter (`normalizeSloRequestFilter`).
pub fn normalize_slo_request_filter(raw: Option<&str>) -> Option<&str> {
    raw.map(js::trim).filter(|filter| !filter.is_empty())
}

/// The filter's terms (`parseSloRequestFilter`): none for no filter, or why it cannot be read.
pub fn parse_slo_request_filter(
    raw: Option<&str>,
) -> Result<Vec<SloRequestFilterTerm>, SloRequestFilterError> {
    let Some(filter) = normalize_slo_request_filter(raw) else {
        return Ok(Vec::new());
    };
    if js::length(filter) > SLO_REQUEST_FILTER_MAX_LENGTH {
        return Err(SloRequestFilterError::TooLong);
    }
    let tokens = parse_search_query(filter, &SLO_REQUEST_FILTER_EXPLORER_FIELDS);
    if tokens.len() > SLO_REQUEST_FILTER_MAX_TERMS {
        return Err(SloRequestFilterError::TooManyTerms);
    }
    let mut terms = Vec::with_capacity(tokens.len());
    for token in tokens {
        // `name:` is the span's name; the explorer's other fields and free text are neither
        // an attribute nor the name. Any other bare `key:value` is an attribute.
        let field_key =
            (token.token_type == SearchTokenType::Field).then(|| token.key.to_lowercase());
        let is_name = field_key.as_deref() == Some(SLO_REQUEST_FILTER_NAME_FIELD);
        let is_other_explorer_field = field_key
            .as_deref()
            .is_some_and(|key| !is_name && SLO_REQUEST_FILTER_EXPLORER_FIELDS.contains(&key));
        if token.token_type == SearchTokenType::FreeText || is_other_explorer_field {
            return Err(SloRequestFilterError::FreeText(token.raw));
        }
        terms.push(SloRequestFilterTerm {
            key: if is_name {
                SLO_REQUEST_FILTER_NAME_FIELD.to_string()
            } else {
                token.key
            },
            is_attribute: !is_name,
            predicate: token.predicate,
        });
    }
    Ok(terms)
}

/// The filter's terms, each an `AND ...` fragment of the span table's statement generator
/// (`appendRequestFilterTerms`).
pub fn request_filter_statement(
    generator: &StatementGenerator<'_>,
    terms: &[SloRequestFilterTerm],
) -> Result<Statement, ClickHouseError> {
    let mut statement = Statement::new();
    for term in terms {
        statement.append(&generator.to_where_statement(&term.to_query(), None)?);
    }
    Ok(statement)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use SearchValueOperator as Op;

    fn terms_of(raw: &str) -> Vec<SloRequestFilterTerm> {
        let parsed = parse_slo_request_filter(Some(raw));
        assert_eq!(parsed.as_ref().err(), None, "{raw}");
        parsed.unwrap_or_default()
    }

    #[test]
    fn a_request_filter_takes_attributes_and_the_span_name() {
        assert_eq!(normalize_slo_request_filter(Some("  @k:v  ")), Some("@k:v"));
        for blank in [None, Some(""), Some("   "), Some("\n\t")] {
            assert_eq!(normalize_slo_request_filter(blank), None);
            assert_eq!(parse_slo_request_filter(blank), Ok(Vec::new()));
        }
        let glob = &terms_of("@http.route:/checkout*")[0];
        assert_eq!((glob.key.as_str(), glob.is_attribute), ("http.route", true));
        assert_eq!(glob.predicate.operator, Op::Wildcard);
        let out = &terms_of("-@http.route:/health")[0];
        assert_eq!(
            (out.predicate.operator, out.predicate.value.as_str()),
            (Op::NotEquals, "/health")
        );
        let bare = &terms_of("http.request.method:POST")[0];
        assert_eq!(
            (bare.key.as_str(), bare.is_attribute),
            ("http.request.method", true)
        );
        for raw in ["name:\"POST /checkout\"", "NAME:\"POST /checkout\""] {
            let name = &terms_of(raw)[0];
            assert_eq!(
                (name.key.as_str(), name.is_attribute),
                ("name", false),
                "{raw}"
            );
            assert_eq!(name.predicate.value, "POST /checkout");
        }
        let attribute = &terms_of("@name:checkout")[0];
        assert_eq!(
            (attribute.key.as_str(), attribute.is_attribute),
            ("name", true)
        );
        let list = terms_of("@http.request.method:[POST, PUT] @http.response.status_code:>=200");
        assert_eq!(list[0].predicate.values, ["POST", "PUT"]);
        assert_eq!(list[1].predicate.operator, Op::GreaterThanOrEqual);
        let out_by_name = &terms_of("-name:\"GET /health\"")[0];
        assert_eq!(out_by_name.predicate.operator, Op::NotEquals);
        assert_eq!(
            terms_of("@status:error @service.version:2.4.1")
                .iter()
                .map(|term| (term.key.as_str(), term.is_attribute))
                .collect::<Vec<_>>(),
            [("status", true), ("service.version", true)]
        );
    }

    #[test]
    fn a_filter_that_cannot_be_read_says_why_in_nodes_words() {
        assert_eq!(
            parse_slo_request_filter(Some("@http.route:/checkout* checkout")),
            Err(SloRequestFilterError::FreeText("checkout".to_string()))
        );
        for (raw, quoted) in [
            ("status:error", "status:error"),
            ("STATUS:error", "STATUS:error"),
            ("status: error", "status:error"),
            ("service:checkout-api", "service:checkout-api"),
            ("duration:>500", "duration:>500"),
            ("hasException:true", "hasException:true"),
        ] {
            assert_eq!(
                parse_slo_request_filter(Some(&format!("@http.route:/checkout* {raw}"))),
                Err(SloRequestFilterError::FreeText(quoted.to_string())),
                "{raw}"
            );
        }
        assert!(parse_slo_request_filter(Some("\"http.route:/checkout\"")).is_err());
        let at_the_limit = format!("@k:{}", "a".repeat(SLO_REQUEST_FILTER_MAX_LENGTH - 3));
        assert!(parse_slo_request_filter(Some(&at_the_limit)).is_ok());
        assert_eq!(
            parse_slo_request_filter(Some(&format!("{at_the_limit}a"))),
            Err(SloRequestFilterError::TooLong)
        );
        let terms: Vec<String> = (0..SLO_REQUEST_FILTER_MAX_TERMS)
            .map(|i| format!("@k{i}:v"))
            .collect();
        assert_eq!(
            terms_of(&terms.join(" ")).len(),
            SLO_REQUEST_FILTER_MAX_TERMS
        );
        assert_eq!(
            parse_slo_request_filter(Some(&format!("{} @extra:v", terms.join(" ")))),
            Err(SloRequestFilterError::TooManyTerms)
        );
        assert_eq!(
            SloRequestFilterError::FreeText("checkout".to_string()).message(),
            "The request filter takes span attributes and the span's name, such as @http.route:/checkout* or name:\"POST /checkout\". \"checkout\" is neither."
        );
        assert_eq!(
            SloRequestFilterError::TooLong.message(),
            "The request filter can be at most 500 characters long."
        );
        assert_eq!(
            SloRequestFilterError::TooManyTerms.message(),
            "The request filter can have at most 10 terms."
        );
    }

    #[test]
    fn a_term_is_a_query_of_the_span_table() {
        let terms = terms_of("@http.route:/checkout* -name:\"GET /health\"");
        assert_eq!(
            Value::Object(terms[0].to_query()),
            json!({"attributes": {"http.route": {"_type": "Wildcard", "value": ["/checkout*"]}}})
        );
        assert_eq!(
            Value::Object(terms[1].to_query()),
            json!({"name": {"_type": "NotEqual", "value": "GET /health"}})
        );
    }
}
