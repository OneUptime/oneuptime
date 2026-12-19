//! An SLO's metric search read into its terms (Node's `parseSloMetricSearch`), in the
//! Metrics explorer's grammar (`TelemetrySearchQuery.parseSearchQuery`, with no fields it
//! knows: [`crate::telemetry_search`]): `@k:v`, `k:v`, a leading `-`, a glob, a list, a
//! comparison. A move reads an SLO's filter through it to find the one account the filter
//! names ([`super::chart_moves`]).

use crate::telemetry_search::{parse_search_query, SearchTokenType, SearchValuePredicate};
use ou_model_hooks::js;

/// The longest metric search, in UTF-16 units (`SLO_METRIC_FILTER_MAX_LENGTH`).
pub const SLO_METRIC_FILTER_MAX_LENGTH: usize = 500;

/// The most terms a metric search may have (`SLO_METRIC_FILTER_MAX_TERMS`).
pub const SLO_METRIC_FILTER_MAX_TERMS: usize = 10;

/// One term of a metric search (`SloMetricAttributeTerm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SloMetricAttributeTerm {
    /// The attribute's key.
    pub key: String,
    /// What it matches, already negated for a leading `-`.
    pub predicate: SearchValuePredicate,
}

/// A metric search read (`ParsedSloMetricSearch`): its terms, or that it has a problem - too
/// long, too many terms, or free text - and then no terms.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedSloMetricSearch {
    /// Its terms, every one of which must match.
    pub terms: Vec<SloMetricAttributeTerm>,
    /// Whether it cannot be read.
    pub has_problem: bool,
}

/// `parseSloMetricSearch`: a metric search - an SLO's good condition or its filter - read into
/// its terms. Every term is an attribute: `@k:v`, or `k:v`. One too long, of too many terms
/// or with free text has a problem, and no terms.
pub fn parse_slo_metric_search(raw: Option<&str>) -> ParsedSloMetricSearch {
    let Some(search) = raw.map(js::trim).filter(|search| !search.is_empty()) else {
        return ParsedSloMetricSearch::default();
    };
    let problem = ParsedSloMetricSearch {
        terms: Vec::new(),
        has_problem: true,
    };
    if js::length(search) > SLO_METRIC_FILTER_MAX_LENGTH {
        return problem;
    }
    // No field is known: a bare key is an attribute too.
    let tokens = parse_search_query(search, &[]);
    if tokens.len() > SLO_METRIC_FILTER_MAX_TERMS {
        return problem;
    }
    let mut terms = Vec::with_capacity(tokens.len());
    for token in tokens {
        if token.token_type == SearchTokenType::FreeText {
            return problem;
        }
        terms.push(SloMetricAttributeTerm {
            key: token.key,
            predicate: token.predicate,
        });
    }
    ParsedSloMetricSearch {
        terms,
        has_problem: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_search::SearchValueOperator;

    fn equals(key: &str, value: &str) -> SloMetricAttributeTerm {
        SloMetricAttributeTerm {
            key: key.to_string(),
            predicate: SearchValuePredicate {
                operator: SearchValueOperator::Equals,
                value: value.to_string(),
                values: Vec::new(),
            },
        }
    }

    #[test]
    fn a_search_of_attributes_reads_into_its_terms() {
        let id = "/subscriptions/s/resourceGroups/rg/providers/Microsoft.DocumentDB/databaseAccounts/orders-db";
        assert_eq!(
            parse_slo_metric_search(Some(&format!("@azuremonitor.resource_id:\"{id}\""))),
            ParsedSloMetricSearch {
                terms: vec![equals("azuremonitor.resource_id", id)],
                has_problem: false,
            }
        );
        // A bare key is an attribute here too; a space after "@key:" is no new token.
        assert_eq!(
            parse_slo_metric_search(Some("region:eu @tier: gold")).terms,
            vec![equals("region", "eu"), equals("tier", "gold")]
        );
        assert_eq!(
            parse_slo_metric_search(Some("@k:[only]")).terms,
            vec![equals("k", "only")]
        );
        // "-@k:!v" is "not not v": v.
        assert_eq!(
            parse_slo_metric_search(Some("-@k:!v")).terms,
            vec![equals("k", "v")]
        );
        assert_eq!(
            parse_slo_metric_search(Some("@k:a\\*b")).terms,
            vec![equals("k", "a*b")]
        );
    }

    #[test]
    fn what_is_not_an_equal_term_says_so() {
        let operator_of = |search: &str| {
            parse_slo_metric_search(Some(search))
                .terms
                .first()
                .map(|term| term.predicate.operator)
        };
        assert_eq!(operator_of("-@k:v"), Some(SearchValueOperator::NotEquals));
        assert_eq!(operator_of("@k:~v"), Some(SearchValueOperator::Contains));
        assert_eq!(operator_of("@k:v*"), Some(SearchValueOperator::Wildcard));
        assert_eq!(operator_of("@k:[a, b]"), Some(SearchValueOperator::In));
        assert_eq!(
            operator_of("@k:(a OR b*)"),
            Some(SearchValueOperator::Wildcard)
        );
        assert_eq!(
            operator_of("@k:>=5"),
            Some(SearchValueOperator::GreaterThanOrEqual)
        );
        assert_eq!(operator_of("@k:<5"), Some(SearchValueOperator::LessThan));
        assert_eq!(operator_of("@k:*"), Some(SearchValueOperator::Exists));
        assert_eq!(operator_of("@k:[]"), Some(SearchValueOperator::Contains));
    }

    #[test]
    fn a_search_that_cannot_be_read_has_a_problem_and_no_terms() {
        assert_eq!(
            parse_slo_metric_search(None),
            ParsedSloMetricSearch::default()
        );
        assert_eq!(
            parse_slo_metric_search(Some("   ")),
            ParsedSloMetricSearch::default()
        );
        for search in [
            "checkout".to_string(),
            "@k:v free words".to_string(),
            "\"@k:v\"".to_string(),
            format!("@k:{}", "v".repeat(SLO_METRIC_FILTER_MAX_LENGTH)),
            (0..=SLO_METRIC_FILTER_MAX_TERMS)
                .map(|n| format!("@k{n}:v"))
                .collect::<Vec<_>>()
                .join(" "),
        ] {
            assert_eq!(
                parse_slo_metric_search(Some(&search)),
                ParsedSloMetricSearch {
                    terms: Vec::new(),
                    has_problem: true,
                },
                "{search}"
            );
        }
        // "AND", "OR" and "NOT" alone are no terms; "@key" alone is none either.
        assert_eq!(
            parse_slo_metric_search(Some("@a:1 AND @b:2 OR NOT @c")).terms,
            vec![equals("a", "1"), equals("b", "2")]
        );
        // Prose with a colon stays prose; a bare key before a link is still a key.
        assert!(parse_slo_metric_search(Some("12:30")).has_problem);
        assert!(parse_slo_metric_search(Some("https://example.com")).has_problem);
        assert_eq!(
            parse_slo_metric_search(Some("url:https://example.com")).terms,
            vec![equals("url", "https://example.com")]
        );
    }
}
