//! What the groups of a cost view are made per, and which of those OneUptime made it may take
//! away again.
//!
//! A view can be changed to another tag, or between a tag and owner teams. The groups made for
//! what it named before stand ahead of the new ones and would go on taking every cost they
//! match, so OneUptime puts the new ones in their place. It never takes away a group that is
//! somebody's: one that was changed since it was made, or that a budget, a line item, a report, a
//! dashboard or a shared group's percentages name. While a view has such a group, the change is
//! refused before it is saved ([`refusal`]), and a group that became somebody's after that stays.

use crate::cloud_shared::name_a_few;
use ou_analytics_api::cloud_cost::rules::{read_rules, Condition, Field, Operator, Rule};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

/// What OneUptime makes a view's groups per.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum MadePer {
    /// Each value of this tag.
    TagValue(String),
    /// Each team that owns cloud resources.
    OwnerTeam,
}

impl MadePer {
    /// What a view with this `grouping` and `tagKey` has its groups made per; `None` when they
    /// are written by hand.
    pub(super) fn of_view(grouping: Option<&str>, tag_key: Option<&str>) -> Option<Self> {
        match (grouping?, tag_key) {
            ("TagValue", Some(key)) if !key.is_empty() => Some(Self::TagValue(key.to_string())),
            ("OwnerTeam", _) => Some(Self::OwnerTeam),
            _ => None,
        }
    }

    /// What a group OneUptime made was made per: its one rule says it, which nobody else may
    /// change.
    fn of_rules(rules: Option<&Value>) -> Option<Self> {
        let rules = read_rules(rules).ok()?;
        match rules.first()?.conditions.first()? {
            Condition {
                field: Field::Tag,
                key: Some(key),
                ..
            } => Some(Self::TagValue(key.clone())),
            Condition {
                field: Field::OwnerTeam,
                ..
            } => Some(Self::OwnerTeam),
            _ => None,
        }
    }

    /// The rule of the group made for `value` (`makeCloudCostRule`): "Tag team is payments",
    /// "Owner team is Payments".
    pub(super) fn rule_for(&self, value: &str) -> Rule {
        let (field, key) = match self {
            Self::TagValue(key) => (Field::Tag, Some(key.clone())),
            Self::OwnerTeam => (Field::OwnerTeam, None),
        };
        Rule {
            conditions: vec![Condition {
                field,
                operator: Operator::Is,
                key,
                values: vec![value.to_string()],
            }],
        }
    }
}

/// What OneUptime has made groups of a view for so far (`CloudCostView.groupsMadeFor`): the tag's
/// values, in lower case, or the teams' IDs. One that has no group any more was deleted by a
/// person, or given rules of their own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct MadeSoFar {
    per: MadePer,
    pub(super) keys: BTreeSet<String>,
}

impl MadeSoFar {
    /// What a view keeps as `stored`, once its groups are made per `made_per`: nothing of what
    /// they were made per before.
    pub(super) fn read(stored: Option<Value>, made_per: &MadePer) -> Self {
        stored
            .and_then(|stored| serde_json::from_value::<Self>(stored).ok())
            .filter(|made| made.per == *made_per)
            .unwrap_or_else(|| Self {
                per: made_per.clone(),
                keys: BTreeSet::new(),
            })
    }
}

/// What a group is to a view whose groups are made per a tag's value or per owner team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Standing {
    /// A person wrote it.
    Written,
    /// OneUptime made it for this value of the tag, or the team of this ID.
    MadeFor(String),
    /// OneUptime made it for something the view does not name any more.
    LeftOver {
        /// Whether it was changed since, or something names it.
        is_somebodys: bool,
    },
}

impl Standing {
    /// Of a group with these columns in a view made per `made_per`, as far as they say it.
    fn of(
        made_per: &MadePer,
        made_for: Option<String>,
        rules: Option<&Value>,
        is_changed: bool,
    ) -> Self {
        let made_for = made_for.filter(|value| !value.is_empty());
        match (made_for, MadePer::of_rules(rules)) {
            (Some(value), Some(per)) if per == *made_per => Self::MadeFor(value),
            (Some(_), Some(_)) => Self::LeftOver {
                is_somebodys: is_changed,
            },
            _ => Self::Written,
        }
    }
}

/// A group of a view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GroupOfView {
    pub(super) id: Uuid,
    pub(super) name: String,
    /// Its number in the order of the view's groups.
    pub(super) order: i64,
    pub(super) standing: Standing,
}

impl GroupOfView {
    /// Whether the groups OneUptime makes now come in its place.
    pub(super) fn is_replaced(&self) -> bool {
        self.standing
            == Standing::LeftOver {
                is_somebodys: false,
            }
    }
}

/// The groups of a view, in their order, by what they are to it once its groups are made per
/// `made_per`.
pub(super) async fn read_groups(
    pool: &PgPool,
    view_id: Uuid,
    made_per: &MadePer,
) -> Result<Vec<GroupOfView>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "order", "automaticKey", "rules",
                  "lastModifiedAt" IS NOT NULL AS "isChanged"
           FROM "CloudCostGroup"
           WHERE "cloudCostViewId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order", "createdAt", "_id""#,
    )
    .bind(view_id)
    .fetch_all(pool)
    .await?;
    let mut groups = Vec::with_capacity(rows.len());
    for row in rows {
        let order: i32 = row.try_get("order")?;
        let rules: Option<Value> = row.try_get("rules")?;
        groups.push(GroupOfView {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            order: i64::from(order),
            standing: Standing::of(
                made_per,
                row.try_get("automaticKey")?,
                rules.as_ref(),
                row.try_get("isChanged")?,
            ),
        });
    }
    if groups.iter().any(GroupOfView::is_replaced) {
        let named = read_named_groups(pool, view_id).await?;
        for group in &mut groups {
            if group.is_replaced() && named.contains(&group.id.to_string()) {
                group.standing = Standing::LeftOver { is_somebodys: true };
            }
        }
    }
    Ok(groups)
}

/// The IDs of the cost groups that something in the view's project names, and those the view's
/// shared groups are split between.
async fn read_named_groups(pool: &PgPool, view_id: Uuid) -> Result<HashSet<String>, sqlx::Error> {
    let ids: Vec<String> = sqlx::query_scalar(
        r#"WITH "view" AS (
               SELECT "_id", "projectId" FROM "CloudCostView" WHERE "_id" = $1
           ), "named" ("id") AS (
               SELECT b."cloudCostGroupId"::text FROM "CloudBudget" b, "view" v
               WHERE b."projectId" = v."projectId" AND b."deletedAt" IS NULL
               UNION
               SELECT i."cloudCostGroupId"::text FROM "CloudCostLineItem" i, "view" v
               WHERE i."projectId" = v."projectId" AND i."deletedAt" IS NULL
               UNION
               SELECT r."cloudCostGroupId"::text FROM "CloudCostReport" r, "view" v
               WHERE r."projectId" = v."projectId" AND r."deletedAt" IS NULL
               UNION
               SELECT jsonb_object_keys(s."sharedPercentages") FROM "CloudCostGroup" s, "view" v
               WHERE s."cloudCostViewId" = v."_id" AND s."deletedAt" IS NULL
                 AND jsonb_typeof(s."sharedPercentages") = 'object'
               UNION
               -- A widget keeps an ID as text, or as {"_type": "ObjectID", "value": text}.
               SELECT COALESCE(w."id" ->> 'value', w."id" #>> '{}')
               FROM "Dashboard" d, "view" v,
                    jsonb_path_query(d."dashboardViewConfig", '$.**."cloudCostGroupId"') w ("id")
               WHERE d."projectId" = v."projectId" AND d."deletedAt" IS NULL
           )
           SELECT LOWER("id") FROM "named" WHERE "id" IS NOT NULL"#,
    )
    .bind(view_id)
    .fetch_all(pool)
    .await?;
    Ok(ids.into_iter().collect())
}

/// Why a view cannot be changed to one with these `groups`: those that would be left over and are
/// somebody's. `None` when it can.
pub(super) fn refusal(groups: &[GroupOfView]) -> Option<String> {
    let somebodys: Vec<&str> = groups
        .iter()
        .filter(|group| group.standing == Standing::LeftOver { is_somebodys: true })
        .map(|group| group.name.as_str())
        .collect();
    (!somebodys.is_empty()).then(|| {
        format!(
            "This change would take away groups OneUptime made for the view that somebody has changed since, or that a budget, a line item, a report, a dashboard or a shared group's percentages name: {}. Make a new view instead.",
            name_a_few(&somebodys)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_analytics_api::cloud_cost::rules::rules_json;
    use serde_json::json;

    fn per_tag(key: &str) -> MadePer {
        MadePer::TagValue(key.to_string())
    }

    #[test]
    fn a_view_says_what_its_groups_are_made_per() {
        let of = |grouping, tag_key| MadePer::of_view(Some(grouping), tag_key);
        assert_eq!(of("TagValue", Some("team")), Some(per_tag("team")));
        // A tag's key is matched as written.
        assert_ne!(of("TagValue", Some("Team")), of("TagValue", Some("team")));
        assert_eq!(of("OwnerTeam", None), Some(MadePer::OwnerTeam));
        // The key a view was made by before stays in it, and says nothing then.
        assert_eq!(of("OwnerTeam", Some("team")), Some(MadePer::OwnerTeam));
        for by_hand in [
            of("Rules", Some("team")),
            of("TagValue", None),
            of("TagValue", Some("")),
            MadePer::of_view(None, Some("team")),
        ] {
            assert_eq!(by_hand, None);
        }
    }

    #[test]
    fn what_a_view_made_groups_for_is_kept_with_what_it_made_them_per() {
        let team = per_tag("team");
        let made = MadeSoFar {
            per: team.clone(),
            keys: BTreeSet::from(["core".to_string(), "payments".to_string()]),
        };
        let stored = json!({"per": {"TagValue": "team"}, "keys": ["core", "payments"]});
        assert_eq!(serde_json::to_value(&made).ok(), Some(stored.clone()));
        assert_eq!(MadeSoFar::read(Some(stored.clone()), &team), made);
        for (stored, per) in [
            (Some(stored.clone()), per_tag("cost-center")),
            (Some(stored), MadePer::OwnerTeam),
            (Some(json!({"keys": ["core"]})), team.clone()),
            (None, team),
        ] {
            assert!(MadeSoFar::read(stored, &per).keys.is_empty(), "{per:?}");
        }
    }

    #[test]
    fn a_groups_rule_says_what_it_was_made_per() {
        let of_tag = rules_json(&[per_tag("team").rule_for("payments")]);
        assert_eq!(
            of_tag,
            json!([{"conditions": [
                {"field": "tag", "operator": "is", "key": "team", "values": ["payments"]}
            ]}])
        );
        assert_eq!(MadePer::of_rules(Some(&of_tag)), Some(per_tag("team")));
        let of_team = rules_json(&[MadePer::OwnerTeam.rule_for(&Uuid::nil().to_string())]);
        assert_eq!(of_team[0]["conditions"][0]["field"], "ownerTeam");
        assert_eq!(MadePer::of_rules(Some(&of_team)), Some(MadePer::OwnerTeam));
        let of_a_service = json!([{"conditions": [
            {"field": "service", "operator": "is", "values": ["Amazon EC2"]}
        ]}]);
        for other in [
            None,
            Some(json!([])),
            Some(json!("team")),
            Some(of_a_service),
        ] {
            assert_eq!(MadePer::of_rules(other.as_ref()), None, "{other:?}");
        }
    }

    #[test]
    fn a_group_made_for_another_tag_is_left_over_and_a_persons_never_is() {
        let team = per_tag("team");
        let payments = rules_json(&[team.rule_for("payments")]);
        let of = |made_per: &MadePer, made_for: Option<&str>, is_changed: bool| {
            Standing::of(
                made_per,
                made_for.map(str::to_string),
                Some(&payments),
                is_changed,
            )
        };
        for is_changed in [false, true] {
            assert_eq!(
                of(&team, Some("payments"), is_changed),
                Standing::MadeFor("payments".to_string())
            );
            for now in [per_tag("cost-center"), MadePer::OwnerTeam] {
                assert_eq!(
                    of(&now, Some("payments"), is_changed),
                    Standing::LeftOver {
                        is_somebodys: is_changed
                    }
                );
                for written in [None, Some("")] {
                    assert_eq!(of(&now, written, is_changed), Standing::Written);
                }
            }
        }
    }

    #[test]
    fn a_change_is_refused_for_the_left_over_groups_that_are_somebodys() {
        let group = |name: &str, standing: Standing| GroupOfView {
            id: Uuid::nil(),
            name: name.to_string(),
            order: 1,
            standing,
        };
        let left_over =
            |name: &str, is_somebodys: bool| group(name, Standing::LeftOver { is_somebodys });
        let mut groups = vec![
            left_over("core", false),
            group("Written by hand", Standing::Written),
            group("cc-100", Standing::MadeFor("cc-100".to_string())),
        ];
        assert_eq!(refusal(&groups), None);
        groups.extend([left_over("payments", true), left_over("data", true)]);
        assert_eq!(
            refusal(&groups).as_deref(),
            Some("This change would take away groups OneUptime made for the view that somebody has changed since, or that a budget, a line item, a report, a dashboard or a shared group's percentages name: payments and data. Make a new view instead.")
        );
    }
}
