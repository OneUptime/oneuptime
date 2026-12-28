//! Which site a project's site assignment rules put a device in (`CidrMatchUtil.pickRule`), and
//! putting a device with none there (`NetworkDeviceService.applySiteAssignmentRulesToDevice`).

use crate::network_parity::ip_matches_cidr;
use crate::network_rule_matching::{
    criteria_matches, hostname_matches_wildcard, RuleCriteriaFilter, RuleCriteriaOperator,
};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_model_hooks::rule_evaluation::RuleEvaluation;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Rules of a project that are asked, at most (`LIMIT_MAX`).
const MAX_RULES: i64 = 10_000;

/// One of a project's site assignment rules.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SiteRule {
    /// The site it puts devices in.
    pub site_id: Option<Uuid>,
    /// Its structured conditions, when it has them.
    pub criteria: Option<Value>,
    /// The addresses it is about.
    pub subnet_cidr: Option<String>,
    /// The names it is about, a `*` standing for anything.
    pub hostname_pattern: Option<String>,
}

/// What the rules look at of a device (`RuleMatchTarget`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SiteTarget<'a> {
    /// Its address.
    pub hostname: Option<&'a str>,
    /// Its SNMP system name.
    pub sys_name: Option<&'a str>,
    /// Its name.
    pub name: Option<&'a str>,
    /// Its DNS name.
    pub dns_name: Option<&'a str>,
}

impl SiteTarget<'_> {
    fn names(&self) -> impl Iterator<Item = &str> {
        [self.hostname, self.sys_name, self.name, self.dns_name]
            .into_iter()
            .flatten()
    }

    fn is_in(&self, cidr: &str) -> bool {
        self.hostname.is_some_and(|ip| ip_matches_cidr(ip, cidr))
    }

    fn is_named(&self, pattern: &str) -> bool {
        self.names()
            .any(|name| !name.is_empty() && hostname_matches_wildcard(name, pattern))
    }

    /// `matchesConfiguredFilter`.
    fn meets(&self, filter: &RuleCriteriaFilter) -> bool {
        let expected = filter.value_text();
        if filter.field == "subnetCidr" {
            return match filter.operator {
                RuleCriteriaOperator::MatchesPattern => self.is_in(&expected),
                RuleCriteriaOperator::DoesNotMatchPattern => !self.is_in(&expected),
                _ => false,
            };
        }
        if filter.field != "hostnamePattern" {
            return false;
        }
        let wanted = expected.to_lowercase();
        let any = |test: &dyn Fn(&str) -> bool| self.names().any(|name| test(&name.to_lowercase()));
        let matches = |name: &str| hostname_matches_wildcard(name, &expected);
        match filter.operator {
            RuleCriteriaOperator::Equals => any(&|name| name == wanted),
            RuleCriteriaOperator::NotEquals => !any(&|name| name == wanted),
            RuleCriteriaOperator::Contains => any(&|name| name.contains(&wanted)),
            RuleCriteriaOperator::DoesNotContain => !any(&|name| name.contains(&wanted)),
            RuleCriteriaOperator::StartsWith => any(&|name| name.starts_with(&wanted)),
            RuleCriteriaOperator::EndsWith => any(&|name| name.ends_with(&wanted)),
            RuleCriteriaOperator::MatchesPattern => any(&matches),
            RuleCriteriaOperator::DoesNotMatchPattern => !any(&matches),
            _ => false,
        }
    }
}

impl SiteRule {
    /// `CidrMatchUtil.ruleMatches`. A rule with no condition is about no device.
    pub fn matches(&self, target: &SiteTarget<'_>) -> bool {
        if let Some(criteria) = self.criteria.as_ref().filter(|value| !value.is_null()) {
            return criteria_matches(criteria, false, |filter| target.meets(filter));
        }
        let given = |text: &Option<String>| {
            text.as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let (cidr, pattern) = (given(&self.subnet_cidr), given(&self.hostname_pattern));
        (cidr.is_some() || pattern.is_some())
            && cidr.is_none_or(|cidr| target.is_in(&cidr))
            && pattern.is_none_or(|pattern| target.is_named(&pattern))
    }
}

/// The site of the first rule about the device: `rules` come in the order they win in. Their
/// patterns are checked in the time that they share ([`RuleEvaluation`]), and none is left out after
/// it: which names one is about is asked of its wildcards, which take none of that time.
pub fn pick_site(rules: &[SiteRule], target: &SiteTarget<'_>) -> Option<Uuid> {
    RuleEvaluation::of("NetworkSiteAssignmentRule", None)
        .work(|| rules.iter().find(|rule| rule.matches(target)))?
        .site_id
}

/// The project's rules, the highest priority first, the oldest of two alike.
pub async fn load_site_rules(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<SiteRule>, sqlx::Error> {
    sqlx::query(
        r#"SELECT "siteId", "criteria", "subnetCidr", "hostnamePattern"
           FROM "NetworkSiteAssignmentRule"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "priority" DESC NULLS LAST, "createdAt" ASC, "_id" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_RULES)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| {
        Ok(SiteRule {
            site_id: row.try_get("siteId")?,
            criteria: row.try_get("criteria")?,
            subnet_cidr: row.try_get("subnetCidr")?,
            hostname_pattern: row.try_get("hostnamePattern")?,
        })
    })
    .collect()
}

/// Puts a device where its project's rules put it: the site of the first about it, unless it
/// is there. A device no rule is about stays where it is.
pub async fn assign_site(
    service: &PgService,
    pool: &PgPool,
    device_id: Uuid,
) -> Result<bool, DbError> {
    let db = |err: sqlx::Error| DbError::Database(err.to_string());
    let Some(row) = sqlx::query(
        r#"SELECT "projectId", "siteId", "hostname", "sysName", "name", "dnsName"
           FROM "NetworkDevice" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(device_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    else {
        return Ok(false);
    };
    let project_id: Uuid = row.try_get("projectId").map_err(db)?;
    let current: Option<Uuid> = row.try_get("siteId").map_err(db)?;
    let rules = load_site_rules(pool, project_id).await.map_err(db)?;
    let text = |column: &str| row.try_get::<Option<&str>, _>(column).ok().flatten();
    let target = SiteTarget {
        hostname: text("hostname"),
        sys_name: text("sysName"),
        name: text("name"),
        dns_name: text("dnsName"),
    };
    let Some(site_id) = pick_site(&rules, &target).filter(|site| Some(*site) != current) else {
        return Ok(false);
    };
    let table = find_table("NetworkDevice")
        .ok_or_else(|| DbError::NotFound("NetworkDevice".to_string()))?;
    let mut data = PgRow::new();
    data.insert("siteId".to_string(), json!(site_id.to_string()));
    let written = service
        .update_one_by_id(table, device_id, data, None, &InteractionProps::root())
        .await?;
    Ok(written > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> SiteTarget<'static> {
        SiteTarget {
            hostname: Some("10.48.145.51"),
            name: Some("Store-1216-AP"),
            ..SiteTarget::default()
        }
    }

    fn rule(cidr: Option<&str>, pattern: Option<&str>, criteria: Option<Value>) -> SiteRule {
        SiteRule {
            site_id: Some(Uuid::from_u128(4)),
            criteria,
            subnet_cidr: cidr.map(str::to_string),
            hostname_pattern: pattern.map(str::to_string),
        }
    }

    #[test]
    fn a_rule_is_about_the_devices_that_meet_all_it_says() {
        let target = target();
        assert!(rule(Some("10.48.145.0/24"), None, None).matches(&target));
        assert!(rule(Some("10.48.145.51"), Some("store-*-ap"), None).matches(&target));
        assert!(!rule(Some("10.48.145.0/24"), Some("hq-*"), None).matches(&target));
        assert!(!rule(Some(" "), None, None).matches(&target));
        let criteria = |operator: &str, value: &str| {
            Some(json!({
                "schemaVersion": 1, "filterCondition": "All",
                "filters": [{ "field": "hostnamePattern", "operator": operator, "value": value }]
            }))
        };
        assert!(rule(None, None, criteria("StartsWith", "STORE-1216")).matches(&target));
        assert!(!rule(None, None, criteria("DoesNotMatchPattern", "store-*")).matches(&target));
    }

    #[test]
    fn the_first_rule_about_a_device_wins() {
        let mut first = rule(Some("10.0.0.0/8"), None, None);
        first.site_id = Some(Uuid::from_u128(5));
        let rules = [
            rule(Some("192.168.0.0/16"), None, None),
            first,
            rule(Some("10.48.0.0/16"), None, None),
        ];
        assert_eq!(pick_site(&rules, &target()), Some(Uuid::from_u128(5)));
        assert_eq!(pick_site(&rules[..1], &target()), None);
    }

    #[tokio::test]
    async fn network_site_assignment_operators_and_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. All SiteTarget::meets operators (subnetCidr + hostnamePattern + unsupported field/op)
        let t = target();
        let crit = |field: &str, op: &str, val: &str| {
            Some(json!({
                "schemaVersion": 1, "filterCondition": "All",
                "filters": [{ "field": field, "operator": op, "value": val }]
            }))
        };
        assert!(rule(
            None,
            None,
            crit("subnetCidr", "MatchesPattern", "10.48.145.0/24")
        )
        .matches(&t));
        assert!(rule(
            None,
            None,
            crit("subnetCidr", "DoesNotMatchPattern", "192.168.0.0/16")
        )
        .matches(&t));
        assert!(!rule(None, None, crit("subnetCidr", "Equals", "10.48.145.51")).matches(&t));
        assert!(!rule(None, None, crit("otherField", "Equals", "x")).matches(&t));
        assert!(rule(
            None,
            None,
            crit("hostnamePattern", "Equals", "store-1216-ap")
        )
        .matches(&t));
        assert!(rule(None, None, crit("hostnamePattern", "NotEquals", "other")).matches(&t));
        assert!(rule(None, None, crit("hostnamePattern", "Contains", "1216")).matches(&t));
        assert!(rule(None, None, crit("hostnamePattern", "DoesNotContain", "zzz")).matches(&t));
        assert!(rule(None, None, crit("hostnamePattern", "EndsWith", "-ap")).matches(&t));
        assert!(rule(
            None,
            None,
            crit("hostnamePattern", "MatchesPattern", "store-*")
        )
        .matches(&t));
        assert!(!rule(None, None, crit("hostnamePattern", "HasAnyOf", "x")).matches(&t));

        // 2. load_site_rules & assign_site via real PG
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        // Missing device returns Ok(false)
        assert!(!assign_site(&service, &pool, Uuid::new_v4()).await?);

        let pid = Uuid::new_v4();
        let site_id = Uuid::new_v4();
        let dev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'SiteAssign', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("sa-{pid}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Store 1216', $3, 1, NOW(), NOW())"#,
        )
        .bind(site_id)
        .bind(pid)
        .bind(format!("s1216-{site_id}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkSiteAssignmentRule" ("_id", "projectId", "siteId", "subnetCidr", "priority", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, '10.48.145.0/24', 10, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(site_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Store-1216-AP', $3, '10.48.145.51', 1, NOW(), NOW())"#,
        )
        .bind(dev_id)
        .bind(pid)
        .bind(format!("dev-{dev_id}"))
        .execute(&pool)
        .await?;

        assert!(assign_site(&service, &pool, dev_id).await?);
        // Second call is idempotent (already in site -> false)
        assert!(!assign_site(&service, &pool, dev_id).await?);
        Ok(())
    }
}
