//! Pins `PgFrontendResolver`, and the custom domain rows it reads through ou-admin's
//! `PgCustomDomainLookup`, to what Node's own code answers on the same rows.
//!
//! fixtures/node_pages.sql holds the rows, in Node's tables as Node writes them; and
//! fixtures/node_answers.json what Node's `CustomDomainResolutionCache.resolve`,
//! `getStatusPageData`, `getPublicDashboardData`, `FormService.getFormNameOnCustomDomain`,
//! `canServeStatusPageCustomizations` and `CustomDomainAllowedReader.isAllowed` answered
//! there, run under jest on a database holding those rows (`HOST` set to `oneuptime.test`,
//! billing off). Each test loads the rows into a database of its own holding Node's schema,
//! and skips where no PostgreSQL server is set (`OU_TEST_PG_URL`).

use std::sync::Arc;

use ou_admin::custom_domain_allowed::{CustomDomainLookup, PgCustomDomainLookup};
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_frontend_host::pg_resolver::{PgFrontendResolver, PgFrontendSettings};
use ou_frontend_host::public_pages::request_hostname;
use ou_frontend_host::spa::{
    CustomDomainKind, FrontendDomainResolver, PublicDashboardDocumentMeta, StatusPageDocumentMeta,
};
use ou_frontend_host::testing::SIGNING_KEY;
use ou_testkit::TestPgDatabase;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Node's rows, in a database of the test's own (dropped with it).
struct NodeRows {
    _database: TestPgDatabase,
    pool: PgPool,
}

impl NodeRows {
    /// The rows, or `None` where no PostgreSQL server is set.
    async fn load() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        sqlx::raw_sql(include_str!("../fixtures/node_pages.sql"))
            .execute(&pool)
            .await?;
        Ok(Some(Self {
            _database: database,
            pool,
        }))
    }

    /// The resolver as the server builds it, with Node's settings in the harness.
    fn resolver(&self) -> PgFrontendResolver {
        let auth = PgAuthResolver::with_signing_key(
            self.pool.clone(),
            PgAuthSettings::default(),
            SIGNING_KEY.to_string(),
        );
        let settings = PgFrontendSettings {
            billing_enabled: false,
            host: "oneuptime.test".to_string(),
        };
        PgFrontendResolver::new(self.pool.clone(), Arc::new(auth), settings)
    }
}

/// What Node answered to `question`: each case its inputs, then its answer.
fn cases(question: &str) -> Result<Vec<Vec<Value>>, Box<dyn std::error::Error>> {
    let node: Value = serde_json::from_str(include_str!("../fixtures/node_answers.json"))?;
    let cases = node
        .get(question)
        .cloned()
        .ok_or(format!("no {question}"))?;
    Ok(serde_json::from_value(cases)?)
}

/// The text at `index` of a case.
fn text(case: &[Value], index: usize) -> Result<&str, String> {
    case.get(index)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("no text at {index} of {case:?}"))
}

/// A page's data as Node answered it: `null` where it renders its defaults, and
/// `PUBLIC_PAGE_NOT_FOUND` where no page answers.
fn page_data<T: DeserializeOwned>(
    answer: Option<&Value>,
    not_found: T,
) -> Result<Option<T>, serde_json::Error> {
    match answer {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(said)) if said == "PUBLIC_PAGE_NOT_FOUND" => Ok(Some(not_found)),
        Some(data) => serde_json::from_value(data.clone()).map(Some),
    }
}

/// The page a path or a host asks for, as the host takes it: a preview path's id, else the
/// host as Node's page data reads it.
fn asked<'a>(path: &'a str, host: &'a str, preview: &str) -> (&'a str, bool) {
    match path.strip_prefix(preview) {
        Some(rest) => (rest.split('/').next().unwrap_or_default(), true),
        None => (request_hostname(host), false),
    }
}

#[tokio::test]
async fn a_custom_domain_is_told_apart_as_node_tells_it() -> TestResult {
    let rows = ou_testkit::or_skip!(NodeRows::load().await?);
    let resolver = rows.resolver();
    for case in cases("resolve")? {
        let host = text(&case, 0)?;
        let resolved = match resolver.resolve_custom_domain(host).await {
            None => Value::Null,
            Some(CustomDomainKind::DashboardDomain { dashboard_id }) => {
                json!({ "kind": "dashboard", "id": dashboard_id })
            }
            Some(CustomDomainKind::FormDomain) => json!({ "kind": "form", "id": null }),
            Some(CustomDomainKind::StatusPage { status_page_id }) => {
                json!({ "kind": "statusPage", "id": status_page_id })
            }
        };
        assert_eq!(Some(&resolved), case.get(1), "{host:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_status_pages_data_is_what_node_reads_of_its_rows() -> TestResult {
    let rows = ou_testkit::or_skip!(NodeRows::load().await?);
    let resolver = rows.resolver();
    for case in cases("statusPage")? {
        let (path, host) = (text(&case, 0)?, text(&case, 1)?);
        let (id_or_host, is_preview) = asked(path, host, "/status-page/");
        let node = page_data(case.get(2), StatusPageDocumentMeta::not_found())?;
        let read = resolver.resolve_status_page(id_or_host, is_preview).await;
        assert_eq!(read, node, "{path} at {host:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_public_dashboards_data_is_what_node_reads_of_its_rows() -> TestResult {
    let rows = ou_testkit::or_skip!(NodeRows::load().await?);
    let resolver = rows.resolver();
    for case in cases("dashboard")? {
        let (path, host) = (text(&case, 0)?, text(&case, 1)?);
        let (id_or_host, is_preview) = asked(path, host, "/public-dashboard/");
        // Node did not say whether anyone may view it: "Members" asks for a sign-in, "Locked" for
        // a password, and "Office" for an address of its own.
        let mut said = case.get(2).cloned();
        if let Some(Value::Object(said)) = &mut said {
            let id = said["id"].as_str().unwrap_or_default();
            let is_open = !["3", "4", "5"].iter().any(|end| id.ends_with(end));
            said.insert("isOpenToEveryone".to_string(), json!(is_open));
        }
        let node = page_data(said.as_ref(), PublicDashboardDocumentMeta::not_found())?;
        let read = resolver
            .resolve_public_dashboard(id_or_host, is_preview)
            .await;
        assert_eq!(read, node, "{path} at {host:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_forms_page_is_titled_with_what_node_reads_of_its_rows() -> TestResult {
    let rows = ou_testkit::or_skip!(NodeRows::load().await?);
    let resolver = rows.resolver();
    for case in cases("formName")? {
        let hostname = text(&case, 0)?;
        let client_ip = case.get(1).and_then(Value::as_str);
        let name = resolver
            .form_name_on_custom_domain(hostname, client_ip)
            .await;
        let node = case.get(2).and_then(Value::as_str);
        assert_eq!(name.as_deref(), node, "{hostname:?} from {client_ip:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_pages_own_code_is_served_where_node_serves_it() -> TestResult {
    let rows = ou_testkit::or_skip!(NodeRows::load().await?);
    let resolver = rows.resolver();
    for case in cases("customizations")? {
        let (host, status_page_id) = (text(&case, 0)?, text(&case, 1)?);
        let served = resolver
            .can_serve_status_page_customizations(host, status_page_id)
            .await;
        let node = case.get(2).and_then(Value::as_bool);
        assert_eq!(Some(served), node, "{status_page_id} at {host:?}");
    }
    Ok(())
}

/// The certificate route's reads of the rows the resolver shares.
#[tokio::test]
async fn a_certificate_is_allowed_where_node_allows_one() -> TestResult {
    let rows = ou_testkit::or_skip!(NodeRows::load().await?);
    let lookup = PgCustomDomainLookup::new(rows.pool.clone());
    for case in cases("certificate")? {
        let domain = text(&case, 0)?;
        let allowed = lookup.is_verified_custom_domain(domain).await?;
        assert_eq!(
            Some(allowed),
            case.get(1).and_then(Value::as_bool),
            "{domain}"
        );
    }
    Ok(())
}
