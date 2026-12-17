//! The hooks of incoming calls: a call's steps (`IncomingCallLogItemService`), and the numbers
//! of an incoming call policy (`IncomingCallPolicyPhoneNumberService`).

use crate::feed::columns;
use crate::service_references::table_named;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, PgRow,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The two names of the call a step is of, and of the policy it is read with.
const CALL: [&str; 2] = ["incomingCallLogId", "incomingCallLog"];
const POLICY: [&str; 2] = ["incomingCallPolicyId", "incomingCallPolicy"];

/// The hooks of `IncomingCallLogItem`: each attempt to reach somebody during a call is read with
/// the policy whose number took the call, so it names that policy, whatever the write sent.
#[derive(Debug, Clone, Copy, Default)]
pub struct IncomingCallLogItemHooks;

#[async_trait]
impl ModelHooks for IncomingCallLogItemHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let call = relation_id::read_consistent(data, &CALL, "Incoming Call Log")?
            .and_then(|id| Uuid::parse_str(&id).ok());
        let policy = match call {
            Some(call) => ctx
                .service
                .find_one_by_id(
                    table_named("IncomingCallLog")?,
                    call,
                    Some(&columns(&["incomingCallPolicyId"])),
                    &InteractionProps::root(),
                )
                .await?
                .and_then(|call| call.get("incomingCallPolicyId").and_then(relation_id::read)),
            None => None,
        };
        match policy {
            Some(policy) => relation_id::stamp(data, &POLICY, Some(&policy)),
            // No call to take it from: the write names no policy of its own either.
            None => {
                for column in POLICY {
                    data.remove(column);
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

/// The hooks of `IncomingCallPolicyPhoneNumber`: the numbers are the truth, and the policy's
/// older single-number columns hold the first of them, for what still reads only those.
#[derive(Debug, Clone, Copy, Default)]
pub struct IncomingCallPolicyPhoneNumberHooks;

/// What of a number is kept on its policy, and under which column there.
const KEPT_ON_POLICY: [(&str, &str); 5] = [
    ("phoneNumber", "routingPhoneNumber"),
    ("callProviderPhoneNumberId", "callProviderPhoneNumberId"),
    ("countryCode", "phoneNumberCountryCode"),
    ("areaCode", "phoneNumberAreaCode"),
    ("phoneNumberPurchasedAt", "phoneNumberPurchasedAt"),
];

/// Writes the oldest number of `policy_id` on it, or none (`syncPrimaryPhoneNumberToPolicy`).
/// The account the number is of stays when the last number goes: the next one is bought with
/// it.
async fn sync_first_number(ctx: &HookContext<'_>, policy_id: Uuid) -> Result<(), DbError> {
    let root = InteractionProps::root();
    let mut read = columns(&["projectCallSMSConfigId"]);
    read.extend(columns(&KEPT_ON_POLICY.map(|(column, _)| column)));
    let query: Map<String, Value> = [("incomingCallPolicyId".to_string(), json!(policy_id))]
        .into_iter()
        .collect();
    // Two of one moment are told apart by their ids, as every list of rows is.
    let sort: Map<String, Value> = [("createdAt".to_string(), json!("ASC"))]
        .into_iter()
        .collect();
    let numbers = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&read),
            Some(&sort),
            0,
            1,
            &root,
            false,
        )
        .await?;
    let first = numbers.rows.first();
    let of_first = |column: &str| first.and_then(|number| number.get(column)).cloned();
    let mut kept: PgRow = KEPT_ON_POLICY
        .into_iter()
        .map(|(column, on_policy)| {
            (
                on_policy.to_string(),
                of_first(column).unwrap_or(Value::Null),
            )
        })
        .collect();
    if let Some(account) = of_first("projectCallSMSConfigId").filter(|id| !id.is_null()) {
        kept.insert("projectCallSMSConfigId".to_string(), account);
    }
    ctx.service
        .update_one_by_id(
            table_named("IncomingCallPolicy")?,
            policy_id,
            kept,
            None,
            &root,
        )
        .await?;
    Ok(())
}

/// [`sync_first_number`], logged when it fails: the number is bought or released already, and
/// the next change of the policy's numbers writes it again.
async fn sync_best_effort(ctx: &HookContext<'_>, policy_id: Uuid) {
    if let Err(error) = sync_first_number(ctx, policy_id).await {
        tracing::error!(%policy_id, %error, "Failed to mirror incoming call phone numbers to their policy");
    }
}

fn policy_of(number: &PgRow) -> Option<Uuid> {
    let id = number
        .get("incomingCallPolicyId")
        .and_then(relation_id::read)?;
    Uuid::parse_str(&id).ok()
}

#[async_trait]
impl ModelHooks for IncomingCallPolicyPhoneNumberHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(policy_id) = policy_of(&created) {
            sync_best_effort(&ctx, policy_id).await;
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let numbers = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &columns(&["incomingCallPolicyId"]),
            )
            .await?;
        let mut policies: Vec<Uuid> = numbers.iter().filter_map(policy_of).collect();
        policies.sort();
        policies.dedup();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(policies),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let policies = on_delete
            .carry_forward
            .take::<Vec<Uuid>>()
            .unwrap_or_default();
        for policy_id in policies {
            sync_best_effort(&ctx, policy_id).await;
        }
        Ok(())
    }
}
