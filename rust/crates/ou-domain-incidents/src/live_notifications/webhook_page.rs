//! What a person's own webhook receives of a page (Node's
//! `UserNotificationRuleService.dispatchWebhook`, and for a test page
//! `OnCallTestPageDelivery.getWebhookPayload`), as the docs of the notification methods show it.

use super::{LoadedPageRow, PageContent};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_runtime::app_metrics::notification::TriggerType;
use serde_json::{json, Map, Value};

/// Where the person opens and answers the page, which the body carries besides what is documented.
#[derive(Debug, Clone, Copy)]
pub(super) struct PageLinks<'a> {
    pub(super) view: &'a str,
    pub(super) acknowledge: &'a str,
    pub(super) escalate: &'a str,
}

/// The event `page` is sent as, in its body and in its `X-OneUptime-Event` header. A test page is
/// sent as **Send Test** is, so an endpoint that is ready for the one is ready for the other.
pub(super) fn event_of(page: &LoadedPageRow) -> &'static str {
    match page.trigger_type() {
        _ if page.is_test_page => "test",
        Some(TriggerType::Incident) => "on-call.incident.created",
        Some(TriggerType::Alert) => "on-call.alert.created",
        Some(TriggerType::IncidentEpisode) => "on-call.incidentEpisode.created",
        Some(TriggerType::AlertEpisode) => "on-call.alertEpisode.created",
        None => "on-call.page",
    }
}

/// The body of `page`, sent at `now`. `test_severity` is the severity a test page is for.
pub(super) fn body_of(
    page: &LoadedPageRow,
    content: &PageContent,
    links: PageLinks<'_>,
    test_severity: Option<&str>,
    now: DateTime<Utc>,
) -> Value {
    let mut body = Map::new();
    let mut tell = |key: &str, value: Value| body.insert(key.to_string(), value);
    tell("eventType", json!(event_of(page)));
    tell(
        "timestamp",
        json!(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
    );
    tell("projectId", json!(page.project_id));
    tell("userId", json!(page.user_id));
    if page.is_test_page {
        tell("isTestPage", json!(true));
        tell(
            "testPage",
            json!({
                "executionLogId": page.execution_log_id,
                "recordKind": page.test_page_record_kind.as_deref().unwrap_or("Incident"),
                "severity": test_severity,
                "acknowledgeUrl": links.acknowledge,
            }),
        );
    } else {
        if let Some((key, record)) = record_of(page, content) {
            tell(key, record);
        }
        tell("viewUrl", json!(links.view));
        tell("acknowledgeUrl", json!(links.acknowledge));
        tell("escalateUrl", json!(links.escalate));
    }
    tell("onCallPolicyId", json!(page.policy_id));
    tell(
        "onCallPolicyEscalationRuleId",
        json!(page.escalation_rule_id),
    );
    Value::Object(body)
}

/// What `page` is about, and the key the body has it under.
fn record_of(page: &LoadedPageRow, content: &PageContent) -> Option<(&'static str, Value)> {
    let (key, number_key, id) = match page.trigger_type()? {
        TriggerType::Incident => ("incident", "incidentNumber", page.incident_id),
        TriggerType::Alert => ("alert", "alertNumber", page.alert_id),
        TriggerType::IncidentEpisode => {
            ("incidentEpisode", "episodeNumber", page.incident_episode_id)
        }
        TriggerType::AlertEpisode => ("alertEpisode", "episodeNumber", page.alert_episode_id),
    };
    let named = |name: &str| (!name.is_empty()).then(|| name.to_string());
    let mut record = Map::new();
    for (field, value) in [
        ("id", json!(id)),
        ("title", json!(content.record_title)),
        ("description", json!(content.record_description)),
        (number_key, json!(content.number)),
        ("severity", json!(named(&content.severity_name))),
        ("state", json!(named(&content.state_name))),
    ] {
        record.insert(field.to_string(), value);
    }
    record.insert(
        format!("{number_key}WithPrefix"),
        json!(content.number_with_prefix),
    );
    Some((key, Value::Object(record)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const DOCS: &str = include_str!(
        "../../../../../packages/App/FeatureSet/Docs/Content/en/notifications/notification-methods.md"
    );

    const LINKS: PageLinks<'_> = PageLinks {
        view: "https://ou.test/view",
        acknowledge: "https://ou.test/acknowledge",
        escalate: "https://ou.test/escalate",
    };

    /// The page the docs show ("A page, as your endpoint receives it"), and when it was sent.
    fn documented() -> TestResult<(Value, DateTime<Utc>)> {
        let (shown, _) = DOCS
            .split_once("```json title=\"A page, as your endpoint receives it\"\n")
            .and_then(|(_, rest)| rest.split_once("```"))
            .ok_or("the docs show no page")?;
        let shown: Value = serde_json::from_str(shown)?;
        let sent_at = shown["timestamp"].as_str().ok_or("no time")?.parse()?;
        Ok((shown, sent_at))
    }

    fn id(value: &Value) -> TestResult<Uuid> {
        Ok(value.as_str().ok_or("no id")?.parse()?)
    }

    /// The page of the docs, of a record of `kind`; a test page for none.
    fn page_of(kind: Option<TriggerType>, shown: &Value) -> TestResult<LoadedPageRow> {
        let record = id(&shown["incident"]["id"])?;
        let of = |wanted| (kind == Some(wanted)).then_some(record);
        Ok(LoadedPageRow {
            user_on_call_log_id: Uuid::from_u128(1),
            project_id: id(&shown["projectId"])?,
            user_id: id(&shown["userId"])?,
            execution_log_id: Uuid::from_u128(2),
            policy_id: Some(id(&shown["onCallPolicyId"])?),
            execution_log_timeline_id: Uuid::from_u128(3),
            escalation_rule_id: Some(id(&shown["onCallPolicyEscalationRuleId"])?),
            team_id: None,
            schedule_id: None,
            event_type: String::new(),
            incident_id: of(TriggerType::Incident),
            alert_id: of(TriggerType::Alert),
            incident_episode_id: of(TriggerType::IncidentEpisode),
            alert_episode_id: of(TriggerType::AlertEpisode),
            is_test_page: kind.is_none(),
            test_page_record_kind: kind.is_none().then(|| "Alert".to_string()),
            test_page_severity_id: None,
        })
    }

    /// The incident of the docs, as a page has it.
    fn content_of(shown: &Value) -> TestResult<PageContent> {
        let record = &shown["incident"];
        let text = |field: &str| record[field].as_str().unwrap_or_default().to_string();
        Ok(PageContent {
            record_title: text("title"),
            record_description: text("description"),
            number: Some(
                record["incidentNumber"]
                    .as_i64()
                    .ok_or("no number")?
                    .try_into()?,
            ),
            number_with_prefix: Some(text("incidentNumberWithPrefix")),
            severity_name: text("severity"),
            state_name: text("state"),
            ..PageContent::default()
        })
    }

    #[test]
    fn a_page_is_posted_as_the_docs_show_it() -> TestResult {
        let (shown, sent_at) = documented()?;
        for (kind, event, key, number) in [
            (
                TriggerType::Incident,
                "on-call.incident.created",
                "incident",
                "incidentNumber",
            ),
            (
                TriggerType::Alert,
                "on-call.alert.created",
                "alert",
                "alertNumber",
            ),
            (
                TriggerType::IncidentEpisode,
                "on-call.incidentEpisode.created",
                "incidentEpisode",
                "episodeNumber",
            ),
            (
                TriggerType::AlertEpisode,
                "on-call.alertEpisode.created",
                "alertEpisode",
                "episodeNumber",
            ),
        ] {
            // The docs show an incident, and name the key of each other record.
            let of = DOCS
                .lines()
                .find(|line| line.starts_with(&format!("| `{event}` |")))
                .ok_or(event)?;
            assert!(of.ends_with(&format!("| `{key}` |")), "{of}");
            let record = shown["incident"].as_object().ok_or("no incident")?;
            let record: Map<String, Value> = record
                .iter()
                .map(|(field, value)| (field.replace("incidentNumber", number), value.clone()))
                .collect();
            let mut expected = shown.clone();
            let fields = expected.as_object_mut().ok_or("no body")?;
            fields.remove("incident");
            fields.insert("eventType".to_string(), json!(event));
            fields.insert(key.to_string(), Value::Object(record));

            let page = page_of(Some(kind), &shown)?;
            assert_eq!(event_of(&page), event);
            let first = content_of(&shown)?;
            let again = PageContent {
                page_again_number: Some(2),
                ..content_of(&shown)?
            };
            let to_an_observer = PageContent {
                is_observer_page: true,
                ..content_of(&shown)?
            };
            for content in [first, again, to_an_observer] {
                let mut sent = body_of(&page, &content, LINKS, None, sent_at);
                let fields = sent.as_object_mut().ok_or("no body")?;
                for (link, url) in [
                    ("viewUrl", LINKS.view),
                    ("acknowledgeUrl", LINKS.acknowledge),
                    ("escalateUrl", LINKS.escalate),
                ] {
                    assert_eq!(fields.remove(link), Some(json!(url)));
                }
                assert_eq!(sent, expected);
            }
        }
        Ok(())
    }

    /// A field that nobody filled in is there and empty, as Node's was.
    #[test]
    fn a_record_without_a_number_or_a_severity_says_so() -> TestResult {
        let (shown, sent_at) = documented()?;
        let page = LoadedPageRow {
            policy_id: None,
            escalation_rule_id: None,
            ..page_of(Some(TriggerType::Alert), &shown)?
        };
        let sent = body_of(&page, &PageContent::default(), LINKS, None, sent_at);
        assert_eq!(
            sent["alert"],
            json!({
                "id": shown["incident"]["id"],
                "title": "",
                "description": "",
                "alertNumber": null,
                "alertNumberWithPrefix": null,
                "severity": null,
                "state": null,
            })
        );
        assert_eq!(sent.get("onCallPolicyId"), Some(&Value::Null));
        assert_eq!(sent.get("onCallPolicyEscalationRuleId"), Some(&Value::Null));
        Ok(())
    }

    #[test]
    fn a_test_page_is_the_event_that_send_test_sends() -> TestResult {
        assert!(DOCS.contains("Your endpoint receives an event whose `eventType` is `test`."));
        let (shown, sent_at) = documented()?;
        let page = page_of(None, &shown)?;
        assert_eq!(event_of(&page), "test");
        assert_eq!(
            body_of(&page, &PageContent::default(), LINKS, Some("High"), sent_at),
            json!({
                "eventType": "test",
                "timestamp": shown["timestamp"],
                "projectId": shown["projectId"],
                "userId": shown["userId"],
                "isTestPage": true,
                "testPage": {
                    "executionLogId": Uuid::from_u128(2),
                    "recordKind": "Alert",
                    "severity": "High",
                    "acknowledgeUrl": LINKS.acknowledge,
                },
                "onCallPolicyId": shown["onCallPolicyId"],
                "onCallPolicyEscalationRuleId": shown["onCallPolicyEscalationRuleId"],
            })
        );
        Ok(())
    }
}
