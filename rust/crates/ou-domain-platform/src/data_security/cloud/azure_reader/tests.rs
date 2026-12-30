use super::compose::*;
use super::posture::*;
use super::*;
use crate::data_security::cloud::CloudDataSecurityReadResult;
use axum::extract::{Path, State};
use axum::http::{StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn test_aws_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "K".to_string(),
        secret_access_key: "S".to_string(),
        session_token: None,
    }
}

fn conn_settings(config: Value, secrets: Value) -> ConnectionSettings {
    ConnectionSettings {
        project_id: uuid::Uuid::new_v4(),
        connection_id: uuid::Uuid::new_v4(),
        provider: "azure".to_string(),
        config: config.as_object().cloned().unwrap_or_default(),
        secrets: secrets.as_object().cloned().unwrap_or_default(),
    }
}

/// What a fake Azure was asked: each request's path and body.
type Asked = Arc<Mutex<Vec<(String, String)>>>;

const SUBSCRIPTION: &str = "11111111-2222-3333-4444-555555555555";

/// Answers as Azure does in either of its clouds: a token, one subscription, and one storage
/// account in it.
async fn answer_as_azure(
    State(asked): State<Asked>,
    uri: Uri,
    body: String,
) -> (StatusCode, String) {
    let path = uri.path().to_string();
    let answer = if path.ends_with("/oauth2/v2.0/token") {
        json!({"access_token": "az-tok", "expires_in": 3600})
    } else if path.ends_with("/subscriptions") {
        json!({"value": [
            {"subscriptionId": SUBSCRIPTION, "displayName": "Prod", "state": "Enabled"},
        ]})
    } else if path.ends_with("/providers/Microsoft.ResourceGraph/resources") {
        json!({"data": [{
            "id": format!("/subscriptions/{SUBSCRIPTION}/resourceGroups/rg1/providers/Microsoft.Storage/storageAccounts/acct01"),
            "name": "acct01",
            "type": "Microsoft.Storage/storageAccounts",
            "location": "usgovvirginia",
            "subscriptionId": SUBSCRIPTION,
            "publicNetworkAccess": "Enabled",
            "allowBlobPublicAccess": true,
        }]})
    } else {
        json!({"value": [], "properties": {}})
    };
    if let Ok(mut asked) = asked.lock() {
        asked.push((path, body));
    }
    (StatusCode::OK, answer.to_string())
}

/// What a daily read answered, and what the fake Azure was asked for it.
struct Reading {
    answer: Result<CloudDataSecurityReadResult, CloudError>,
    asked: Vec<(String, String)>,
}

/// The daily read of a connection with this Cloud, against [`answer_as_azure`].
async fn read_with_cloud(cloud: &str) -> Result<Reading, Box<dyn std::error::Error + Send + Sync>> {
    let asked = Asked::default();
    let app = Router::new()
        .fallback(answer_as_azure)
        .with_state(Arc::clone(&asked));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Clouds::local(&format!("http://{address}"), test_aws_keys())?;
    let answer = read_azure_data_security(
        &clouds,
        &conn_settings(
            json!({
                "tenantId": "contoso.onmicrosoft.us",
                "clientId": "99999999-8888-7777-6666-555555555555",
                "cloud": cloud,
            }),
            json!({"clientSecret": "az-sec"}),
        ),
        AzureDataSecurityReadOptions {
            connected_subscription_ids: vec![],
            now: Utc::now(),
            budget: None,
        },
    )
    .await;
    server.abort();
    let asked = asked.lock().map_err(|_| "lock")?.clone();
    Ok(Reading { answer, asked })
}

/// `usgov` is what the connection's form saves for "Azure Government (US)".
#[tokio::test]
async fn the_stores_of_an_azure_government_connection_are_read_from_the_government_cloud(
) -> TestResult {
    let Reading { answer, asked } = read_with_cloud("usgov").await?;
    let read = answer.map_err(|error| error.message)?;
    assert_eq!(read.stores.len(), 1);
    assert_eq!(read.stores[0].name, "acct01");

    let (sign_ins, reads): (Vec<_>, Vec<_>) = asked
        .iter()
        .partition(|(path, _)| path.ends_with("/oauth2/v2.0/token"));
    assert!(!sign_ins.is_empty());
    for (path, form) in sign_ins {
        assert_eq!(
            path,
            "/azure-usgov-login/contoso.onmicrosoft.us/oauth2/v2.0/token"
        );
        let scope = url::form_urlencoded::parse(form.as_bytes()).find(|(name, _)| name == "scope");
        assert_eq!(
            scope.map(|(_, scope)| scope.into_owned()).as_deref(),
            Some("https://management.usgovcloudapi.net/.default")
        );
    }
    // The subscriptions, Resource Graph, and what is asked of the account itself.
    for (path, _) in &reads {
        assert!(path.starts_with("/azure-usgov/"), "{path}");
    }
    for part in [
        "/azure-usgov/subscriptions",
        "Microsoft.ResourceGraph",
        "blobServices/default/containers",
        "Microsoft.Authorization/roleAssignments",
    ] {
        assert!(
            reads.iter().any(|(path, _)| path.contains(part)),
            "{part} was not asked: {reads:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_connection_that_names_no_cloud_of_azures_is_refused_and_nothing_is_sent() -> TestResult {
    for cloud in ["china", "us-government"] {
        let Reading { answer, asked } = read_with_cloud(cloud).await?;
        assert_eq!(
            answer.err().map(|error| error.message),
            Some(format!(
                "Cloud must be \"public\" or \"usgov\"; received \"{cloud}\"."
            ))
        );
        assert!(asked.is_empty(), "{asked:?}");
    }
    Ok(())
}

#[test]
fn normalizes_azure_tls_versions() {
    assert_eq!(normalize_azure_tls_version("TLS1_2"), "1.2");
    assert_eq!(normalize_azure_tls_version("Tls12"), "1.2");
    assert_eq!(normalize_azure_tls_version("1.3"), "1.3");
    assert_eq!(normalize_azure_tls_version("Tls"), "1.0");
    assert_eq!(normalize_azure_tls_version("None"), "None");
}

#[test]
fn computes_scope_relations_and_descriptions() {
    let store = "/subscriptions/sub-1/resourcegroups/rg-data/providers/microsoft.storage/storageaccounts/acct1";
    assert_eq!(scope_relation(store, store), Some(ScopeRelation::At));
    assert_eq!(scope_relation(store, "/"), Some(ScopeRelation::Above));
    assert_eq!(
        scope_relation(
            store,
            "/providers/microsoft.management/managementgroups/mg1"
        ),
        Some(ScopeRelation::Above)
    );
    assert_eq!(
        scope_relation(store, "/subscriptions/sub-1"),
        Some(ScopeRelation::Above)
    );
    assert_eq!(
        scope_relation(
            store,
            &format!("{store}/blobservices/default/containers/exports")
        ),
        Some(ScopeRelation::Below)
    );
    assert_eq!(scope_relation(store, "/subscriptions/other"), None);

    assert_eq!(describe_scope("/"), "the root scope");
    assert_eq!(
        describe_scope("/providers/Microsoft.Management/managementGroups/root-mg"),
        "management group root-mg"
    );
    assert_eq!(describe_scope("/subscriptions/sub-1"), "subscription sub-1");
    assert_eq!(
        describe_scope("/subscriptions/sub-1/resourceGroups/rg-data"),
        "resource group rg-data"
    );
    assert_eq!(
        describe_scope("/subscriptions/sub-1/resourceGroups/rg-data/providers/Microsoft.Storage/storageAccounts/a1/blobServices/default/containers/c1"),
        "containers c1"
    );
    assert_eq!(
        scope_key_of("/subscriptions/SUB-1///"),
        "/subscriptions/sub-1"
    );
}

/// A resource group may be named in any script, and `İ` takes more bytes in lower case.
#[test]
fn a_store_and_what_a_role_reaches_in_it_are_named_as_azure_wrote_them() {
    let group = "/subscriptions/sub-1/resourceGroups/İHRACAT-İŞLERİ/providers";
    let server = format!("{group}/Microsoft.Sql/servers/Srv-1");
    let rows = [
        json!({
            "id": server,
            "type": SQL_SERVER_TYPE,
            "name": "Srv-1",
            "serverPublicNetworkAccess": "Disabled"
        }),
        json!({
            "id": format!("{server}/databases/Satış"),
            "type": SQL_DATABASE_TYPE,
            "name": "Satış"
        }),
    ];
    let drafts = build_drafts(&rows, "2026-12-20T00:00:00.000Z");
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].read.name, "Srv-1/Satış");
    assert!(drafts[0].server.is_some());

    let account = format!("{group}/Microsoft.DocumentDB/databaseAccounts/Cosmos01");
    let key = account.to_lowercase();
    let scope = format!("{account}/dbs/Satış");
    assert_eq!(below(&scope, &key), Some("dbs/Satış"));
    assert_eq!(below(&account, &key), None);
    assert_eq!(below(&format!("{account}2/dbs/Satış"), &key), None);
}

#[test]
fn covers_all_azure_roles_parsers_postures_and_draft_builders() {
    // Every built-in Azure & Cosmos data role
    let role_ids = [
        "2a2b9908-6ea1-4ae2-8e65-a410df84e7d1",
        "ba92f5b4-2d11-453d-a403-e96b0029c9fe",
        "b7e6dc6d-f1e8-4753-8033-0f276bb0955b",
        "19e7f393-937e-4f77-808e-94535e297925",
        "974c5e8b-45b9-4653-ba55-5f855dd0fb88",
        "76199698-9eea-4c19-bc75-cec21354c6b6",
        "0a9a7e1f-b9d0-4cc4-a60d-0319b160aaa3",
        "aba4ae5f-2193-4029-9191-0cb91df5e314",
        "0c867c2a-1d8c-454a-a3db-ab2ea1bdc8bb",
        "a7264617-510b-434b-a828-9731dc254ea7",
        "c12c1c16-33a1-487b-954d-41c89c60f349",
        "81a9662b-bebf-436f-a333-f67b29880f12",
        "17d1049b-9a84-46fb-8f53-869881c3d3ab",
        "5bd9cd88-fe45-4216-938b-f97437e15450",
        "fbdf93bf-df7d-467e-a4d2-9458aa1360c8",
    ];
    for id in role_ids {
        assert!(azure_data_role(id).is_some(), "missing role {id}");
    }
    assert!(azure_data_role("unknown").is_none());
    assert!(cosmos_data_role("00000000-0000-0000-0000-000000000001").is_some());
    assert!(cosmos_data_role("00000000-0000-0000-0000-000000000002").is_some());
    assert!(cosmos_data_role("custom").is_none());

    // Parsers & helpers
    assert_eq!(flag_at(Some(&json!(true))), Some(true));
    assert_eq!(flag_at(Some(&json!("True"))), Some(true));
    assert_eq!(flag_at(Some(&json!("False"))), Some(false));
    assert_eq!(flag_at(Some(&json!(123))), None);
    assert_eq!(number_or_null(Some(&json!(7))), Some(7.0));
    assert_eq!(number_or_null(Some(&json!("3.5"))), Some(3.5));
    assert_eq!(number_or_null(Some(&json!(""))), None);
    assert_eq!(subscription_of("/subscriptions/sub-1/foo"), "sub-1");
    assert_eq!(subscription_of("/other/foo"), "");
    assert_eq!(normalize_location("East US 2"), "eastus2");
    assert!(is_all_addresses_range("0.0.0.0", "255.255.255.255"));
    assert!(!is_all_addresses_range("1.1.1.1", "2.2.2.2"));
    assert!(is_all_addresses_cidr("0.0.0.0/0"));
    assert!(is_all_addresses_cidr("::/0"));
    assert_eq!(public_access_setting("Enabled"), Some(true));
    assert_eq!(public_access_setting("Disabled"), Some(false));
    assert_eq!(public_access_setting("SecuredByPerimeter"), Some(false));
    assert_eq!(public_access_setting("Other"), None);
    let places: Vec<String> = (1..=7).map(|i| format!("s{i}")).collect();
    assert_eq!(describe_places(&places), "s1, s2, s3, s4, s5 and 2 more");
    assert_eq!(principal_type_of("User"), "User");
    assert_eq!(principal_type_of("ForeignGroup"), "Group");
    assert_eq!(principal_type_of("ServicePrincipal"), "Service Principal");
    assert_eq!(entra_principal_type("Group"), "Group");
    assert_eq!(entra_principal_type("Application"), "Service Principal");
    assert_eq!(entra_principal_type("User"), "User");
    assert!(is_public_container_access("Blob"));
    assert!(is_public_container_access("Container"));
    assert!(!is_public_container_access("None"));

    // configured_subscription_ids
    assert_eq!(
        configured_subscription_ids(&conn_settings(
            json!({"subscriptionIds": ["s1", "s2", "s1"]}),
            json!({})
        )),
        vec!["s1", "s2"]
    );
    assert_eq!(
        configured_subscription_ids(&conn_settings(
            json!({"subscriptionIds": "s3, s4"}),
            json!({})
        )),
        vec!["s3", "s4"]
    );
    assert_eq!(
        configured_subscription_ids(&conn_settings(json!({"subscriptionId": "s5"}), json!({}))),
        vec!["s5"]
    );

    // Storage network & posture variants
    let st_denied = json!({
        "publicNetworkAccess": "Disabled"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    assert_eq!(storage_network(&st_denied), (false, false));

    let st_ip_rules = json!({
        "publicNetworkAccess": "Enabled",
        "kind": "FileStorage",
        "skuName": "Standard_GRS",
        "secondaryLocation": "westus",
        "networkAcls": {"defaultAction": "Deny", "ipRules": [{"value": "0.0.0.0/0"}]},
        "allowBlobPublicAccess": false,
        "encryptionKeySource": "Microsoft.Keyvault",
        "supportsHttpsTrafficOnly": true,
        "minimumTlsVersion": "",
        "allowSharedKeyAccess": false
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    assert_eq!(storage_network(&st_ip_rules), (true, true));
    let p = storage_posture(&st_ip_rules, "2026-12-20T00:00:00.000Z");
    assert_eq!(p.get("publicRead"), Some(&json!(false)));
    assert_eq!(p.get("minimumTlsVersion"), Some(&json!("1.0")));
    assert_eq!(p.get("replicationRegions"), Some(&json!(["westus"])));
    assert_eq!(p.get("customerManagedKey"), Some(&json!(true)));
    assert!(p.get("softDelete").is_none());

    // Cosmos backup retention & posture
    let c7 = json!({"type": "Continuous", "continuousModeProperties": {"tier": "Continuous7Days"}})
        .as_object()
        .cloned()
        .unwrap_or_default();
    assert_eq!(cosmos_backup_retention_days(Some(&c7)), Some(7.0));
    let c30 =
        json!({"type": "Continuous", "continuousModeProperties": {"tier": "Continuous30Days"}})
            .as_object()
            .cloned()
            .unwrap_or_default();
    assert_eq!(cosmos_backup_retention_days(Some(&c30)), Some(30.0));
    let cper = json!({"type": "Periodic", "periodicModeProperties": {"backupRetentionIntervalInHours": 36}})
        .as_object()
        .cloned()
        .unwrap_or_default();
    assert_eq!(cosmos_backup_retention_days(Some(&cper)), Some(1.5));
    let cunk = json!({"type": "Unknown"})
        .as_object()
        .cloned()
        .unwrap_or_default();
    assert_eq!(cosmos_backup_retention_days(Some(&cunk)), None);

    let cosmos_row = json!({
        "location": "East US",
        "publicNetworkAccess": "Enabled",
        "isVirtualNetworkFilterEnabled": true,
        "ipRules": [{"ipAddressOrRange": "0.0.0.0/0"}],
        "disableLocalAuth": false,
        "keyVaultKeyUri": "https://kv.vault.azure.net/keys/k1",
        "minimalTlsVersion": "Tls12",
        "backupPolicy": cper,
        "locations": [{"locationName": "East US"}, {"locationName": "West US"}],
        "kind": "GlobalDocumentDB",
        "capabilities": [{"name": "EnableMongo"}]
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    assert!(!has_cosmos_data_roles(&cosmos_row));
    let cp = cosmos_posture(&cosmos_row, "2026-12-20T00:00:00.000Z");
    assert_eq!(cp.get("openToAllAddresses"), Some(&json!(true)));
    assert_eq!(cp.get("backupRetentionDays"), Some(&json!(1.5)));
    assert_eq!(cp.get("replicationRegions"), Some(&json!(["westus"])));
    assert_eq!(cp.get("minimumTlsVersion"), Some(&json!("1.2")));

    let cosmos_sql = json!({"kind": "GlobalDocumentDB", "capabilities": []})
        .as_object()
        .cloned()
        .unwrap_or_default();
    assert!(has_cosmos_data_roles(&cosmos_sql));

    // Flexible server posture (fractional, int, null backupRetentionDays)
    let flex_frac = json!({
        "serverPublicNetworkAccess": "Disabled",
        "backupRetentionDays": "7.5",
        "dataEncryptionType": "AzureKeyVault"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let fp = flexible_server_posture(&flex_frac, "2026-12-20T00:00:00.000Z");
    assert_eq!(fp.get("openToAllAddresses"), Some(&json!(false)));
    assert_eq!(fp.get("backupRetentionDays"), Some(&json!(7.5)));
    assert_eq!(fp.get("customerManagedKey"), Some(&json!(true)));

    let flex_null = json!({"serverPublicNetworkAccess": "Enabled"})
        .as_object()
        .cloned()
        .unwrap_or_default();
    let fp2 = flexible_server_posture(&flex_null, "2026-12-20T00:00:00.000Z");
    assert_eq!(fp2.get("backupRetentionDays"), Some(&Value::Null));

    // build_drafts covering master skip, orphan SQL DB without server, unknown type skip
    let sub = "11111111-2222-3333-4444-555555555555";
    let rows = vec![
        json!("not-object"),
        json!({"id": "", "type": STORAGE_TYPE}),
        json!({
            "id": format!("/subscriptions/{sub}/resourceGroups/rg1/providers/Microsoft.Sql/servers/srv-orphan/databases/master"),
            "type": SQL_DATABASE_TYPE,
            "name": "master"
        }),
        json!({
            "id": format!("/subscriptions/{sub}/resourceGroups/rg1/providers/Microsoft.Sql/servers/srv-orphan/databases/appdb"),
            "type": SQL_DATABASE_TYPE,
            "name": ""
        }),
        json!({
            "id": format!("/subscriptions/{sub}/resourceGroups/rg1/providers/Microsoft.Compute/virtualMachines/vm1"),
            "type": "microsoft.compute/virtualmachines"
        }),
    ];
    let drafts = build_drafts(&rows, "2026-12-20T00:00:00.000Z");
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].read.name, "srv-orphan/appdb");
    assert!(drafts[0].read.posture.get("readWarnings").is_some());
}

#[tokio::test]
async fn read_azure_data_security_covers_all_store_types_rbac_external_shares_errors_and_budget(
) -> TestResult {
    let sub = "11111111-2222-3333-4444-555555555555";
    let ext_sub = "99999999-8888-7777-6666-555555555555";
    let tenant_own = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let tenant_ext = "bbbbbbbb-cccc-dddd-eeee-ffffffffffff";
    let sa_id = format!("/subscriptions/{sub}/resourceGroups/rg1/providers/Microsoft.Storage/storageAccounts/acct01");
    let sql_srv_id =
        format!("/subscriptions/{sub}/resourceGroups/rg1/providers/Microsoft.Sql/servers/sqlsrv1");
    let sql_db_id = format!("{sql_srv_id}/databases/sales");
    let cosmos_id = format!("/subscriptions/{sub}/resourceGroups/rg1/providers/Microsoft.DocumentDB/databaseAccounts/cosmos01");
    let pg_id = format!("/subscriptions/{sub}/resourceGroups/rg1/providers/Microsoft.DBforPostgreSQL/flexibleServers/pg01");
    let mysql_id = format!("/subscriptions/{sub}/resourceGroups/rg1/providers/Microsoft.DBforMySQL/flexibleServers/mysql01");

    #[derive(Default)]
    struct AzMock {
        sub_empty: bool,
        rg_status: u16,
        detail_fail: bool,
        role_fail: bool,
    }
    let st = Arc::new(Mutex::new(AzMock {
        sub_empty: false,
        rg_status: 200,
        detail_fail: false,
        role_fail: false,
    }));

    let rg_rows = json!([
        {
            "id": sa_id,
            "name": "acct01",
            "type": "Microsoft.Storage/storageAccounts",
            "location": "eastus",
            "subscriptionId": sub,
            "tenantId": tenant_own,
            "kind": "StorageV2",
            "skuName": "Standard_RAGRS",
            "secondaryLocation": "westus",
            "publicNetworkAccess": "Enabled",
            "allowBlobPublicAccess": true,
            "allowSharedKeyAccess": true,
            "supportsHttpsTrafficOnly": true,
            "minimumTlsVersion": "TLS1_2",
            "networkAcls": {
                "defaultAction": "Allow",
                "resourceAccessRules": [
                    {"tenantId": tenant_ext, "resourceId": format!("/subscriptions/{sub}/foo")},
                    {"tenantId": tenant_own, "resourceId": format!("/subscriptions/{ext_sub}/bar")}
                ]
            },
            "privateEndpointConnections": [{
                "properties": {
                    "privateLinkServiceConnectionState": {"status": "Approved"},
                    "privateEndpoint": {"id": format!("/subscriptions/{ext_sub}/resourceGroups/rg/providers/Microsoft.Network/privateEndpoints/pe1")}
                }
            }]
        },
        {
            "id": sql_srv_id,
            "name": "sqlsrv1",
            "type": "Microsoft.Sql/servers",
            "location": "eastus",
            "subscriptionId": sub,
            "tenantId": tenant_own,
            "publicNetworkAccess": "Enabled",
            "minimalTlsVersion": "1.2",
            "administratorLogin": "sqladmin",
            "administrators": {
                "sid": "entra-admin-sid",
                "login": "admin@partner.onmicrosoft.com",
                "tenantId": tenant_ext,
                "principalType": "Group",
                "azureADOnlyAuthentication": false
            }
        },
        {
            "id": sql_db_id,
            "name": "sales",
            "type": "Microsoft.Sql/servers/databases",
            "location": "eastus",
            "subscriptionId": sub
        },
        {
            "id": cosmos_id,
            "name": "cosmos01",
            "type": "Microsoft.DocumentDB/databaseAccounts",
            "location": "East US",
            "subscriptionId": sub,
            "kind": "GlobalDocumentDB",
            "publicNetworkAccess": "Enabled",
            "backupPolicy": {"type": "Continuous", "continuousModeProperties": {"tier": "Continuous30Days"}},
            "locations": [{"locationName": "East US"}, {"locationName": "West US"}]
        },
        {
            "id": pg_id,
            "name": "pg01",
            "type": "Microsoft.DBforPostgreSQL/flexibleServers",
            "location": "eastus",
            "subscriptionId": sub,
            "serverPublicNetworkAccess": "Enabled",
            "administratorLogin": "pgadmin",
            "passwordAuth": "Enabled",
            "backupRetentionDays": 14
        },
        {
            "id": mysql_id,
            "name": "mysql01",
            "type": "Microsoft.DBforMySQL/flexibleServers",
            "location": "eastus",
            "subscriptionId": sub,
            "serverPublicNetworkAccess": "Enabled",
            "administratorLogin": "myadmin",
            "passwordAuth": "Enabled",
            "backupRetentionDays": 7
        }
    ]);

    let sub_c = sub.to_string();
    let sa_id_c = sa_id.clone();
    let cosmos_id_c = cosmos_id.clone();
    let app = Router::new()
        .route(
            "/azure-login/{tenant}/oauth2/v2.0/token",
            post(|| async { (StatusCode::OK, r#"{"access_token":"az-tok","expires_in":3600}"#) }),
        )
        .route(
            "/azure/subscriptions",
            get({
                let sub_c = sub_c.clone();
                move |State(st): State<Arc<Mutex<AzMock>>>| {
                    let sub_c = sub_c.clone();
                    async move {
                        let empty = st.lock().map(|g| g.sub_empty).unwrap_or(false);
                        let list = if empty {
                            json!([])
                        } else {
                            json!([
                                {"subscriptionId": sub_c, "displayName": "Prod", "state": "Enabled"},
                                {"subscriptionId": "00000000-0000-0000-0000-000000000000", "displayName": "Off", "state": "Disabled"}
                            ])
                        };
                        (StatusCode::OK, json!({"value": list}).to_string())
                    }
                }
            }),
        )
        .route(
            "/azure/providers/Microsoft.ResourceGraph/resources",
            post({
                let rg_rows = rg_rows.clone();
                move |State(st): State<Arc<Mutex<AzMock>>>| {
                    let rg_rows = rg_rows.clone();
                    async move {
                        let code = st.lock().map(|g| g.rg_status).unwrap_or(500);
                        if code != 200 {
                            return (
                                StatusCode::FORBIDDEN,
                                r#"{"error":{"code":"AuthorizationFailed","message":"no graph"}}"#,
                            )
                                .into_response();
                        }
                        (StatusCode::OK, json!({"data": rg_rows}).to_string()).into_response()
                    }
                }
            }),
        )
        .route(
            "/azure/subscriptions/{sub}/providers/Microsoft.Authorization/roleAssignments",
            get({
                let sa_id_c = sa_id_c.clone();
                let cosmos_id_c = cosmos_id_c.clone();
                move |Path(s): Path<String>, State(st): State<Arc<Mutex<AzMock>>>| {
                    let sa_id_c = sa_id_c.clone();
                    let cosmos_id_c = cosmos_id_c.clone();
                    async move {
                        if st.lock().map(|g| g.role_fail).unwrap_or(false) {
                            return (
                                StatusCode::FORBIDDEN,
                                r#"{"error":{"code":"AuthorizationFailed","message":"no rbac"}}"#,
                            )
                                .into_response();
                        }
                        (
                            StatusCode::OK,
                            json!({
                                "value": [
                                    {
                                        "properties": {
                                            "roleDefinitionId": "/providers/Microsoft.Authorization/roleDefinitions/2a2b9908-6ea1-4ae2-8e65-a410df84e7d1",
                                            "principalId": "p-foreign-group",
                                            "principalType": "ForeignGroup",
                                            "scope": format!("/subscriptions/{s}")
                                        }
                                    },
                                    {
                                        "properties": {
                                            "roleDefinitionId": "/providers/Microsoft.Authorization/roleDefinitions/c12c1c16-33a1-487b-954d-41c89c60f349",
                                            "principalId": "p-key-reader",
                                            "principalType": "User",
                                            "scope": sa_id_c
                                        }
                                    },
                                    {
                                        "properties": {
                                            "roleDefinitionId": "/providers/Microsoft.Authorization/roleDefinitions/ba92f5b4-2d11-453d-a403-e96b0029c9fe",
                                            "principalId": "p-container-writer",
                                            "principalType": "ServicePrincipal",
                                            "scope": format!("{sa_id_c}/blobServices/default/containers/c1")
                                        }
                                    },
                                    {
                                        "properties": {
                                            "roleDefinitionId": "/providers/Microsoft.Authorization/roleDefinitions/5bd9cd88-fe45-4216-938b-f97437e15450",
                                            "principalId": "p-cosmos-user",
                                            "principalType": "User",
                                            "scope": cosmos_id_c
                                        }
                                    }
                                ]
                            })
                            .to_string(),
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route(
            "/azure/{*rest}",
            get({
                let cosmos_id_c = cosmos_id_c.clone();
                move |Path(rest): Path<String>, State(st): State<Arc<Mutex<AzMock>>>| {
                    let cosmos_id_c = cosmos_id_c.clone();
                    async move {
                        if st.lock().map(|g| g.detail_fail).unwrap_or(false) {
                            return (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                r#"{"error":{"code":"InternalError","message":"arm boom"}}"#,
                            )
                                .into_response();
                        }
                        if rest.ends_with("/blobServices/default/containers") {
                            let containers: Vec<Value> = (1..=12)
                                .map(|i| json!({"name": format!("pub{i}"), "properties": {"publicAccess": "Blob"}}))
                                .collect();
                            return (StatusCode::OK, json!({"value": containers}).to_string()).into_response();
                        }
                        if rest.ends_with("/blobServices/default") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "properties": {
                                        "deleteRetentionPolicy": {"enabled": true},
                                        "containerDeleteRetentionPolicy": {"enabled": true},
                                        "isVersioningEnabled": true
                                    }
                                })
                                .to_string(),
                            )
                                .into_response();
                        }
                        if rest.ends_with("/transparentDataEncryption/current") {
                            return (StatusCode::OK, json!({"properties": {"state": "Enabled"}}).to_string()).into_response();
                        }
                        if rest.ends_with("/firewallRules") {
                            return (
                                StatusCode::OK,
                                json!({"value": [{"properties": {"startIpAddress": "0.0.0.0", "endIpAddress": "255.255.255.255"}}]}).to_string(),
                            )
                                .into_response();
                        }
                        if rest.ends_with("/sqlRoleAssignments") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [
                                        {"properties": {"roleDefinitionId": "/sqlRoleDefinitions/00000000-0000-0000-0000-000000000001", "principalId": "p-cosmos-user", "scope": format!("{cosmos_id_c}/dbs/app")}},
                                        {"properties": {"roleDefinitionId": "/sqlRoleDefinitions/custom-role-1", "principalId": "p-custom", "scope": cosmos_id_c}}
                                    ]
                                })
                                .to_string(),
                            )
                                .into_response();
                        }
                        (StatusCode::NOT_FOUND, "{}").into_response()
                    }
                }
            }),
        )
        .with_state(Arc::clone(&st));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Clouds::local(&format!("http://{addr}"), test_aws_keys())?;

    // Validation failures
    assert!(read_azure_data_security(
        &clouds,
        &conn_settings(json!({"tenantId":"bad"}), json!({})),
        AzureDataSecurityReadOptions {
            connected_subscription_ids: vec![],
            now: Utc::now(),
            budget: None
        }
    )
    .await
    .is_err());
    assert!(read_azure_data_security(
        &clouds,
        &conn_settings(
            json!({"tenantId":"contoso.onmicrosoft.com","clientId":"bad"}),
            json!({})
        ),
        AzureDataSecurityReadOptions {
            connected_subscription_ids: vec![],
            now: Utc::now(),
            budget: None
        }
    )
    .await
    .is_err());
    assert!(read_azure_data_security(
        &clouds,
        &conn_settings(
            json!({"tenantId":"contoso.onmicrosoft.com","clientId":sub}),
            json!({})
        ),
        AzureDataSecurityReadOptions {
            connected_subscription_ids: vec![],
            now: Utc::now(),
            budget: None
        }
    )
    .await
    .is_err());

    let settings = conn_settings(
        json!({"tenantId": "contoso.onmicrosoft.com", "clientId": sub}),
        json!({"clientSecret": "az-sec"}),
    );

    // 1. Full read discovering subscription, all 5 store types, RBAC, Cosmos roles, SQL Entra admin, external shares
    let res = read_azure_data_security(
        &clouds,
        &settings,
        AzureDataSecurityReadOptions {
            connected_subscription_ids: vec![sub.to_string()],
            now: Utc::now(),
            budget: None,
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(res.complete);
    assert_eq!(res.stores.len(), 5);
    let sa = res
        .stores
        .iter()
        .find(|s| s.name == "acct01")
        .ok_or("missing acct01")?;
    assert_eq!(sa.posture.get("publicRead"), Some(&json!(true)));
    assert_eq!(sa.posture.get("softDelete"), Some(&json!(true)));
    assert_eq!(sa.posture.get("versioning"), Some(&json!(true)));
    assert!(sa
        .posture
        .get("publicReason")
        .and_then(Value::as_str)
        .is_some_and(|r| r.contains("and 2 more")));
    assert!(sa
        .posture
        .get("sharedWithExternal")
        .and_then(Value::as_array)
        .is_some_and(|a| a.len() >= 3));
    let sqldb = res
        .stores
        .iter()
        .find(|s| s.name == "sqlsrv1/sales")
        .ok_or("missing sql")?;
    assert_eq!(sqldb.posture.get("encryptedAtRest"), Some(&json!(true)));
    assert_eq!(sqldb.posture.get("openToAllAddresses"), Some(&json!(true)));
    assert!(sqldb.access.len() >= 2);
    let cosmos = res
        .stores
        .iter()
        .find(|s| s.name == "cosmos01")
        .ok_or("missing cosmos")?;
    assert!(cosmos.access.len() >= 3);

    // 2. Detail & RBAC failures record warnings cleanly
    {
        let mut g = st.lock().map_err(|_| "lock")?;
        g.detail_fail = true;
        g.role_fail = true;
    }
    let res_warn = read_azure_data_security(
        &clouds,
        &settings,
        AzureDataSecurityReadOptions {
            connected_subscription_ids: vec![],
            now: Utc::now(),
            budget: None,
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(!res_warn.warnings.is_empty());
    assert!(res_warn
        .stores
        .iter()
        .any(|s| s.posture.get("readWarnings").is_some()));
    let sa = res_warn
        .stores
        .iter()
        .find(|s| s.name == "acct01")
        .ok_or("missing acct01")?;
    assert_eq!(sa.posture.get("publicRead"), Some(&Value::Null));
    assert_eq!(
        sa.unread_access.granted_via,
        ["Anonymous access: ", "Role assignment: "]
    );

    // 3. Resource Graph 403 -> early incomplete return with warning
    {
        let mut g = st.lock().map_err(|_| "lock")?;
        g.rg_status = 403;
    }
    let res_rg_fail = read_azure_data_security(
        &clouds,
        &settings,
        AzureDataSecurityReadOptions {
            connected_subscription_ids: vec![],
            now: Utc::now(),
            budget: None,
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(!res_rg_fail.complete);
    assert!(res_rg_fail.stores.is_empty());

    // 4. Empty subscriptions -> warning
    {
        let mut g = st.lock().map_err(|_| "lock")?;
        g.sub_empty = true;
        g.rg_status = 200;
    }
    let res_empty = read_azure_data_security(
        &clouds,
        &settings,
        AzureDataSecurityReadOptions {
            connected_subscription_ids: vec![],
            now: Utc::now(),
            budget: None,
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(!res_empty.complete);
    assert!(res_empty
        .warnings
        .iter()
        .any(|w| w.contains("Monitoring Reader")));

    // 5. Budget exhausted before Resource Graph
    let zero_budget = ReadBudget::new(0, Duration::from_secs(60));
    let configured = conn_settings(
        json!({"tenantId": "contoso.onmicrosoft.com", "clientId": sub, "subscriptionIds": sub}),
        json!({"clientSecret": "az-sec"}),
    );
    let res_budget = read_azure_data_security(
        &clouds,
        &configured,
        AzureDataSecurityReadOptions {
            connected_subscription_ids: vec![],
            now: Utc::now(),
            budget: Some(&zero_budget),
        },
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(!res_budget.complete);
    assert!(res_budget
        .warnings
        .iter()
        .any(|w| w.contains("reached its limit")));

    server.abort();
    Ok(())
}

/// Azure answers for the subscriptions the app may read and does not say that one is missing
/// (#18820): the read names it, and counts as partial.
#[tokio::test]
async fn a_named_subscription_the_app_may_not_read_makes_the_read_partial() -> TestResult {
    const READABLE: &str = "aaaaaaaa-1111-2222-3333-444444444444";
    const NOT_READABLE: &str = "bbbbbbbb-1111-2222-3333-444444444444";
    let lists = Arc::new(AtomicBool::new(true));
    let asked: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route(
            "/azure-login/{tenant}/oauth2/v2.0/token",
            post(|| async {
                (
                    StatusCode::OK,
                    r#"{"access_token":"az-tok","expires_in":3600}"#,
                )
            }),
        )
        .route(
            "/azure/subscriptions",
            get({
                let lists = Arc::clone(&lists);
                move || async move {
                    if !lists.load(Ordering::Relaxed) {
                        return (StatusCode::BAD_REQUEST, "{}".to_string());
                    }
                    let list = json!([
                        {"subscriptionId": READABLE, "displayName": "Web", "state": "Enabled"}
                    ]);
                    (StatusCode::OK, json!({ "value": list }).to_string())
                }
            }),
        )
        .route(
            "/azure/subscriptions/{subscription}/providers/Microsoft.Authorization/roleAssignments",
            get(|| async { (StatusCode::OK, r#"{"value":[]}"#) }),
        )
        .route(
            "/azure/providers/Microsoft.ResourceGraph/resources",
            post({
                let asked = Arc::clone(&asked);
                move |body: String| async move {
                    let body = serde_json::from_str::<Value>(&body).unwrap_or_default();
                    if let Ok(mut asked) = asked.lock() {
                        asked.push(body["subscriptions"].clone());
                    }
                    (StatusCode::OK, json!({ "data": [] }).to_string())
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Clouds::local(&format!("http://{address}"), test_aws_keys())?;
    let read = |named: Value| {
        let settings = conn_settings(
            json!({"tenantId": "contoso.onmicrosoft.com", "clientId": READABLE, "subscriptionIds": named}),
            json!({"clientSecret": "az-sec"}),
        );
        let clouds = &clouds;
        async move {
            read_azure_data_security(
                clouds,
                &settings,
                AzureDataSecurityReadOptions {
                    connected_subscription_ids: vec![],
                    now: Utc::now(),
                    budget: None,
                },
            )
            .await
            .map_err(|error| error.message)
        }
    };

    let partial = read(json!([READABLE, NOT_READABLE])).await?;
    assert!(!partial.complete);
    assert_eq!(partial.warnings.len(), 1, "{:?}", partial.warnings);
    assert!(partial.warnings[0].contains(NOT_READABLE));
    assert!(partial.warnings[0].contains("Monitoring Reader"));

    let whole = read(json!([READABLE])).await?;
    assert!(whole.complete, "{:?}", whole.warnings);
    assert!(whole.warnings.is_empty(), "{:?}", whole.warnings);

    // The list cannot be read: both are asked for, and the read is not a whole one.
    lists.store(false, Ordering::Relaxed);
    let unsure = read(json!([READABLE, NOT_READABLE])).await?;
    assert!(!unsure.complete);
    assert!(!unsure.warnings.is_empty());

    server.abort();
    let asked = asked.lock().map_err(|_| "lock")?.clone();
    assert_eq!(
        asked,
        vec![
            json!([READABLE]),
            json!([READABLE]),
            json!([READABLE, NOT_READABLE]),
        ]
    );
    Ok(())
}

/// REGRESSION (#21771): An Azure SQL database with a space in its name ("dw 1") must be accepted
/// by `ArmClient::management_url` so its transparentDataEncryption posture is read without warning.
#[test]
fn arm_client_accepts_azure_sql_database_with_space_in_name(
) -> Result<(), Box<dyn std::error::Error>> {
    let clouds = Clouds::local("http://127.0.0.1:1", test_aws_keys())?;
    let budget = ReadBudget::new(10, Duration::from_secs(10));
    let client = ArmClient {
        clouds: &clouds,
        management: "https://management.azure.com".into(),
        token: "tok".into(),
        secret: "sec".into(),
        budget: &budget,
    };
    let db_id = "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourceGroups/rg/providers/Microsoft.Sql/servers/srv/databases/dw 1";
    let url = client
        .management_url(db_id, "/transparentDataEncryption/current", "2023-08-01")
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(
        url,
        format!("https://management.azure.com{db_id}/transparentDataEncryption/current?api-version=2023-08-01")
    );
    assert!(client
        .management_url(
            "/subscriptions/sub/resourceGroups/rg/providers/Microsoft.Sql/servers/srv/databases/bad?x=1",
            "/transparentDataEncryption/current",
            "2023-08-01"
        )
        .is_err());
    Ok(())
}
