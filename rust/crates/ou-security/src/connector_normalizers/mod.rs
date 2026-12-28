//! What connected security products say, as the security events OneUptime keeps
//! (`packages/Common/Utils/SecurityEvent/Connectors/*Normalizer.ts`): one module per product, each
//! making a [`NormalizedEvent`](crate::normalized_event::NormalizedEvent) of one of its records.
//!
//! Pure: no database, no network. The clients that read the products are `ou-security-connectors`.
//!
//! An event's vendor and product are the names the product's connection stores its events under
//! (`SecurityEventConnectorCatalog`): they are what the check for records stored before asks for,
//! so a test there holds each module's to the catalog's.

pub mod aws_security_hub;
pub mod cloudflare;
pub mod crowdsec;
pub mod crowdsec_hub;
pub mod crowdsec_scenarios;
pub mod crowdstrike_falcon;
pub mod elastic_security;
pub mod generic;
pub mod google_secops;
pub mod google_workspace;
pub mod microsoft_365_audit;
pub mod microsoft_defender_xdr;
pub mod microsoft_entra_id;
pub mod microsoft_sentinel;
pub mod neuvector;
pub mod ocsf;
pub mod okta;
pub mod splunk;
pub mod udm;

use crate::log_parsers::ocsf::{ocsf_category_for_class_uid, OcsfSeverity};
use crate::normalized_event::NormalizedEvent;

/// OCSF Detection Finding: what a product's own detection is.
pub const DETECTION_FINDING: (i32, &str) = (2004, "Detection Finding");

/// An event of `class`, with its category and severity and the rest to fill in.
pub(crate) fn event_of(class: (i32, &str), severity: OcsfSeverity) -> NormalizedEvent {
    let (category_uid, category_name) = ocsf_category_for_class_uid(class.0);

    NormalizedEvent {
        category_uid,
        category_name: category_name.to_owned(),
        class_uid: class.0,
        class_name: class.1.to_owned(),
        severity_id: severity.id(),
        severity_name: severity.as_str().to_owned(),
        ..NormalizedEvent::default()
    }
}

/// The first of `values` that says something, as JavaScript's `a || b || c` picks one.
pub(crate) fn first_said<const N: usize>(values: [String; N]) -> String {
    values
        .into_iter()
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}
