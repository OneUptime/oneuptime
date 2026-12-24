//! A project made for a marketplace purchase, held against the one its owner would have got in the
//! Dashboard; and who hears of it.

use crate::fake_marketplace::FakeMarketplace;
use ou_app::database::AppDatabase;
use ou_app::datastores::Datastores;
use ou_app::enterprise::EnterpriseModule;
use ou_base_api::PgAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    find_table, CreateBy, InteractionProps, PermissionRefresher, PgRow, PgService, UserType,
};
use ou_domain_core::saas_analytics::{
    ProductAnalyticsClient, ProductAnalyticsConfig, SaasAnalytics,
};
use ou_ee::marketplace::NewProjects;
use ou_ee::server::OneUptimeEnterprise;
use ou_notifications::operator_slack::OperatorSlackWebhooks;
use ou_notifications::slack::SlackClient;
use serde_json::{json, Value};
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

/// What each record has of its own, or what only says when it was made and who wrote it last: a
/// source of security events is read from there on, which is its `cursor`.
const ITS_OWN: [&str; 10] = [
    "_id",
    "slug",
    "version",
    "createdAt",
    "updatedAt",
    "invitationAcceptedAt",
    "cursor",
    "lastModifiedByActorType",
    "lastModifiedByActorId",
    "lastModifiedByUserId",
];

/// Who hears of a new project.
pub struct Hearers {
    /// The operator's Slack channel for new projects.
    pub slack: FakeMarketplace,
    /// Where the product's analytics go.
    pub analytics: FakeMarketplace,
    /// Where the installation's servers hear what the others changed.
    pub cache: Arc<LocalCacheBackend>,
}

impl Default for Hearers {
    fn default() -> Self {
        Self {
            slack: FakeMarketplace::default(),
            analytics: FakeMarketplace::default(),
            cache: Arc::new(LocalCacheBackend::new(1_000)),
        }
    }
}

impl Hearers {
    /// The product's analytics, going to this stand-in.
    pub async fn analytics(&self) -> Fallible<Arc<SaasAnalytics>> {
        let product_analytics = ProductAnalyticsClient::new(ProductAnalyticsConfig {
            api_key: Some("phc_key".to_string()),
            host: Some(self.analytics.serve().await?),
        });
        Ok(Arc::new(SaasAnalytics {
            product_analytics,
            ..SaasAnalytics::default()
        }))
    }

    /// What completes a new project on a server with the settings `env`: its records on `pool`,
    /// with every table's hooks, what `access` keeps of people's permissions, and these who hear
    /// of it.
    pub async fn told_by(
        &self,
        env: &EnvSource,
        pool: &PgPool,
        access: &Arc<PgAuthResolver>,
    ) -> Fallible<NewProjects> {
        let mut datastores = Datastores::connect(env, Duration::ZERO).await?;
        datastores.postgres = pool.clone();
        datastores.local_cache = Arc::clone(&self.cache);
        let module: Arc<dyn EnterpriseModule> = Arc::new(OneUptimeEnterprise::default());
        let database = AppDatabase::with_enterprise(env, &datastores, Some(&module))?;
        let refresher: Arc<dyn PermissionRefresher> = access.clone();
        assert!(database.permissions().relay_to(refresher));
        Ok(NewProjects {
            records: database.service(),
            permissions: database.permissions(),
            operator_slack: OperatorSlackWebhooks {
                on_created_project: Some(self.slack.serve().await?),
                slack_client: Some(SlackClient::new("https://slack.test/api", false)),
                ..OperatorSlackWebhooks::default()
            },
            analytics: self.analytics().await?,
        })
    }
}

/// How `bought`, made for a purchase, differs from the project its owner would have got in the
/// Dashboard, had it been billed as `bought` is: each column of its own and of its records that
/// holds something else, and each table that has more or fewer of them. That project is made
/// through the server's `records`, as the Dashboard's is, and what the purchase itself adds, the
/// tables `of_the_purchase`, is left out.
pub async fn unlike_one_made_in_the_dashboard(
    records: &PgService,
    pool: &PgPool,
    bought: Uuid,
    of_the_purchase: &[&str],
) -> Fallible<Vec<String>> {
    let made = made_in_the_dashboard(records, pool, bought).await?;
    let (bought, made) = (
        records_of(pool, bought).await?,
        records_of(pool, made).await?,
    );
    let tables: BTreeSet<&String> = bought.keys().chain(made.keys()).collect();
    let none = Vec::new();
    let mut unlike = Vec::new();
    for table in tables {
        if of_the_purchase.contains(&table.as_str()) {
            continue;
        }
        let bought = bought.get(table).unwrap_or(&none);
        let made = made.get(table).unwrap_or(&none);
        if bought.len() != made.len() {
            unlike.push(format!("{table}: {}, not {}", bought.len(), made.len()));
        }
        for (bought, made) in bought.iter().zip(made) {
            for (column, value) in bought {
                if *value != made[column] {
                    unlike.push(format!("{table}.{column}: {value}, not {}", made[column]));
                }
            }
        }
    }
    Ok(unlike)
}

/// The project the owner of `bought` would have made in the Dashboard, billed as `bought` is.
async fn made_in_the_dashboard(records: &PgService, pool: &PgPool, bought: Uuid) -> Fallible<Uuid> {
    // One person's projects have a name each.
    let name = format!("{bought} by hand");
    let Json(bought): Json<PgRow> =
        sqlx::query_scalar(r#"SELECT to_jsonb(p) FROM "Project" p WHERE "_id" = $1"#)
            .bind(bought)
            .fetch_one(pool)
            .await?;
    let mut made = PgRow::from_iter([("name".to_string(), json!(name))]);
    for column in [
        "paymentProviderPlanId",
        "planName",
        "billingMarketplace",
        "trialEndsAt",
        "paymentProviderSubscriptionStatus",
        "paymentProviderMeteredSubscriptionStatus",
    ] {
        made.insert(column.to_string(), bought[column].clone());
    }
    let owner = InteractionProps {
        user_id: bought["createdByUserId"].as_str().map(str::to_string),
        user_type: UserType::User,
        ..InteractionProps::root()
    };
    let table = find_table("Project").ok_or("projects")?;
    let made = records
        .create_with(table, CreateBy::new(made, owner))
        .await?;
    Ok(made.record["_id"].as_str().ok_or("an id")?.parse()?)
}

/// `project` and every record of its own, by table: without what is each record's own, and the
/// records they point to by name.
async fn records_of(pool: &PgPool, project: Uuid) -> Fallible<BTreeMap<String, Vec<PgRow>>> {
    let tables: Vec<String> = sqlx::query_scalar(
        r#"SELECT table_name::text FROM information_schema.columns
           JOIN information_schema.tables USING (table_schema, table_name)
           WHERE table_schema = 'public' AND column_name = 'projectId'
             AND table_type = 'BASE TABLE'"#,
    )
    .fetch_all(pool)
    .await?;
    let tables = tables.iter().map(|table| (table.as_str(), "projectId"));
    let mut rows: Vec<(&str, PgRow)> = Vec::new();
    for (table, column) in [("Project", "_id")].into_iter().chain(tables) {
        let sql = format!(r#"SELECT to_jsonb(r) FROM "{table}" r WHERE "{column}"::text = $1"#);
        let of_table: Vec<Json<PgRow>> = sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(project.to_string())
            .fetch_all(pool)
            .await?;
        rows.extend(of_table.into_iter().map(|Json(row)| (table, row)));
    }
    let mut names: HashMap<String, Value> = HashMap::new();
    for (table, row) in &mut rows {
        if *table == "Project" {
            row.remove("name");
        }
        let name = row.get("name").unwrap_or(&Value::Null);
        let id = row["_id"].as_str().ok_or("an id")?;
        names.insert(id.to_string(), json!([table, name]));
    }
    let mut records: BTreeMap<String, Vec<PgRow>> = BTreeMap::new();
    for (table, mut row) in rows {
        row.retain(|column, _| !ITS_OWN.contains(&column.as_str()));
        for value in row.values_mut() {
            if let Some(name) = value.as_str().and_then(|id| names.get(id)) {
                *value = name.clone();
            }
        }
        records.entry(table.to_string()).or_default().push(row);
    }
    for rows in records.values_mut() {
        rows.sort_by_cached_key(|row| Value::Object(row.clone()).to_string());
    }
    Ok(records)
}
