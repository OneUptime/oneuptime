//! Whether a project's teams are its identity provider's to manage: its SCIM Push Groups is on,
//! and SCIM works on this server (Node's `EditionEnforcement.areScimTeamLocksEnforced`, asked by
//! `TeamService`, `TeamMemberService` and `TeamMemberAPI` before they count the project's SCIM
//! configurations).

use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};

use crate::service_references::table_named;

/// SCIM, as a license names it (Node's `EnterpriseFeature.SCIM`).
const SCIM_FEATURE: &str = "scim";

/// The table of a project's SCIM configurations.
const PROJECT_SCIM: &str = "ProjectSCIM";

/// Whether only the identity provider may add, remove and fill `project_id`'s teams.
///
/// A Push Groups setting left over where SCIM does not work - on the Community Edition, or once
/// the license stopped covering it - locks nothing: the identity provider cannot reach OneUptime
/// there, and nobody else could manage the teams. The setting is kept, so the locks are back as
/// soon as SCIM works again.
///
/// `features` says whether SCIM works now. Where nobody handed them over, the server's edition
/// gate answers, which also refuses SCIM while the license is not read yet; and a server with
/// neither keeps the locks.
pub async fn identity_provider_owns_teams(
    service: &PgService,
    features: Option<&dyn EnterpriseFeatures>,
    project_id: &str,
) -> Result<bool, DbError> {
    let scim_works = match (features, service.rbac().edition_gate.as_deref()) {
        (Some(features), _) => features.is_feature_active(SCIM_FEATURE),
        (None, Some(gate)) => gate.check_table_write(PROJECT_SCIM).is_ok(),
        (None, None) => true,
    };
    if !scim_works {
        return Ok(false);
    }
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("enablePushGroups".to_string(), Value::Bool(true)),
    ]);
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let root = InteractionProps::root_no_hooks();
    let table = table_named(PROJECT_SCIM)?;
    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, &root, false)
        .await?;
    Ok(!found.rows.is_empty())
}
