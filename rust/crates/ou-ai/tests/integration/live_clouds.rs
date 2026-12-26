//! Connected cloud accounts, for tests that go through the whole server: the live reader that the
//! server's app installs when it starts, and the rows of an account.

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use ou_ai::cloud_live_read::{
    install_cloud_live_reader, CloudLiveReadOutcome, CloudLiveReadRequest, CloudLiveReader,
};
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// What a live read of any resource answers.
pub(crate) const LIVE_STATE: &str = "Live from the cloud: its status is degraded.";

/// A cloud, an account of it, and a resource in that account.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cloud {
    provider: &'static str,
    /// The kind of its accounts, as a Cloud AI agent reports it.
    kind: &'static str,
    /// The same in words.
    pub(crate) name: &'static str,
    /// The account's id in its cloud.
    account: &'static str,
    /// The resource's: what a live read of it takes.
    pub(crate) resource: &'static str,
}

pub(crate) const CLOUDS: [Cloud; 3] = [
    Cloud {
        provider: "aws",
        kind: "AwsAccount",
        name: "AWS account",
        account: "123456789012",
        resource: "arn:aws:ecs:us-east-1:123456789012:service/prod/payments",
    },
    Cloud {
        provider: "azure",
        kind: "AzureSubscription",
        name: "Azure subscription",
        account: "00000000-0000-0000-0000-0000000000ab",
        resource: "/subscriptions/00000000-0000-0000-0000-0000000000ab/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/payments",
    },
    Cloud {
        provider: "gcp",
        kind: "GoogleCloudProject",
        name: "Google Cloud project",
        account: "shop-prod-123",
        resource: "//run.googleapis.com/projects/shop-prod-123/locations/us-central1/services/payments",
    },
];

/// The rows of a cloud's account: the account, and the resource in it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Connected {
    pub(crate) account: Uuid,
    pub(crate) resource: Uuid,
}

impl Cloud {
    /// Connects the account "prod" to `project`, with the resource "payments": the server reads
    /// it through its connection, and it has no agent.
    pub(crate) async fn connect(
        &self,
        pool: &PgPool,
        project: Uuid,
    ) -> Result<Connected, sqlx::Error> {
        let (account, resource) = sqlx::query_as(
            r#"WITH connection AS (
                   INSERT INTO "CloudConnection" (version, "projectId", name, provider, secrets)
                   VALUES (1, $1, 'prod', $2, '') RETURNING "_id"),
               account AS (
                   INSERT INTO "CloudAccount" (version, "projectId", name, provider, "accountId",
                          "cloudConnectionId")
                   SELECT 1, $1, 'prod', $2, $3, "_id" FROM connection RETURNING "_id"),
               resource AS (
                   INSERT INTO "CloudResource" (version, "projectId", name, slug,
                          "resourceIdentifier", "providerResourceId", "cloudResourceKind",
                          "cloudProvider", "cloudAccountId")
                   VALUES (1, $1, 'payments', $4, $4, $5, 'resource', $2, $3) RETURNING "_id")
               SELECT account."_id", resource."_id" FROM account, resource"#,
        )
        .bind(project)
        .bind(self.provider)
        .bind(self.account)
        .bind(format!("{}-payments", self.provider))
        .bind(self.resource)
        .fetch_one(pool)
        .await?;
        Ok(Connected { account, resource })
    }

    /// Gives the account a Cloud AI agent, or another in place of its own: whether it is online,
    /// and whether it reports that it can reach the account.
    pub(crate) async fn set_agent(
        &self,
        pool: &PgPool,
        project: Uuid,
        account: Uuid,
        (is_online, is_reachable): (bool, bool),
    ) -> Result<(), sqlx::Error> {
        sqlx::query(r#"DELETE FROM "ResourceAiAgent" WHERE "resourceId" = $1"#)
            .bind(account)
            .execute(pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId",
                   "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
               VALUES (1, $1, $2, $3, $4, $5, now(), $6)"#,
        )
        .bind(project)
        .bind(self.kind)
        .bind(account)
        .bind(self.account)
        .bind(if is_online {
            "connected"
        } else {
            "disconnected"
        })
        .bind(json!({
            "resourceType": self.kind,
            "resourceIdentifier": self.account,
            "reachable": is_reachable,
            "allowWrites": true,
        }))
        .execute(pool)
        .await?;
        Ok(())
    }
}

/// The live reader of this test's process: it answers [`LIVE_STATE`], and keeps what it was asked.
#[derive(Debug, Default)]
pub(crate) struct LiveClouds {
    asked: Mutex<Vec<CloudLiveReadRequest>>,
}

static READER: LazyLock<Arc<LiveClouds>> = LazyLock::new(|| {
    let reader = Arc::new(LiveClouds::default());
    install_cloud_live_reader(Arc::clone(&reader) as Arc<dyn CloudLiveReader>);
    reader
});

#[async_trait]
impl CloudLiveReader for LiveClouds {
    async fn read(&self, request: CloudLiveReadRequest) -> CloudLiveReadOutcome {
        let display_command = request.command.clone();
        self.asked.lock().push(request);
        CloudLiveReadOutcome {
            ok: true,
            display_command,
            output: LIVE_STATE.to_string(),
            ..CloudLiveReadOutcome::default()
        }
    }
}

impl LiveClouds {
    /// Installs it, as the server's app does when it starts.
    pub(crate) fn installed() -> Arc<Self> {
        Arc::clone(&READER)
    }

    /// The commands that `account` was read with, in their order.
    pub(crate) fn commands_on(&self, account: Uuid) -> Vec<String> {
        let asked = self.asked.lock();
        asked
            .iter()
            .filter(|request| request.cloud_account_id == account)
            .map(|request| request.command.clone())
            .collect()
    }
}
