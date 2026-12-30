//! What a change may name in a cloud account, over inventories in a PostgreSQL database of each
//! test's own.

use serde_json::json;
use sqlx::PgPool;

use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ECS_SERVICE: &str = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";
const CONTAINER_APP: &str = "/subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/prod/providers/Microsoft.App/containerApps/billing";
const RUN_SERVICE: &str =
    "//run.googleapis.com/projects/acme-prod/locations/us-central1/services/checkout";

/// Lists the resource `provider_resource_id`, with `tags`, in the inventory of the cloud account
/// `account`: its row.
pub(crate) async fn list_in_account(
    pool: &PgPool,
    account: Uuid,
    provider_resource_id: &str,
    tags: Value,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier",
               "cloudResourceKind", "cloudProvider", "cloudAccountId", "providerResourceId",
               "cloudTags")
           SELECT 1, a."projectId", 'web', md5($2), md5(a."_id"::text || $2), 'resource',
                  a.provider, a."accountId", $2, $3
             FROM "CloudAccount" a WHERE a."_id" = $1
           RETURNING "_id""#,
    )
    .bind(account)
    .bind(provider_resource_id)
    .bind(tags)
    .fetch_one(pool)
    .await
}

/// A project with one account of a cloud.
struct Account {
    pool: PgPool,
    project: Uuid,
    kind: AiResourceType,
    id: Uuid,
}

impl Account {
    async fn new(pool: &PgPool, kind: AiResourceType, account_id: &str) -> TestResult<Self> {
        let project = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Shop', $1)
               RETURNING "_id""#,
        )
        .bind(format!("shop-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await?;
        Self::of(pool, project, kind, account_id).await
    }

    /// Another account of `project`.
    async fn of(
        pool: &PgPool,
        project: Uuid,
        kind: AiResourceType,
        account_id: &str,
    ) -> TestResult<Self> {
        let cloud = CloudProvider::of(kind).ok_or("a cloud")?;
        let id = sqlx::query_scalar(
            r#"INSERT INTO "CloudAccount" (version, "projectId", name, provider, "accountId")
               VALUES (1, $1, 'prod', $2, $3) RETURNING "_id""#,
        )
        .bind(project)
        .bind(cloud.key())
        .bind(account_id)
        .fetch_one(pool)
        .await?;
        Ok(Self {
            pool: pool.clone(),
            project,
            kind,
            id,
        })
    }

    async fn check(&self, command: &str) -> Result<ChangeCheck, sqlx::Error> {
        check_change(&self.pool, self.project, self.kind, self.id, command).await
    }

    /// Why `command` is refused.
    async fn refusal(&self, command: &str) -> TestResult<String> {
        match self.check(command).await? {
            ChangeCheck::Refused(why) => Ok(why),
            allowed => Err(format!("{command}: {allowed:?}").into()),
        }
    }

    /// The resource `command` changes, as the inventory lists it.
    async fn listed(&self, command: &str) -> TestResult<InventoryResource> {
        match self.check(command).await? {
            ChangeCheck::Listed(resource) => Ok(resource),
            other => Err(format!("{command}: {other:?}").into()),
        }
    }
}

#[tokio::test]
async fn a_change_names_what_the_inventory_of_its_account_lists_on_each_cloud() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for (kind, account_id, id, change, called) in [
        (
            AiResourceType::AwsAccount,
            "123456789012",
            ECS_SERVICE,
            format!("cloud scale-out {ECS_SERVICE} --count 4"),
            "AWS",
        ),
        (
            AiResourceType::AzureSubscription,
            "11111111-1111-1111-1111-111111111111",
            CONTAINER_APP,
            format!("cloud restart-service {CONTAINER_APP}"),
            "Azure",
        ),
        (
            AiResourceType::GoogleCloudProject,
            "acme-prod",
            RUN_SERVICE,
            format!("cloud scale-out {RUN_SERVICE} --count 5"),
            "Google Cloud",
        ),
    ] {
        let account = Account::new(&pool, kind, account_id).await?;
        let not_listed = format!(
            "The resource {id} is not in this {called} account's inventory, so OneUptime AI may not change it. One created since the last listing is listed within 30 minutes."
        );
        assert_eq!(account.refusal(&change).await?, not_listed);

        let row = list_in_account(&pool, account.id, id, json!({"team": "web"})).await?;
        let resource = InventoryResource {
            provider_resource_id: id.to_string(),
            name: "web".to_string(),
            tags: Some(vec![("team".to_string(), Some("web".to_string()))]),
        };
        assert_eq!(account.listed(&change).await?, resource);
        let cloud = CloudProvider::of(kind).ok_or("a cloud")?;
        let found = find(&pool, account.project, cloud, account.id, id).await?;
        assert_eq!(found, Some(resource));

        // Once it is archived, or deleted, it is not there any more.
        for (is_archived, is_deleted) in [(true, false), (false, true)] {
            sqlx::query(
                r#"UPDATE "CloudResource"
                   SET "isArchived" = $2, "deletedAt" = CASE WHEN $3 THEN now() END
                   WHERE "_id" = $1"#,
            )
            .bind(row)
            .bind(is_archived)
            .bind(is_deleted)
            .execute(&pool)
            .await?;
            assert_eq!(account.refusal(&change).await?, not_listed);
            let found = find(&pool, account.project, cloud, account.id, id).await?;
            assert_eq!(found, None);
        }
    }
    Ok(())
}

#[tokio::test]
async fn only_the_account_of_the_fix_counts_and_only_in_its_own_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let kind = AiResourceType::AwsAccount;
    let shop = Account::new(&pool, kind, "123456789012").await?;
    let shops_other = Account::of(&pool, shop.project, kind, "210987654321").await?;
    let bank = Account::new(&pool, kind, "123456789012").await?;
    let change = format!("cloud scale-out {ECS_SERVICE} --count 4");
    list_in_account(&pool, shops_other.id, ECS_SERVICE, json!({})).await?;
    list_in_account(&pool, bank.id, ECS_SERVICE, json!({})).await?;
    assert!(shop
        .refusal(&change)
        .await?
        .contains("is not in this AWS account's inventory"));

    list_in_account(&pool, shop.id, ECS_SERVICE, json!({})).await?;
    assert_eq!(
        shop.listed(&change).await?.provider_resource_id,
        ECS_SERVICE
    );

    // The account of another project, and one the project no longer has.
    let of_another = Account {
        project: shop.project,
        ..bank
    };
    sqlx::query(r#"UPDATE "CloudAccount" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(shop.id)
        .execute(&pool)
        .await?;
    for account in [&shop, &of_another] {
        assert_eq!(
            account.refusal(&change).await?,
            "This AWS account no longer exists in this project, so OneUptime AI may not change it."
        );
        let found = find(
            &pool,
            account.project,
            CloudProvider::Aws,
            account.id,
            ECS_SERVICE,
        );
        assert_eq!(found.await?, None);
    }
    Ok(())
}

#[tokio::test]
async fn the_ids_of_azure_are_compared_without_case_and_the_others_exactly() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let azure = Account::new(
        &pool,
        AiResourceType::AzureSubscription,
        "11111111-1111-1111-1111-111111111111",
    )
    .await?;
    let listed_as = CONTAINER_APP.replace("resourceGroups/prod", "resourcegroups/PROD");
    list_in_account(&pool, azure.id, &listed_as, json!({})).await?;
    let restart = format!("cloud restart-service {CONTAINER_APP}");
    assert_eq!(
        azure.listed(&restart).await?.provider_resource_id,
        listed_as
    );

    let aws = Account::new(&pool, AiResourceType::AwsAccount, "123456789012").await?;
    let listed_as = ECS_SERVICE.replace("prod/web", "prod/Web");
    list_in_account(&pool, aws.id, &listed_as, json!({})).await?;
    let refused = aws
        .refusal(&format!("cloud restart-service {ECS_SERVICE}"))
        .await?;
    assert!(
        refused.starts_with(&format!("The resource {ECS_SERVICE} is not in this AWS")),
        "{refused}"
    );
    Ok(())
}

#[tokio::test]
async fn a_read_may_name_anything_and_a_dry_run_is_asked_about_as_its_change() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let account = Account::new(&pool, AiResourceType::AwsAccount, "123456789012").await?;
    for read in [
        format!("cloud describe {ECS_SERVICE}"),
        format!("cloud recent-events {ECS_SERVICE} --limit 5"),
        "cloud whoami".to_string(),
    ] {
        assert_eq!(account.check(&read).await?, ChangeCheck::NoChange, "{read}");
    }

    let dry_run = format!("cloud dry-run scale-out {ECS_SERVICE} --count 4");
    let change = format!("cloud scale-out {ECS_SERVICE} --count 4");
    let refused = account.refusal(&dry_run).await?;
    assert!(
        refused.contains("is not in this AWS account's inventory"),
        "{refused}"
    );
    assert_eq!(account.refusal(&change).await?, refused);
    list_in_account(&pool, account.id, ECS_SERVICE, json!({})).await?;
    assert_eq!(
        account.listed(&dry_run).await?,
        account.listed(&change).await?
    );

    // What names no resource changes none that is known to be there.
    for unknown in [
        "cloud scale-out --count 4",
        "cloud",
        "cloud scale-out \"",
        "",
    ] {
        assert_eq!(
            account.refusal(unknown).await?,
            "The change names no resource of this account, so it cannot run.",
            "{unknown}"
        );
    }

    // Only a cloud account has an inventory.
    let host = check_change(
        &pool,
        account.project,
        AiResourceType::DockerHost,
        account.id,
        "docker restart web",
    );
    assert_eq!(host.await?, ChangeCheck::NoChange);
    Ok(())
}

#[tokio::test]
async fn an_elastic_beanstalk_environment_that_is_missing_may_only_not_be_read_yet() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let account = Account::new(&pool, AiResourceType::AwsAccount, "123456789012").await?;
    let environment = "arn:aws:elasticbeanstalk:us-east-1:123456789012:environment/shop/shop-prod";
    let refused = account
        .refusal(&format!("cloud restart-service {environment}"))
        .await?;
    assert!(
        refused.ends_with("is listed within 30 minutes. OneUptime lists an account's Elastic Beanstalk environments once its cloud connection may read them (elasticbeanstalk:DescribeEnvironments): run the connection's setup command again to allow it."),
        "{refused}"
    );
    Ok(())
}

#[tokio::test]
async fn the_tags_of_a_resource_say_which_code_declares_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let code = |name: &str| DeclaredBy::Code(name.to_string());
    let many = |last: &str| {
        let tags = (1..50).map(|number| (format!("tag-{number}"), json!("x")));
        Value::Object(
            tags.chain([(last.to_string(), json!("terraform"))])
                .collect(),
        )
    };
    let aws = (AiResourceType::AwsAccount, "123456789012", ECS_SERVICE);
    for ((kind, account_id, id), tags, declared_by) in [
        (
            aws,
            json!({"managed-by": "terraform", "aws:cloudformation:stack-name": "shop-web"}),
            code("CloudFormation stack \"shop-web\""),
        ),
        (
            (
                AiResourceType::AzureSubscription,
                "11111111-1111-1111-1111-111111111111",
                CONTAINER_APP,
            ),
            json!({"managedBy": "Bicep"}),
            code("Bicep"),
        ),
        // A value that is no text still says that the tag is there.
        (
            (AiResourceType::GoogleCloudProject, "acme-prod", RUN_SERVICE),
            json!({"goog-terraform-provisioned": true}),
            code("Terraform"),
        ),
        (
            aws,
            json!({"managed-by": "the web team"}),
            DeclaredBy::NoCode,
        ),
        (aws, json!({}), DeclaredBy::NoCode),
        // Tags that nobody read, and as many as a listing keeps: there can be others.
        (aws, Value::Null, DeclaredBy::Unknown),
        (aws, many("team"), DeclaredBy::Unknown),
        (aws, many("managed-by"), code("Terraform")),
    ] {
        let account = Account::new(&pool, kind, account_id).await?;
        list_in_account(&pool, account.id, id, tags.clone()).await?;
        let cloud = CloudProvider::of(kind).ok_or("a cloud")?;
        let resource = find(&pool, account.project, cloud, account.id, id).await?;
        let resource = resource.ok_or("it is listed")?;
        assert_eq!(resource.declared_by(), declared_by, "{tags}");
    }
    Ok(())
}

#[tokio::test]
async fn an_inventory_that_cannot_be_read_allows_no_change() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let account = Account::new(&pool, AiResourceType::AwsAccount, "123456789012").await?;
    list_in_account(&pool, account.id, ECS_SERVICE, json!({})).await?;
    sqlx::query(r#"ALTER TABLE "CloudResource" RENAME TO "CloudResourceElsewhere""#)
        .execute(&pool)
        .await?;
    let change = format!("cloud scale-out {ECS_SERVICE} --count 4");
    assert!(account.check(&change).await.is_err());
    let read = format!("cloud describe {ECS_SERVICE}");
    assert_eq!(account.check(&read).await?, ChangeCheck::NoChange);
    Ok(())
}
