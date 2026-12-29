//! Regression tests for Epic #14394 Issue #14423 Findings 2 & 3:
//! - `NetworkDeviceMonitorTemplateUtil` rebinding and multi-device conflict refusal
//! - `DeviceMonitorTemplateUtil.keepTargetAddress` for address (Ping/IP/Port/NTP) and URL
//!   (Website/API/SSL Certificate) monitors including IPv6 and `{{monitorSecrets.*}}`
//! - `MonitorTemplateCustomFieldUtil` non-blank overlay preserving per-monitor values + `false`/`0`
//! - `MonitorCriteriaClear` and `MonitorAutoResolveTemplates` (`of_criteria_removed` & `of_templates_removed`)

use ou_domain_core::monitor_lifecycle::{
    apply_template_fields_to_monitor_with_provenance, auto_resolve_templates_of_criteria_removed,
    auto_resolve_templates_of_templates_removed, build_device_url,
    build_synced_network_device_monitor_steps, clear_monitor_criteria,
    criteria_replaced_root_cause, has_monitor_criteria, keep_device_target_address,
    overlay_template_custom_fields, rebind_network_device_monitor_steps, CriteriaReplacedBecause,
};
use ou_domain_core::state::{MonitorRecord, MonitorTemplateRecord};
use ou_markdown::MarkdownText;
use serde_json::json;

#[test]
fn network_device_template_sync_preserves_each_monitors_device_binding() {
    let tpl_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                {
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-1",
                        "networkDeviceMonitor": {
                            "networkDeviceId": "template-placeholder-device",
                            "oid": "1.3.6.1.2.1.1.3.0"
                        }
                    }
                }
            ]
        }
    });
    let mon_a_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                {
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-1",
                        "networkDeviceMonitor": {
                            "networkDeviceId": "router-nyc-1",
                            "oid": "1.3.6.1.2.1.1.1.0"
                        }
                    }
                }
            ]
        }
    });

    // Rebind using monitor's current steps when no provenance id is given.
    let synced =
        build_synced_network_device_monitor_steps(Some(&tpl_steps), Some(&mon_a_steps), None);
    assert!(synced.is_ok());
    let synced = synced.unwrap_or_default();
    assert_eq!(
        synced["value"]["monitorStepsInstanceArray"][0]["value"]["networkDeviceMonitor"]
            ["networkDeviceId"],
        "router-nyc-1"
    );
    assert_eq!(
        synced["value"]["monitorStepsInstanceArray"][0]["value"]["networkDeviceMonitor"]["oid"],
        "1.3.6.1.2.1.1.3.0"
    );

    // Rejects monitor referencing two distinct devices rather than silently retargeting.
    let conflicting = json!({
        "monitorStepsInstanceArray": [
            { "id": "s1", "networkDeviceMonitor": { "networkDeviceId": "dev-a" } },
            { "id": "s2", "networkDeviceMonitor": { "networkDeviceId": "dev-b" } }
        ]
    });
    assert!(
        build_synced_network_device_monitor_steps(Some(&tpl_steps), Some(&conflicting), None)
            .is_err()
    );

    // Rebind with explicit provenance id succeeds even if current monitor steps were cleared.
    let rebound = rebind_network_device_monitor_steps(Some(&tpl_steps), "switch-lon-7");
    assert!(rebound.is_ok());
    assert_eq!(
        rebound.unwrap_or_default()["value"]["monitorStepsInstanceArray"][0]["value"]
            ["networkDeviceMonitor"]["networkDeviceId"],
        "switch-lon-7"
    );
}

#[test]
fn device_target_template_sync_preserves_address_and_url_host_including_ipv6_and_secrets() {
    // 1. Website monitor with secret query param & IPv6 device host.
    let url = build_device_url(
        "https://device:8443/status?token={{monitorSecrets.ApiKey}}",
        "2001:db8::5",
    );
    assert_eq!(
        url.ok().as_deref(),
        Some("https://[2001:db8::5]:8443/status?token={{monitorSecrets.ApiKey}}")
    );

    // 2. Variable host in template URL is refused.
    assert!(build_device_url("https://{{monitorSecrets.host}}/health", "10.0.0.1").is_err());

    // 3. Website monitor sync keeps monitor's device host while updating scheme, port, path.
    let tpl_web = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": { "_type": "URL", "value": "https://placeholder:8443/v2/health?key={{monitorSecrets.Key}}" }
        }]
    });
    let mon_web = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": { "_type": "URL", "value": "http://10.20.30.40/old" }
        }]
    });
    let synced_web = keep_device_target_address(Some(&tpl_web), Some(&mon_web), Some("Website"));
    assert!(synced_web.is_ok());
    assert_eq!(
        synced_web.unwrap_or_default()["monitorStepsInstanceArray"][0]["monitorDestination"]
            ["value"],
        "https://10.20.30.40:8443/v2/health?key={{monitorSecrets.Key}}"
    );

    // 4. Ping monitor sync keeps monitor's device IP/hostname destination.
    let tpl_ping = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": { "_type": "IP", "value": "192.0.2.1" },
            "requestTimeoutInMs": 5000
        }]
    });
    let mon_ping = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": { "_type": "IP", "value": "10.99.0.12" },
            "requestTimeoutInMs": 1000
        }]
    });
    let synced_ping = keep_device_target_address(Some(&tpl_ping), Some(&mon_ping), Some("Ping"));
    assert!(synced_ping.is_ok());
    let synced_ping = synced_ping.unwrap_or_default();
    assert_eq!(
        synced_ping["monitorStepsInstanceArray"][0]["monitorDestination"]["value"],
        "10.99.0.12"
    );
    assert_eq!(
        synced_ping["monitorStepsInstanceArray"][0]["requestTimeoutInMs"],
        5000
    );
}

#[test]
fn custom_fields_overlay_keeps_monitor_values_on_blank_template_fields_and_preserves_false_and_zero(
) {
    let monitor_cf = json!({
        "configurationItem": "CI-9001",
        "vendor": "LegacyVendor",
        "tier": 1,
        "monitored": true
    });
    let template_cf = json!({
        "configurationItem": "   ",
        "vendor": "Juniper",
        "emptyTags": [],
        "untouched": null,
        "tier": 0,
        "monitored": false
    });

    let merged = overlay_template_custom_fields(Some(&monitor_cf), Some(&template_cf));
    assert_eq!(
        merged,
        Some(json!({
            "configurationItem": "CI-9001",
            "vendor": "Juniper",
            "tier": 0,
            "monitored": false
        }))
    );

    // End-to-end via apply_template_fields_to_monitor_with_provenance.
    let template = MonitorTemplateRecord {
        id: "tpl-1".to_string(),
        project_id: "proj-1".to_string(),
        name: "Core Switches".to_string(),
        monitor_type: "Ping".to_string(),
        monitor_steps: Some(json!({
            "monitorStepsInstanceArray": [{
                "id": "s1",
                "monitorDestination": "192.0.2.1",
                "retryCount": 3
            }]
        })),
        custom_fields: Some(template_cf),
        ..MonitorTemplateRecord::default()
    };
    let mut monitor = MonitorRecord {
        id: "mon-1".to_string(),
        project_id: "proj-1".to_string(),
        name: "sw-01".to_string(),
        monitor_type: "Ping".to_string(),
        monitor_steps: Some(json!({
            "monitorStepsInstanceArray": [{
                "id": "s1",
                "monitorDestination": "10.5.5.5",
                "retryCount": 1
            }]
        })),
        custom_fields: Some(monitor_cf),
        ..MonitorRecord::default()
    };
    let fields = vec!["monitorSteps".to_string(), "customFields".to_string()];
    assert!(apply_template_fields_to_monitor_with_provenance(
        &template,
        &mut monitor,
        &fields,
        Some("dev-uuid-1")
    )
    .is_ok());

    let steps = monitor.monitor_steps.unwrap_or_default();
    assert_eq!(
        steps["monitorStepsInstanceArray"][0]["monitorDestination"],
        "10.5.5.5"
    );
    assert_eq!(steps["monitorStepsInstanceArray"][0]["retryCount"], 3);
    let cf = monitor.custom_fields.unwrap_or_default();
    assert_eq!(cf["configurationItem"], "CI-9001");
    assert_eq!(cf["vendor"], "Juniper");
    assert_eq!(cf["tier"], 0);
    assert_eq!(cf["monitored"], false);
}

#[test]
fn criteria_clear_and_auto_resolve_diff_identify_removed_criteria_and_removed_templates() {
    let before = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": "https://app.example.com",
            "monitorCriteria": {
                "monitorCriteriaInstanceArray": [
                    {
                        "id": "crit-removed",
                        "incidents": [
                            { "id": "inc-auto", "autoResolveIncident": true },
                            { "id": "inc-manual", "autoResolveIncident": false }
                        ],
                        "alerts": [
                            { "id": "alert-auto", "autoResolveAlert": true }
                        ]
                    },
                    {
                        "id": "crit-kept",
                        "incidents": [
                            { "id": "inc-kept-stay", "autoResolveIncident": true },
                            { "id": "inc-kept-removed", "autoResolveIncident": true }
                        ],
                        "alerts": [
                            { "id": "alert-kept-removed", "autoResolveAlert": true }
                        ]
                    }
                ]
            }
        }]
    });
    let after = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": "https://app.example.com",
            "monitorCriteria": {
                "monitorCriteriaInstanceArray": [
                    {
                        "id": "crit-kept",
                        "incidents": [
                            { "id": "inc-kept-stay", "autoResolveIncident": true }
                        ],
                        "alerts": []
                    }
                ]
            }
        }]
    });

    assert!(has_monitor_criteria(Some(&before)));
    let cleared = clear_monitor_criteria(&before);
    assert!(!has_monitor_criteria(Some(&cleared)));
    assert_eq!(
        cleared["monitorStepsInstanceArray"][0]["monitorDestination"],
        "https://app.example.com"
    );

    let removed_crit = auto_resolve_templates_of_criteria_removed(Some(&before), Some(&after));
    assert!(removed_crit.matches_incident(Some("crit-removed"), Some("inc-auto")));
    assert!(!removed_crit.matches_incident(Some("crit-removed"), Some("inc-manual")));
    assert!(!removed_crit.matches_incident(Some("crit-kept"), Some("inc-kept-removed")));
    assert!(removed_crit.matches_alert(Some("crit-removed")));

    let removed_tpl = auto_resolve_templates_of_templates_removed(Some(&before), Some(&after));
    assert!(removed_tpl.matches_incident(Some("crit-kept"), Some("inc-kept-removed")));
    assert!(!removed_tpl.matches_incident(Some("crit-kept"), Some("inc-kept-stay")));
    assert!(removed_tpl.matches_alert(Some("crit-kept")));

    let msg = criteria_replaced_root_cause(
        true,
        CriteriaReplacedBecause::SyncedFromTemplate,
        "Edge Router",
        "Router Standard",
        false,
        &MarkdownText::default(),
    );
    assert!(msg.contains("Edge Router"));
    assert!(msg.contains("Router Standard"));
    // Names stay what they are, whatever Markdown would read in them.
    let because = CriteriaReplacedBecause::LinkedToTemplate;
    let (monitor, template) = (
        "*Edge* _1_",
        "[Std](https://e.test) ![x](https://e.test/x.png)",
    );
    let nobody = MarkdownText::default();
    let said = criteria_replaced_root_cause(false, because, monitor, template, false, &nobody);
    let named = r"The monitor **\*Edge\* \_1\_** was linked to the template **\[Std\](https://e.test) !\[x\](https://e.test/x.png)**";
    assert!(said.starts_with(named), "{said}");
}
