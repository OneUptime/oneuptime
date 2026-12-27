//! The hooks of a pin on a session recording (`RumSessionPinService`), which keeps it past its
//! retention window. Pinning is idempotent: one index holds each recording to one pin, so
//! pinning a recording twice, or from two incidents, answers with the pin it has. That one keeps
//! it for as long as the longer of the two would. A pin is the requester's, and never says
//! itself that its recording was copied out of the expiring table: the worker that copies it
//! does.

use crate::feed::columns;
use crate::line_items::read_date;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgRow,
};
use serde_json::{Map, Value};
use uuid::Uuid;

/// What names the recording a pin keeps.
const KEY: [&str; 3] = ["projectId", "rumApplicationId", "sessionId"];

/// When a pin ends. One without it keeps its recording for good.
const EXPIRES_AT: &str = "expiresAt";

/// What a pin is answered with (`getPinForSession`).
const PIN_COLUMNS: [&str; 10] = [
    "_id",
    "projectId",
    "rumApplicationId",
    "sessionId",
    "reason",
    "incidentId",
    "alertId",
    EXPIRES_AT,
    "materializedAt",
    "pinnedByUserId",
];

/// The two names of who pinned a recording, id column first.
const PINNED_BY_KEYS: [&str; 2] = ["pinnedByUserId", "pinnedByUser"];

/// The hooks of `RumSessionPin`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RumSessionPinHooks;

/// The recording `data` pins, as a query; `None` when a part of it is missing.
fn pin_key(data: &PgRow) -> Result<Option<Map<String, Value>>, DbError> {
    if data
        .get("sessionId")
        .is_some_and(|session| !session.is_null() && !session.is_string())
    {
        return Err(DbError::BadData("sessionId must be a string.".to_string()));
    }
    Ok(KEY
        .iter()
        .map(|column| {
            let value = data.get(*column).and_then(relation_id::read)?;
            Some(((*column).to_string(), Value::String(value)))
        })
        .collect())
}

/// The pin of the recording that `key` names.
async fn pin_of(ctx: &HookContext<'_>, key: &Map<String, Value>) -> Result<Option<PgRow>, DbError> {
    let found = ctx
        .service
        .find_by(
            ctx.table,
            key.clone(),
            Some(&columns(&PIN_COLUMNS)),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

fn id_of(pin: &PgRow) -> Option<Uuid> {
    let id = pin.get("_id").and_then(relation_id::read)?;
    Uuid::parse_str(&id).ok()
}

/// Whether a pin that ends at `asked`, or never, would keep its recording longer than `pin`.
fn is_longer(asked: &Value, pin: &PgRow) -> Result<bool, DbError> {
    let Some(ends_at) = read_date(pin.get(EXPIRES_AT)) else {
        return Ok(false);
    };
    if asked.is_null() {
        return Ok(true);
    }
    let asked = read_date(Some(asked)).ok_or_else(|| {
        DbError::BadData(
            "Expires At must be a date and time, such as 2027-01-31T00:00:00Z.".to_string(),
        )
    })?;
    Ok(asked > ends_at)
}

/// `pin`, as far as whoever asks may read it (`presentExistingPin`): a caller who may pin
/// recordings but not read the pins learns that this one is pinned, which is all pinning it
/// again needs, and nothing somebody else wrote on the pin - not even its id.
async fn present(ctx: &HookContext<'_>, pin: PgRow, props: &InteractionProps) -> PgRow {
    let is_theirs_to_read = match id_of(&pin) {
        Some(id) => ctx
            .service
            .find_one_by_id(ctx.table, id, Some(&columns(&["_id"])), props)
            .await
            .is_ok_and(|read| read.is_some()),
        None => false,
    };
    if is_theirs_to_read {
        return pin;
    }
    pin.into_iter()
        .filter(|(column, _)| KEY.contains(&column.as_str()))
        .collect()
}

#[async_trait]
impl ModelHooks for RumSessionPinHooks {
    async fn standing_record(
        &self,
        ctx: HookContext<'_>,
        create_by: &CreateBy,
    ) -> Result<Option<PgRow>, DbError> {
        // A pin that names no recording is refused below, which says what is missing.
        let Some(key) = pin_key(&create_by.data)? else {
            return Ok(None);
        };
        let Some(mut pin) = pin_of(&ctx, &key).await? else {
            return Ok(None);
        };
        let asked = create_by.data.get(EXPIRES_AT).unwrap_or(&Value::Null);
        if let (true, Some(id)) = (is_longer(asked, &pin)?, id_of(&pin)) {
            // As whoever pins it again, who may change the end of a pin as they may add one.
            let later = PgRow::from_iter([(EXPIRES_AT.to_string(), asked.clone())]);
            ctx.service
                .update_one_by_id(ctx.table, id, later, None, &create_by.props)
                .await?;
            // Without one, it ended and was removed meanwhile: a new pin is made.
            let Some(kept) = pin_of(&ctx, &key).await? else {
                return Ok(None);
            };
            pin = kept;
        }
        Ok(Some(present(&ctx, pin, &create_by.props).await))
    }

    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(missing) = KEY.iter().find(|column| {
            create_by
                .data
                .get(**column)
                .and_then(relation_id::read)
                .is_none()
        }) {
            return Err(DbError::BadData(format!("{missing} is required")));
        }
        // Only the worker that copies the recording says it is safe.
        create_by.data.remove("materializedAt");
        // Pinned by the person who asks; with no person on the request - an API key - by nobody.
        match create_by.props.user_id.clone() {
            Some(user_id) => {
                relation_id::stamp(&mut create_by.data, &PINNED_BY_KEYS, Some(&user_id));
            }
            None if !create_by.props.is_root => {
                for key in PINNED_BY_KEYS {
                    create_by.data.remove(key);
                }
            }
            None => {}
        }
        Ok(OnCreate::new(create_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_pin_names_one_recording() {
        let pin = json!({ "projectId": "p", "rumApplicationId": { "_id": "a" }, "sessionId": "s", "reason": "x" });
        assert_eq!(
            pin_key(&row(pin)).map(|key| key.map(Value::Object)),
            Ok(Some(
                json!({ "projectId": "p", "rumApplicationId": "a", "sessionId": "s" })
            ))
        );
        assert_eq!(
            pin_key(&row(json!({ "projectId": "p", "sessionId": "s" }))),
            Ok(None)
        );
        assert_eq!(
            pin_key(&row(json!({ "sessionId": { "$ne": "" } }))),
            Err(DbError::BadData("sessionId must be a string.".to_string()))
        );
    }

    #[test]
    fn a_pin_without_an_end_is_the_longest() {
        let until = |end: Value| row(json!({ "expiresAt": end }));
        let january = json!("2027-01-31T00:00:00.000Z");
        let june = json!({ "_type": "DateTime", "value": "2027-06-30T00:00:00.000Z" });
        for (asked, standing, is_the_longer_one) in [
            (&june, &january, true),
            (&january, &june, false),
            (&january, &january, false),
            (&Value::Null, &january, true),
            (&january, &Value::Null, false),
            (&Value::Null, &Value::Null, false),
        ] {
            assert_eq!(
                is_longer(asked, &until(standing.clone())),
                Ok(is_the_longer_one),
                "{asked} after {standing}"
            );
        }
        assert_eq!(
            is_longer(&json!("soon"), &until(january)),
            Err(DbError::BadData(
                "Expires At must be a date and time, such as 2027-01-31T00:00:00Z.".to_string()
            ))
        );
    }
}
