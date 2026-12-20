use super::posture::*;
use super::*;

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
    assert_eq!(
        describe_scope("/subscriptions/sub-1/resourceGroups/rg-data"),
        "resource group rg-data"
    );
}
