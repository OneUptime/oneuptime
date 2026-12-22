//! A cost view's rules as ClickHouse reads them (`CloudCostAllocationQuery`): every read
//! sorts the stored costs into the view's groups as it reads them - one `multiIf` puts each
//! cost in the first group whose rules match it, group 1, 2, ... in the view's order, 0 for
//! none - and sums them per group. Nothing is written per cost, so a changed rule restates
//! every month the table keeps.
//!
//! What a rule reads that the costs do not carry is looked up in PostgreSQL first and handed
//! to the read ([`Facts`]). Each resource with owner teams or labels is named by a hash of the
//! key its costs are billed under, with a number for its set of them, so a read carries a
//! hash and a small number per resource; a resource several teams own is split evenly, one
//! part a team. A budget of a filter reads its costs with the same statements, as a view of
//! one group.

use crate::cloud_cost::days::{day_start, CostWindow};
use crate::cloud_cost::platforms::CLOUD_PLATFORM_ALL_BILLED_SERVICES;
use crate::cloud_cost::rules::{rules_predicate, Facts, Rule, FACTS_PER_READ, RESOURCE_HASH_SQL};
use ou_db_ch::{format_clickhouse_datetime, ChParamType, ParamOptions, QuerySettings, Statement};

use super::split::Interval;

/// The most billed resources of the App Platforms services one read finds an app's in.
const PLATFORM_ROWS_PER_READ: usize = 50_000;

/// The columns of a cost every read sorts it by, besides the one it sums.
pub const SOURCE_COLUMNS: [&str; 8] = [
    "day",
    "cloudAccountId",
    "provider",
    "accountId",
    "service",
    "region",
    "resourceId",
    "tags",
];

/// The settings every read of an allocation runs with: the API's time limit, four threads.
pub fn read_settings() -> QuerySettings {
    QuerySettings {
        max_threads: Some(4),
        ..QuerySettings::background()
    }
}

/// What a group's costs are made of, the costliest first (`CloudCostAllocationDimension`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopDimension {
    /// The services billed.
    Service,
    /// The accounts, by their OneUptime ID.
    Account,
    /// The resources.
    Resource,
    /// The teams that own the resources.
    OwnerTeam,
}

impl TopDimension {
    const fn sql(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Account => "lowerUTF8(toString(cloudAccountId))",
            Self::Resource => "resourceId",
            Self::OwnerTeam => "ownerTeam",
        }
    }
}

/// The costs a read sorts into groups (`CloudCostAllocationSqlContext`).
#[derive(Debug, Clone)]
pub struct CostSql {
    /// ` FROM <database>.CloudCostV1 WHERE ...`: the costs the person asking may read.
    pub from: Statement,
    /// The rules of each group, in the view's order; a group with none takes nothing.
    pub groups: Vec<Vec<Rule>>,
    /// What the rules read beyond a cost's own columns.
    pub facts: Facts,
    /// The column summed: the cost on the read's basis, in US dollars for figures in them.
    pub column: &'static str,
}

/// One part of a read: the costs of the resources whose hash starts with some digits, with
/// the facts of those resources.
#[derive(Debug, Clone)]
pub struct CostSqlPart {
    sql: CostSql,
    partition: Option<Statement>,
}

impl CostSql {
    /// The read in parts small enough to send each part's facts with it
    /// (`CloudCostAllocation.partition`): the parts' sums add up to the whole.
    pub fn parts(&self) -> Vec<CostSqlPart> {
        let count = self.facts.resource_hashes.len();
        if count <= FACTS_PER_READ {
            return vec![CostSqlPart {
                sql: self.clone(),
                partition: None,
            }];
        }
        let mut parts = 2usize;
        while parts < 16 && count / parts > FACTS_PER_READ {
            parts *= 2;
        }
        let digits: Vec<char> = "0123456789ABCDEF".chars().collect();
        (0..parts)
            .map(|part| {
                let own: Vec<char> = digits
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| index % parts == part)
                    .map(|(_, digit)| *digit)
                    .collect();
                let (resource_hashes, resource_classes) = self
                    .facts
                    .resource_hashes
                    .iter()
                    .zip(&self.facts.resource_classes)
                    .filter(|(hash, _)| hash.chars().next().is_some_and(|c| own.contains(&c)))
                    .map(|(hash, class)| (hash.clone(), *class))
                    .unzip();
                let mut partition = Statement::new();
                partition.push_sql("has(");
                let own: Vec<String> = own.iter().map(ToString::to_string).collect();
                partition.push_text_array_param(&own, ParamOptions::plain());
                partition.push_sql(&format!(", left({RESOURCE_HASH_SQL}, 1))"));
                CostSqlPart {
                    sql: CostSql {
                        from: self.from.clone(),
                        groups: self.groups.clone(),
                        facts: Facts {
                            resource_hashes,
                            resource_classes,
                            class_owners: self.facts.class_owners.clone(),
                            class_labels: self.facts.class_labels.clone(),
                            account_labels: self.facts.account_labels.clone(),
                            environments: self.facts.environments.clone(),
                            apps: self.facts.apps.clone(),
                            splits_by_owner: self.facts.splits_by_owner,
                        },
                        column: self.column,
                    },
                    partition: Some(partition),
                }
            })
            .collect()
    }
}

impl CostSqlPart {
    /// The group a cost falls into (`groupNumberExpression`): the first whose rules match it,
    /// or 0. A group with no rules is left out.
    fn group_number(&self) -> Statement {
        let mut branches = Statement::new();
        for (place, rules) in self.sql.groups.iter().enumerate() {
            if rules.is_empty() {
                continue;
            }
            // The group's number is the read's own, never a request's: written in.
            branches
                .append(&rules_predicate(rules, &self.sql.facts))
                .push_sql(&format!(", toUInt32({}), ", place + 1));
        }
        let mut expression = Statement::new();
        if branches.is_empty() {
            expression.push_sql("toUInt32(0)");
        } else {
            expression
                .push_sql("multiIf(")
                .append(&branches)
                .push_sql("toUInt32(0))");
        }
        expression
    }

    /// The costs of a window, each with what its rules read beside it (`sourceStatement`): its
    /// fact class and, split between its owner teams, one row per part with its weight.
    fn source(&self, window: CostWindow) -> Statement {
        let facts = &self.sql.facts;
        let mut statement = Statement::from_sql("SELECT day, ");
        statement.push_identifier(self.sql.column);
        statement.push_sql(
            " AS spend, cloudAccountId, provider, accountId, service, region, resourceId, tags",
        );
        if facts.resource_hashes.is_empty() && !facts.splits_by_owner {
            statement.push_sql(", toInt32(0) AS factClass");
        } else {
            let (hashes, classes): (Vec<String>, Vec<String>) = if facts.resource_hashes.is_empty()
            {
                (vec![String::new()], vec!["0".to_string()])
            } else {
                (
                    facts.resource_hashes.clone(),
                    facts.resource_classes.iter().map(u32::to_string).collect(),
                )
            };
            statement.push_sql(&format!(", toInt32OrZero(transform({RESOURCE_HASH_SQL}, "));
            statement.push_text_array_param(&hashes, ParamOptions::hex());
            statement.push_sql(", ");
            statement.push_text_array_param(&classes, ParamOptions::hex());
            statement.push_sql(", '0')) AS factClass");
        }
        if facts.splits_by_owner && !facts.class_owners.is_empty() {
            let mut owners = vec![String::new()];
            owners.extend(facts.class_owners.iter().cloned());
            statement.push_sql(", arrayFilter(x -> x != '', splitByChar(',', arrayElement(");
            statement.push_text_array_param(&owners, ParamOptions::hex());
            statement.push_sql(
                ", factClass + 1))) AS owners, arrayJoin(if(empty(owners), [''], owners)) AS ownerTeam, if(empty(owners), 1.0, 1.0 / length(owners)) AS weight",
            );
        } else {
            statement.push_sql(", '' AS ownerTeam, 1.0 AS weight");
        }
        statement.append(&self.sql.from);
        statement.push_sql(" AND (day >= ");
        statement.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(day_start(window.start)),
        );
        statement.push_sql(" AND day <= ");
        statement.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(day_start(window.last_day)),
        );
        statement.push_sql(")");
        if let Some(partition) = &self.partition {
            statement.push_sql(" AND (").append(partition).push_sql(")");
        }
        statement
    }

    /// What each group took, bucket by bucket (`amountsStatement`): `groupNumber`, `bucket`
    /// (its first day) and `amount`. Group 0 is the unallocated spend.
    pub fn amounts(&self, window: CostWindow, interval: Interval) -> Statement {
        let bucket = match interval {
            Interval::Month => "toString(toStartOfMonth(toDate(day, 'UTC')))",
            Interval::Day => "toString(toDate(day, 'UTC'))",
        };
        let mut statement = Statement::from_sql(
            "SELECT groupNumber, bucket, sum(spend * weight) AS amount FROM (SELECT ",
        );
        statement
            .append(&self.group_number())
            .push_sql(&format!(
                " AS groupNumber, {bucket} AS bucket, spend, weight FROM ("
            ))
            .append(&self.source(window))
            .push_sql(")) GROUP BY groupNumber, bucket ORDER BY groupNumber, bucket");
        statement
    }

    /// What each group's rules match before earlier groups take their part
    /// (`wouldMatchStatement`): a sum a group, `wouldMatch1`, `wouldMatch2`, ...
    pub fn would_match(&self, window: CostWindow) -> Statement {
        let mut statement = Statement::from_sql("SELECT ");
        if self.sql.groups.is_empty() {
            statement.push_sql("0 AS nothing");
        }
        for (place, rules) in self.sql.groups.iter().enumerate() {
            if place > 0 {
                statement.push_sql(", ");
            }
            statement.push_sql("sumIf(spend * weight, ");
            statement.append(&rules_predicate(rules, &self.sql.facts));
            statement.push_sql(&format!(") AS wouldMatch{}", place + 1));
        }
        statement
            .push_sql(" FROM (")
            .append(&self.source(window))
            .push_sql(")");
        statement
    }

    /// What a group's costs (0: the unallocated) are made of, the costliest first
    /// (`topStatement`): `key` and `amount`.
    pub fn top(
        &self,
        window: CostWindow,
        group_number: usize,
        dimension: TopDimension,
        limit: usize,
    ) -> Statement {
        let mut statement =
            Statement::from_sql("SELECT key, sum(spend * weight) AS amount FROM (SELECT ");
        statement
            .append(&self.group_number())
            .push_sql(&format!(
                " AS groupNumber, {} AS key, spend, weight FROM (",
                dimension.sql()
            ))
            .append(&self.source(window))
            .push_sql(")) WHERE groupNumber = ")
            .push_param(ChParamType::Int64, group_number.to_string());
        if dimension == TopDimension::OwnerTeam {
            statement.push_sql(" AND key != ''");
        }
        statement
            .push_sql(" GROUP BY key ORDER BY amount DESC, key ASC LIMIT ")
            .push_param(ChParamType::Int64, limit.to_string());
        statement
    }

    /// The tag values a group's costs (0: the unallocated) carry, the costliest first
    /// (`topTagValuesStatement`): `tagKey`, `tagValue` and `amount`.
    pub fn top_tag_values(
        &self,
        window: CostWindow,
        group_number: usize,
        limit: usize,
    ) -> Statement {
        let mut statement =
            Statement::from_sql("SELECT tagKey, tagValue, sum(c) AS amount FROM (SELECT ");
        statement
            .append(&self.group_number())
            .push_sql(" AS groupNumber, spend * weight AS c, tags FROM (")
            .append(&self.source(window))
            .push_sql(")) ARRAY JOIN mapKeys(tags) AS tagKey, mapValues(tags) AS tagValue WHERE groupNumber = ")
            .push_param(ChParamType::Int64, group_number.to_string())
            .push_sql(" AND tagValue != '' GROUP BY tagKey, tagValue ORDER BY amount DESC, tagKey ASC, tagValue ASC LIMIT ")
            .push_param(ChParamType::Int64, limit.to_string());
        statement
    }

    /// Each day's cost by service of a group (`dailyServiceAmountsStatement`): `bucket`, `key`
    /// and `amount` - what a budget's unusual days are judged on.
    pub fn days_by_service(&self, window: CostWindow, group_number: usize) -> Statement {
        let mut statement =
            Statement::from_sql("SELECT bucket, key, sum(spend * weight) AS amount FROM (SELECT ");
        statement
            .append(&self.group_number())
            .push_sql(" AS groupNumber, toString(toDate(day, 'UTC')) AS bucket, service AS key, spend, weight FROM (")
            .append(&self.source(window))
            .push_sql(")) WHERE groupNumber = ")
            .push_param(ChParamType::Int64, group_number.to_string())
            .push_sql(" GROUP BY bucket, key ORDER BY bucket, key");
        statement
    }
}

/// The distinct values of one tag in the costs `from` reads, the costliest first
/// (`tagValuesStatement`): `value` and `amount`. A view made per tag value makes a group for
/// each.
pub fn tag_values(from: &Statement, tag_key: &str, limit: usize) -> Statement {
    let tag = |statement: &mut Statement| {
        statement.push_sql("tags[");
        statement.push_text_param(tag_key, ParamOptions::plain());
        statement.push_sql("]");
    };
    let mut statement = Statement::from_sql("SELECT ");
    tag(&mut statement);
    statement
        .push_sql(" AS value, sum(cost) AS amount")
        .append(from)
        .push_sql(" AND ");
    tag(&mut statement);
    statement
        .push_sql(" != '' GROUP BY value ORDER BY amount DESC, value ASC LIMIT ")
        .push_param(ChParamType::Int64, limit.to_string());
    statement
}

/// The App Platforms services' billed resources in the costs `from` reads, by account,
/// Region, service and resource (`platformResourcesStatement`): what an app's resources are
/// found in.
pub fn platform_resources(from: &Statement) -> Statement {
    let services: Vec<String> = CLOUD_PLATFORM_ALL_BILLED_SERVICES
        .iter()
        .map(|service| service.to_lowercase())
        .collect();
    let mut statement = Statement::from_sql("SELECT accountId, region, service, resourceId");
    statement.append(from);
    statement.push_sql(" AND resourceId != '' AND has(");
    statement.push_text_array_param(&services, ParamOptions::hex());
    statement
        .push_sql(", lowerUTF8(service)) GROUP BY accountId, region, service, resourceId LIMIT ");
    statement.push_param(ChParamType::Int64, PLATFORM_ROWS_PER_READ.to_string());
    statement
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_cost::rules::read_rules;
    use chrono::NaiveDate;
    use serde_json::json;

    fn window() -> CostWindow {
        CostWindow {
            start: NaiveDate::from_ymd_opt(2026, 11, 1).unwrap_or_default(),
            last_day: NaiveDate::from_ymd_opt(2026, 11, 30).unwrap_or_default(),
        }
    }

    fn sql(groups: Vec<Vec<Rule>>, facts: Facts) -> CostSql {
        CostSql {
            from: Statement::from_sql(" FROM CloudCostV1 WHERE TRUE"),
            groups,
            facts,
            column: "amortizedCost",
        }
    }

    fn rules(service: &str) -> Vec<Rule> {
        read_rules(Some(&json!([{"conditions": [
            {"field": "service", "operator": "is", "values": [service]}
        ]}])))
        .unwrap_or_default()
    }

    #[test]
    fn each_cost_falls_in_the_first_group_that_takes_it() {
        let parts = sql(
            vec![rules("EC2"), Vec::new(), rules("S3")],
            Facts::default(),
        )
        .parts();
        assert_eq!(parts.len(), 1);
        let statement = parts[0].amounts(window(), Interval::Month);
        let expression = statement
            .sql
            .split(" AS groupNumber")
            .next()
            .unwrap_or_default();
        // The group with no rules is left out; the others keep their numbers.
        assert!(expression.contains("multiIf("), "{expression}");
        assert!(expression.contains(", toUInt32(1), "), "{expression}");
        assert!(!expression.contains("toUInt32(2)"), "{expression}");
        assert!(
            expression.ends_with(", toUInt32(3), toUInt32(0))"),
            "{expression}"
        );
        assert!(statement.sql.contains("toStartOfMonth"));
        let none = sql(vec![Vec::new()], Facts::default()).parts();
        assert!(none[0]
            .amounts(window(), Interval::Day)
            .sql
            .starts_with("SELECT groupNumber, bucket, sum(spend * weight) AS amount FROM (SELECT toUInt32(0) AS groupNumber"));
    }

    #[test]
    fn a_read_of_many_resources_is_made_in_parts_that_add_up() {
        let mut facts = Facts {
            splits_by_owner: true,
            class_owners: vec!["team".to_string()],
            ..Facts::default()
        };
        for index in 0..20_000u32 {
            facts.resource_hashes.push(format!(
                "{:016X}",
                u64::from(index).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ));
            facts.resource_classes.push(1);
        }
        let parts = sql(vec![rules("EC2")], facts).parts();
        assert_eq!(parts.len(), 4);
        let named: usize = parts
            .iter()
            .map(|part| part.sql.facts.resource_hashes.len())
            .sum();
        assert_eq!(named, 20_000);
        for part in &parts {
            let statement = part.amounts(window(), Interval::Day);
            assert!(statement
                .sql
                .contains("left(left(hex(MD5(resourceId)), 16), 1))"));
            assert!(statement.sql.contains("AS ownerTeam"));
        }
    }

    #[test]
    fn the_overlap_of_a_view_is_summed_once_a_group() {
        let parts = sql(vec![rules("EC2"), Vec::new()], Facts::default()).parts();
        let statement = parts[0].would_match(window());
        assert!(statement
            .sql
            .contains(") AS wouldMatch1, sumIf(spend * weight, 0) AS wouldMatch2 FROM ("));

        // Empty groups would_match, Monthly amounts, top (OwnerTeam + Service), top_tag_values, days_by_service
        let empty_parts = sql(Vec::new(), Facts::default()).parts();
        assert!(empty_parts[0]
            .would_match(window())
            .sql
            .contains("0 AS nothing"));
        assert!(parts[0]
            .amounts(window(), Interval::Month)
            .sql
            .contains("toStartOfMonth"));
        assert!(parts[0]
            .top(window(), 1, TopDimension::OwnerTeam, 10)
            .sql
            .contains("AND key != ''"));
        assert!(parts[0]
            .top(window(), 0, TopDimension::Service, 5)
            .sql
            .contains("GROUP BY key"));
        assert!(parts[0]
            .top_tag_values(window(), 1, 10)
            .sql
            .contains("ARRAY JOIN mapKeys(tags)"));
        assert!(parts[0]
            .days_by_service(window(), 1)
            .sql
            .contains("service AS key"));
        let from = Statement::from_sql(" FROM oneuptime.CloudCostV1 WHERE TRUE");
        assert!(tag_values(&from, "env", 20).sql.contains("tags["));
        assert!(platform_resources(&from).sql.contains("resourceId"));
    }
}
