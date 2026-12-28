//! OneUptime AI names a group of issues one mistake made, from its facts only (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityIssueGroupNaming.ts` and the name half of
//! `DataSecurityIssueGroupPrompt.ts` at `9d77202ce4e`).
//!
//! The facts decide a group ([`crate::data_security::grouper`]); this only names it, in a phrase
//! that completes "40 issues, one cause: ..." - "the static-site module turns off access logs".
//! After each grouping, in a job of its own, for each open group whose facts changed since it was
//! named, or in a new language:
//!
//! - only while Enable AI and "Work on new Data Security issues" are on: OneUptime AI's own work on
//!   Data Security issues, as the analysis of a new issue is;
//! - one constrained call through the one Data Security call ([`super::call`]), told the group's
//!   facts ([`super::group_names`]) and never a store's name, a value, a sample or a record;
//! - the answer held to those facts: a name that says a name, an id, a number or a store the
//!   facts do not hold is dropped, and the group goes by its cause's own words;
//! - in the project's language;
//! - at most [`MAX_GROUP_NAMES_PER_RUN`] calls a run, the rest the next.
//!
//! A name is written once per facts: a group whose issues open and resolve is not named again.
//! Never fails.

use super::analysis::project_language;
use super::call::{ask, CallRequest, Feature};
use super::check_texts::check_description;
use super::data::Data;
use super::engine::read_switches;
use super::group_names::{
    hold_name_to_facts, issue_group_name_facts, issue_group_name_facts_hash, NameAnswer, NameFact,
    MAX_ISSUE_GROUP_NAME_LENGTH,
};
use super::input::{customer_text, Marks, Prompt};
use super::prompt::analysis_language_name;
use super::strict_answer::{read_strict_answer, Shape};
use crate::data_security::checks::check_of;
use crate::data_security::grouping::GroupFacts;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::ProjectLlm;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// The most groups one run names (`MAX_GROUP_NAMES_PER_RUN`).
pub const MAX_GROUP_NAMES_PER_RUN: usize = 10;
/// The most of a group's stores read to keep their names out of its name (`MAX_STORE_NAMES_READ`).
const MAX_STORE_NAMES_READ: i64 = 500;
/// `DATA_SECURITY_ISSUE_GROUP_NAME_MAX_TOKENS`: one short JSON object.
pub const NAME_MAX_TOKENS: u32 = 300;
/// `DATA_SECURITY_ISSUE_GROUP_NAME_TEMPERATURE`: low, so the same facts get the same name.
pub const NAME_TEMPERATURE: f64 = 0.2;
/// `ASKED_NAME_LENGTH`: the longest name the instructions ask for - room under what is kept.
const ASKED_NAME_LENGTH: usize = MAX_ISSUE_GROUP_NAME_LENGTH - 40;
/// `MAX_GROUP_FACT_LENGTH`: the most of a fact's text OneUptime AI is told.
const MAX_GROUP_FACT_LENGTH: usize = 600;

/// `getIssueGroupNamerInstructions`: what naming a group is asked, in OneUptime's words - what the
/// name is for, how to write it and in which language, and that it names its facts.
pub fn namer_instructions(language: &str) -> String {
    let language_name = analysis_language_name(language);
    [
        "You are OneUptime's data security analyst. OneUptime Data Security grouped issues of one check whose stores share what made them, so the cause can be fixed once. The user message holds the facts the group rests on, each with an id: what made the stores (F1), what the check says is wrong (F2), and what the stores are.".to_string(),
        "Name the group and its cause in one short phrase that completes the sentence \"40 issues, one cause: ...\", such as \"the static-site module turns off access logs\" or \"buckets named *-exports-* leave Block Public Access off\". Say what made the stores and what it does wrong, from the facts alone.".to_string(),
        format!("Write it in {language_name}, in lower case where the language allows, as one plain phrase of at most {ASKED_NAME_LENGTH} characters: no Markdown, no links, no quotes, no full stop and no fact ids in the text."),
        "Name modules, stacks, tags, identities, patterns and repositories exactly as the facts write them, and copy numbers exactly. Never name one of the stores, and never invent a fact.".to_string(),
        "Answer with JSON only, exactly: {\"name\": \"...\", \"facts\": [\"F1\", \"F2\"]} - facts lists the ids of the facts the name rests on, F1 among them.".to_string(),
    ]
    .join("\n")
}

/// `buildIssueGroupNamePrompt`: the instructions, and the group's facts as data - each its id,
/// what it is about and its text.
pub fn name_prompt(facts: &[NameFact], language: &str) -> Prompt {
    let mut marks = Marks::default();
    let sent: Vec<Data> = facts
        .iter()
        .enumerate()
        .map(|(index, fact)| {
            Data::object(vec![
                ("id", Data::text(fact.id)),
                ("about", Data::text(fact.about.as_str())),
                (
                    "text",
                    Data::text(customer_text(
                        Some(&fact.text),
                        MAX_GROUP_FACT_LENGTH,
                        &format!("facts[{index}].text"),
                        &mut marks,
                    )),
                ),
            ])
        })
        .collect();
    Prompt::new(
        &namer_instructions(language),
        Data::object(vec![("facts", Data::List(sent))]),
        &marks,
    )
}

/// `ISSUE_GROUP_NAME_ANSWER`: the name, and the ids of the facts it rests on - anything else is no
/// answer.
pub fn name_answer_shape() -> Shape {
    Shape::Object(vec![
        (
            "name",
            Shape::text(MAX_ISSUE_GROUP_NAME_LENGTH * 2)
                .one_line()
                .refused_when_too_long(),
        ),
        (
            "facts",
            Shape::list(Shape::text(12).one_line().refused_when_too_long(), 10),
        ),
    ])
}

/// `readIssueGroupNameAnswer`: OneUptime AI's answer as the naming reads it, before it is held to
/// its facts - or none: not one JSON object of the shape asked for.
pub fn read_name_answer(content: &str) -> Option<NameAnswer> {
    let answer = read_strict_answer(content, &name_answer_shape())?;
    Some(NameAnswer {
        name: answer.get("name")?.as_str()?.to_string(),
        facts: answer
            .get("facts")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// A group whose name is not of its facts as they are now.
#[derive(Debug)]
struct UnnamedGroup {
    id: Uuid,
    issue_count: i32,
    facts: GroupFacts,
    /// Of its facts and the project's language.
    hash: String,
}

/// The groups that OneUptime AI has to name.
#[derive(Debug, Default)]
pub struct UnnamedGroups {
    /// The language of the project, which it names them in.
    language: String,
    /// The newest first.
    groups: Vec<UnnamedGroup>,
}

impl UnnamedGroups {
    /// Those of a project: its open groups whose name is not of their facts as they are now. None
    /// while OneUptime AI does no work on its issues by itself: every group goes by its cause's own
    /// words then. Never fails: what went wrong is logged.
    pub async fn read(pool: &PgPool, project_id: Uuid) -> Self {
        Self::read_open(pool, project_id)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(
                    "DataSecurity AI: could not read the issue groups of project {project_id} that have no name: {error}"
                );
                Self::default()
            })
    }

    async fn read_open(pool: &PgPool, project_id: Uuid) -> Result<Self, sqlx::Error> {
        if !read_switches(pool, project_id)
            .await?
            .is_some_and(|switches| switches.are_on())
        {
            return Ok(Self::default());
        }
        let language = project_language(pool, project_id).await;
        let open: Vec<(Uuid, i32, Option<Value>, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "issueCount", "facts", "nameFactsHash"
               FROM "DataSecurityIssueGroup"
               WHERE "projectId" = $1 AND "openIssueCount" > 0 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await?;
        let groups = open
            .into_iter()
            .filter_map(|(id, issue_count, facts, named_from)| {
                let facts = GroupFacts::read(facts.as_ref())?;
                let hash = issue_group_name_facts_hash(&facts, &language);
                (named_from.as_ref() != Some(&hash)).then_some(UnnamedGroup {
                    id,
                    issue_count,
                    facts,
                    hash,
                })
            })
            .collect();
        Ok(Self { language, groups })
    }

    /// How many there are.
    pub fn count(&self) -> usize {
        self.groups.len()
    }

    /// `nameGroups`: has them named, as many as one run asks about; none past `deadline`. How many
    /// were asked about: the next run asks about the others, and about each that got no answer.
    pub async fn name(
        &self,
        deps: &ExecutorDeps,
        llm: &dyn ProjectLlm,
        project_id: Uuid,
        now: DateTime<Utc>,
        deadline: &JobDeadline,
    ) -> usize {
        let mut asked = 0;
        for group in self.groups.iter().take(MAX_GROUP_NAMES_PER_RUN) {
            if deadline.has_passed() {
                break;
            }
            asked += 1;
            name_group(deps, llm, project_id, group, &self.language, now).await;
        }
        asked
    }
}

/// `nameGroup`: one group's name - asked, held to its facts, and kept with what it was written
/// from; none, where the answer said what the facts do not hold. A call that fails keeps nothing,
/// and is asked again the next run.
async fn name_group(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    group: &UnnamedGroup,
    language: &str,
    now: DateTime<Utc>,
) {
    let facts = &group.facts;
    let check = check_of(&facts.check_id);
    let name_facts = issue_group_name_facts(
        facts,
        check.map_or(facts.check_id.as_str(), |check| check.title),
        check_description(&facts.check_id).unwrap_or_default(),
        i64::from(group.issue_count),
    );
    let prompt = name_prompt(&name_facts, language);
    let response = ask(
        llm,
        CallRequest {
            project_id,
            user_id: None,
            feature: Feature::NameIssueGroup,
            prompt: &prompt,
            max_tokens: NAME_MAX_TOKENS,
            temperature: Some(NAME_TEMPERATURE),
            // No person started it: the call's own messages and bounds hold.
            protect_request_parameters: true,
            for_rules: None,
        },
    )
    .await;
    let content = match response {
        Ok(response) => response.content,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not name issue group {} of project {project_id}: {error}",
                group.id
            );
            return;
        }
    };
    let store_names = match read_store_names(&deps.pool, project_id, group.id).await {
        Ok(names) => names,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not name issue group {} of project {project_id}: {error}",
                group.id
            );
            return;
        }
    };
    let name = hold_name_to_facts(
        read_name_answer(&content).as_ref(),
        &name_facts,
        &store_names,
    );
    let written = sqlx::query(
        r#"UPDATE "DataSecurityIssueGroup"
           SET "name" = $3, "nameFactsHash" = $4, "nameLanguage" = $5, "namedAt" = $6,
               "version" = "version" + 1, "updatedAt" = now()
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(group.id)
    .bind(project_id)
    .bind(name)
    .bind(&group.hash)
    .bind(language)
    .bind(now)
    .execute(&deps.pool)
    .await;
    if let Err(error) = written {
        tracing::error!(
            "DataSecurity AI: could not keep the name of issue group {} of project {project_id} ({}): {error}",
            group.id,
            now.to_rfc3339_opts(SecondsFormat::Millis, true)
        );
    }
}

/// `readStoreNames`: the names of a group's stores - what its name may never say.
async fn read_store_names(
    pool: &PgPool,
    project_id: Uuid,
    group_id: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    let names: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT store."name" FROM "DataStore" store
           WHERE store."projectId" = $1 AND store."deletedAt" IS NULL
             AND store."_id" IN (
                 SELECT issue."dataStoreId" FROM "DataSecurityIssue" issue
                 WHERE issue."projectId" = $1 AND issue."dataSecurityIssueGroupId" = $2
                   AND issue."deletedAt" IS NULL
                 ORDER BY issue."createdAt" DESC
                 LIMIT $3)"#,
    )
    .bind(project_id)
    .bind(group_id)
    .bind(MAX_STORE_NAMES_READ)
    .fetch_all(pool)
    .await?;
    Ok(names
        .into_iter()
        .flatten()
        .filter(|name| !name.is_empty())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::super::group_names::NameFactAbout;
    use super::*;

    #[test]
    fn the_namer_is_asked_in_oneuptime_s_words_and_the_project_s_language() {
        let instructions = namer_instructions("de");
        assert!(instructions.starts_with("You are OneUptime's data security analyst."));
        assert!(instructions.contains("Write it in German, in lower case where the language allows, as one plain phrase of at most 100 characters"));
        assert_eq!(instructions.split('\n').count(), 5);
        let facts = vec![NameFact {
            id: "F1",
            about: NameFactAbout::Cause,
            text: "the static-site module".to_string(),
        }];
        let prompt = name_prompt(&facts, "en");
        assert_eq!(
            prompt.data.to_json_text(),
            r#"{"facts":[{"id":"F1","about":"cause","text":"the static-site module"}]}"#
        );
    }

    #[test]
    fn the_answer_is_read_strictly() {
        assert_eq!(
            read_name_answer(
                r#"{"name": "the static-site module turns off access logs", "facts": ["F1", "F2"], "extra": 1}"#
            ),
            Some(NameAnswer {
                name: "the static-site module turns off access logs".to_string(),
                facts: vec!["F1".to_string(), "F2".to_string()],
            })
        );
        assert_eq!(read_name_answer("The static-site module."), None);
    }
}
