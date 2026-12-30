//! What a number is kept with, and what becomes of a policy's numbers when it, or the account
//! they are of, is deleted.

use std::error::Error;
use std::sync::Arc;

use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgHookRegistry, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use sqlx::{PgPool, Row};

use super::*;
use crate::phone_number_providers::tests::FakeApi;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

#[test]
fn a_numbers_country_and_area_code_are_read_as_node_reads_them() {
    let cases = [
        ("+14155550123", "US", "415"),
        ("+442079460018", "GB", ""),
        ("+61291234567", "AU", ""),
        ("+4930901820", "DE", ""),
        ("+33123456789", "FR", ""),
        ("+912212345678", "IN", ""),
        ("+81312345678", "JP", ""),
        ("+861012345678", "CN", ""),
        ("+551123456789", "BR", ""),
        ("+525512345678", "MX", ""),
        // No country of the list: the United States, and no area code.
        ("+390612345678", "US", ""),
        ("4155550123", "US", ""),
        ("+141", "US", ""),
    ];
    for (phone_number, country, area) in cases {
        assert_eq!(country_code_of(phone_number), country, "{phone_number}");
        assert_eq!(area_code_of(phone_number), area, "{phone_number}");
    }
}

/// A project of a fresh database, written with the hooks a server has.
struct Project {
    _db: TestPgDatabase,
    pool: PgPool,
    service: PgService,
    id: Uuid,
}

impl Project {
    /// `None` where the tests have no database.
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &ModelHookDeps::default())?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Calls', 'calls', 1)"#)
            .bind(id)
            .execute(&pool)
            .await?;
        Ok(Some(Self {
            _db: db,
            pool,
            service,
            id,
        }))
    }

    async fn create(&self, table: &str, mut row: Value) -> TestResult<Uuid> {
        row["projectId"] = json!(self.id);
        let table = find_table(table).ok_or("no such table")?;
        let created = self
            .service
            .create(
                table,
                row.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        id_field(&created.record, "_id").ok_or_else(|| "no id".into())
    }

    /// A Twilio account of the project, by its account SID.
    async fn account(&self, account_sid: &str) -> TestResult<Uuid> {
        let row = json!({
            "name": account_sid,
            "twilioAccountSID": account_sid,
            "twilioAuthToken": format!("token of {account_sid}"),
            "twilioPrimaryPhoneNumber": "+14155550100",
        });
        self.create("ProjectCallSMSConfig", row).await
    }

    async fn policy(&self, name: &str) -> TestResult<Uuid> {
        self.create("IncomingCallPolicy", json!({ "name": name }))
            .await
    }

    async fn number(&self, policy: Uuid, account: Uuid, digits: &str) -> TestResult<Uuid> {
        let row = json!({
            "incomingCallPolicyId": policy,
            "projectCallSMSConfigId": account,
            "phoneNumber": format!("+1415555{digits}"),
            "callProviderPhoneNumberId": format!("PN{digits}"),
        });
        self.create("IncomingCallPolicyPhoneNumber", row).await
    }

    /// A number in the policy's own columns alone, as an older release kept it.
    async fn older_number(&self, policy: Uuid, account: Uuid, digits: &str) -> TestResult {
        sqlx::query(
            r#"UPDATE "IncomingCallPolicy" SET "projectCallSMSConfigId" = $2,
               "routingPhoneNumber" = $3, "callProviderPhoneNumberId" = $4,
               "phoneNumberCountryCode" = 'US', "phoneNumberAreaCode" = '415',
               "phoneNumberPurchasedAt" = NOW() WHERE "_id" = $1"#,
        )
        .bind(policy)
        .bind(account)
        .bind(format!("+1415555{digits}"))
        .bind(format!("PN{digits}"))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The numbers policies have, by the provider's ids.
    async fn attached(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "callProviderPhoneNumberId" FROM "IncomingCallPolicyPhoneNumber"
               WHERE "deletedAt" IS NULL ORDER BY "callProviderPhoneNumberId""#,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// What a policy's own columns say of its first number: the provider's id, whether anything
    /// else is said of it, and its account.
    async fn first_number(&self, policy: Uuid) -> TestResult<(Option<String>, bool, Option<Uuid>)> {
        let row = sqlx::query(
            r#"SELECT "callProviderPhoneNumberId", "projectCallSMSConfigId",
                      COALESCE("routingPhoneNumber", "phoneNumberCountryCode",
                               "phoneNumberAreaCode", "phoneNumberPurchasedAt"::text) AS "rest"
               FROM "IncomingCallPolicy" WHERE "_id" = $1"#,
        )
        .bind(policy)
        .fetch_one(&self.pool)
        .await?;
        let rest: Option<String> = row.try_get("rest")?;
        Ok((
            row.try_get("callProviderPhoneNumberId")?,
            rest.is_some(),
            row.try_get("projectCallSMSConfigId")?,
        ))
    }

    fn numbers(&self) -> PolicyNumbers<'_> {
        PolicyNumbers::new(&self.service)
    }
}

fn released_at_twilio(account_sid: &str, digits: &str) -> String {
    format!("DELETE /2010-04-01/Accounts/{account_sid}/IncomingPhoneNumbers/PN{digits}.json")
}

const NOT_RELEASED: &str =
    "Notification service could not release the incoming-call phone number (HTTP 500).";

#[tokio::test]
async fn a_deleted_policys_numbers_are_released_each_with_its_own_account() -> TestResult {
    let Some(project) = Project::new().await? else {
        return Ok(());
    };
    let (first, second) = (project.account("AC1").await?, project.account("AC2").await?);
    let (policy, other) = (project.policy("A").await?, project.policy("B").await?);
    project.number(policy, first, "0101").await?;
    project.number(policy, second, "0102").await?;
    project.number(other, first, "0103").await?;
    // One that was never written as a row: the policy's own columns alone hold it.
    project.older_number(policy, second, "0104").await?;
    let twilio = FakeApi::answering(vec![(204, Value::Null)]).await?;

    project
        .numbers()
        .release_all_of_policy(policy, Some(&twilio.base_url))
        .await?;

    assert_eq!(
        twilio.requests(),
        [
            released_at_twilio("AC1", "0101"),
            released_at_twilio("AC2", "0102"),
            released_at_twilio("AC2", "0104"),
        ]
    );
    let credentials: Vec<String> = twilio
        .asked()
        .into_iter()
        .map(|asked| asked.authorization)
        .collect();
    // The account SID and that account's token, as HTTP Basic credentials.
    assert_eq!(credentials[0], "Basic QUMxOnRva2VuIG9mIEFDMQ==");
    assert_eq!(credentials[1], "Basic QUMyOnRva2VuIG9mIEFDMg==");
    assert_eq!(project.attached().await?, ["PN0103"]);
    Ok(())
}

#[tokio::test]
async fn a_policys_first_number_is_released_once() -> TestResult {
    let Some(project) = Project::new().await? else {
        return Ok(());
    };
    let account = project.account("AC1").await?;
    let policy = project.policy("A").await?;
    // The hook writes it in the policy's own columns too.
    project.number(policy, account, "0101").await?;
    assert_eq!(
        project.first_number(policy).await?,
        (Some("PN0101".to_owned()), true, Some(account))
    );
    let twilio = FakeApi::answering(vec![(204, Value::Null)]).await?;
    project
        .numbers()
        .release_all_of_policy(policy, Some(&twilio.base_url))
        .await?;
    assert_eq!(twilio.requests(), [released_at_twilio("AC1", "0101")]);
    Ok(())
}

#[tokio::test]
async fn a_policys_first_number_is_its_oldest_whatever_the_ids_are() -> TestResult {
    let Some(project) = Project::new().await? else {
        return Ok(());
    };
    let account = project.account("AC1").await?;
    let policy = project.policy("A").await?;
    for digits in ["0101", "0102", "0103"] {
        project.number(policy, account, digits).await?;
    }
    // The higher its id, the older a number is.
    sqlx::query(
        r#"UPDATE "IncomingCallPolicyPhoneNumber" AS "number"
           SET "createdAt" = NOW() - "aged"."days" * INTERVAL '1 day'
           FROM (
               SELECT "_id", ROW_NUMBER() OVER (ORDER BY "_id") AS "days"
               FROM "IncomingCallPolicyPhoneNumber"
           ) AS "aged"
           WHERE "aged"."_id" = "number"."_id""#,
    )
    .execute(&project.pool)
    .await?;
    let by_age: Vec<String> = sqlx::query_scalar(
        r#"SELECT "callProviderPhoneNumberId" FROM "IncomingCallPolicyPhoneNumber"
           ORDER BY "_id" DESC"#,
    )
    .fetch_all(&project.pool)
    .await?;

    let numbers = project.numbers();
    let kept = numbers.policy(policy).await?.ok_or("no policy")?;
    let of_policy: Vec<Option<String>> = numbers
        .of_policy(&kept)
        .await?
        .into_iter()
        .map(|number| number.provider_id)
        .collect();
    assert_eq!(
        of_policy,
        by_age.iter().cloned().map(Some).collect::<Vec<_>>()
    );
    numbers
        .settle_first_number(policy, &InteractionProps::root())
        .await?;
    assert_eq!(
        project.first_number(policy).await?,
        (Some(by_age[0].clone()), true, Some(account))
    );
    Ok(())
}

#[tokio::test]
async fn a_number_that_cannot_be_released_stops_the_delete() -> TestResult {
    let Some(project) = Project::new().await? else {
        return Ok(());
    };
    let account = project.account("AC1").await?;
    let policy = project.policy("A").await?;
    project.number(policy, account, "0101").await?;
    project.number(policy, account, "0102").await?;
    let answers = vec![(204, Value::Null), (401, json!({ "code": 20003 }))];

    let twilio = FakeApi::answering(answers.clone()).await?;
    let refused = project
        .numbers()
        .release_all_of_policy(policy, Some(&twilio.base_url))
        .await;
    assert_eq!(
        refused,
        Err(DbError::ServiceUnavailable(NOT_RELEASED.to_owned()))
    );
    let twilio = FakeApi::answering(answers).await?;
    let refused = project
        .numbers()
        .release_all_of_account(account, Some(&twilio.base_url))
        .await;
    assert_eq!(
        refused,
        Err(DbError::ServiceUnavailable(NOT_RELEASED.to_owned()))
    );
    // Both are still there to be released another time: Twilio takes one that is gone as done.
    assert_eq!(project.attached().await?, ["PN0101", "PN0102"]);
    Ok(())
}

#[tokio::test]
async fn a_deleted_accounts_numbers_leave_their_policies() -> TestResult {
    let Some(project) = Project::new().await? else {
        return Ok(());
    };
    let (gone, kept) = (project.account("AC1").await?, project.account("AC2").await?);
    let (mixed, only_gone) = (project.policy("A").await?, project.policy("B").await?);
    let (older, untouched) = (project.policy("C").await?, project.policy("D").await?);
    project.number(mixed, gone, "0101").await?;
    project.number(mixed, kept, "0102").await?;
    project.number(only_gone, gone, "0103").await?;
    project.older_number(older, gone, "0104").await?;
    project.number(untouched, kept, "0105").await?;
    let twilio = FakeApi::answering(vec![(204, Value::Null)]).await?;

    project
        .numbers()
        .release_all_of_account(gone, Some(&twilio.base_url))
        .await?;

    assert_eq!(
        twilio.requests(),
        ["0101", "0103", "0104"].map(|digits| released_at_twilio("AC1", digits))
    );
    assert_eq!(project.attached().await?, ["PN0102", "PN0105"]);
    // The policy that has a number of another account left goes on with that one.
    assert_eq!(
        project.first_number(mixed).await?,
        (Some("PN0102".to_owned()), true, Some(kept))
    );
    assert_eq!(
        project.first_number(only_gone).await?,
        (None, false, Some(gone))
    );
    assert_eq!(
        project.first_number(older).await?,
        (None, false, Some(gone))
    );
    assert_eq!(
        project.first_number(untouched).await?,
        (Some("PN0105".to_owned()), true, Some(kept))
    );
    Ok(())
}

#[tokio::test]
async fn a_number_whose_account_is_gone_or_takes_no_calls_has_nothing_to_release_it() -> TestResult
{
    let Some(project) = Project::new().await? else {
        return Ok(());
    };
    let twilio = FakeApi::answering(vec![(204, Value::Null)]).await?;
    let base_url = Some(twilio.base_url.as_str());
    let numbers = project.numbers();
    assert_eq!(
        numbers.release(Uuid::new_v4(), "PN1", base_url).await,
        Ok(())
    );
    let account = project.account("AC1").await?;
    sqlx::query(r#"UPDATE "ProjectCallSMSConfig" SET "usedFor" = 'SMS only' WHERE "_id" = $1"#)
        .bind(account)
        .execute(&project.pool)
        .await?;
    assert_eq!(numbers.release(account, "PN1", base_url).await, Ok(()));
    assert_eq!(twilio.requests(), Vec::<String>::new());

    // One that lacks what its provider asks for has a number nobody can release.
    let telnyx = json!({ "name": "Telnyx", "providerType": "Telnyx" });
    let account = project.create("ProjectCallSMSConfig", telnyx).await?;
    assert_eq!(
        numbers.release(account, "PN1", base_url).await,
        Err(PhoneNumberError::Refused(
            "Telnyx: API Key is required.".to_owned()
        ))
    );
    let policy = project.policy("A").await?;
    project.number(policy, account, "0101").await?;
    assert_eq!(
        numbers.release_all_of_policy(policy, base_url).await,
        Err(DbError::ServiceUnavailable(
            NOT_RELEASED.replace("500", "400")
        ))
    );
    Ok(())
}
