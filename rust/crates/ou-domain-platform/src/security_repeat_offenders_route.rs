//! Whether addresses were blocked before (`POST /security-block/repeat-offenders`, Node's
//! `SecurityBlockAPI.readRepeatOffenders` and `SecurityRepeatOffenderNetworks`): every block of
//! each in the 30 days before a case opened - of the address, of a range around it, or of a
//! network its Cloudflare events say it sent from - so the case says "Blocked twice before, last
//! on 12 Nov (case CASE-812)" and its block step offers the ladder's next step. A case's own
//! blocks are left out; an address blocked never before is left out of the answer. It takes the
//! permission to read the blocklist; the case is read as the caller reads it, and so is the block
//! named as the last one.

use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, CallerGuard, Check};
use crate::custom_domain_readiness::no_cache_json;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::security_automatic_response::repeat_offenders::{
    read_record, record_before, summary_json, WINDOW_DAYS,
};
use crate::security_automatic_response::signed_in::address_spellings;
use crate::security_data_hooks::network_address_block::is_single_address;
use crate::security_data_hooks::security_block_rules::{read_asn, read_asn_number, read_value};
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
    TimeoutOverflowMode,
};
use ou_db_pg::find_table;
use ou_db_pg::server_products::ProductKey;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// The most values one read asks about (`SECURITY_BLOCK_FOR_VALUES_MAX`).
pub(crate) const VALUES_MAX: usize = 50;

/// The longest text read as a value.
const VALUE_TEXT_MAX: usize = 100;

/// The most networks one address is read as having sent from (`MAX_ASNS_PER_ADDRESS`).
pub(crate) const MAX_ASNS_PER_ADDRESS: usize = 5;

/// The most addresses one read of their networks asks about (`MAX_ADDRESSES_PER_READ`).
pub(crate) const MAX_ADDRESSES_PER_READ: usize = 50;

/// The ASN Cloudflare's firewall events carry for each request
/// (`SECURITY_ATTACK_NETWORK_ASN_ATTRIBUTE`).
pub(crate) const NETWORK_ASN_ATTRIBUTE: &str = "cloudflare.client.asn";

/// Who may ask, in Node's order and words: the permission to read the blocklist.
static REPEAT_OFFENDERS: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Principal,
    Check::CanRead(
        "SecurityBlock",
        "Reading where the blocklist is enforced takes a role that can read the blocklist.",
    ),
]);

/// The addresses asked about, as blocks write them, each with every spelling an event may hold it
/// in; a value that is no single address is left out (`getAddressSpellingsToRead`).
pub(crate) fn spellings_to_read(addresses: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut spellings_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for address in addresses {
        let Some(read) = read_value(address) else {
            continue;
        };
        if !read.block.as_ref().is_some_and(is_single_address)
            || spellings_of.contains_key(&read.value)
        {
            continue;
        }
        if spellings_of.len() >= MAX_ADDRESSES_PER_READ {
            break;
        }
        let spellings = address_spellings(&read.value);
        let spellings = if spellings.is_empty() {
            vec![read.value.clone()]
        } else {
            spellings
        };
        spellings_of.insert(read.value, spellings);
    }
    spellings_of
}

/// The read of the networks each spelling's events named (`buildAddressAsnsStatement`).
fn asns_statement(
    database: &str,
    project_id: Uuid,
    spellings: &[String],
    (since, until): (DateTime<Utc>, DateTime<Utc>),
) -> Statement {
    let mut stmt = Statement::from_sql(format!(
        "SELECT principalIp AS address, groupUniqArray({MAX_ASNS_PER_ADDRESS})(attributes["
    ));
    stmt.push_param(ChParamType::String, NETWORK_ASN_ATTRIBUTE);
    stmt.push_sql("]) AS asns FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(until));
    stmt.push_sql(" AND principalIp IN ");
    stmt.push_hex_set_param(spellings);
    stmt.push_sql(" AND attributes[");
    stmt.push_param(ChParamType::String, NETWORK_ASN_ATTRIBUTE);
    stmt.push_sql("] != '' GROUP BY address LIMIT ");
    stmt.push_param(ChParamType::Int64, spellings.len().max(1).to_string());
    stmt
}

/// A network as a campaign names it: "14061", or "AS14061" (`readCampaignAsn`).
fn campaign_asn(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => read_asn_number(&number.to_string()),
        Value::String(text) => read_asn(text).or_else(|| read_asn_number(text)),
        _ => None,
    }
}

/// The rows, as each address asked about's networks: the spellings an event held it in added up,
/// each network once, at most five (`readAddressAsnRows`).
pub(crate) fn read_asn_rows(
    spellings_of: &BTreeMap<String, Vec<String>>,
    rows: &[Value],
) -> BTreeMap<String, Vec<String>> {
    let address_of: HashMap<&str, &str> = spellings_of
        .iter()
        .flat_map(|(address, spellings)| {
            spellings
                .iter()
                .map(move |spelling| (spelling.as_str(), address.as_str()))
        })
        .collect();
    let mut asns_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in rows {
        let spelling = row
            .get("address")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some(address) = address_of.get(spelling) else {
            continue;
        };
        let asns = asns_of.entry((*address).to_string()).or_default();
        for value in row
            .get("asns")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            if let Some(asn) = campaign_asn(value) {
                if !asns.contains(&asn) && asns.len() < MAX_ASNS_PER_ADDRESS {
                    asns.push(asn);
                }
            }
        }
    }
    asns_of.retain(|_, asns| !asns.is_empty());
    asns_of
}

/// The networks each address's Cloudflare events named between `since` and `until`; a read that
/// fails reads as no network (`SecurityRepeatOffenderNetworks.readAsns`).
async fn read_asns(
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    addresses: &[String],
    window: (DateTime<Utc>, DateTime<Utc>),
) -> BTreeMap<String, Vec<String>> {
    let spellings_of = spellings_to_read(addresses);
    let spellings: Vec<String> = spellings_of.values().flatten().cloned().collect();
    let Some(clickhouse) = clickhouse.filter(|_| !spellings.is_empty()) else {
        return BTreeMap::new();
    };
    let settings = QuerySettings {
        max_execution_time_secs: Some(15),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let statement = asns_statement(clickhouse.database(), project_id, &spellings, window);
    match clickhouse
        .query_readonly_statement_json_values(&statement, &settings)
        .await
    {
        Ok(rows) => read_asn_rows(&spellings_of, &rows),
        Err(error) => {
            tracing::warn!(%project_id, %error, "SecurityRepeatOffenderNetworks: could not read the addresses' networks; their records count their own blocks only");
            BTreeMap::new()
        }
    }
}

/// The values asked about: text of at most a hundred characters, as blocks write it, each once,
/// at most fifty.
fn asked_values(body: &Value) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    for value in body
        .get("values")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let Some(read) = value
            .as_str()
            .filter(|text| text.encode_utf16().count() <= VALUE_TEXT_MAX)
            .and_then(read_value)
        else {
            continue;
        };
        if !values.contains(&read.value) {
            values.push(read.value);
        }
    }
    values.truncate(VALUES_MAX);
    values
}

/// `POST /security-block/repeat-offenders` with `{ values, securityCaseId? }`:
/// `{ offenders: [{ value, offenceCount, suggestedDuration, last }] }`.
pub(crate) async fn post_repeat_offenders(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        REPEAT_OFFENDERS.checks,
        REPEAT_OFFENDERS.envelope,
        &state,
        &headers,
        &no_params,
        &body,
    )
    .await
    {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    let project = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok());
    let (Some(pool), Some(project)) = (state.store.pg_pool(), project) else {
        return REPEAT_OFFENDERS.unavailable_response();
    };
    let values = asked_values(&body);
    let case_id = body
        .get("securityCaseId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let service = dashboard_pg_service(pool, &state);
    let mut before = Utc::now();
    let mut excluding_case: Option<String> = None;
    if !case_id.is_empty() {
        let Ok(case) = Uuid::try_parse(case_id) else {
            return PlatformError::Thrown {
                code: ou_wire::ExceptionCode::BadDataException,
                message: "A valid case ID is required.".to_string(),
            }
            .into_response();
        };
        // A case the caller may not read is not found.
        let Some(table) = find_table("SecurityCase") else {
            return PlatformError::Internal("Unknown table: SecurityCase".to_string())
                .into_response();
        };
        let query: Map<String, Value> = [
            ("_id".to_string(), json!(case.to_string())),
            ("projectId".to_string(), json!(project.to_string())),
        ]
        .into_iter()
        .collect();
        let select: Map<String, Value> = [
            ("_id".to_string(), json!(true)),
            ("createdAt".to_string(), json!(true)),
        ]
        .into_iter()
        .collect();
        let found = match service
            .find_by(table, query, Some(&select), None, 0, 1, &props, false)
            .await
        {
            Ok(found) => found.rows,
            Err(error) => return map_db_error(error).into_response(),
        };
        let Some(row) = found.first() else {
            return PlatformError::Thrown {
                code: ou_wire::ExceptionCode::NotFoundException,
                message: "Security case not found.".to_string(),
            }
            .into_response();
        };
        // A row's time, as text or as a typed `{ "_type": "DateTime", "value": ... }`.
        if let Some(created) = row
            .get("createdAt")
            .and_then(|created| created.get("value").unwrap_or(created).as_str())
            .and_then(|text| DateTime::parse_from_rfc3339(text.trim()).ok())
        {
            before = created.with_timezone(&Utc);
        }
        excluding_case = Some(case.to_string());
    }
    // The networks each address sent from, as its Cloudflare events named them.
    let asns_of = read_asns(
        state.store.clickhouse_client(),
        project,
        &values,
        (before - Duration::days(WINDOW_DAYS), before),
    )
    .await;
    let mut offenders: Vec<Value> = Vec::new();
    for value in &values {
        let asns = asns_of.get(value).cloned().unwrap_or_default();
        let record = match read_record(pool, project, value, before, &asns).await {
            Ok(record) => record,
            Err(error) => {
                return PlatformError::Internal(format!(
                    "Could not read how often {value} was blocked: {error}"
                ))
                .into_response()
            }
        };
        let record = record_before(&record, before, excluding_case.as_deref());
        if record.offence_count > 0 {
            match record.as_seen_by(&service, &props).await {
                Ok(record) => offenders.push(summary_json(&record)),
                Err(error) => return map_db_error(error).into_response(),
            }
        }
    }
    no_cache_json(json!({ "offenders": offenders }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_addresss_networks_are_read_from_each_spelling_its_events_held_it_in() {
        let spellings = spellings_to_read(&[
            "2001:db8::7".to_string(),
            "198.51.100.0/24".to_string(),
            "198.51.100.7".to_string(),
        ]);
        assert_eq!(spellings.len(), 2);
        let rows = vec![
            json!({ "address": "2001:0db8:0000:0000:0000:0000:0000:0007", "asns": ["14061", "AS14061"] }),
            json!({ "address": "2001:db8::7", "asns": [16509] }),
            json!({ "address": "198.51.100.7", "asns": ["not an asn"] }),
            json!({ "address": "203.0.113.1", "asns": ["AS1"] }),
        ];
        let asns = read_asn_rows(&spellings, &rows);
        assert_eq!(
            asns.get("2001:db8::7"),
            Some(&vec!["AS14061".to_string(), "AS16509".to_string()])
        );
        assert_eq!(asns.get("198.51.100.7"), None);

        let now = Utc::now();
        let flat_spellings: Vec<String> = spellings.values().flatten().cloned().collect();
        let stmt = asns_statement(
            "oneuptime",
            Uuid::nil(),
            &flat_spellings,
            (now - Duration::days(30), now),
        );
        assert!(stmt.sql.contains("groupUniqArray(5)"), "{}", stmt.sql);
        assert!(stmt.sql.contains(".SecurityEventItemV1"), "{}", stmt.sql);
        assert!(stmt.sql.contains("principalIp IN "), "{}", stmt.sql);
        assert!(stmt.sql.contains("GROUP BY address LIMIT "), "{}", stmt.sql);
    }

    #[test]
    fn the_values_asked_about_are_addresses_and_ranges_once_each() {
        assert_eq!(
            asked_values(
                &json!({ "values": ["198.51.100.7", " 198.51.100.7", "198.51.100.0/24", "evil.example", 1] })
            ),
            ["198.51.100.7", "198.51.100.0/24"]
        );
    }
}
