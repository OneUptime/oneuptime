use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn api_steps_wire(
    step_id: &str,
    url: &str,
    headers: Option<Value>,
    timeout_ms: i64,
    criteria_desc: &str,
    do_not_sync: Option<Value>,
) -> Value {
    let mut step_val = json!({
        "id": step_id,
        "monitorDestination": { "_type": "URL", "value": url },
        "requestType": "GET",
        "requestBody": "template-body",
        "requestBodyFormat": "JSON",
        "requestTimeoutInMs": timeout_ms,
        "retryCount": 0,
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": { "id": "crit-1", "description": criteria_desc }
                }]
            }
        }
    });
    if let Some(obj) = step_val.as_object_mut() {
        if let Some(h) = headers {
            obj.insert("requestHeaders".to_string(), h);
        }
        if let Some(ex) = do_not_sync {
            obj.insert("doNotSyncFields".to_string(), ex);
        }
    }
    json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": "status-1",
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": step_val
            }]
        }
    })
}

#[test]
fn build_synced_monitor_steps_preserves_destination_and_headers_on_single_step_fallback(
) -> TestResult {
    let template_steps = api_steps_wire(
        "tpl-step-1",
        "https://template-default.example.com",
        Some(json!({ "X-Environment": "template-default" })),
        17000,
        "Criteria for template-default",
        Some(json!(["monitorDestination", "requestHeaders"])),
    );
    let prod_steps = api_steps_wire(
        "prod-step-1",
        "https://production-api.example.com",
        Some(json!({ "X-Environment": "production-api" })),
        5000,
        "Criteria for production-api",
        None,
    );

    let synced = build_synced_monitor_steps(Some(&template_steps), Some(&prod_steps), "API")?;
    let step = &synced["value"]["monitorStepsInstanceArray"][0]["value"];
    assert_eq!(
        step["monitorDestination"]["value"],
        "https://production-api.example.com"
    );
    assert_eq!(
        step["requestHeaders"],
        json!({ "X-Environment": "production-api" })
    );
    assert_eq!(step["requestTimeoutInMs"], 17000);
    assert_eq!(
        step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"]["description"],
        "Criteria for template-default"
    );
    assert!(step.get("doNotSyncFields").is_none());
    Ok(())
}

#[test]
fn build_synced_monitor_steps_preserves_empty_headers_and_absent_properties() -> TestResult {
    let template_steps = api_steps_wire(
        "tpl-step",
        "https://template.example.com",
        Some(json!({ "Authorization": "secret" })),
        17000,
        "shared",
        Some(json!(["requestHeaders", "requestBody"])),
    );
    let mut current_steps = api_steps_wire(
        "mon-step",
        "https://prod.example.com",
        Some(json!({})),
        5000,
        "old",
        None,
    );
    if let Some(obj) =
        current_steps["value"]["monitorStepsInstanceArray"][0]["value"].as_object_mut()
    {
        obj.remove("requestBody");
        obj.remove("requestBodyFormat");
    }

    let synced = build_synced_monitor_steps(Some(&template_steps), Some(&current_steps), "API")?;
    let step = &synced["value"]["monitorStepsInstanceArray"][0]["value"];
    assert_eq!(step["requestHeaders"], json!({}));
    assert!(step.get("requestBody").is_none());
    assert!(step.get("requestBodyFormat").is_none());
    assert_eq!(
        step["monitorDestination"]["value"],
        "https://template.example.com"
    );
    Ok(())
}

#[test]
fn build_synced_monitor_steps_matches_reordered_multi_steps_by_id() -> TestResult {
    let template = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                {
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-a",
                        "requestHeaders": { "Authorization": "tpl-a" },
                        "doNotSyncFields": ["requestHeaders"]
                    }
                },
                {
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-b",
                        "monitorDestination": { "_type": "URL", "value": "https://tpl-b.example.com" },
                        "doNotSyncFields": ["monitorDestination"]
                    }
                }
            ]
        }
    });
    let current = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                {
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-b",
                        "monitorDestination": { "_type": "URL", "value": "https://prod-b.example.com" }
                    }
                },
                {
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-a",
                        "requestHeaders": { "Authorization": "prod-a" }
                    }
                }
            ]
        }
    });

    let synced = build_synced_monitor_steps(Some(&template), Some(&current), "API")?;
    let arr = &synced["value"]["monitorStepsInstanceArray"];
    assert_eq!(
        arr[0]["value"]["requestHeaders"],
        json!({ "Authorization": "prod-a" })
    );
    assert_eq!(
        arr[1]["value"]["monitorDestination"]["value"],
        "https://prod-b.example.com"
    );
    Ok(())
}

#[test]
fn build_synced_monitor_steps_preserves_nested_compound_paths() -> TestResult {
    let template = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "dns-1",
                    "doNotSyncFields": ["dnsMonitor.queryName", "dnsMonitor.resolver"],
                    "dnsMonitor": {
                        "queryName": "tpl.example.com",
                        "hostname": "1.1.1.1",
                        "port": 53,
                        "timeout": 9000
                    }
                }
            }]
        }
    });
    let current = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "dns-cur",
                    "dnsMonitor": {
                        "queryName": "prod.example.com",
                        "hostname": "192.0.2.53",
                        "port": 5353,
                        "timeout": 1000
                    }
                }
            }]
        }
    });

    let synced = build_synced_monitor_steps(Some(&template), Some(&current), "DNS")?;
    let dns = &synced["value"]["monitorStepsInstanceArray"][0]["value"]["dnsMonitor"];
    assert_eq!(dns["queryName"], "prod.example.com");
    assert_eq!(dns["hostname"], "192.0.2.53");
    assert_eq!(dns["port"], 5353);
    assert_eq!(dns["timeout"], 9000);
    Ok(())
}

/// #14359: whether a directory is asked for an answer belongs to the port.
#[test]
fn a_monitor_that_keeps_its_port_keeps_whether_a_directory_is_asked_there() -> TestResult {
    let step = |port: u16, asks: Option<bool>, kept: Option<Value>| {
        let mut step = json!({ "id": "step-1", "monitorDestinationPort": port });
        if let Some(asks) = asks {
            step["requireLdapAnswer"] = json!(asks);
        }
        if let Some(kept) = kept {
            step["doNotSyncFields"] = kept;
        }
        json!({ "monitorStepsInstanceArray": [step] })
    };
    let kept = || Some(json!(["monitorDestinationPort"]));
    for (of_template, of_monitor) in [(Some(true), None), (None, Some(true))] {
        let own = step(8443, of_monitor, None);
        let template = step(389, of_template, kept());
        let synced = build_synced_monitor_steps(Some(&template), Some(&own), "Port")?;
        assert_eq!(synced, own);
        // Every other monitor asks what the template asks.
        let template = step(389, of_template, None);
        let synced = build_synced_monitor_steps(Some(&template), Some(&own), "Port")?;
        assert_eq!(synced, template);
    }
    Ok(())
}

#[test]
fn build_synced_monitor_steps_rejects_unmatched_and_unsupported_fields() {
    let multi_template = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                { "_type": "MonitorStep", "value": { "id": "a", "doNotSyncFields": ["requestHeaders"] } },
                { "_type": "MonitorStep", "value": { "id": "b" } }
            ]
        }
    });
    let unmatched_current = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                { "_type": "MonitorStep", "value": { "id": "x" } },
                { "_type": "MonitorStep", "value": { "id": "y" } }
            ]
        }
    });
    assert!(matches!(
        build_synced_monitor_steps(Some(&multi_template), Some(&unmatched_current), "API"),
        Err(DomainError::BadData(msg)) if msg.contains("cannot be matched")
    ));

    let bad_field_steps = api_steps_wire(
        "step-1",
        "https://tpl.example.com",
        None,
        5000,
        "c",
        Some(json!(["monitorCriteria"])),
    );
    assert!(matches!(
        validate_monitor_steps_sync_fields(Some(&bad_field_steps), Some("API")),
        Err(DomainError::BadData(msg)) if msg.contains("Unsupported do not sync field")
    ));

    let wrong_type_steps = api_steps_wire(
        "step-1",
        "https://tpl.example.com",
        None,
        5000,
        "c",
        Some(json!(["databaseMonitor.connection"])),
    );
    assert!(matches!(
        validate_monitor_steps_sync_fields(Some(&wrong_type_steps), Some("API")),
        Err(DomainError::BadData(msg)) if msg.contains("Unsupported do not sync field")
    ));
}

#[test]
fn apply_template_fields_to_monitor_uses_build_synced_monitor_steps() -> TestResult {
    let template = MonitorTemplateRecord {
        id: "tpl-1".to_string(),
        project_id: "proj-1".to_string(),
        name: "API template".to_string(),
        monitor_type: "API".to_string(),
        monitor_steps: Some(api_steps_wire(
            "tpl-step",
            "https://template.example.com",
            Some(json!({ "X-Env": "template" })),
            17000,
            "Updated criteria",
            Some(json!(["monitorDestination", "requestHeaders"])),
        )),
        monitoring_interval: Some("*/10 * * * *".to_string()),
        ..MonitorTemplateRecord::default()
    };
    let mut monitor = MonitorRecord {
        id: "mon-1".to_string(),
        project_id: "proj-1".to_string(),
        name: "Prod API".to_string(),
        monitor_type: "API".to_string(),
        monitor_steps: Some(api_steps_wire(
            "mon-step",
            "https://prod.example.com",
            Some(json!({ "X-Env": "prod" })),
            5000,
            "Old criteria",
            None,
        )),
        monitoring_interval: Some("*/5 * * * *".to_string()),
        ..MonitorRecord::default()
    };

    apply_template_fields_to_monitor(&template, &mut monitor, &["monitorSteps".to_string()])?;
    let step = &monitor.monitor_steps.as_ref().ok_or("missing steps")?["value"]
        ["monitorStepsInstanceArray"][0]["value"];
    assert_eq!(
        step["monitorDestination"]["value"],
        "https://prod.example.com"
    );
    assert_eq!(step["requestHeaders"], json!({ "X-Env": "prod" }));
    assert_eq!(step["requestTimeoutInMs"], 17000);
    assert_eq!(monitor.monitoring_interval.as_deref(), Some("*/5 * * * *"));
    assert!(step.get("doNotSyncFields").is_none());
    Ok(())
}
