//! Going on with what an earlier import could not finish: what there is of it
//! in the project, and where what it lacks goes.

use super::*;
use ou_db_pg::DatabaseRequestType;

/// A row of a list that has an order: a layer of a schedule, a person of a
/// layer, a rule of a policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ListRow {
    pub(super) id: String,
    /// What says which part it is: a layer's name, a person's id.
    pub(super) part: String,
    pub(super) order: Option<i64>,
}

/// A list as it is, in its order, and for each part that it should have, in
/// the order of the tool, the row it has.
#[derive(Debug, Default)]
pub(super) struct ListInOrder {
    rows: Vec<ListRow>,
    of_parts: Vec<Option<String>>,
}

impl ListInOrder {
    /// `parts`: what says which row each is ([`ListRow::part`]).
    pub(super) fn new(rows: Vec<ListRow>, parts: &[String]) -> Self {
        let mut taken: HashSet<String> = HashSet::new();
        let of_parts = parts
            .iter()
            .map(|part| {
                let row = rows
                    .iter()
                    .find(|row| &row.part == part && !taken.contains(&row.id))?;
                taken.insert(row.id.clone());
                Some(row.id.clone())
            })
            .collect();
        Self { rows, of_parts }
    }

    /// The rules of a policy, and which of them each of its levels has.
    pub(super) fn of_rules(rules: &[ExistingRule], of_levels: &[Option<usize>]) -> Self {
        let id_of = |rule: &Option<usize>| Some(rules.get((*rule)?)?.id.clone());
        Self {
            rows: rules
                .iter()
                .map(|rule| ListRow {
                    id: rule.id.clone(),
                    part: String::new(),
                    order: rule.order,
                })
                .collect(),
            of_parts: of_levels.iter().map(id_of).collect(),
        }
    }

    /// The id of the row that a part has.
    pub(super) fn row_of(&self, part: usize) -> Option<&String> {
        self.of_parts.get(part)?.as_ref()
    }

    /// Where the row of a part goes: behind the one of the last part before
    /// it, else before the one of the next, else at the end.
    fn place_of(&self, part: usize) -> usize {
        let place = |id: &String| self.rows.iter().position(|row| &row.id == id);
        let mut before = self.of_parts.iter().take(part).rev().flatten();
        let mut after = self.of_parts.iter().skip(part).flatten();
        before
            .find_map(place)
            .map(|before| before + 1)
            .or_else(|| after.find_map(place))
            .unwrap_or(self.rows.len())
    }

    /// Makes room for the row of a part: its number, and the rows that step
    /// aside for it, each with its new number, the last one first.
    fn make_room(&mut self, part: usize) -> (i64, Vec<(String, i64)>) {
        let place = self.place_of(part);
        let numbers = self.rows.iter().take(place).filter_map(|row| row.order);
        let number = numbers.max().unwrap_or(0).max(0) + 1;
        let mut free = number + 1;
        let mut moved = Vec::new();
        for row in self.rows.iter_mut().skip(place) {
            if row.order.is_none_or(|order| order >= free) {
                break;
            }
            row.order = Some(free);
            moved.push((row.id.clone(), free));
            free += 1;
        }
        moved.reverse();
        (number, moved)
    }

    /// Takes in the row that a part has got.
    pub(super) fn add(&mut self, part: usize, id: &str, number: i64) {
        let row = ListRow {
            id: id.to_string(),
            part: String::new(),
            order: Some(number),
        };
        let place = self.place_of(part);
        self.rows.insert(place, row);
        if let Some(of_part) = self.of_parts.get_mut(part) {
            *of_part = Some(id.to_string());
        }
    }
}

/// A rule that a policy has: how long it waits, and whom it pages.
#[derive(Debug, Clone, Default)]
pub(super) struct ExistingRule {
    pub(super) id: String,
    pub(super) order: Option<i64>,
    pub(super) minutes: Option<i64>,
    pub(super) user_ids: Vec<String>,
    pub(super) team_ids: Vec<String>,
    pub(super) schedule_ids: Vec<String>,
}

impl ExistingRule {
    pub(super) fn pages_nobody(&self) -> bool {
        self.user_ids.is_empty() && self.team_ids.is_empty() && self.schedule_ids.is_empty()
    }

    fn pages_somebody_of(&self, level: &ResolvedLevel) -> bool {
        let shares =
            |ids: &[String], of_level: &[String]| ids.iter().any(|id| of_level.contains(id));
        shares(&self.user_ids, &level.user_ids)
            || shares(&self.team_ids, &level.team_ids)
            || shares(&self.schedule_ids, &level.schedule_ids)
    }
}

/// Which rule each level of a policy is: the first that is no other level's
/// and pages somebody of it, or nobody at all: the import that made it
/// stopped before it said whom.
pub(super) fn rules_of_levels(
    levels: &[ResolvedLevel],
    rules: &[ExistingRule],
) -> Vec<Option<usize>> {
    let mut taken: HashSet<usize> = HashSet::new();
    levels
        .iter()
        .map(|level| {
            if !pages_someone(level) {
                return None;
            }
            let found = rules.iter().enumerate().position(|(index, rule)| {
                !taken.contains(&index) && (rule.pages_nobody() || rule.pages_somebody_of(level))
            })?;
            taken.insert(found);
            Some(found)
        })
        .collect()
}

/// A schedule that an earlier import made of a schedule of the tool.
#[derive(Debug, Clone)]
pub(super) struct MadeSchedule {
    pub(super) record: RecordRow,
    /// Whether the project still has it.
    pub(super) still_exists: bool,
    pub(super) layers: Vec<ListRow>,
    /// The tool's rotations on it.
    pub(super) part: SchedulePart,
}

impl ApplyRun<'_> {
    /// The record of `item` that this import goes on with, when an earlier one
    /// could not finish it.
    pub(super) fn unfinished_record(&self, item: &ToolImportPlanItem) -> Option<RecordRow> {
        let id = item.existing_record_id.as_ref()?;
        self.records
            .iter()
            .find(|record| is_of(record, item) && &record.record_id == id)
            .cloned()
    }

    /// What there is of an item in the project: what was there before, and
    /// what this import made of it.
    pub(super) fn there_is_of(&self, item: &ToolImportPlanItem) -> Vec<String> {
        let mut ids: Vec<String> = ids_there(item).cloned().collect();
        for record in self.records.iter().filter(|record| is_of(record, item)) {
            let is_of_this_run = record.run_id.as_deref() == Some(self.input.run_id.as_str());
            if is_of_this_run && !ids.contains(&record.record_id) {
                ids.push(record.record_id.clone());
            }
        }
        ids
    }

    /// Whether this import could make nothing of what it was to bring over.
    pub(super) fn has_failed(&self, kind: Kind, source_id: &str) -> bool {
        self.failed.contains(&item_key(kind, source_id))
    }

    /// The schedules that earlier imports made of `source`.
    pub(super) async fn schedules_made_before(
        &self,
        item: &ToolImportPlanItem,
        source: &ImportedSchedule,
    ) -> Result<Vec<MadeSchedule>, ApplyStop> {
        let mut made = Vec::new();
        for record in self.records.iter().filter(|record| is_of(record, item)) {
            let still_exists = ids_there(item).any(|id| id == &record.record_id);
            let layers = if still_exists {
                let schedule = ("onCallDutyPolicyScheduleId", record.record_id.as_str());
                self.read_list("OnCallDutyPolicyScheduleLayer", schedule, "name")
                    .await?
            } else {
                Vec::new()
            };
            let names: Vec<String> = layers.iter().map(|layer| layer.part.clone()).collect();
            made.push(MadeSchedule {
                record: record.clone(),
                still_exists,
                layers,
                part: existing_part(source, record.record_id.clone(), &names),
            });
        }
        Ok(made)
    }

    /// The first number that none of the schedules of `item` has.
    pub(super) fn free_group_index(&self, item: &ToolImportPlanItem) -> usize {
        let taken: HashSet<usize> = (self.records.iter())
            .filter(|record| is_of(record, item))
            .map(|record| group_index(&record.source_id))
            .collect();
        (0..).find(|index| !taken.contains(index)).unwrap_or(0)
    }

    /// Forgets what an earlier import made that somebody has deleted since.
    pub(super) async fn forget(&mut self, record: &RecordRow) -> Result<(), ApplyStop> {
        sqlx::query(r#"DELETE FROM "ToolImportRecord" WHERE "_id" = $1"#)
            .bind(uuid(&record.id)?)
            .execute(self.input.pool)
            .await
            .map_err(|error| database_error(&error))?;
        self.records.retain(|known| known.id != record.id);
        Ok(())
    }

    /// The rows `table` has of a record, in their order, each with what `part`
    /// says in it. `of`: the column that names the record, and its id.
    pub(super) async fn read_list(
        &self,
        table: &str,
        of: (&str, &str),
        part: &str,
    ) -> Result<Vec<ListRow>, ApplyStop> {
        let sql = format!(
            r#"SELECT "_id"::text, "{part}"::text, "order"::bigint FROM "{table}"
                WHERE "{}" = $1 AND "deletedAt" IS NULL
                ORDER BY "order" ASC NULLS LAST, "_id""#,
            of.0
        );
        let rows: Vec<(String, Option<String>, Option<i64>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(uuid(of.1)?)
                .fetch_all(self.input.pool)
                .await
                .map_err(|error| database_error(&error))?;
        Ok(rows
            .into_iter()
            .map(|(id, part, order)| ListRow {
                id,
                part: part.unwrap_or_default().trim().to_string(),
                order,
            })
            .collect())
    }

    /// The ids in `column` of the rows `table` has of a record.
    pub(super) async fn read_ids(
        &self,
        table: &str,
        of: (&str, &str),
        column: &str,
    ) -> Result<HashSet<String>, ApplyStop> {
        let sql = format!(
            r#"SELECT "{column}"::text FROM "{table}"
                WHERE "{}" = $1 AND "deletedAt" IS NULL AND "{column}" IS NOT NULL"#,
            of.0
        );
        let ids: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(uuid(of.1)?)
            .fetch_all(self.input.pool)
            .await
            .map_err(|error| database_error(&error))?;
        Ok(ids.into_iter().collect())
    }

    /// The rules a policy has, in their order.
    pub(super) async fn read_rules(&self, policy_id: &str) -> Result<Vec<ExistingRule>, ApplyStop> {
        let rows = sqlx::query(
            r#"SELECT r."_id"::text AS id, r."order"::bigint AS place,
                      r."escalateAfterInMinutes"::bigint AS minutes,
                      ARRAY(SELECT t."userId"::text FROM "OnCallDutyPolicyEscalationRuleUser" t
                             WHERE t."onCallDutyPolicyEscalationRuleId" = r."_id"
                               AND t."deletedAt" IS NULL AND t."userId" IS NOT NULL) AS user_ids,
                      ARRAY(SELECT t."teamId"::text FROM "OnCallDutyPolicyEscalationRuleTeam" t
                             WHERE t."onCallDutyPolicyEscalationRuleId" = r."_id"
                               AND t."deletedAt" IS NULL AND t."teamId" IS NOT NULL) AS team_ids,
                      ARRAY(SELECT t."onCallDutyPolicyScheduleId"::text
                              FROM "OnCallDutyPolicyEscalationRuleSchedule" t
                             WHERE t."onCallDutyPolicyEscalationRuleId" = r."_id"
                               AND t."deletedAt" IS NULL
                               AND t."onCallDutyPolicyScheduleId" IS NOT NULL) AS schedule_ids
                 FROM "OnCallDutyPolicyEscalationRule" r
                WHERE r."onCallDutyPolicyId" = $1 AND r."deletedAt" IS NULL
                ORDER BY r."order" ASC NULLS LAST, r."_id""#,
        )
        .bind(uuid(policy_id)?)
        .fetch_all(self.input.pool)
        .await
        .map_err(|error| database_error(&error))?;
        rows.iter()
            .map(|row| {
                Ok(ExistingRule {
                    id: row.try_get("id")?,
                    order: row.try_get("place")?,
                    minutes: row.try_get("minutes")?,
                    user_ids: row.try_get("user_ids")?,
                    team_ids: row.try_get("team_ids")?,
                    schedule_ids: row.try_get("schedule_ids")?,
                })
            })
            .collect::<Result<Vec<ExistingRule>, sqlx::Error>>()
            .map_err(|error| database_error(&error))
    }

    /// Makes room in a list for the row of a part; the number it takes.
    pub(super) async fn make_room(
        &self,
        table: &str,
        list: &mut ListInOrder,
        part: usize,
    ) -> Result<i64, DbError> {
        let (number, moved) = list.make_room(part);
        for (id, next) in moved {
            self.change(table, &id, "order", json!(next)).await?;
        }
        Ok(number)
    }

    /// Changes one column of a record, as the person.
    pub(super) async fn change(
        &self,
        table: &str,
        id: &str,
        column: &str,
        value: Value,
    ) -> Result<(), DbError> {
        let descriptor = find_table(table)
            .ok_or_else(|| DbError::BadData(format!("{table} is not a table OneUptime has.")))?;
        let id = Uuid::parse_str(id).map_err(|error| DbError::BadData(error.to_string()))?;
        let mut data = Map::new();
        data.insert(column.to_string(), value);
        let (service, props) = (self.input.service, &self.input.props);
        let changed = service
            .update_one_by_id(descriptor, id, data, None, props)
            .await?;
        if changed == 0 {
            return Err(service
                .get_unwritten_by_id_error(descriptor, id, props, DatabaseRequestType::Update)
                .await);
        }
        Ok(())
    }

    /// Makes the teams that came over owners of a record, those that are not
    /// yet; whether it has all of them that could come over. `owners`: the
    /// table, and the column that names the record.
    pub(super) async fn add_owner_teams(
        &self,
        owners: (&str, &str),
        record_id: &str,
        team_source_ids: &[String],
        notes: &mut Vec<ToolImportNote>,
    ) -> Result<bool, ApplyStop> {
        if team_source_ids.is_empty() {
            return Ok(true);
        }
        let (table, column) = owners;
        let mut there = self.read_ids(table, (column, record_id), "teamId").await?;
        let mut is_whole = !(team_source_ids.iter()).any(|id| self.has_failed(Kind::Team, id));
        for (team_id, team_name) in self.resolve_owner_teams(team_source_ids, notes) {
            if !there.insert(team_id.clone()) {
                continue;
            }
            let mut owner = self.base();
            owner.insert(column.into(), json!(record_id));
            owner.insert("teamId".into(), json!(team_id));
            owner.insert("isOwnerNotified".into(), json!(true));
            let added = self.add_part(notes, &team_name, table, owner).await;
            is_whole &= added.is_some();
        }
        Ok(is_whole)
    }
}

/// The records of an item that the project has, as the plan found them.
pub(super) fn ids_there(item: &ToolImportPlanItem) -> impl Iterator<Item = &String> {
    (item.existing_record_id.iter()).chain(item.additional_record_ids.iter().flatten())
}

/// Whether a record is of what `item` became: a schedule may have become several.
pub(super) fn is_of(record: &RecordRow, item: &ToolImportPlanItem) -> bool {
    record.kind == item.kind
        && if item.kind == Kind::OnCallSchedule {
            group_source_id_key(&record.source_id) == item.source_id
                && is_group_source_id_of(&record.source_id, &item.source_id)
        } else {
            record.source_id == item.source_id
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, order: Option<i64>) -> ListRow {
        ListRow {
            id: format!("row {id}"),
            part: id.to_string(),
            order,
        }
    }

    fn parts(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    /// Gives a row to every part that has none; the rows in their order, and
    /// how many were moved aside.
    fn filled(rows: Vec<ListRow>, names: &[&str]) -> (Vec<(String, Option<i64>)>, usize) {
        let mut list = ListInOrder::new(rows, &parts(names));
        let mut moves = 0;
        for (part, name) in names.iter().enumerate() {
            if list.row_of(part).is_none() {
                let (number, moved) = list.make_room(part);
                moves += moved.len();
                list.add(part, &format!("new {name}"), number);
            }
        }
        let rows = list.rows.into_iter().map(|row| (row.id, row.order));
        (rows.collect(), moves)
    }

    fn placed(rows: &[(&str, i64)]) -> Vec<(String, Option<i64>)> {
        rows.iter()
            .map(|(id, order)| ((*id).to_string(), Some(*order)))
            .collect()
    }

    #[test]
    fn a_new_list_is_numbered_from_one() {
        assert_eq!(
            filled(Vec::new(), &["day", "night"]),
            (placed(&[("new day", 1), ("new night", 2)]), 0)
        );
    }

    #[test]
    fn what_is_missing_goes_where_the_tool_has_it() {
        let there = vec![row("day", Some(1)), row("fallback", Some(2))];
        assert_eq!(
            filled(there.clone(), &["early", "day", "night", "fallback"]),
            (
                placed(&[
                    ("new early", 1),
                    ("row day", 2),
                    ("new night", 3),
                    ("row fallback", 4),
                ]),
                3
            )
        );
        // What the import stopped before comes behind what it had made.
        assert_eq!(
            filled(vec![row("day", Some(1))], &["day", "night"]).0,
            placed(&[("row day", 1), ("new night", 2)])
        );
        // A layer that somebody added below stays below; a gap needs no move.
        let there = vec![row("day", Some(1)), row("everybody", Some(5))];
        assert_eq!(
            filled(there, &["day", "night"]),
            (
                placed(&[("row day", 1), ("new night", 2), ("row everybody", 5)]),
                0
            )
        );
    }

    #[test]
    fn a_person_with_two_turns_has_two_rows() {
        let list = ListInOrder::new(
            vec![row("ann", Some(1)), row("bob", Some(2))],
            &parts(&["ann", "bob", "ann"]),
        );
        assert_eq!(list.row_of(0).map(String::as_str), Some("row ann"));
        assert_eq!(list.row_of(2), None);
        assert_eq!(list.place_of(2), 2);
    }

    fn level(people: &[&str]) -> ResolvedLevel {
        ResolvedLevel {
            level: ImportedPolicyLevel {
                escalate_after_minutes: 5.0,
                person_source_ids: Vec::new(),
                team_source_ids: Vec::new(),
                schedule_source_ids: Vec::new(),
                rotation_keys_by_schedule: std::collections::BTreeMap::new(),
            },
            position: 1,
            notes: Vec::new(),
            user_ids: parts(people),
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
        }
    }

    fn existing_rule(people: &[&str]) -> ExistingRule {
        ExistingRule {
            user_ids: parts(people),
            ..ExistingRule::default()
        }
    }

    #[test]
    fn a_rule_is_the_level_whose_people_it_pages() {
        let levels = [
            level(&["ann"]),
            level(&[]),
            level(&["bob", "cat"]),
            level(&["ann"]),
        ];
        // Bob was not there when the import made the first two rules, and it stopped then.
        assert_eq!(
            rules_of_levels(&levels, &[existing_rule(&["ann"]), existing_rule(&["cat"])]),
            vec![Some(0), None, Some(1), None]
        );
        // It stopped before it said whom its last rule pages.
        assert_eq!(
            rules_of_levels(&levels, &[existing_rule(&["ann"]), existing_rule(&[])]),
            vec![Some(0), None, Some(1), None]
        );
        // Somebody has put the rules in another order.
        assert_eq!(
            rules_of_levels(&levels, &[existing_rule(&["cat"]), existing_rule(&["ann"])]),
            vec![Some(1), None, Some(0), None]
        );
        assert_eq!(rules_of_levels(&levels, &[]), vec![None; 4]);
    }
}
