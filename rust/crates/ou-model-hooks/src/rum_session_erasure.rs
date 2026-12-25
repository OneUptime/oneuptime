//! A request to erase session replays says what to erase, and keeps who asked for it
//! (`RumSessionErasureRequestService.onBeforeCreate`): somebody who reads that it is completed
//! tells a person that their recordings are gone.

use crate::js;
use crate::line_items::read_date;
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::{relation_id, CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgRow};
use serde_json::{json, Value};

const BY_DATE_RANGE: &str = "ByDateRange";
const BY_RUM_APPLICATION: &str = "ByRumApplication";

#[derive(Debug, Default)]
pub(crate) struct RumSessionErasureRequestHooks;

#[async_trait]
impl ModelHooks for RumSessionErasureRequestHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        settle_request(&mut create_by.data, create_by.props.user_id.as_deref())?;
        Ok(OnCreate::new(create_by))
    }
}

/// Refuses a request that does not say what to erase, and writes what OneUptime decides of a
/// new one, whatever the request says: it waits, nothing is erased yet, and `person` asked.
fn settle_request(data: &mut PgRow, person: Option<&str>) -> Result<(), DbError> {
    let refused = |message: String| Err(DbError::BadData(message));
    let request_type = data
        .get("requestType")
        .filter(|written| !js::is_falsy(Some(written)))
        .map(js::to_string);
    let Some(request_type) = request_type else {
        return refused("requestType is required on a session replay erasure request.".to_string());
    };
    let application = relation_id::read_into_id_column(
        data,
        &["rumApplicationId", "rumApplication"],
        "RUM Application",
    )?;
    if request_type == BY_DATE_RANGE {
        let (start, end) = (data.get("startDate"), data.get("endDate"));
        if js::is_falsy(start) || js::is_falsy(end) {
            return refused(
                "startDate and endDate are required for a ByDateRange erasure request.".to_string(),
            );
        }
        if matches!((read_date(start), read_date(end)), (Some(start), Some(end)) if start > end) {
            return refused(
                "startDate must not be after endDate on a ByDateRange erasure request.".to_string(),
            );
        }
    } else if says_nothing(data.get("targetValue")) {
        // An application is named by its own column too.
        match application.filter(|_| request_type == BY_RUM_APPLICATION) {
            Some(id) => data.insert("targetValue".to_string(), Value::String(id)),
            None => {
                return refused(format!(
                    "targetValue is required for a {request_type} erasure request."
                ))
            }
        };
    }
    relation_id::stamp(data, &["requestedByUserId", "requestedByUser"], person);
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    data.insert("requestedAt".to_string(), Value::String(now));
    data.insert("status".to_string(), json!("Pending"));
    for count in [
        "sessionsDeleted",
        "chunksDeleted",
        "productAnalyticsRowsDeleted",
    ] {
        data.insert(count.to_string(), json!(0));
    }
    Ok(())
}

/// Whether a target names nobody: a blank one matches no recording.
fn says_nothing(target: Option<&Value>) -> bool {
    js::is_falsy(target)
        || target
            .and_then(Value::as_str)
            .is_some_and(|target| js::trim(target).is_empty())
}
