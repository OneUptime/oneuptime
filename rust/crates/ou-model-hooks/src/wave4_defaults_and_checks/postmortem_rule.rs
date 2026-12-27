//! Hooks of the postmortem rules, which say of which resolved incidents OneUptime AI drafts a
//! postmortem, and the templates a draft may follow (`AIPostmortemRuleService.ts`).

use super::records_named;
use crate::service_references::rows_of_update;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, PgRow, UpdateBy};
use std::collections::HashSet;

const TEMPLATES: &str = "postmortemTemplates";

/// `MAX_POSTMORTEM_RULE_TEMPLATES`: OneUptime AI reads each of them whole to pick the one that
/// fits the incident.
const MOST_TEMPLATES: usize = 10;

fn too_many_templates() -> DbError {
    DbError::BadData(format!(
        "A postmortem rule can name at most {MOST_TEMPLATES} templates. Split the incidents it matches between two rules, or name fewer templates."
    ))
}

/// The templates `row` names, each once.
fn templates_of(row: &PgRow) -> HashSet<String> {
    row.get(TEMPLATES).map(records_named).unwrap_or_default()
}

#[derive(Debug, Default)]
pub(super) struct PostmortemRuleHooks;

#[async_trait]
impl ModelHooks for PostmortemRuleHooks {
    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        if templates_of(&create_by.data).len() > MOST_TEMPLATES {
            return Err(too_many_templates());
        }
        Ok(())
    }

    /// A rule saved with more before it was held to so many keeps them, and can be saved with
    /// fewer: only one that is given a template it does not name is refused.
    async fn check_update_before_references(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let named = templates_of(&update_by.data);
        if named.len() <= MOST_TEMPLATES {
            return Ok(());
        }
        let rules = rows_of_update(ctx, update_by, &[], &[TEMPLATES]).await?;
        if rules
            .iter()
            .all(|rule| named.is_subset(&templates_of(rule)))
        {
            return Ok(());
        }
        Err(too_many_templates())
    }
}
