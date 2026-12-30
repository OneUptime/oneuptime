//! `DataSecurityResidencyRuleService`'s create and update hooks (Node's
//! `DataSecurityResidencyRuleService.ts` at `9d77202ce4e`): residency rules - data categories,
//! optionally the countries whose people they are about, and the regions the data may live in.
//! Regions are written the way clouds name them, with `*` for any characters (`eu-*`,
//! `europe-*`, `westeurope`); categories must be ones Data Security knows; countries are ISO
//! 3166-1 alpha-2 codes. A change queues the project's evaluation.

use super::common::{id_of, select, SecurityDataHookDeps};
use super::data_rows::project_ids_of;
use super::data_security_jobs::{queue_data_security_evaluation, queue_data_security_evaluations};
use crate::data_observability::js::{js_string, js_trim};
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

/// The most regions one rule names (`MAX_RESIDENCY_REGIONS`).
pub const MAX_RESIDENCY_REGIONS: usize = 100;

/// The kinds of sensitive data Data Security knows (`ALL_DATA_CATEGORIES` of
/// `Types/DataSecurity/DataCategory`).
pub const DATA_CATEGORIES: [&str; 7] = [
    "Secrets and credentials",
    "Financial",
    "Health",
    "Government ID",
    "Special category",
    "Contact and identity",
    "Business confidential",
];

/// Why a rule without a name is refused.
pub const NAME_THE_RULE_MESSAGE: &str = "Give the rule a name.";

/// Why a rule naming no region is refused.
pub const NAME_A_REGION_MESSAGE: &str = "Name at least one region the data may live in.";

/// Whether `value` is a data category Data Security knows (`isDataCategory`).
pub fn is_data_category(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|category| DATA_CATEGORIES.contains(&category))
}

/// `REGION_PATTERN`, `^[a-z0-9*][a-z0-9*-]{0,63}$`.
fn is_region(text: &str) -> bool {
    let bytes = text.as_bytes();
    let allowed = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'*';
    !bytes.is_empty()
        && bytes.len() <= 64
        && allowed(&bytes[0])
        && bytes[1..].iter().all(|b| allowed(b) || *b == b'-')
}

/// `COUNTRY_PATTERN`, `^[A-Z]{2}$`.
fn is_country(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase())
}

/// `readRegions`: at least one region and at most [`MAX_RESIDENCY_REGIONS`], each trimmed and
/// lower-cased, written as a cloud names it.
pub fn read_regions(value: Option<&Value>) -> Result<Vec<String>, DbError> {
    let regions = match value {
        Some(Value::Array(regions)) if !regions.is_empty() => regions,
        _ => return Err(DbError::BadData(NAME_A_REGION_MESSAGE.to_string())),
    };
    if regions.len() > MAX_RESIDENCY_REGIONS {
        return Err(DbError::BadData(format!(
            "A rule names at most {MAX_RESIDENCY_REGIONS} regions."
        )));
    }
    regions
        .iter()
        .map(|region| {
            let text = region
                .as_str()
                .map(|text| js_trim(text).to_lowercase())
                .unwrap_or_default();
            if is_region(&text) {
                Ok(text)
            } else {
                Err(DbError::BadData(format!(
                    "\"{}\" is not a region. Write regions as their cloud names them, such as eu-west-1, europe-west4 or westeurope; * matches any characters.",
                    js_string(region)
                )))
            }
        })
        .collect()
}

/// `readCategories`: none, or a list of categories Data Security knows, each once.
pub fn read_categories(value: Option<&Value>) -> Result<Vec<Value>, DbError> {
    let categories = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(categories)) => categories,
        Some(_) => {
            return Err(DbError::BadData(
                "Data categories must be a list.".to_string(),
            ))
        }
    };
    if let Some(unknown) = categories
        .iter()
        .find(|category| !is_data_category(category))
    {
        return Err(DbError::BadData(format!(
            "\"{}\" is not a data category Data Security knows.",
            js_string(unknown)
        )));
    }
    let mut seen = HashSet::new();
    Ok(categories
        .iter()
        .filter(|category| seen.insert(category.as_str().unwrap_or_default().to_string()))
        .cloned()
        .collect())
}

/// `readCountries`: none, or a list of two-letter country codes, each trimmed and upper-cased.
pub fn read_countries(value: Option<&Value>) -> Result<Vec<String>, DbError> {
    let countries = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(countries)) => countries,
        Some(_) => return Err(DbError::BadData("Countries must be a list.".to_string())),
    };
    countries
        .iter()
        .map(|country| {
            let code = country
                .as_str()
                .map(|text| js_trim(text).to_uppercase())
                .unwrap_or_default();
            if is_country(&code) {
                Ok(code)
            } else {
                Err(DbError::BadData(format!(
                    "\"{}\" is not a two-letter country code, such as DE or IN.",
                    js_string(country)
                )))
            }
        })
        .collect()
}

fn strings(values: Vec<String>) -> Value {
    Value::Array(values.into_iter().map(Value::String).collect())
}

/// The projects the rows an update writes are in, read before it.
struct ProjectsOfRows(Vec<String>);

/// `DataSecurityResidencyRuleService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataSecurityResidencyRuleHooks {
    deps: SecurityDataHookDeps,
}

impl DataSecurityResidencyRuleHooks {
    /// The hooks, queueing evaluations on the worker queue in `deps`'s database.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for DataSecurityResidencyRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let name = data
            .get("name")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .ok_or_else(|| DbError::BadData(NAME_THE_RULE_MESSAGE.to_string()))?;
        data.insert("name".to_string(), Value::String(name));
        let regions = read_regions(data.get("allowedRegions"))?;
        data.insert("allowedRegions".to_string(), strings(regions));
        let categories = read_categories(data.get("dataCategories"))?;
        data.insert("dataCategories".to_string(), Value::Array(categories));
        let countries = read_countries(data.get("subjectCountries"))?;
        data.insert("subjectCountries".to_string(), strings(countries));
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(project_id) = id_of(&created, "projectId") {
            queue_data_security_evaluation(self.deps.postgres.as_ref(), &project_id).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        if data.contains_key("allowedRegions") {
            let regions = read_regions(data.get("allowedRegions"))?;
            data.insert("allowedRegions".to_string(), strings(regions));
        }
        if data.contains_key("dataCategories") {
            let categories = read_categories(data.get("dataCategories"))?;
            data.insert("dataCategories".to_string(), Value::Array(categories));
        }
        if data.contains_key("subjectCountries") {
            let countries = read_countries(data.get("subjectCountries"))?;
            data.insert("subjectCountries".to_string(), strings(countries));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "projectId"]),
            )
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ProjectsOfRows(project_ids_of(&rows))),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(ProjectsOfRows(project_ids)) = on_update.carry_forward.take::<ProjectsOfRows>()
        {
            queue_data_security_evaluations(
                self.deps.postgres.as_ref(),
                project_ids.iter().map(String::as_str),
            )
            .await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn refusal<T: std::fmt::Debug>(result: Result<T, DbError>) -> String {
        match result {
            Err(DbError::BadData(message)) => message,
            other => format!("not refused: {other:?}"),
        }
    }

    #[test]
    fn regions_are_written_as_clouds_name_them() {
        assert_eq!(
            read_regions(Some(&json!([" EU-West-1 ", "europe-*", "*"]))).ok(),
            Some(vec![
                "eu-west-1".to_string(),
                "europe-*".to_string(),
                "*".to_string()
            ])
        );
        assert_eq!(refusal(read_regions(None)), NAME_A_REGION_MESSAGE);
        assert_eq!(
            refusal(read_regions(Some(&json!([])))),
            NAME_A_REGION_MESSAGE
        );
        assert_eq!(
            refusal(read_regions(Some(&json!("eu-*")))),
            NAME_A_REGION_MESSAGE
        );
        let many: Vec<Value> = (0..101).map(|i| json!(format!("r{i}"))).collect();
        assert_eq!(
            refusal(read_regions(Some(&Value::Array(many)))),
            "A rule names at most 100 regions."
        );
        assert_eq!(
            refusal(read_regions(Some(&json!(["-eu"])))),
            "\"-eu\" is not a region. Write regions as their cloud names them, such as eu-west-1, europe-west4 or westeurope; * matches any characters."
        );
        assert_eq!(
            refusal(read_regions(Some(&json!([42, "eu"])))),
            "\"42\" is not a region. Write regions as their cloud names them, such as eu-west-1, europe-west4 or westeurope; * matches any characters."
        );
        assert!(read_regions(Some(&json!([format!("a{}", "b".repeat(63))]))).is_ok());
        assert!(read_regions(Some(&json!([format!("a{}", "b".repeat(64))]))).is_err());
        assert!(read_regions(Some(&json!(["eu west"]))).is_err());
    }

    #[test]
    fn categories_are_ones_data_security_knows_each_once() {
        assert_eq!(read_categories(None).ok(), Some(Vec::new()));
        assert_eq!(read_categories(Some(&json!(null))).ok(), Some(Vec::new()));
        assert_eq!(
            read_categories(Some(&json!(["Health", "Financial", "Health"]))).ok(),
            Some(vec![json!("Health"), json!("Financial")])
        );
        assert_eq!(
            refusal(read_categories(Some(&json!("Health")))),
            "Data categories must be a list."
        );
        assert_eq!(
            refusal(read_categories(Some(&json!(["health"])))),
            "\"health\" is not a data category Data Security knows."
        );
    }

    #[test]
    fn countries_are_two_letter_codes() {
        assert_eq!(read_countries(None).ok(), Some(Vec::new()));
        assert_eq!(
            read_countries(Some(&json!([" de", "In"]))).ok(),
            Some(vec!["DE".to_string(), "IN".to_string()])
        );
        assert_eq!(
            refusal(read_countries(Some(&json!("DE")))),
            "Countries must be a list."
        );
        assert_eq!(
            refusal(read_countries(Some(&json!(["DEU"])))),
            "\"DEU\" is not a two-letter country code, such as DE or IN."
        );
        assert_eq!(
            refusal(read_countries(Some(&json!([null])))),
            "\"null\" is not a two-letter country code, such as DE or IN."
        );
    }
}
