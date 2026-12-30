//! The IP addresses that a Logs, Traces or Exceptions monitor looks for, in a project that has
//! them hashed (`HashedAddressSearch.ts`).
//!
//! An IP Address scrub rule with the action "Hash" leaves a token such as
//! `[HASHED:3f9a1c0be27d4e5a]` where an address was, in all that its project stores. A filter on
//! an address looks for the token too, as a search on the Logs page does.

use super::PgMonitorEvaluator;
use crate::anomaly::kept_reads::KeptReads;
use crate::infra_scoping::ch_quote;
use crate::monitor_keys::KeySecrets;
use data_encoding::HEXLOWER;
use ou_analytics_api::hashed_address::{hashes_addresses, HashedAddressSignal};
use ou_telemetry::scrub_built_in_patterns::BuiltInFinder;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How long a project is known to hash addresses or not: a new rule is seen within a minute.
const RULES_KEPT_FOR: Duration = Duration::from_secs(60);

/// Which projects have such a rule, by project and what they store.
pub(super) type HashingProjects = KeptReads<bool>;

/// How a project's records write the addresses that a rule hashed; as they are, without one.
#[derive(Debug, Clone, Default)]
pub(crate) struct HashedAddresses {
    hashed_in: Option<(Uuid, KeySecrets)>,
}

/// The texts that one filter looks for.
#[derive(Debug, Clone)]
pub(crate) struct LookedFor {
    pub(crate) texts: Vec<String>,
    /// Whether an address is among them with its token. ClickHouse keeps the statements it ran,
    /// and nobody is to read there which token stands for which address (#11623).
    holds_token: bool,
}

impl HashedAddresses {
    /// `texts`, and each of them that names an address as the project's records write it.
    pub(crate) fn among(&self, texts: Vec<String>) -> LookedFor {
        let given = texts.len();
        let mut looked_for = texts;
        if let Some((project_id, secrets)) = &self.hashed_in {
            let hashed = looked_for
                .iter()
                .flat_map(|text| secrets.with_addresses_hashed(*project_id, text));
            for text in hashed.collect::<Vec<_>>() {
                if !looked_for.contains(&text) {
                    looked_for.push(text);
                }
            }
        }
        LookedFor {
            holds_token: looked_for.len() > given,
            texts: looked_for,
        }
    }
}

impl LookedFor {
    /// `text`, one of these or a pattern of it, as a statement writes it.
    pub(crate) fn quoted(&self, text: &str) -> String {
        if self.holds_token {
            format!("unhex(identity('{}'))", HEXLOWER.encode(text.as_bytes()))
        } else {
            ch_quote(text)
        }
    }

    /// What `IN` compares with. Texts that are only known when the statement runs are selected.
    pub(crate) fn listed(&self) -> String {
        let quoted: Vec<String> = self.texts.iter().map(|text| self.quoted(text)).collect();
        let quoted = quoted.join(", ");
        if self.holds_token {
            format!("(SELECT arrayJoin([{quoted}]))")
        } else {
            format!("({quoted})")
        }
    }

    /// The texts as an array, which an index can be asked for: texts that are only known when the
    /// statement runs are selected.
    pub(crate) fn as_array(&self) -> String {
        let quoted: Vec<String> = self.texts.iter().map(|text| self.quoted(text)).collect();
        let quoted = quoted.join(", ");
        if self.holds_token {
            format!("(SELECT [{quoted}])")
        } else {
            format!("[{quoted}]")
        }
    }

    /// The condition that a column holds one of the texts, in any case.
    pub(crate) fn held_in(&self, column: &str) -> String {
        let held = self.texts.iter().map(|text| {
            let text = self.quoted(text);
            format!("positionCaseInsensitiveUTF8(ifNull({column}, ''), {text}) > 0")
        });
        let held = held.collect::<Vec<_>>().join(" OR ");
        if self.texts.len() > 1 {
            format!("({held})")
        } else {
            held
        }
    }
}

/// Whether a filter names an address that a rule hashes.
fn names_address(filter: &Value) -> bool {
    match filter {
        Value::String(text) => !BuiltInFinder::IpAddress.find(text, false).is_empty(),
        Value::Array(several) => several.iter().any(names_address),
        Value::Object(fields) => fields.values().any(names_address),
        _ => false,
    }
}

impl PgMonitorEvaluator {
    /// How the records of a project write the addresses that `filters` name. Its rules are read
    /// for filters with an address only, and once in a minute. A check that cannot read them
    /// judges nothing: it would find none of the records it is about.
    pub(crate) async fn hashed_addresses(
        &self,
        project_id: Uuid,
        signal: HashedAddressSignal,
        filters: Option<&Value>,
    ) -> Result<HashedAddresses, sqlx::Error> {
        let key_secrets = self.key_secrets.as_ref();
        let Some(key_secrets) = key_secrets.filter(|_| filters.is_some_and(names_address)) else {
            return Ok(HashedAddresses::default());
        };
        let project = format!("{project_id} {signal:?}");
        let is_hashing = match self.hashing_projects.get(&project) {
            Some(known) => *known,
            None => {
                let is_hashing = hashes_addresses(&self.pool, project_id, signal).await?;
                self.hashing_projects
                    .keep(&project, &Arc::new(is_hashing), 1, RULES_KEPT_FOR);
                is_hashing
            }
        };
        let hashed_in = is_hashing.then(|| (project_id, key_secrets.clone()));
        Ok(HashedAddresses { hashed_in })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_telemetry::scrub_hash_token;
    use serde_json::json;

    const ADDRESS: &str = "203.0.113.7";

    fn hashed(previous: Option<&str>) -> HashedAddresses {
        let secrets = KeySecrets::new("today's", previous.map(str::to_string));
        HashedAddresses {
            hashed_in: Some((Uuid::nil(), secrets)),
        }
    }

    fn token(secret: &str, address: &str) -> String {
        scrub_hash_token(secret, &Uuid::nil().to_string(), address)
    }

    #[test]
    fn an_address_is_looked_for_as_it_is_and_as_it_was_stored() {
        let looked_for = |text: &str| hashed(None).among(vec![text.to_string()]).texts;
        let stored = token("today's", ADDRESS);
        assert_eq!(looked_for(ADDRESS), [ADDRESS, &stored]);
        let written = "login of ip:203.0.113.7 via 2001:DB8::1, not 10.0.0.1";
        let other = token("today's", "2001:db8::1");
        assert_eq!(
            looked_for(written)[1],
            format!("login of ip:{stored} via {other}, not 10.0.0.1")
        );
        // A private address is not hashed, and a token has none in it.
        for text in ["10.0.0.1", "203.0.113", "1.2.3", &stored, ""] {
            assert_eq!(looked_for(text), [text]);
        }
        // What was stored before the secret changed has the token of the one before.
        let after_a_change = hashed(Some("yesterday's")).among(vec![ADDRESS.to_string()]);
        assert_eq!(
            after_a_change.texts,
            [
                ADDRESS.to_string(),
                stored.clone(),
                token("yesterday's", ADDRESS)
            ]
        );
        let known = vec![ADDRESS.to_string(), stored];
        assert_eq!(hashed(None).among(known.clone()).texts, known);
    }

    #[test]
    fn a_statement_tells_nobody_which_token_an_address_has() {
        let texts = vec!["it's".to_string(), ADDRESS.to_string()];
        let as_written = HashedAddresses::default().among(texts.clone());
        assert_eq!(as_written.listed(), r"('it\'s', '203.0.113.7')");
        let one = HashedAddresses::default().among(vec!["it's".to_string()]);
        let held = r"positionCaseInsensitiveUTF8(ifNull(body, ''), 'it\'s') > 0";
        assert_eq!(one.held_in("body"), held);

        let stored = token("today's", ADDRESS);
        let looked_for = hashed(None).among(texts);
        for statement in [
            looked_for.listed(),
            looked_for.as_array(),
            looked_for.held_in("body"),
        ] {
            assert!(!statement.contains(ADDRESS) && !statement.contains(&stored));
            for text in ["it's", ADDRESS, &stored] {
                let written = format!("unhex(identity('{}'))", HEXLOWER.encode(text.as_bytes()));
                assert!(statement.contains(&written), "{text} in {statement}");
            }
        }
    }

    #[test]
    fn the_rules_of_a_project_matter_to_a_filter_with_an_address() {
        for (filters, expected) in [
            (json!({ "body": "from 203.0.113.7:443" }), true),
            (
                json!({ "attributes": { "client.address": ["x", ADDRESS] } }),
                true,
            ),
            (
                json!({ "attributes": { "to": { "_type": "Search", "value": "2001:db8::1" } } }),
                true,
            ),
            (json!({ "attributes": { ADDRESS: "x" } }), false),
            (
                json!({ "body": "10.0.0.1", "lastXSecondsOfLogs": 60 }),
                false,
            ),
            (
                json!({ "telemetryServiceIds": [Uuid::new_v4()], "body": null }),
                false,
            ),
        ] {
            assert_eq!(names_address(&filters), expected, "{filters}");
        }
    }
}
