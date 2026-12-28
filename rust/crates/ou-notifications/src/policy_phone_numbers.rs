//! The phone numbers of incoming call policies: the rows that hold them, and the older columns
//! of a policy, which hold its first one for what still reads only those.
//!
//! Every write goes through [`PgService`], so the hooks of the numbers keep the policy's columns
//! in step with its rows, and the audit log names who made it. The rows are nobody's to write
//! through the API: a route checks what its caller may do, and writes as OneUptime on the
//! caller's behalf ([`InteractionProps::on_behalf_of`]).

use chrono::{SecondsFormat, Utc};
use ou_db_pg::typed_values::phone;
use ou_db_pg::{
    find_table, relation_id, DbError, DeleteBy, InteractionProps, PgRow, PgService, UpdateBy,
};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::phone_number_providers::{NumberAccount, NumberProvider, PhoneNumberError};
use crate::router::stores::pg_string_field;
use crate::voice_sms::PurchasedPhoneNumber;

/// The table of the numbers, and the one of the policies.
const NUMBERS: &str = "IncomingCallPolicyPhoneNumber";
const POLICIES: &str = "IncomingCallPolicy";

/// The names of a policy's account in a write.
const ACCOUNT: [&str; 2] = ["projectCallSMSConfigId", "projectCallSMSConfig"];

/// What of a number is kept on its policy too, and under which column there.
const KEPT_ON_POLICY: [(&str, &str); 5] = [
    ("phoneNumber", "routingPhoneNumber"),
    ("callProviderPhoneNumberId", "callProviderPhoneNumberId"),
    ("countryCode", "phoneNumberCountryCode"),
    ("areaCode", "phoneNumberAreaCode"),
    ("phoneNumberPurchasedAt", "phoneNumberPurchasedAt"),
];

const ALREADY_ATTACHED: &str = "This phone number is already attached to an incoming call policy. Release it before attaching it again.";
const RELEASE_FIRST: &str = "Release all phone numbers before changing the Twilio configuration.";
const NOT_MIGRATED: &str = "The existing phone number on this policy could not be migrated. Please repair or remove it before adding another number.";

/// The country a number's calling code is of (`Phone.getCountryCodeFromPhoneNumber`).
const COUNTRY_OF_CALLING_CODE: [(&str, &str); 10] = [
    ("+1", "US"),
    ("+44", "GB"),
    ("+61", "AU"),
    ("+49", "DE"),
    ("+33", "FR"),
    ("+91", "IN"),
    ("+81", "JP"),
    ("+86", "CN"),
    ("+55", "BR"),
    ("+52", "MX"),
];

/// A policy, as what is done to its numbers reads it.
#[derive(Debug, Clone)]
pub(crate) struct NumberedPolicy {
    pub(crate) id: Uuid,
    pub(crate) project_id: Option<Uuid>,
    /// The account its numbers are of, and its next one will be (`projectCallSMSConfigId`).
    pub(crate) account_id: Option<Uuid>,
    /// The provider's id of the number its own columns hold.
    pub(crate) provider_id: Option<String>,
    /// Its own columns, as they are stored.
    row: PgRow,
}

/// One of a policy's numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PolicyNumber {
    pub(crate) id: Uuid,
    pub(crate) policy_id: Uuid,
    pub(crate) account_id: Option<Uuid>,
    pub(crate) provider_id: Option<String>,
}

/// The numbers of the policies, in the database.
#[derive(Clone, Copy)]
pub(crate) struct PolicyNumbers<'a> {
    service: &'a PgService,
}

fn table_missing() -> DbError {
    DbError::Database("a table of incoming call phone numbers is missing".to_owned())
}

fn select<'a>(columns: impl IntoIterator<Item = &'a str>) -> Map<String, Value> {
    columns
        .into_iter()
        .map(|column| (column.to_owned(), Value::Bool(true)))
        .collect()
}

fn where_all<const N: usize>(conditions: [(&str, Value); N]) -> Map<String, Value> {
    conditions
        .into_iter()
        .map(|(column, value)| (column.to_owned(), value))
        .collect()
}

/// The order in which numbers were attached. Two of one moment are told apart by their ids, as
/// every list of rows is.
fn oldest_first() -> Map<String, Value> {
    where_all([("createdAt", json!("ASC"))])
}

fn id_field(row: &PgRow, column: &str) -> Option<Uuid> {
    pg_string_field(row, column).and_then(|id| Uuid::try_parse(&id).ok())
}

/// The country of a number, by its calling code: the United States for one of no country known
/// here.
fn country_code_of(phone_number: &str) -> &'static str {
    COUNTRY_OF_CALLING_CODE
        .into_iter()
        .find(|(calling_code, _)| phone_number.starts_with(calling_code))
        .map_or("US", |(_, country)| country)
}

/// The area code of a North American number, and none for any other
/// (`Phone.getAreaCodeFromPhoneNumber`).
fn area_code_of(phone_number: &str) -> &str {
    phone_number
        .strip_prefix("+1")
        .and_then(|national| national.get(..3))
        .unwrap_or_default()
}

impl<'a> PolicyNumbers<'a> {
    pub(crate) fn new(service: &'a PgService) -> Self {
        Self { service }
    }

    pub(crate) async fn policy(&self, id: Uuid) -> Result<Option<NumberedPolicy>, DbError> {
        let columns = ["_id", "projectId", "projectCallSMSConfigId"]
            .into_iter()
            .chain(KEPT_ON_POLICY.map(|(_, on_policy)| on_policy));
        let row = self
            .service
            .find_one_by_id(
                find_table(POLICIES).ok_or_else(table_missing)?,
                id,
                Some(&select(columns)),
                &InteractionProps::root(),
            )
            .await?;
        Ok(row.map(|row| NumberedPolicy {
            id,
            project_id: id_field(&row, "projectId"),
            account_id: id_field(&row, "projectCallSMSConfigId"),
            provider_id: pg_string_field(&row, "callProviderPhoneNumberId"),
            row,
        }))
    }

    /// Whether `props` may edit the policy, by the checks an update of it is held to: its labels
    /// and its owners too, which a role in the project alone does not tell.
    pub(crate) async fn may_be_edited(
        &self,
        policy: &NumberedPolicy,
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        let Some(project_id) = policy.project_id else {
            return Ok(false);
        };
        let props = props.pinned_to_tenant(&project_id.to_string());
        let row = self
            .service
            .find_one_updatable_by_id(
                find_table(POLICIES).ok_or_else(table_missing)?,
                policy.id,
                &select(["_id"]),
                &props,
            )
            .await?;
        Ok(row.is_some())
    }

    /// Refuses an update that gives a policy another account than the one its first number is of,
    /// or none. The number would go on being answered and paid for through an account that looks
    /// unused, and be given back to the provider when somebody deletes that.
    pub(crate) async fn check_account_stays(
        &self,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if !relation_id::is_present(&update_by.data, &ACCOUNT) {
            return Ok(());
        }
        let account = relation_id::read_consistent(&update_by.data, &ACCOUNT, "Call/SMS Config")?
            .and_then(|id| Uuid::try_parse(&id).ok());
        let own = ["routingPhoneNumber", "callProviderPhoneNumberId"];
        let columns = select(["_id", "projectCallSMSConfigId"].into_iter().chain(own));
        let policies = find_table(POLICIES).ok_or_else(table_missing)?;
        let mut moved = self
            .service
            .find_rows_and_hold_update_to_them(policies, update_by, &columns)
            .await?;
        moved.retain(|policy| id_field(policy, "projectCallSMSConfigId") != account);
        if moved.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = moved
            .iter()
            .filter_map(|policy| id_field(policy, "_id"))
            .collect();
        let of_them = json!({ "_type": "Includes", "value": ids });
        let numbers = self
            .numbers(where_all([("incomingCallPolicyId", of_them)]))
            .await?;
        let may_move = |policy: &PgRow| {
            let id = id_field(policy, "_id");
            match numbers.iter().find(|number| Some(number.policy_id) == id) {
                Some(first) => first.account_id == account,
                // An older release kept a policy's number on the policy alone.
                None => own
                    .iter()
                    .all(|column| pg_string_field(policy, column).is_none()),
            }
        };
        if moved.iter().all(may_move) {
            Ok(())
        } else {
            Err(DbError::BadData(RELEASE_FIRST.to_owned()))
        }
    }

    /// The numbers of a policy, the oldest first.
    pub(crate) async fn of_policy(
        &self,
        policy: &NumberedPolicy,
    ) -> Result<Vec<PolicyNumber>, DbError> {
        self.numbers(where_all([
            ("incomingCallPolicyId", json!(policy.id)),
            ("projectId", json!(policy.project_id)),
        ]))
        .await
    }

    async fn numbers(&self, query: Map<String, Value>) -> Result<Vec<PolicyNumber>, DbError> {
        let columns = select([
            "_id",
            "incomingCallPolicyId",
            "projectCallSMSConfigId",
            "callProviderPhoneNumberId",
        ]);
        let rows = self.every_row(NUMBERS, query, &columns).await?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                Some(PolicyNumber {
                    id: id_field(row, "_id")?,
                    policy_id: id_field(row, "incomingCallPolicyId")?,
                    account_id: id_field(row, "projectCallSMSConfigId"),
                    provider_id: pg_string_field(row, "callProviderPhoneNumberId"),
                })
            })
            .collect())
    }

    /// Every row `query` names, the oldest first.
    async fn every_row(
        &self,
        table: &str,
        query: Map<String, Value>,
        columns: &Map<String, Value>,
    ) -> Result<Vec<PgRow>, DbError> {
        let table = find_table(table).ok_or_else(table_missing)?;
        let sort = oldest_first();
        let mut rows = Vec::new();
        loop {
            let page = self
                .service
                .find_by(
                    table,
                    query.clone(),
                    Some(columns),
                    Some(&sort),
                    rows.len() as u64,
                    LIMIT_MAX,
                    &InteractionProps::root(),
                    false,
                )
                .await?
                .rows;
            let is_last = page.len() < LIMIT_MAX as usize;
            rows.extend(page);
            if is_last {
                return Ok(rows);
            }
        }
    }

    async fn is_there(&self, table: &str, query: Map<String, Value>) -> Result<bool, DbError> {
        let table = find_table(table).ok_or_else(table_missing)?;
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select(["_id"])),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(!found.rows.is_empty())
    }

    pub(crate) async fn project_exists(&self, project_id: Uuid) -> Result<bool, DbError> {
        self.is_there("Project", where_all([("_id", json!(project_id))]))
            .await
    }

    /// Refuses a number a policy has already, whichever project the policy is of: by the number,
    /// by the provider's id of it, or in a policy's own columns. `phone_number` has to be one.
    pub(crate) async fn check_can_be_attached(
        &self,
        phone_number: &str,
        account_id: Uuid,
        provider_id: Option<&str>,
    ) -> Result<(), DbError> {
        let phone_number = phone(phone_number).map_err(DbError::BadData)?;
        let of_policy = where_all([("routingPhoneNumber", json!(phone_number))]);
        let mut is_attached = self
            .is_there(NUMBERS, where_all([("phoneNumber", json!(phone_number))]))
            .await?
            || self.is_there(POLICIES, of_policy).await?;
        if let Some(provider_id) = provider_id.filter(|_| !is_attached) {
            let of_account = where_all([
                ("projectCallSMSConfigId", json!(account_id)),
                ("callProviderPhoneNumberId", json!(provider_id)),
            ]);
            is_attached = self.is_there(NUMBERS, of_account).await?;
        }
        if is_attached {
            return Err(DbError::BadData(ALREADY_ATTACHED.to_owned()));
        }
        Ok(())
    }

    /// Writes the number `policy` holds in its own columns alone as a row, before it gets
    /// another: the columns then hold the first of its rows, and this number would be lost while
    /// it is still paid for.
    pub(crate) async fn keep_first_number(&self, policy: &NumberedPolicy) -> Result<(), DbError> {
        let Some(phone_number) = pg_string_field(&policy.row, "routingPhoneNumber") else {
            return Ok(());
        };
        let (Some(project_id), Some(account_id), Some(_)) =
            (policy.project_id, policy.account_id, &policy.provider_id)
        else {
            return Err(DbError::BadData(NOT_MIGRATED.to_owned()));
        };
        let same_number = where_all([
            ("incomingCallPolicyId", json!(policy.id)),
            ("phoneNumber", json!(phone_number)),
        ]);
        if self.is_there(NUMBERS, same_number.clone()).await? {
            return Ok(());
        }
        let mut row = where_all([
            ("projectId", json!(project_id)),
            ("incomingCallPolicyId", json!(policy.id)),
            ("projectCallSMSConfigId", json!(account_id)),
        ]);
        for (column, on_policy) in KEPT_ON_POLICY {
            if let Some(value) = policy.row.get(on_policy).filter(|value| !value.is_null()) {
                row.insert(column.to_owned(), value.clone());
            }
        }
        let root = InteractionProps::root();
        match self
            .service
            .create(
                find_table(NUMBERS).ok_or_else(table_missing)?,
                row,
                &root,
                Vec::new(),
            )
            .await
        {
            Ok(_) => Ok(()),
            // Another request may have written it first.
            Err(error) => match self.is_there(NUMBERS, same_number).await {
                Ok(true) => Ok(()),
                _ => Err(error),
            },
        }
    }

    /// Attaches a number of `policy`'s account to it, for `written_by`, and returns the row's id.
    pub(crate) async fn attach(
        &self,
        policy: &NumberedPolicy,
        account_id: Uuid,
        number: &PurchasedPhoneNumber,
        written_by: &InteractionProps,
    ) -> Result<String, DbError> {
        let phone_number = phone(&number.phone_number).map_err(DbError::BadData)?;
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let row = where_all([
            ("projectId", json!(policy.project_id)),
            ("incomingCallPolicyId", json!(policy.id)),
            ("projectCallSMSConfigId", json!(account_id)),
            ("phoneNumber", json!(phone_number)),
            ("callProviderPhoneNumberId", json!(number.sid)),
            ("countryCode", json!(country_code_of(&number.phone_number))),
            ("areaCode", json!(area_code_of(&number.phone_number))),
            ("phoneNumberPurchasedAt", json!(now)),
        ]);
        let created = self
            .service
            .create(
                find_table(NUMBERS).ok_or_else(table_missing)?,
                row,
                written_by,
                Vec::new(),
            )
            .await?;
        pg_string_field(&created.record, "_id")
            .ok_or_else(|| DbError::Database("the attached phone number has no id".to_owned()))
    }

    /// Takes a number that is released out of its policy, for `written_by`.
    pub(crate) async fn detach(
        &self,
        number_id: Uuid,
        written_by: &InteractionProps,
    ) -> Result<(), DbError> {
        self.service
            .delete_one_by_id(
                find_table(NUMBERS).ok_or_else(table_missing)?,
                number_id,
                false,
                written_by,
            )
            .await?;
        Ok(())
    }

    /// Writes the oldest number a policy has on it, or none, for `written_by`: for a number that
    /// was in the policy's own columns alone, and is released. The account stays when no number
    /// is left: the next one is bought with it.
    pub(crate) async fn settle_first_number(
        &self,
        policy_id: Uuid,
        written_by: &InteractionProps,
    ) -> Result<(), DbError> {
        let columns = KEPT_ON_POLICY
            .map(|(column, _)| column)
            .into_iter()
            .chain(["projectCallSMSConfigId"]);
        let sort = oldest_first();
        let oldest = self
            .service
            .find_by(
                find_table(NUMBERS).ok_or_else(table_missing)?,
                where_all([("incomingCallPolicyId", json!(policy_id))]),
                Some(&select(columns)),
                Some(&sort),
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next()
            .unwrap_or_default();
        let mut kept: PgRow = KEPT_ON_POLICY
            .into_iter()
            .map(|(column, on_policy)| {
                let value = oldest.get(column).cloned().unwrap_or_default();
                (on_policy.to_owned(), value)
            })
            .collect();
        let account = oldest.get("projectCallSMSConfigId");
        if let Some(account) = account.filter(|account| !account.is_null()) {
            kept.insert("projectCallSMSConfigId".to_owned(), account.clone());
        }
        self.service
            .update_one_by_id(
                find_table(POLICIES).ok_or_else(table_missing)?,
                policy_id,
                kept,
                None,
                written_by,
            )
            .await?;
        Ok(())
    }

    /// Releases a number of the account `account_id` with that account's own credentials
    /// (`POST /phone-number/internal/release`). An account that is gone, or takes no calls, has
    /// nothing to release it with: nothing more can be done.
    pub(crate) async fn release(
        &self,
        account_id: Uuid,
        provider_id: &str,
        api_base_url: Option<&str>,
    ) -> Result<(), PhoneNumberError> {
        let account = NumberAccount::read(self.service, account_id)
            .await
            .map_err(|error| PhoneNumberError::Unexplained(error.to_string()))?;
        let Some(account) = account else {
            return Ok(());
        };
        match NumberProvider::of(&account, api_base_url)? {
            Some(provider) => provider.release(provider_id).await,
            None => Ok(()),
        }
    }

    /// Releases every number of a policy that is about to be deleted, and then takes them out of
    /// it (`IncomingCallPolicyService.onBeforeDelete`).
    pub(crate) async fn release_all_of_policy(
        &self,
        policy_id: Uuid,
        api_base_url: Option<&str>,
    ) -> Result<(), DbError> {
        let Some(policy) = self.policy(policy_id).await? else {
            return Ok(());
        };
        let of_policy = where_all([("incomingCallPolicyId", json!(policy_id))]);
        let numbers = self.numbers(of_policy).await?;
        let rows = numbers
            .iter()
            .map(|number| (number.account_id, number.provider_id.clone()));
        // The number in its own columns is one of its rows, except on a policy that never had any.
        let own = Some((policy.account_id, policy.provider_id)).filter(|(_, provider_id)| {
            numbers
                .iter()
                .all(|number| number.provider_id != *provider_id)
        });
        self.release_each(rows.chain(own), api_base_url).await?;
        self.detach_all(&numbers).await
    }

    /// Releases every number of an account that is about to be deleted, and then takes them out
    /// of their policies (`ProjectCallSMSConfigService.onBeforeDelete`).
    pub(crate) async fn release_all_of_account(
        &self,
        account_id: Uuid,
        api_base_url: Option<&str>,
    ) -> Result<(), DbError> {
        let of_account = where_all([("projectCallSMSConfigId", json!(account_id))]);
        let numbers = self.numbers(of_account.clone()).await?;
        // Read before any row goes: the policies whose number is in their own columns alone.
        let columns = select(["_id", "callProviderPhoneNumberId"]);
        let policies: Vec<(Uuid, Option<String>)> = self
            .every_row(POLICIES, of_account, &columns)
            .await?
            .iter()
            .filter_map(|row| {
                let provider_id = pg_string_field(row, "callProviderPhoneNumberId");
                Some((id_field(row, "_id")?, provider_id))
            })
            .collect();
        let rows = numbers.iter().map(|number| number.provider_id.clone());
        let own = policies.iter().map(|(_, provider_id)| provider_id.clone());
        let of_this_account = rows.chain(own).map(|id| (Some(account_id), id));
        self.release_each(of_this_account, api_base_url).await?;
        self.detach_all(&numbers).await?;
        let mut touched: Vec<Uuid> = numbers.iter().map(|number| number.policy_id).collect();
        touched.extend(policies.iter().map(|(id, _)| *id));
        touched.sort_unstable();
        touched.dedup();
        for policy_id in touched {
            self.settle_first_number(policy_id, &InteractionProps::root())
                .await?;
        }
        Ok(())
    }

    /// Releases each number once. The first that cannot be stops what was to be deleted with it:
    /// with the row gone, nothing would say which number to release, and it would be paid for on.
    async fn release_each(
        &self,
        numbers: impl Iterator<Item = (Option<Uuid>, Option<String>)>,
        api_base_url: Option<&str>,
    ) -> Result<(), DbError> {
        let mut released: Vec<(Uuid, String)> = Vec::new();
        for number in numbers {
            let (Some(account_id), Some(provider_id)) = number else {
                continue;
            };
            let number = (account_id, provider_id);
            if released.contains(&number) {
                continue;
            }
            if let Err(error) = self.release(number.0, &number.1, api_base_url).await {
                tracing::error!(
                    %account_id,
                    provider_phone_number_id = %number.1,
                    ?error,
                    "a phone number could not be released, so what it belongs to is not deleted"
                );
                let status = match error {
                    PhoneNumberError::Refused(_) => 400,
                    PhoneNumberError::Unexplained(_) => 500,
                };
                return Err(DbError::ServiceUnavailable(format!(
                    "Notification service could not release the incoming-call phone number (HTTP {status})."
                )));
            }
            released.push(number);
        }
        Ok(())
    }

    async fn detach_all(&self, numbers: &[PolicyNumber]) -> Result<(), DbError> {
        for batch in numbers.chunks(LIMIT_MAX as usize) {
            let ids: Vec<Uuid> = batch.iter().map(|number| number.id).collect();
            let these = where_all([("_id", json!({ "_type": "Includes", "value": ids }))]);
            let mut delete_by = DeleteBy::new(these, InteractionProps::root());
            delete_by.limit = LIMIT_MAX;
            self.service
                .delete_by(find_table(NUMBERS).ok_or_else(table_missing)?, delete_by)
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
