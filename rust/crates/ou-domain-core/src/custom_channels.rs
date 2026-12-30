//! What a custom notification channel may be saved with (Node's
//! `CustomNotificationChannelService`): the installation's own webhook or MQTT broker, which
//! people's on-call pages go to. What is wrong with it is said to the admin who saves it, not
//! found out from the page that does not arrive.
//!
//! The name people pick a channel by is `ou_model_hooks`' to check.

use crate::cloud_connections::{extract_uuid_value, random_hex_secret_32, row_str};
use crate::live_clients::WORKER_QUEUE_NAME;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_http_kit::ssrf::{
    classify_ip, is_forbidden_hostname, is_private_hostname, AddressTier, SsrfPolicy,
    WEBHOOK_PRIVATE_NETWORK_HINT,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_notifications::custom_channel::{
    webhook_ssrf_policy_from_process_env, DEFAULT_MQTT_QOS, DEFAULT_MQTT_TOPIC_TEMPLATE,
    MQTT_TOPIC_TEMPLATE_TOKENS,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::Arc;
use url::Url;
use uuid::Uuid;

/// The Enterprise job that adds a channel that pages everyone to people's on-call rules: queued
/// the moment a channel starts paging everyone, and run every five minutes besides.
pub const ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB: &str =
    "OnCallDutyPolicy:AddCustomChannelToEveryonesRules";

/// Where a channel's pages go, and what they are sent with. How they went (`deliveryHealth`)
/// was learned with these.
const DELIVERY_COLUMNS: [&str; 13] = [
    "transport",
    "webhookUrl",
    "secret",
    "mqttBrokerUrl",
    "mqttTopicTemplate",
    "mqttQos",
    "mqttRetain",
    "mqttClientIdPrefix",
    "mqttUsername",
    "mqttPassword",
    "mqttClientCertPem",
    "mqttClientKeyPem",
    "mqttCaCertPem",
];

/// The longest MQTT client id prefix.
const MAX_CLIENT_ID_PREFIX: usize = 40;

/// How a channel's pages are sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Http,
    Mqtt,
}

impl Transport {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Mqtt => "mqtt",
        }
    }

    /// A stored channel's: a webhook, unless it says otherwise.
    fn stored(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some("mqtt") => Self::Mqtt,
            _ => Self::Http,
        }
    }

    /// What a save says. Nothing is a webhook, as every channel was before there was a choice.
    fn said(value: Option<&Value>) -> Result<Self, DbError> {
        match value {
            None | Some(Value::Null) => Ok(Self::Http),
            Some(Value::String(said)) if said.is_empty() || said == "http" => Ok(Self::Http),
            Some(Value::String(said)) if said == "mqtt" => Ok(Self::Mqtt),
            Some(_) => Err(refused(
                "Transport must be either http (HTTP Webhook) or mqtt (MQTT Broker).",
            )),
        }
    }
}

/// An address pages are sent to: what the admin knows it as, and what it is spoken to with.
struct Address {
    label: &'static str,
    schemes: &'static [&'static str],
    /// The schemes as they are told.
    spoken: &'static str,
}

const WEBHOOK: Address = Address {
    label: "Webhook URL",
    schemes: &["http", "https"],
    spoken: "http or https",
};

/// MQTT over a socket or a WebSocket, each plain or over TLS: what the sender
/// (`ou_notifications::custom_channel`) speaks.
const BROKER: Address = Address {
    label: "MQTT broker URL",
    schemes: &["mqtt", "mqtts", "ws", "wss"],
    spoken: "mqtt, mqtts, ws, or wss",
};

impl Address {
    /// Refuses an address no page would be sent to: this machine's own or a cloud's metadata
    /// service, and one of the installation's private network unless `policy` allows it. What
    /// a name leads to is looked up, and held to the same, by each send.
    fn check(&self, raw: &str, policy: &SsrfPolicy) -> Result<(), DbError> {
        let Self {
            label,
            schemes,
            spoken,
        } = self;
        let no = |why: &str| Err(refused(&format!("{label} {why}")));
        let Ok(address) = Url::parse(raw) else {
            return no("is not a valid URL. Use the full address, such as https://example.com.");
        };
        if !schemes.contains(&address.scheme()) {
            return no(&format!("must use {spoken} protocol."));
        }
        let host = address.host_str().unwrap_or_default();
        let host = host.trim_matches(['[', ']']);
        if host.is_empty() {
            return no("must include a host.");
        }
        let allows = &policy.allowlist;
        let tier = match host.parse::<IpAddr>() {
            _ if allows.iter().any(|entry| entry.matches_host(host)) => AddressTier::Public,
            Ok(ip) if allows.iter().any(|entry| entry.matches_ip(ip)) => AddressTier::Public,
            Ok(ip) => classify_ip(ip),
            Err(_) if is_forbidden_hostname(host) => AddressTier::Forbidden,
            Err(_) if is_private_hostname(host) => AddressTier::Private,
            Err(_) => AddressTier::Public,
        };
        match tier {
            AddressTier::Public => Ok(()),
            AddressTier::Private if policy.allow_private_networks => Ok(()),
            AddressTier::Private => no(&format!(
                "points to a private network address and is not allowed.{WEBHOOK_PRIVATE_NETWORK_HINT}"
            )),
            AddressTier::Forbidden => {
                no("points to a private, loopback, or link-local address and is not allowed.")
            }
        }
    }
}

fn refused(why: &str) -> DbError {
    DbError::BadData(why.to_string())
}

/// What a channel will have in `column` once `data` is saved, as text without the spaces
/// around it: what the save gives it, or what it has.
fn text_after<'a>(data: &'a PgRow, channel: &'a PgRow, column: &str) -> &'a str {
    data.get(column)
        .or_else(|| channel.get(column))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
}

/// Checks a new channel's transport and what it sends with, and fills in what was left out.
fn check_new_channel(data: &mut PgRow, policy: &SsrfPolicy) -> Result<(), DbError> {
    let transport = Transport::said(data.get("transport"))?;
    data.insert("transport".to_string(), json!(transport.as_str()));
    check_delivery(transport, data, &PgRow::new(), true, policy)
}

/// Checks what `channels` would send with once `data` is saved to them. A save that changes
/// none of it - a name, a switch - is not held up by it.
fn check_changed_channels(
    data: &mut PgRow,
    channels: &[PgRow],
    policy: &SsrfPolicy,
) -> Result<(), DbError> {
    let said = match data.get("transport") {
        Some(said) => {
            let transport = Transport::said(Some(said))?;
            data.insert("transport".to_string(), json!(transport.as_str()));
            Some(transport)
        }
        None => None,
    };
    if !DELIVERY_COLUMNS
        .iter()
        .any(|column| data.contains_key(*column))
    {
        return Ok(());
    }
    for channel in channels {
        let before = Transport::stored(channel.get("transport"));
        let transport = said.unwrap_or(before);
        check_delivery(transport, data, channel, transport != before, policy)?;
    }
    if let Some(secret) = data.get("secret") {
        if secret
            .as_str()
            .is_none_or(|secret| secret.trim().is_empty())
        {
            return Err(refused(
                "A signing secret is required: your service checks every request with it.",
            ));
        }
    }
    Ok(())
}

/// Checks what `channel` sends with once `data` is saved. A channel that starts using its
/// transport - a new one, or one of the other - takes the defaults of what it was not given.
fn check_delivery(
    transport: Transport,
    data: &mut PgRow,
    channel: &PgRow,
    starts: bool,
    policy: &SsrfPolicy,
) -> Result<(), DbError> {
    let is_given_a_webhook = data.contains_key("webhookUrl");
    let webhook = text_after(data, channel, "webhookUrl").to_string();
    match transport {
        Transport::Http if starts || is_given_a_webhook => {
            if webhook.is_empty() {
                return Err(refused("A webhook URL is required."));
            }
            WEBHOOK.check(&webhook, policy)?;
        }
        Transport::Http => {}
        Transport::Mqtt => {
            check_mqtt(data, channel, starts, policy)?;
            if is_given_a_webhook && !webhook.is_empty() {
                WEBHOOK.check(&webhook, policy)?;
            }
        }
    }
    if is_given_a_webhook && !webhook.is_empty() {
        data.insert("webhookUrl".to_string(), json!(webhook));
    }
    Ok(())
}

fn check_mqtt(
    data: &mut PgRow,
    channel: &PgRow,
    starts: bool,
    policy: &SsrfPolicy,
) -> Result<(), DbError> {
    let broker = text_after(data, channel, "mqttBrokerUrl").to_string();
    if broker.is_empty() {
        return Err(refused("An MQTT broker URL is required."));
    }
    BROKER.check(&broker, policy)?;
    if data.contains_key("mqttBrokerUrl") {
        data.insert("mqttBrokerUrl".to_string(), json!(broker));
    }

    let mut topic = text_after(data, channel, "mqttTopicTemplate").to_string();
    let takes_the_default = topic.is_empty() && starts;
    if takes_the_default {
        topic = DEFAULT_MQTT_TOPIC_TEMPLATE.to_string();
    }
    check_topic_template(&topic)?;
    if takes_the_default || data.contains_key("mqttTopicTemplate") {
        data.insert("mqttTopicTemplate".to_string(), json!(topic));
    }

    match data.get("mqttQos").or_else(|| channel.get("mqttQos")) {
        None | Some(Value::Null) if starts => {
            data.insert("mqttQos".to_string(), json!(DEFAULT_MQTT_QOS));
        }
        None | Some(Value::Null) => {}
        Some(level) => {
            let level = qos_level(level).ok_or_else(|| refused("MQTT QoS must be 0, 1, or 2."))?;
            if data.contains_key("mqttQos") {
                data.insert("mqttQos".to_string(), json!(level));
            }
        }
    }

    let prefix = text_after(data, channel, "mqttClientIdPrefix");
    let is_safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if prefix.chars().count() > MAX_CLIENT_ID_PREFIX || !prefix.chars().all(is_safe) {
        return Err(refused(
            "MQTT client ID prefix must be 1 to 40 letters, digits, dots, underscores, or hyphens.",
        ));
    }

    let has = |column: &str| !text_after(data, channel, column).is_empty();
    if has("mqttClientCertPem") != has("mqttClientKeyPem") {
        return Err(refused(
            "Both a client certificate and a client private key are required for mTLS.",
        ));
    }
    Ok(())
}

/// A QoS the form sends as a number or as its digit.
fn qos_level(value: &Value) -> Option<u8> {
    let level: f64 = match value {
        Value::String(digit) => digit.trim().parse().ok()?,
        other => other.as_f64()?,
    };
    [0, 1, 2]
        .into_iter()
        .find(|known| f64::from(*known) == level)
}

/// Refuses a topic no page could be published to: one with a wildcard, or with a variable the
/// sender does not fill in.
fn check_topic_template(template: &str) -> Result<(), DbError> {
    if template.is_empty() {
        return Err(refused("An MQTT topic template is required."));
    }
    if template
        .chars()
        .any(|c| matches!(c, '+' | '#' | '\0'..='\u{1f}' | '\u{7f}'))
    {
        return Err(refused(
            "MQTT topic templates cannot contain wildcards (+, #) or control characters.",
        ));
    }
    let mut rest = template;
    while let Some((_, after)) = rest.split_once("{{") {
        let Some((variable, after)) = after.split_once("}}") else {
            return Err(refused("Unclosed '{{' in MQTT topic template."));
        };
        let variable = variable.trim();
        if !MQTT_TOPIC_TEMPLATE_TOKENS.contains(&variable) {
            let supported: Vec<String> = MQTT_TOPIC_TEMPLATE_TOKENS
                .iter()
                .map(|known| format!("{{{{{known}}}}}"))
                .collect();
            return Err(refused(&format!(
                "Unsupported MQTT topic template variable \"{{{{{variable}}}}}\". Supported variables: {}.",
                supported.join(", ")
            )));
        }
        rest = after;
    }
    Ok(())
}

/// Whether a save gives any of `channels` another transport, address, topic, credential or
/// secret than it has. The form sends all of them each time it is saved.
fn changes_delivery(channels: &[PgRow], data: &PgRow) -> bool {
    channels.iter().any(|channel| {
        DELIVERY_COLUMNS.iter().any(|column| {
            data.get(*column).is_some_and(|next| {
                comparable(column, Some(next)) != comparable(column, channel.get(*column))
            })
        })
    })
}

/// A column's value as two of them are compared: one never given is what it stands for, and
/// the spaces around a text do not count - but in a secret.
fn comparable(column: &str, value: Option<&Value>) -> Value {
    let value = value.unwrap_or(&Value::Null);
    match column {
        "transport" => json!(Transport::stored(Some(value)).as_str()),
        "mqttRetain" => json!(value.as_bool().unwrap_or_default()),
        "mqttQos" => json!(qos_level(value).unwrap_or(DEFAULT_MQTT_QOS)),
        "secret" | "mqttPassword" => json!(value.as_str().unwrap_or_default()),
        _ => json!(value.as_str().unwrap_or_default().trim()),
    }
}

/// Whether one of a channel's switches is on. What was never written is the column's default, true.
fn is_on(channel: &PgRow, switch: &str) -> bool {
    channel.get(switch).and_then(Value::as_bool).unwrap_or(true)
}

/// Whether a channel pages everyone right now: it is on, and adds itself to everybody's rules.
fn pages_everyone(channel: &PgRow) -> bool {
    is_on(channel, "isEnabled") && is_on(channel, "pageEveryoneByDefault")
}

fn columns(names: impl IntoIterator<Item = &'static str>) -> Map<String, Value> {
    names
        .into_iter()
        .map(|name| (name.to_string(), Value::Bool(true)))
        .collect()
}

/// Has people's rules given the channel now, rather than when the job next runs by itself.
/// Nothing is lost when it cannot be queued: that run finds the channel too.
async fn enqueue_add_channel_to_rules(pool: &PgPool, channel_id: Uuid) {
    let mut job = EnqueueJob::new(
        WORKER_QUEUE_NAME,
        json!({
            "jobName": ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB,
            "data": { "customNotificationChannelId": channel_id.to_string() },
        }),
    );
    job.idempotency_key = Some(format!(
        "custom-channel-add-rules:{channel_id}:{}",
        Utc::now().timestamp() / 60
    ));
    if let Err(error) = PgJobQueue::new(pool.clone()).enqueue(&job).await {
        tracing::error!(
            %channel_id,
            %error,
            "Could not queue adding a custom channel to everyone's on-call rules. The job's own schedule will still pick it up."
        );
    }
}

/// The hooks of a channel. The rules that page through one it deletes go with it, by their
/// foreign key.
struct CustomNotificationChannelHooks;

/// Registers the custom notification channel model hooks into `registry`.
pub(crate) fn register_custom_channel_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register_additional(
        "CustomNotificationChannel",
        Arc::new(CustomNotificationChannelHooks),
    )?;
    Ok(())
}

/// The channels an update writes that did not page everyone before it.
struct NotPagingEveryoneBefore {
    /// Those that were off.
    off: HashSet<Uuid>,
    /// Those that people were to add to their rules themselves, on or off.
    by_choice: HashSet<Uuid>,
}

#[async_trait]
impl ModelHooks for CustomNotificationChannelHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_new_channel(&mut create_by.data, &webhook_ssrf_policy_from_process_env())?;
        if row_str(&create_by.data, "secret").is_empty() {
            create_by
                .data
                .insert("secret".to_string(), json!(random_hex_secret_32()));
        }
        // Nobody's rules have it yet, whatever the request says.
        create_by.data.remove("addedToEveryonesRulesAt");
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (true, Some(pool), Some(id)) = (
            pages_everyone(&created),
            ctx.service.primary_pool(),
            extract_uuid_value(created.get("_id")),
        ) {
            enqueue_add_channel_to_rules(pool, id).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let select = columns(
            ["_id", "isEnabled", "pageEveryoneByDefault"]
                .into_iter()
                .chain(DELIVERY_COLUMNS),
        );
        let channels = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        check_changed_channels(
            &mut update_by.data,
            &channels,
            &webhook_ssrf_policy_from_process_env(),
        )?;
        if changes_delivery(&channels, &update_by.data) {
            update_by
                .data
                .insert("deliveryHealth".to_string(), Value::Null);
        }
        let without = |switch: &str| {
            channels
                .iter()
                .filter(|channel| !is_on(channel, switch))
                .filter_map(|channel| extract_uuid_value(channel.get("_id")))
                .collect()
        };
        let before = NotPagingEveryoneBefore {
            off: without("isEnabled"),
            by_choice: without("pageEveryoneByDefault"),
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(before),
        ))
    }

    /// Having a channel page everyone asks for everybody: it is added to all of their rules again.
    /// Turning one on does not: whoever took it out of their rules meanwhile, or before, keeps it
    /// out. The job gives it to those who joined while it was off.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(NotPagingEveryoneBefore { off, by_choice }) = on_update.carry_forward.take()
        else {
            return Ok(());
        };
        let candidates: Vec<&Uuid> = updated_ids
            .iter()
            .filter(|id| off.contains(id) || by_choice.contains(id))
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }
        let query = Map::from_iter([(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": candidates }),
        )]);
        let select = columns(["_id", "isEnabled", "pageEveryoneByDefault"]);
        let channels = ctx
            .service
            .find_by(
                ctx.table,
                query,
                Some(&select),
                None,
                0,
                ou_wire::LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        for channel in &channels {
            let Some(id) = extract_uuid_value(channel.get("_id")) else {
                continue;
            };
            if by_choice.contains(&id) && is_on(channel, "pageEveryoneByDefault") {
                ctx.service
                    .update_one_by_id(
                        ctx.table,
                        id,
                        Map::from_iter([("addedToEveryonesRulesAt".to_string(), Value::Null)]),
                        None,
                        &InteractionProps::root_no_hooks(),
                    )
                    .await?;
            }
            if let (true, Some(pool)) = (pages_everyone(channel), ctx.service.primary_pool()) {
                enqueue_add_channel_to_rules(pool, id).await;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::ssrf::AllowlistEntry;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn said(result: Result<(), DbError>) -> String {
        match result {
            Ok(()) => "saved".to_string(),
            Err(DbError::BadData(why)) => why,
            Err(other) => format!("{other:?}"),
        }
    }

    /// What a new channel saved with `value` is stored with, or why it is not.
    fn new_channel(value: Value) -> Result<Value, String> {
        let mut data = row(value);
        match said(check_new_channel(&mut data, &SsrfPolicy::default())).as_str() {
            "saved" => Ok(Value::Object(data)),
            why => Err(why.to_string()),
        }
    }

    /// What saving `change` to `channel` writes, or why it does not.
    fn changed(channel: &Value, change: Value) -> Result<Value, String> {
        let mut data = row(change);
        let channels = [row(channel.clone())];
        match said(check_changed_channels(
            &mut data,
            &channels,
            &SsrfPolicy::default(),
        ))
        .as_str()
        {
            "saved" => Ok(Value::Object(data)),
            why => Err(why.to_string()),
        }
    }

    fn mqtt_with(more: Value) -> Value {
        let mut channel = row(json!({
            "transport": "mqtt",
            "mqttBrokerUrl": "mqtts://broker.example.com:8883"
        }));
        channel.extend(row(more));
        Value::Object(channel)
    }

    #[test]
    fn a_new_mqtt_channel_takes_the_defaults_of_what_it_leaves_out() {
        assert_eq!(
            new_channel(mqtt_with(
                json!({ "mqttBrokerUrl": " mqtt://10-0-0-5.example.com " })
            )),
            Ok(json!({
                "transport": "mqtt",
                "mqttBrokerUrl": "mqtt://10-0-0-5.example.com",
                "mqttTopicTemplate": "oneuptime/pages/{{user.email}}",
                "mqttQos": 1
            }))
        );
        assert_eq!(
            new_channel(mqtt_with(json!({
                "mqttTopicTemplate": " alerts/{{ project.id }}/{{event}} ",
                "mqttQos": "2",
                "mqttClientIdPrefix": "one.up-time_1"
            }))),
            Ok(json!({
                "transport": "mqtt",
                "mqttBrokerUrl": "mqtts://broker.example.com:8883",
                "mqttTopicTemplate": "alerts/{{ project.id }}/{{event}}",
                "mqttQos": 2,
                "mqttClientIdPrefix": "one.up-time_1"
            }))
        );
        // A channel that says nothing of how it sends is a webhook, and takes none of them.
        assert_eq!(
            new_channel(json!({ "webhookUrl": "https://pager.example.com/hook" })),
            Ok(json!({ "transport": "http", "webhookUrl": "https://pager.example.com/hook" }))
        );
    }

    #[test]
    fn a_channel_no_page_would_reach_is_not_saved() {
        for (channel, why) in [
            (
                json!({ "transport": "smtp" }),
                "Transport must be either http (HTTP Webhook) or mqtt (MQTT Broker).",
            ),
            (json!({ "transport": "http" }), "A webhook URL is required."),
            (
                json!({ "webhookUrl": "pager.example.com/hook" }),
                "Webhook URL is not a valid URL. Use the full address, such as https://example.com.",
            ),
            (
                mqtt_with(json!({ "mqttBrokerUrl": "  " })),
                "An MQTT broker URL is required.",
            ),
            (
                mqtt_with(json!({ "mqttBrokerUrl": "https://broker.example.com" })),
                "MQTT broker URL must use mqtt, mqtts, ws, or wss protocol.",
            ),
            (
                mqtt_with(json!({ "mqttTopicTemplate": "alerts/#" })),
                "MQTT topic templates cannot contain wildcards (+, #) or control characters.",
            ),
            (
                mqtt_with(json!({ "mqttTopicTemplate": "alerts/{{user.phone}}" })),
                "Unsupported MQTT topic template variable \"{{user.phone}}\". Supported variables: {{user.id}}, {{user.email}}, {{project.id}}, {{event}}, {{recordType}}, {{channel.id}}.",
            ),
            // Each send would fail on it.
            (
                mqtt_with(json!({ "mqttTopicTemplate": "alerts/{{user.email" })),
                "Unclosed '{{' in MQTT topic template.",
            ),
            (
                mqtt_with(json!({ "mqttQos": 3 })),
                "MQTT QoS must be 0, 1, or 2.",
            ),
            (
                mqtt_with(json!({ "mqttClientIdPrefix": "one uptime" })),
                "MQTT client ID prefix must be 1 to 40 letters, digits, dots, underscores, or hyphens.",
            ),
            (
                mqtt_with(json!({ "mqttClientIdPrefix": "p".repeat(41) })),
                "MQTT client ID prefix must be 1 to 40 letters, digits, dots, underscores, or hyphens.",
            ),
            (
                mqtt_with(json!({ "mqttClientCertPem": "a certificate" })),
                "Both a client certificate and a client private key are required for mTLS.",
            ),
        ] {
            assert_eq!(new_channel(channel), Err(why.to_string()));
        }
    }

    /// What the sender speaks: a socket or a WebSocket, each plain or over TLS.
    #[test]
    fn a_brokers_address_may_be_each_kind_the_form_offers() {
        for address in [
            "mqtt://broker.example.com",
            "mqtts://pager:lantern@broker.example.com:8883",
            "ws://broker.example.com:8083/mqtt",
            "wss://broker.example.com/mqtt",
        ] {
            let broker =
                |saved: Result<Value, String>| saved.map(|row| row["mqttBrokerUrl"].clone());
            let change = json!({ "mqttBrokerUrl": address });
            let new = new_channel(mqtt_with(change.clone()));
            assert_eq!(broker(new), Ok(json!(address)));
            let saved = new_channel(mqtt_with(json!({}))).unwrap_or_default();
            assert_eq!(broker(changed(&saved, change)), Ok(json!(address)));
        }
    }

    #[test]
    fn an_address_of_the_private_network_is_one_the_installation_allows() {
        let private = |label: &str| {
            format!("{label} points to a private network address and is not allowed.{WEBHOOK_PRIVATE_NETWORK_HINT}")
        };
        let own = |label: &str| {
            format!(
                "{label} points to a private, loopback, or link-local address and is not allowed."
            )
        };
        let strict = SsrfPolicy::default();
        let open = SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        };
        let named = SsrfPolicy {
            allowlist: ["127.0.0.1", "mosquitto", "host.docker.internal"]
                .into_iter()
                .filter_map(AllowlistEntry::parse)
                .collect(),
            ..SsrfPolicy::default()
        };
        let check =
            |address: &Address, raw: &str, policy: &SsrfPolicy| said(address.check(raw, policy));
        for (raw, on_strict, on_open, on_named) in [
            (
                "mqtt://10.0.0.5:1883",
                private(BROKER.label),
                "saved".to_string(),
                private(BROKER.label),
            ),
            (
                "mqtt://mosquitto",
                private(BROKER.label),
                "saved".to_string(),
                "saved".to_string(),
            ),
            (
                "mqtt://127.0.0.1",
                own(BROKER.label),
                own(BROKER.label),
                "saved".to_string(),
            ),
            (
                "mqtts://[::1]:8883",
                own(BROKER.label),
                own(BROKER.label),
                own(BROKER.label),
            ),
            (
                "mqtt://169.254.169.254",
                own(BROKER.label),
                own(BROKER.label),
                own(BROKER.label),
            ),
            (
                "mqtt://host.docker.internal",
                own(BROKER.label),
                own(BROKER.label),
                "saved".to_string(),
            ),
            (
                "mqtts://broker.example.com",
                "saved".to_string(),
                "saved".to_string(),
                "saved".to_string(),
            ),
        ] {
            assert_eq!(check(&BROKER, raw, &strict), on_strict, "{raw}");
            assert_eq!(check(&BROKER, raw, &open), on_open, "{raw}");
            assert_eq!(check(&BROKER, raw, &named), on_named, "{raw}");
        }
        assert_eq!(
            check(&WEBHOOK, "http://192.168.1.4/page", &strict),
            private(WEBHOOK.label)
        );
        assert_eq!(check(&WEBHOOK, "http://192.168.1.4/page", &open), "saved");
        assert_eq!(
            check(&BROKER, "mqtt:///pages", &strict),
            "MQTT broker URL must include a host."
        );
    }

    #[test]
    fn a_change_is_checked_with_what_the_channel_has() {
        let webhook =
            json!({ "transport": "http", "webhookUrl": "https://pager.example.com/hook" });
        let broker = mqtt_with(json!({ "mqttTopicTemplate": "alerts/{{event}}", "mqttQos": 0 }));

        // What a save does not touch is written as it was: not at all.
        for channel in [&webhook, &broker] {
            for change in [
                json!({ "isEnabled": false }),
                json!({ "secret": "another" }),
            ] {
                assert_eq!(changed(channel, change.clone()), Ok(change));
            }
            for secret in [json!(" "), Value::Null] {
                assert_eq!(
                    changed(channel, json!({ "secret": secret })),
                    Err(
                        "A signing secret is required: your service checks every request with it."
                            .to_string()
                    )
                );
            }
        }

        // A webhook that becomes an MQTT channel needs a broker, and takes the defaults.
        assert_eq!(
            changed(&webhook, json!({ "transport": "mqtt" })),
            Err("An MQTT broker URL is required.".to_string())
        );
        assert_eq!(
            changed(
                &webhook,
                json!({ "transport": "mqtt", "mqttBrokerUrl": "mqtt://broker.example.com" })
            ),
            Ok(json!({
                "transport": "mqtt",
                "mqttBrokerUrl": "mqtt://broker.example.com",
                "mqttTopicTemplate": "oneuptime/pages/{{user.email}}",
                "mqttQos": 1
            }))
        );
        // The other way it needs a webhook, its own from before or a new one.
        assert_eq!(
            changed(&broker, json!({ "transport": "http" })),
            Err("A webhook URL is required.".to_string())
        );
        let mut had_one = broker.clone();
        had_one["webhookUrl"] = json!("https://pager.example.com/hook");
        assert_eq!(
            changed(&had_one, json!({ "transport": "http" })),
            Ok(json!({ "transport": "http" }))
        );

        // A topic can be changed, and not taken away; half a key pair is none.
        assert_eq!(
            changed(&broker, json!({ "mqttTopicTemplate": "" })),
            Err("An MQTT topic template is required.".to_string())
        );
        assert_eq!(
            changed(&broker, json!({ "mqttClientKeyPem": "a key" })),
            Err(
                "Both a client certificate and a client private key are required for mTLS."
                    .to_string()
            )
        );
    }

    #[test]
    fn a_form_saved_as_it_was_changes_no_delivery() {
        let stored = json!({
            "transport": "mqtt",
            "webhookUrl": null,
            "secret": "sign with this",
            "mqttBrokerUrl": "mqtts://broker.example.com:8883",
            "mqttTopicTemplate": "alerts/{{event}}",
            "mqttQos": null,
            "mqttRetain": false,
            "mqttClientIdPrefix": null,
            "mqttUsername": "oneuptime",
            "mqttPassword": "a password",
            "mqttClientCertPem": null,
            "mqttClientKeyPem": null,
            "mqttCaCertPem": null
        });
        let channels = [row(stored.clone())];
        let mut form = stored;
        form["name"] = json!("Another name");
        form["isEnabled"] = json!(false);
        form["mqttQos"] = json!(1);
        form["mqttClientIdPrefix"] = json!("");
        form["mqttBrokerUrl"] = json!(" mqtts://broker.example.com:8883 ");
        assert!(!changes_delivery(&channels, &row(form.clone())));

        for (column, value) in [
            ("transport", json!("http")),
            ("webhookUrl", json!("https://pager.example.com")),
            ("secret", json!("sign with this ")),
            ("mqttBrokerUrl", json!("mqtts://broker.example.com:8884")),
            ("mqttTopicTemplate", json!("alerts/{{recordType}}")),
            ("mqttQos", json!(2)),
            ("mqttRetain", json!(true)),
            ("mqttClientIdPrefix", json!("oncall")),
            ("mqttUsername", json!("somebody-else")),
            ("mqttPassword", json!("another password")),
            ("mqttClientCertPem", json!("a certificate")),
            ("mqttClientKeyPem", json!("a key")),
            ("mqttCaCertPem", json!("an authority")),
        ] {
            let mut form = form.clone();
            form[column] = value;
            assert!(changes_delivery(&channels, &row(form)), "{column}");
        }
    }
}
