//! `DataBiConnectionService`'s hooks (Node's `DataBiConnectionService.ts` at `9d77202ce4e`):
//! the BI tools Data Observability reads dashboards from. A tool is checked as it is saved - a
//! tool OneUptime reads, an address for every tool read at one, and credentials that are a
//! JSON object - and its address kept as the connectors call it. Deleted, the monitor that
//! alerts on its failed refreshes goes with it.

use super::common::{id_of, select, table};
use super::data_rows::{root, rows_deleted};
use crate::data_observability::js::js_trim;
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate, OnDelete,
    OnUpdate, PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use uuid::Uuid;

/// The tools Data Observability reads (`DATA_BI_TOOLS`).
pub const DATA_BI_TOOLS: [&str; 7] = [
    "Metabase",
    "Superset",
    "Tableau",
    "Looker",
    "Power BI",
    "Hightouch",
    "Census",
];

/// Why a tool is refused that OneUptime does not read.
fn pick_the_tool() -> DbError {
    let [others @ .., last] = &DATA_BI_TOOLS;
    DbError::BadData(format!(
        "Pick the BI tool: {} or {last}.",
        others.join(", ")
    ))
}

/// Why a changed address is refused.
pub const ADDRESS_NOT_A_URL_MESSAGE: &str = "The address must be an https:// or http:// URL.";

/// Why credentials are refused that are not a JSON object.
pub const CREDENTIALS_NOT_AN_OBJECT_MESSAGE: &str =
    "The credentials must be a JSON object, such as { \"apiKey\": \"...\" }.";

/// Whether a tool is read at an address of its own: Power BI, Hightouch and Census are read
/// from their makers' APIs (`needsBaseUrl`).
fn needs_base_url(tool: &str) -> bool {
    !matches!(tool, "Power BI" | "Hightouch" | "Census")
}

/// Why a tool read at an address is refused without one.
fn needs_its_address(tool: &str) -> DbError {
    DbError::BadData(format!(
        "{tool} needs its address, such as https://bi.acme.com."
    ))
}

/// Whether a write says that a tool has no address.
fn is_no_address(value: &Value) -> bool {
    value.is_null() || value.as_str().is_some_and(|text| js_trim(text).is_empty())
}

/// Refuses an update that takes the address away from a tool read at it.
async fn refuse_to_take_address_away(
    ctx: &HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let tools = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select(&["tool", "baseUrl"]))
        .await?;
    for row in &tools {
        let tool = row.get("tool").and_then(Value::as_str).unwrap_or_default();
        let has_one = !row.get("baseUrl").is_none_or(is_no_address);
        if has_one && needs_base_url(tool) {
            return Err(needs_its_address(tool));
        }
    }
    Ok(())
}

/// `readBaseUrl`: an address as the connectors call it - http or https, its origin and path
/// with no trailing slash, and nothing after - or none for anything else.
pub fn read_base_url(value: Option<&Value>) -> Option<String> {
    let text = js_trim(value?.as_str()?);
    if text.is_empty() {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    if !matches!(url.scheme(), "https" | "http") {
        return None;
    }
    Some(format!(
        "{}{}",
        url.origin().ascii_serialization(),
        url.path().trim_end_matches('/')
    ))
}

/// `checkCredentials`: credentials, when there are any, are a JSON object - as text, or
/// sent as one.
pub fn check_credentials(value: Option<&Value>) -> Result<(), DbError> {
    let parsed = match value {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::String(text)) if text.is_empty() => return Ok(()),
        Some(Value::String(text)) => serde_json::from_str::<Value>(text).ok(),
        Some(other) => Some(other.clone()),
    };
    if matches!(parsed, Some(Value::Object(_))) {
        Ok(())
    } else {
        Err(DbError::BadData(
            CREDENTIALS_NOT_AN_OBJECT_MESSAGE.to_string(),
        ))
    }
}

/// The tools a delete removes, read before they go (`DeletedTools`).
struct DeletedTools {
    tools: Vec<PgRow>,
}

/// `DataBiConnectionService`'s hooks.
#[derive(Debug, Clone, Copy, Default)]
pub struct DataBiConnectionHooks;

#[async_trait]
impl ModelHooks for DataBiConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let Some(tool) = data
            .get("tool")
            .and_then(Value::as_str)
            .filter(|tool| DATA_BI_TOOLS.contains(tool))
            .map(str::to_string)
        else {
            return Err(pick_the_tool());
        };
        let base_url = read_base_url(data.get("baseUrl"));
        if needs_base_url(&tool) && base_url.is_none() {
            return Err(needs_its_address(&tool));
        }
        if let Some(base_url) = base_url {
            data.insert("baseUrl".to_string(), Value::String(base_url));
        }
        check_credentials(data.get("credentials"))?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(sent) = update_by.data.get("baseUrl") {
            let base_url = if is_no_address(sent) {
                refuse_to_take_address_away(&ctx, &mut update_by).await?;
                Value::Null
            } else {
                let read = read_base_url(Some(sent));
                let refused = || DbError::BadData(ADDRESS_NOT_A_URL_MESSAGE.to_string());
                Value::String(read.ok_or_else(refused)?)
            };
            update_by.data.insert("baseUrl".to_string(), base_url);
        }
        let data = &update_by.data;
        if data
            .get("credentials")
            .is_some_and(|value| !value.is_null())
        {
            check_credentials(data.get("credentials"))?;
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let tools = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&["_id", "projectId", "refreshMonitorId"]),
            )
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedTools { tools }),
        ))
    }

    /// A deleted tool's monitor on failed refreshes goes with it: nobody's is left over. A
    /// monitor that could not be deleted is logged, never a reason the delete fails.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carried) = on_delete.carry_forward.take::<DeletedTools>() else {
            return Ok(());
        };
        for tool in rows_deleted(&carried.tools, deleted_ids) {
            let Some(monitor_id) = id_of(tool, "refreshMonitorId") else {
                continue;
            };
            let project_id = id_of(tool, "projectId").map_or(Value::Null, Value::String);
            let deleted = async {
                let query = Map::from_iter([
                    ("_id".to_string(), Value::String(monitor_id)),
                    ("projectId".to_string(), project_id),
                ]);
                let mut delete_by = DeleteBy::new(query, root());
                delete_by.limit = 1;
                ctx.service.delete_by(table("Monitor")?, delete_by).await
            }
            .await;
            if let Err(error) = deleted {
                tracing::error!(
                    error = %error,
                    "Data Observability: could not delete the monitor on failed refreshes of BI tool {}",
                    id_of(tool, "_id").unwrap_or_default()
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_address_is_kept_as_the_connectors_call_it() {
        let read = |text: &str| read_base_url(Some(&json!(text)));
        assert_eq!(
            read(" https://BI.Acme.com/ ").as_deref(),
            Some("https://bi.acme.com")
        );
        assert_eq!(
            read("https://bi.acme.com:443/metabase//?x=1#top").as_deref(),
            Some("https://bi.acme.com/metabase")
        );
        assert_eq!(
            read("http://user:secret@bi.acme.com:8080/superset/").as_deref(),
            Some("http://bi.acme.com:8080/superset")
        );
        assert_eq!(read("ftp://bi.acme.com"), None);
        assert_eq!(read("bi.acme.com"), None);
        assert_eq!(read("   "), None);
        assert_eq!(read_base_url(Some(&json!(5))), None);
        assert_eq!(read_base_url(None), None);
    }

    #[test]
    fn credentials_are_a_json_object() {
        assert!(check_credentials(None).is_ok());
        assert!(check_credentials(Some(&json!(null))).is_ok());
        assert!(check_credentials(Some(&json!(""))).is_ok());
        assert!(check_credentials(Some(&json!("{ \"apiKey\": \"mb_1\" }"))).is_ok());
        assert!(check_credentials(Some(&json!({ "apiKey": "mb_1" }))).is_ok());
        for refused in [
            json!("[1]"),
            json!("0"),
            json!("null"),
            json!("\"text\""),
            json!("not json"),
            json!([1]),
            json!(true),
        ] {
            assert!(
                matches!(
                    check_credentials(Some(&refused)),
                    Err(DbError::BadData(message)) if message == CREDENTIALS_NOT_AN_OBJECT_MESSAGE
                ),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_tool_that_is_not_read_is_refused_with_every_tool_that_is() {
        assert_eq!(
            pick_the_tool().to_string(),
            "Pick the BI tool: Metabase, Superset, Tableau, Looker, Power BI, Hightouch or Census."
        );
    }

    #[test]
    fn an_empty_address_is_none() {
        for none in [json!(null), json!(""), json!("  ")] {
            assert!(is_no_address(&none), "{none}");
        }
        for given in [json!("bi.acme.com"), json!(5), json!([])] {
            assert!(!is_no_address(&given), "{given}");
        }
    }

    #[test]
    fn only_tools_read_at_an_address_need_one() {
        assert!(needs_base_url("Metabase"));
        assert!(needs_base_url("Looker"));
        assert!(!needs_base_url("Power BI"));
        assert!(!needs_base_url("Hightouch"));
        assert!(!needs_base_url("Census"));
    }
}
