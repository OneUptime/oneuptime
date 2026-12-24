//! What OneUptime keeps of a text that a configuration writes, for the columns it keeps in a
//! spelling of their own. The Terraform provider's tests read the same list
//! (`Scripts/TerraformProvider/StaticFiles/spelling_test.go`): what is kept is no change of what
//! was written, and an apply that takes it for one fails.

use super::openstack_settings::normalize_auth_url;
use super::vmware_connection_tests::normalize_vcenter_address;
use ou_db_pg::typed_values::{email, phone, url_from_string};
use ou_model_hooks::resource_defaults::{
    normalize_and_validate_subdomain, subscriber_phone, CustomDomainTableKind,
};
use ou_model_hooks::service_ai_note::read_note;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

const LIST: &str = include_str!(
    "../../../../../Scripts/TerraformProvider/StaticFiles/testdata/kept_spellings.json"
);

#[derive(Deserialize)]
struct KeptSpellings {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    /// The Terraform resource and its attribute: `oneuptime_service.runbook_url`.
    attribute: String,
    written: String,
    kept: String,
}

fn subdomain(written: &str, kind: CustomDomainTableKind) -> Result<String, String> {
    normalize_and_validate_subdomain(Some(written), kind).map_err(|refusal| refusal.to_string())
}

/// What the column behind an attribute keeps of a text.
fn kept(attribute: &str, written: &str) -> Result<String, String> {
    match attribute {
        "oneuptime_openstack_cloud.auth_url" => normalize_auth_url(written)
            .map(|address| address.url)
            .map_err(str::to_string),
        "oneuptime_vcenter.vcenter_url" => normalize_vcenter_address(written)
            .map(|address| address.url)
            .map_err(str::to_string),
        "oneuptime_status_page_domain.subdomain" => {
            subdomain(written, CustomDomainTableKind::StatusPage)
        }
        "oneuptime_dashboard_domain.subdomain" => {
            subdomain(written, CustomDomainTableKind::Dashboard)
        }
        "oneuptime_form_domain.subdomain" => subdomain(written, CustomDomainTableKind::Form),
        "oneuptime_status_page_header_link.link"
        | "oneuptime_status_page_footer_link.link"
        | "oneuptime_service.runbook_url"
        | "oneuptime_service.repository_url" => url_from_string(written),
        "oneuptime_status_page_subscriber.subscriber_email"
        | "oneuptime_status_page_private_user.email"
        | "oneuptime_dashboard_private_user.email"
        | "oneuptime_form_private_user.email"
        | "oneuptime_smtp_config.from_email" => email(written),
        "oneuptime_status_page_subscriber.subscriber_phone" => {
            subscriber_phone(written).ok_or_else(|| "no phone number".to_string())
        }
        "oneuptime_call_and_sms_config.twilio_primary_phone_number" => phone(written),
        "oneuptime_status_page_header_link.status_page_id" => Uuid::parse_str(written)
            .map(|id| id.to_string())
            .map_err(|refusal| refusal.to_string()),
        "oneuptime_service_ai_note.note" => {
            read_note(Some(&json!(written))).map_err(|refusal| refusal.to_string())
        }
        _ => Err("name what keeps this attribute here".to_string()),
    }
}

#[test]
fn the_terraform_provider_knows_what_is_kept_of_a_text() -> Result<(), serde_json::Error> {
    let list: KeptSpellings = serde_json::from_str(LIST)?;
    assert!(list.cases.len() >= 30, "the list lost its cases");
    for case in &list.cases {
        assert_eq!(
            kept(&case.attribute, &case.written).as_ref(),
            Ok(&case.kept),
            "{} written as {:?}",
            case.attribute,
            case.written
        );
        // What the documentation tells to write with an older provider: the text as it is kept.
        assert_eq!(
            kept(&case.attribute, &case.kept).as_ref(),
            Ok(&case.kept),
            "{} written as it is kept",
            case.attribute
        );
    }
    Ok(())
}
