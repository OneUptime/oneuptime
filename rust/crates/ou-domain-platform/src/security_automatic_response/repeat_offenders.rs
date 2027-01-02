//! The repeat-offender ladder (Node's `Types/SecurityAutomaticResponse/SecurityRepeatOffenders.ts`
//! and `Server/Utils/SecurityAutomaticResponse/SecurityRepeatOffenders.ts`): how many times an
//! address or a network was blocked in the last 30 days, and how long its next block lasts.
//! Addresses churn - a cloud VM, a NAT, a phone - so a first block is short, and an address that
//! comes back earns a longer one: 1 hour the first time, then 24 hours, then 7 days.
//!
//! Every block in the window counts - a person's, a playbook's, a policy's - of the address, of a
//! range around it, or of a network its Cloudflare events say it sent from, by its ASN; for a
//! network, of the network, a range around it or inside it, or an address inside it. A block
//! lifted counts for nothing: somebody ended it on purpose. Read from the blocklist, which keeps
//! every block it ever made, as OneUptime: a policy and a campaign ask it for any reader. A person
//! is told how many there were, and the latest of those that they read
//! ([`OffenderRecord::as_seen_by`]).

use super::policy::{BlockDuration, ACTION_CHALLENGE};
use crate::security_data_hooks::common::table;
use crate::security_data_hooks::network_address_block::{
    contains_block, is_single_address, AddressFamily, NetworkAddressBlock,
};
use crate::security_data_hooks::security_block_rules::{read_asn, read_value, STATE_LIFTED};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The window a record reads (`SECURITY_REPEAT_OFFENDER_WINDOW_IN_MS`): 30 days.
pub const WINDOW_DAYS: i64 = 30;

/// The most blocks of a project one read takes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// The most blocks of addresses inside a wide network one read takes
/// (`SECURITY_REPEAT_OFFENDER_MAX_ADDRESS_BLOCKS`).
pub const MAX_ADDRESS_BLOCKS: i64 = 5_000;

/// The widest range whose every address a read lists one by one: an IPv4 /24
/// (`SECURITY_SIGNED_IN_ENUMERATED_IPV4_PREFIX`).
pub const ENUMERATED_IPV4_PREFIX: u32 = 24;

/// The rungs, shortest first (`SECURITY_REPEAT_OFFENDER_LADDER`).
pub const LADDER: [BlockDuration; 3] = [
    BlockDuration::OneHour,
    BlockDuration::OneDay,
    BlockDuration::SevenDays,
];

/// One earlier block of the address or network (`SecurityRepeatOffenderBlock`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffenderBlock {
    /// Its `_id`.
    pub security_block_id: String,
    /// What it blocked: the address, a range around it, or one inside the network.
    pub value: String,
    /// `Block` or `Challenge`.
    pub action: &'static str,
    /// Who made it.
    pub source: String,
    /// Its state now.
    pub state: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// The case it was made from.
    pub security_case_id: Option<String>,
    /// That case's number as the project shows it ("CASE-812").
    pub case_number: Option<String>,
}

/// How often an address or network was blocked lately (`SecurityRepeatOffenderRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffenderRecord {
    /// The address or network asked about, as blocks are written.
    pub value: String,
    /// The window's start.
    pub since: DateTime<Utc>,
    /// Every block of it in the window, the latest first, lifted ones too.
    pub blocks: Vec<OffenderBlock>,
    /// The ones that count: not lifted.
    pub offence_count: usize,
    /// The latest that counts.
    pub last: Option<OffenderBlock>,
}

impl OffenderRecord {
    /// The record as `props` may be told of it: the latest that counts is the latest of those that
    /// they read, as a label on the incident of a case keeps the blocks made for the case from some.
    /// How many count is the ladder's, and the same for everyone.
    ///
    /// # Errors
    ///
    /// When it cannot be read which of them they read.
    pub async fn as_seen_by(
        mut self,
        service: &PgService,
        props: &InteractionProps,
    ) -> Result<Self, DbError> {
        let offences = || self.blocks.iter().filter(|held| is_offence(held));
        let ids: Vec<Uuid> = offences()
            .filter_map(|held| Uuid::parse_str(&held.security_block_id).ok())
            .collect();
        let read = match service
            .ids_read_among(table("SecurityBlock")?, &ids, props)
            .await
        {
            Ok(read) => read,
            // Who may make blocks without reading the blocklist.
            Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Vec::new(),
            Err(error) => return Err(error),
        };
        let latest = read.first().map(Uuid::to_string);
        let last = offences()
            .find(|held| Some(&held.security_block_id) == latest.as_ref())
            .cloned();
        self.last = last;
        Ok(self)
    }
}

/// Whether a block counts as an offence: one nobody lifted (`isSecurityRepeatOffence`).
pub fn is_offence(block: &OffenderBlock) -> bool {
    block.state != STATE_LIFTED
}

/// How long the next block lasts: `first` for an address with no offence in the window, a rung
/// higher for each, and 7 days at most; a first length off the ladder starts at its foot
/// (`getSecurityRepeatOffenderDuration`).
pub fn next_duration(first: BlockDuration, offence_count: usize) -> BlockDuration {
    let start = LADDER.iter().position(|rung| *rung == first).unwrap_or(0);
    let rung = start.saturating_add(offence_count).min(LADDER.len() - 1);
    LADDER
        .get(rung)
        .copied()
        .unwrap_or(BlockDuration::SevenDays)
}

/// Which rung a length is, from 1; 0 off the ladder (`getSecurityRepeatOffenderRung`).
fn rung_of(duration: BlockDuration) -> usize {
    LADDER
        .iter()
        .position(|rung| *rung == duration)
        .map_or(0, |index| index + 1)
}

/// What a person is offered to block a repeat offender for: the ladder's next step from its foot,
/// never less than the 24 hours a person's block lasts by default
/// (`getSecurityRepeatOffenderSuggestedDuration`).
pub fn suggested_duration(offence_count: usize) -> BlockDuration {
    let climbed = next_duration(BlockDuration::OneHour, offence_count);
    if rung_of(climbed) < rung_of(BlockDuration::OneDay) {
        BlockDuration::OneDay
    } else {
        climbed
    }
}

/// The record as it stood when something began - a case opened: only the blocks made before
/// it, and none made for that case itself (`getSecurityRepeatOffenderRecordBefore`).
pub fn record_before(
    record: &OffenderRecord,
    before: DateTime<Utc>,
    excluding_case_id: Option<&str>,
) -> OffenderRecord {
    let blocks: Vec<OffenderBlock> = record
        .blocks
        .iter()
        .filter(|block| {
            block.created_at < before
                && excluding_case_id
                    .is_none_or(|case| block.security_case_id.as_deref() != Some(case))
        })
        .cloned()
        .collect();
    let offences: Vec<&OffenderBlock> = blocks.iter().filter(|block| is_offence(block)).collect();
    OffenderRecord {
        value: record.value.clone(),
        since: record.since,
        offence_count: offences.len(),
        last: offences.first().map(|block| (*block).clone()),
        blocks,
    }
}

/// What the Dashboard is told of a repeat offender (`summarizeSecurityRepeatOffender` and
/// `writeSecurityRepeatOffenderSummary`): how many times, the latest, and how long its next block
/// lasts.
pub fn summary_json(record: &OffenderRecord) -> Value {
    json!({
        "value": record.value,
        "offenceCount": record.offence_count,
        "suggestedDuration": suggested_duration(record.offence_count).as_str(),
        "last": record.last.as_ref().map(|last| json!({
            "createdAt": last.created_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "action": last.action,
            "value": last.value,
            "securityCaseId": last.security_case_id,
            "caseNumber": last.case_number,
        })),
    })
}

/// The addresses a read lists one by one: the address itself, or every address of an IPv4 range
/// no wider than a /24; `None` for a wider range, which is matched as a range
/// (`listSecuritySignedInAddresses`).
pub fn list_addresses(value: &str, block: &NetworkAddressBlock) -> Option<Vec<String>> {
    if is_single_address(block) {
        return Some(vec![value.to_string()]);
    }
    if block.family != AddressFamily::V4 || block.prefix_length < ENUMERATED_IPV4_PREFIX {
        return None;
    }
    let first = block
        .groups
        .iter()
        .take(2)
        .fold(0u32, |address, group| (address << 16) | u32::from(*group));
    let count = 1u32 << (32 - block.prefix_length);
    Some(
        (0..count)
            .map(|offset| std::net::Ipv4Addr::from(first.wrapping_add(offset)).to_string())
            .collect(),
    )
}

/// Whether two blocks share an address: one holds the other (`NetworkAddressBlockUtil.overlaps`).
fn overlaps(left: &NetworkAddressBlock, right: &NetworkAddressBlock) -> bool {
    contains_block(left, right) || contains_block(right, left)
}

/// One read of the window's blocks: the condition after the project's and the window's.
struct BlockRead<'a> {
    condition: &'a str,
    texts: Vec<String>,
    limit: i64,
}

async fn read_blocks(
    pool: &PgPool,
    project_id: Uuid,
    since: DateTime<Utc>,
    read: &BlockRead<'_>,
) -> Result<Vec<OffenderBlock>, sqlx::Error> {
    let sql = format!(
        r#"SELECT b."_id", b."value", b."action", b."source", b."state", b."createdAt",
                  b."securityCaseId", c."caseNumberWithPrefix"
           FROM "SecurityBlock" b
           LEFT JOIN "SecurityCase" c ON c."_id" = b."securityCaseId" AND c."deletedAt" IS NULL
           WHERE b."projectId" = $1 AND b."deletedAt" IS NULL AND b."createdAt" >= $2
             AND {}
           ORDER BY b."createdAt" DESC
           LIMIT $4"#,
        read.condition
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(since)
        .bind(&read.texts)
        .bind(read.limit)
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            let action: Option<String> = row.try_get("action")?;
            Ok(OffenderBlock {
                security_block_id: row.try_get::<Uuid, _>("_id")?.to_string(),
                value: row
                    .try_get::<Option<String>, _>("value")?
                    .unwrap_or_default(),
                action: if action.as_deref() == Some(ACTION_CHALLENGE) {
                    ACTION_CHALLENGE
                } else {
                    super::policy::ACTION_BLOCK
                },
                source: row
                    .try_get::<Option<String>, _>("source")?
                    .unwrap_or_else(|| "Person".to_string()),
                state: row
                    .try_get::<Option<String>, _>("state")?
                    .unwrap_or_else(|| "Active".to_string()),
                created_at: row
                    .try_get::<Option<DateTime<Utc>>, _>("createdAt")?
                    .unwrap_or_else(Utc::now),
                security_case_id: row
                    .try_get::<Option<Uuid>, _>("securityCaseId")?
                    .map(|id| id.to_string()),
                case_number: row.try_get("caseNumberWithPrefix")?,
            })
        })
        .collect()
}

/// How often the address or network `value` was blocked in the 30 days before `now`, every block
/// the latest first (`SecurityRepeatOffenders.read`). `asns`: the networks an address sent
/// from, by their ASN, whose blocks and challenges count too; read for an address only.
///
/// # Errors
///
/// The value is no address or range, or the blocklist cannot be read.
pub async fn read_record(
    pool: &PgPool,
    project_id: Uuid,
    value: &str,
    now: DateTime<Utc>,
    asns: &[String],
) -> Result<OffenderRecord, String> {
    let since = now - Duration::days(WINDOW_DAYS);
    let read = read_value(value)
        .filter(|read| read.block.is_some())
        .ok_or_else(|| format!("{value} is not an IP address or range."))?;
    let Some(block) = read.block.as_ref() else {
        return Err(format!("{value} is not an IP address or range."));
    };
    let is_network = !is_single_address(block);
    let mut reads = vec![
        // The value itself.
        BlockRead {
            condition: r#"b."value" = ANY($3)"#,
            texts: vec![read.value.clone()],
            limit: LIMIT_PER_PROJECT,
        },
        // Ranges: around it, or inside the network.
        BlockRead {
            condition: r#"b."indicatorType" = 'IpRange' AND cardinality($3::text[]) = 0"#,
            texts: Vec::new(),
            limit: LIMIT_PER_PROJECT,
        },
    ];
    // The addresses inside a network.
    if is_network {
        reads.push(match list_addresses(&read.value, block) {
            Some(listed) => BlockRead {
                condition: r#"b."value" = ANY($3)"#,
                texts: listed,
                limit: LIMIT_PER_PROJECT,
            },
            None => BlockRead {
                condition: r#"b."indicatorType" = 'IpAddress' AND cardinality($3::text[]) = 0"#,
                texts: Vec::new(),
                limit: MAX_ADDRESS_BLOCKS,
            },
        });
    }
    // The networks the address sent from, by their ASN: matched by its value alone.
    let mut networks: Vec<String> = Vec::new();
    if !is_network {
        for asn in asns.iter().filter_map(|asn| read_asn(asn)) {
            if !networks.contains(&asn) {
                networks.push(asn);
            }
        }
    }
    let mut found: BTreeMap<String, OffenderBlock> = BTreeMap::new();
    if !networks.is_empty() {
        let of_networks = read_blocks(
            pool,
            project_id,
            since,
            &BlockRead {
                condition: r#"b."indicatorType" = 'Asn' AND b."value" = ANY($3)"#,
                texts: networks.clone(),
                limit: LIMIT_PER_PROJECT,
            },
        )
        .await
        .map_err(|error| error.to_string())?;
        for held in of_networks {
            if read_asn(&held.value).is_some_and(|asn| networks.contains(&asn)) {
                found.insert(held.security_block_id.clone(), held);
            }
        }
    }
    for one in &reads {
        let blocks = read_blocks(pool, project_id, since, one)
            .await
            .map_err(|error| error.to_string())?;
        for held in blocks {
            let Some(other) = read_value(&held.value).and_then(|other| other.block) else {
                continue;
            };
            let touches = if is_network {
                overlaps(&other, block)
            } else {
                contains_block(&other, block)
            };
            if touches {
                found.insert(held.security_block_id.clone(), held);
            }
        }
    }
    let mut blocks: Vec<OffenderBlock> = found.into_values().collect();
    blocks.sort_by_key(|held| std::cmp::Reverse(held.created_at));
    let offences: Vec<&OffenderBlock> = blocks.iter().filter(|held| is_offence(held)).collect();
    Ok(OffenderRecord {
        value: read.value,
        since,
        offence_count: offences.len(),
        last: offences.first().map(|held| (*held).clone()),
        blocks,
    })
}

/// Every block of a network by its ASN in the 30 days before `now`, the latest first
/// (`SecurityCampaignContainment.readAsnRecord`).
///
/// # Errors
///
/// When PostgreSQL cannot be read.
pub async fn read_asn_record(
    pool: &PgPool,
    project_id: Uuid,
    value: &str,
    now: DateTime<Utc>,
) -> Result<OffenderRecord, String> {
    let since = now - Duration::days(WINDOW_DAYS);
    let blocks = read_blocks(
        pool,
        project_id,
        since,
        &BlockRead {
            condition: r#"b."value" = ANY($3)"#,
            texts: vec![value.to_string()],
            limit: LIMIT_PER_PROJECT,
        },
    )
    .await
    .map_err(|error| error.to_string())?;
    let offences: Vec<&OffenderBlock> = blocks.iter().filter(|held| is_offence(held)).collect();
    Ok(OffenderRecord {
        value: value.to_string(),
        since,
        offence_count: offences.len(),
        last: offences.first().map(|held| (*held).clone()),
        blocks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_data_hooks::network_address_block::parse;

    #[test]
    fn each_offence_climbs_a_rung_from_the_policys_first_length_to_seven_days_at_most() {
        assert_eq!(
            next_duration(BlockDuration::OneHour, 0),
            BlockDuration::OneHour
        );
        assert_eq!(
            next_duration(BlockDuration::OneHour, 1),
            BlockDuration::OneDay
        );
        assert_eq!(
            next_duration(BlockDuration::OneHour, 2),
            BlockDuration::SevenDays
        );
        assert_eq!(
            next_duration(BlockDuration::OneHour, 9),
            BlockDuration::SevenDays
        );
        assert_eq!(
            next_duration(BlockDuration::OneDay, 1),
            BlockDuration::SevenDays
        );
        // A first length off the ladder starts at its foot.
        assert_eq!(
            next_duration(BlockDuration::ThirtyDays, 0),
            BlockDuration::OneHour
        );
        assert_eq!(suggested_duration(0), BlockDuration::OneDay);
        assert_eq!(suggested_duration(1), BlockDuration::OneDay);
        assert_eq!(suggested_duration(2), BlockDuration::SevenDays);
    }

    #[test]
    fn a_narrow_ipv4_range_is_listed_address_by_address_and_a_wide_one_is_not() {
        let range = parse("203.0.113.8/30").unwrap_or_else(unreachable_block);
        assert_eq!(
            list_addresses("203.0.113.8/30", &range),
            Some(vec![
                "203.0.113.8".to_string(),
                "203.0.113.9".to_string(),
                "203.0.113.10".to_string(),
                "203.0.113.11".to_string(),
            ])
        );
        let wide = parse("203.0.112.0/23").unwrap_or_else(unreachable_block);
        assert_eq!(list_addresses("203.0.112.0/23", &wide), None);
        let v6 = parse("2001:db8::/120").unwrap_or_else(unreachable_block);
        assert_eq!(list_addresses("2001:db8::/120", &v6), None);
        let one = parse("203.0.113.9").unwrap_or_else(unreachable_block);
        assert_eq!(
            list_addresses("203.0.113.9", &one),
            Some(vec!["203.0.113.9".to_string()])
        );
    }

    fn unreachable_block() -> NetworkAddressBlock {
        NetworkAddressBlock {
            family: AddressFamily::V4,
            groups: vec![0, 0],
            prefix_length: 0,
            text: String::new(),
        }
    }

    #[test]
    fn a_record_before_a_case_leaves_out_its_own_blocks_and_lifted_ones() {
        let at = |hours: i64| Utc::now() - Duration::hours(hours);
        let held = |id: &str, hours: i64, state: &str, case: Option<&str>| OffenderBlock {
            security_block_id: id.to_string(),
            value: "203.0.113.9".to_string(),
            action: "Block",
            source: "Person".to_string(),
            state: state.to_string(),
            created_at: at(hours),
            security_case_id: case.map(str::to_string),
            case_number: None,
        };
        let record = OffenderRecord {
            value: "203.0.113.9".to_string(),
            since: at(24 * 30),
            blocks: vec![
                held("own", 1, "Active", Some("case-1")),
                held("lifted", 2, "Lifted", None),
                held("earlier", 3, "Expired", Some("case-0")),
                held("later", 0, "Active", None),
            ],
            offence_count: 3,
            last: None,
        };
        let before = record_before(&record, at(0) - Duration::minutes(1), Some("case-1"));
        assert_eq!(before.offence_count, 1);
        assert_eq!(
            before.last.map(|last| last.security_block_id),
            Some("earlier".to_string())
        );
        assert_eq!(before.blocks.len(), 2);
    }
}
