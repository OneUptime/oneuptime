//! A person's push devices: the phones and browsers their notifications reach, as the mobile
//! app and the Dashboard register, renew, test and unregister them (`/user-push/...`, Node's
//! `UserPushAPI` and `UserPushService`).
//!
//! A phone or a browser has one device in each project it is registered in, and is known by its
//! push token: neither the app nor the Dashboard's service worker holds a device's id. A device
//! whose push service said its token is gone stops being verified and is kept, with the rules
//! its owner set up for it, until the phone or the browser registers again.

use super::*;
use crate::state::PushDeviceChange;
use async_trait::async_trait;
use ou_auth::way_to_be_paged::WayToBePaged;
use ou_db_pg::{
    find_table, relation_id, CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgRow,
};
use ou_notifications::messaging_push::{
    is_allowed_web_push_endpoint, parse_unified_push_subscription, ExpoPlatform, ExpoPushTarget,
    PushDeliveryLevel,
};
use ou_notifications::push_support::CRITICAL_ALERT_SOUND_NAMES;
use ou_notifications::push_switch::PUSH_TURNED_OFF_MESSAGE;
use ou_notifications::user_notification_rule_defaults::VerifiedNotificationMethod;
use ou_workers::user_notifications::PushPresentation;
use url::Url;

const DEVICE_TOKEN_REQUIRED_MESSAGE: &str = "Device token is required";

/// No such device, or somebody else's: the answer never says that an id is another person's.
const DEVICE_NOT_FOUND_MESSAGE: &str = "Device not found";

/// What a test says of a phone whose push token is gone, and how it comes back.
const PHONE_NOT_RECEIVING_MESSAGE: &str = "This device no longer receives push notifications. Open the mobile app on it to register it again.";

/// What a test says of a browser whose subscription is gone, and how it comes back.
const BROWSER_NOT_RECEIVING_MESSAGE: &str = "This device no longer receives push notifications. Register it again from the browser or app it belongs to.";

/// What a device that says no name is called.
const UNKNOWN_DEVICE_NAME: &str = "Unknown Device";

/// The longest name a device's column holds.
const DEVICE_NAME_MAX_CHARS: usize = 100;

/// The kinds of device there are, as a device keeps its own (Node's `PushDeviceType`).
const DEVICE_KINDS: [&str; 4] = [BROWSER, "ios", "android", UNIFIED_PUSH];
const BROWSER: &str = "web";
const UNIFIED_PUSH: &str = "unifiedpush";

/// The alarm a critical page plays until the phone's owner chooses one: the system's own.
const DEFAULT_CRITICAL_ALERT_SOUND: &str = "default";

/// How loud a critical page is until the phone's owner chooses: full volume.
const DEFAULT_CRITICAL_ALERT_VOLUME: i32 = 100;

/// Why a device of no kind there is is refused.
fn unknown_kind() -> String {
    format!("Device type must be one of: {}", DEVICE_KINDS.join(", "))
}

/// A phone reached through Expo, with Apple's or Google's push service behind it.
fn is_expo_phone(kind: &str) -> bool {
    matches!(kind, "ios" | "android")
}

/// A phone or a tablet, which can ring through silent mode. No browser can.
pub(super) fn is_phone(kind: &str) -> bool {
    is_expo_phone(kind) || kind == UNIFIED_PUSH
}

/// The push token a request names under `key`, as it is kept: a phone's Expo token, or the
/// subscription of a browser or of a UnifiedPush app, which is JSON written as text.
fn token_of<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
}

fn required_device_token(payload: &Map<String, Value>) -> Result<&str, DomainError> {
    token_of(payload, "deviceToken")
        .ok_or_else(|| DomainError::BadData(DEVICE_TOKEN_REQUIRED_MESSAGE.to_string()))
}

/// What a request states about critical alerts, or `None` when it states nothing: a boolean,
/// or its word, as a form writes one.
pub(super) fn stated_critical_alert_flag(raw: Option<&Value>) -> Option<bool> {
    match raw? {
        Value::Bool(flag) => Some(*flag),
        Value::String(word) if word == "true" => Some(true),
        Value::String(word) if word == "false" => Some(false),
        _ => None,
    }
}

/// An alarm the app has, or `None`.
fn known_sound(raw: &Value) -> Option<&'static str> {
    let named = raw.as_str()?;
    CRITICAL_ALERT_SOUND_NAMES
        .into_iter()
        .find(|sound| *sound == named)
}

/// A volume an alarm can be played at: a whole percent from 10 to 100, or `None`.
fn known_volume(raw: &Value) -> Option<i32> {
    // JSON writes the same number as `80` and as `80.0`.
    let percent = raw.as_f64().filter(|percent| percent.fract() == 0.0)?;
    (10.0..=100.0).contains(&percent).then_some(percent as i32)
}

/// The project a registration names: its id, or the object Dashboards wrote an id as, which a
/// browser keeps running until its page is loaded again.
fn registering_project(payload: &Map<String, Value>) -> Result<String, DomainError> {
    let named = match payload.get("projectId") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if id.is_empty() => None,
        named => named,
    };
    let named = named.ok_or_else(|| DomainError::BadData("Project ID is required".to_string()))?;
    let id = match named {
        Value::Object(id) if id.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
            id.get("value").and_then(Value::as_str)
        }
        named => named.as_str(),
    };
    parse_uuid(id.unwrap_or_default(), "Project ID is invalid")
}

/// What a phone or a browser says of itself as it registers.
struct Registration {
    token: String,
    kind: String,
    name: String,
    /// Whether a critical page rings through silent mode on it now, when it says.
    rings_through: Option<bool>,
    sound: Option<&'static str>,
    volume: Option<i32>,
    /// The token the phone had before this one, when it kept its data and got a new one.
    previous_token: Option<String>,
}

impl Registration {
    fn read(payload: &Map<String, Value>) -> Result<Self, DomainError> {
        let token = required_device_token(payload)?;
        let kind = payload.get("deviceType").and_then(Value::as_str);
        let kind = kind.filter(|kind| DEVICE_KINDS.contains(kind));
        let kind = kind.ok_or_else(|| DomainError::BadData(unknown_kind()))?;
        match kind {
            UNIFIED_PUSH => assert_is_unified_push_subscription(token)?,
            // One of a push service no page goes to would be registered and never paged.
            BROWSER => assert_is_web_push_subscription(token)?,
            _ => {}
        }
        let is_phone = is_phone(kind);
        Ok(Self {
            token: token.to_string(),
            kind: kind.to_string(),
            name: device_name(payload),
            // Only a phone rings through silent mode. A browser that said it does would read
            // back as though it could.
            rings_through: stated_critical_alert_flag(payload.get("isCriticalAlertEnabled"))
                .filter(|_| is_phone),
            // A registration is how a phone is paged at all: an alarm of a newer app's, which
            // this server does not know, is left out and never refuses it.
            sound: payload.get("criticalAlertSound").and_then(known_sound),
            volume: payload.get("criticalAlertVolume").and_then(known_volume),
            previous_token: token_of(payload, "previousDeviceToken")
                .filter(|previous| is_phone && *previous != token)
                .map(str::to_string),
        })
    }

    /// Whether `device` is of this phone's family, the one it could be the earlier token of.
    fn is_of_the_family_of(&self, device: &PushDeviceRecord) -> bool {
        if is_expo_phone(&self.kind) {
            is_expo_phone(&device.platform)
        } else {
            device.platform == self.kind
        }
    }
}

/// The name a device registers with, as its owner reads it in their list. One longer than its
/// column is cut: a phone is never left without its pages over its name.
fn device_name(payload: &Map<String, Value>) -> String {
    payload
        .get("deviceName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(UNKNOWN_DEVICE_NAME)
        .chars()
        .take(DEVICE_NAME_MAX_CHARS)
        .collect()
}

/// Refuses, by what is wrong with it, a UnifiedPush subscription no page could be encrypted for
/// and sent to (Node's `UnifiedPushCrypto.parseSubscription`).
fn assert_is_unified_push_subscription(token: &str) -> Result<(), DomainError> {
    let refused = |what: &str| DomainError::BadData(what.to_string());
    let subscription: Value = serde_json::from_str(token)
        .map_err(|_| refused("The UnifiedPush subscription must be valid JSON."))?;
    let subscription = subscription
        .as_object()
        .ok_or_else(|| refused("The UnifiedPush subscription must be a JSON object."))?;
    let endpoint = subscription
        .get("endpoint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|endpoint| !endpoint.is_empty())
        .ok_or_else(|| refused("The UnifiedPush subscription is missing its endpoint URL."))?;
    let endpoint = Url::parse(endpoint)
        .map_err(|_| refused("The UnifiedPush subscription endpoint is not a valid URL."))?;
    if !matches!(endpoint.scheme(), "http" | "https") {
        return Err(refused(
            "The UnifiedPush subscription endpoint must use http or https.",
        ));
    }
    if !endpoint.username().is_empty() || endpoint.password().is_some() {
        return Err(refused(
            "The UnifiedPush subscription endpoint must not include embedded credentials.",
        ));
    }
    let keys = subscription
        .get("keys")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            refused("The UnifiedPush subscription must include RFC 8291 encryption keys (p256dh and auth).")
        })?;
    let key = |name: &str| keys.get(name).and_then(Value::as_str);
    let (Some(p256dh), Some(auth)) = (key("p256dh"), key("auth")) else {
        return Err(refused(
            "The UnifiedPush subscription must include string p256dh and auth keys.",
        ));
    };
    let decoded = |value: &str, named: &str| {
        URL_SAFE_NO_PAD
            .decode(value.trim().trim_end_matches('='))
            .ok()
            .filter(|bytes| !bytes.is_empty())
            .ok_or_else(|| refused(&format!("UnifiedPush {named} must be base64url encoded.")))
    };
    let public_key = decoded(p256dh, "p256dh key")?;
    if public_key.len() != 65 || public_key.first() != Some(&4) {
        return Err(refused(
            "The UnifiedPush p256dh key must be an uncompressed 65-byte P-256 public key.",
        ));
    }
    if decoded(auth, "auth secret")?.len() != 16 {
        return Err(refused("The UnifiedPush auth secret must be 16 bytes."));
    }
    // What is left to be wrong is the key's point.
    parse_unified_push_subscription(token)
        .map(|_| ())
        .map_err(|_| refused("The UnifiedPush p256dh key is not a valid P-256 curve point."))
}

/// A browser's new subscription, as text.
fn web_push_subscription(raw: &Value) -> Result<&str, DomainError> {
    let token = raw.as_str().map(str::trim).unwrap_or_default();
    if token.is_empty() {
        let required = "A web push subscription is required.";
        return Err(DomainError::BadData(required.to_string()));
    }
    assert_is_web_push_subscription(token)?;
    Ok(token)
}

/// Refuses, by what is wrong with it, a browser's subscription no notification could be sent to
/// (Node's `PushNotificationService.assertIsWebPushSubscription`): it names one of the browsers'
/// own push services, and the keys a notification is encrypted with.
fn assert_is_web_push_subscription(token: &str) -> Result<(), DomainError> {
    let refused = |what: &str| DomainError::BadData(what.to_string());
    let subscription: Value = serde_json::from_str(token)
        .map_err(|_| refused("The web push subscription is not JSON."))?;
    let subscription = subscription
        .as_object()
        .ok_or_else(|| refused("The web push subscription is not a subscription."))?;
    let endpoint = subscription
        .get("endpoint")
        .and_then(Value::as_str)
        .filter(|endpoint| !endpoint.is_empty())
        .ok_or_else(|| {
            refused("Web push subscription is missing its endpoint and cannot be delivered.")
        })?;
    let url = Url::parse(endpoint)
        .map_err(|_| refused("Web push subscription endpoint is not a valid URL."))?;
    if url.scheme() != "https" {
        return Err(refused("Web push subscription endpoint must use https."));
    }
    if !is_allowed_web_push_endpoint(endpoint) {
        return Err(refused(&format!(
            "Web push subscription endpoint {} is not a recognised browser push service and will not be contacted.",
            url.host_str().unwrap_or_default()
        )));
    }
    let keys = subscription.get("keys");
    let has_key = |name: &str| {
        keys.and_then(|keys| keys.get(name))
            .and_then(Value::as_str)
            .is_some_and(|key| !key.is_empty())
    };
    if !has_key("p256dh") || !has_key("auth") {
        return Err(refused(
            "The web push subscription is missing the keys notifications are encrypted with.",
        ));
    }
    Ok(())
}

/// Who asks: somebody signed in, on a credential that may make changes.
async fn person_who_may_change(
    state: &CoreDomainState,
    headers: &HeaderMap,
    query: HashMap<String, String>,
    payload: Option<Map<String, Value>>,
) -> Result<(InteractionProps, String), DomainError> {
    let props = authenticate(state, headers, HashMap::new(), query, payload).await?;
    let user = assert_authenticated_user(&props)?;
    assert_credential_can_write(&props)?;
    Ok((props, user))
}

/// Refused outright, rather than sent nowhere, while the server has push turned off.
async fn assert_push_is_on(state: &CoreDomainState) -> Result<(), DomainError> {
    if state
        .store
        .get_global_config()
        .await?
        .disable_push_notifications
    {
        return Err(DomainError::BadData(PUSH_TURNED_OFF_MESSAGE.to_string()));
    }
    Ok(())
}

/// A device pages its owner for its project: only while they are a member of it. Somebody who
/// left cannot give themselves a way to be reached by it again.
async fn assert_is_member(
    state: &CoreDomainState,
    headers: &HeaderMap,
    props: &InteractionProps,
    project: &str,
    user: &str,
) -> Result<(), DomainError> {
    if !state.store.is_active_project_member(project, user).await? {
        return Err(DomainError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    assert_project_standing_for_member(state, headers, props, project, user).await
}

/// The device of `user` with this id.
async fn device_of(
    state: &CoreDomainState,
    id: &str,
    user: &str,
) -> Result<PushDeviceRecord, DomainError> {
    let id = parse_uuid(id, DEVICE_NOT_FOUND_MESSAGE)?;
    state
        .store
        .get_push_device(&id)
        .await?
        .filter(|device| device.user_id.eq_ignore_ascii_case(user))
        .ok_or_else(|| DomainError::BadData(DEVICE_NOT_FOUND_MESSAGE.to_string()))
}

/// The devices of `user` registered with this token, one per project.
async fn devices_with_token(
    state: &CoreDomainState,
    user: &str,
    token: &str,
) -> Result<Vec<PushDeviceRecord>, DomainError> {
    let mut devices = state.store.list_push_devices_for_user(user).await?;
    devices.retain(|device| device.device_token == token);
    Ok(devices)
}

/// Gives a device its owner's default rules, so that it is paged from the start. The device is
/// registered whether or not they could be written: then the job does it that was queued as it was.
async fn give_default_rules(state: &CoreDomainState, project: &str, user: &str, device: &str) {
    let Some(pool) = state.store.pg_pool() else {
        return;
    };
    let (Ok(project_id), Ok(user_id), Ok(id)) = (
        Uuid::parse_str(project),
        Uuid::parse_str(user),
        Uuid::parse_str(device),
    ) else {
        return;
    };
    let method = VerifiedNotificationMethod::Push(id);
    let verified = WayToBePaged {
        project_id,
        user_id,
        method,
    };
    if let Err(error) = verified.give_rules(pool, None).await {
        tracing::error!(%project, %user, %device, %error, "The default rules of a push device could not be written; a job does it.");
    }
}

/// What a registration answers: which device it is, and how it is now. `rings_through` is a
/// phone's alone, and left out when it is not known: the app then tells the server again.
fn registered(
    device: &str,
    was_registered: bool,
    is_verified: bool,
    rings_through: Option<bool>,
) -> Json<Value> {
    let mut answer = json!({
        "success": true,
        "deviceId": device,
        "alreadyRegistered": was_registered,
        "isVerified": is_verified,
    });
    if let Some(rings_through) = rings_through {
        answer["isCriticalAlertEnabled"] = Value::Bool(rings_through);
    }
    Json(answer)
}

/// `POST /user-push/register`: the app registers its phone in each project whenever it starts,
/// and the Dashboard the browser it runs in when its person asks.
pub(super) async fn push_register(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let (props, user) =
        person_who_may_change(&state, &headers, query, Some(payload.clone())).await?;
    assert_push_is_on(&state).await?;
    let said = Registration::read(&payload)?;
    let project = registering_project(&payload)?;
    assert_is_member(&state, &headers, &props, &project, &user).await?;

    let mut devices = state.store.list_push_devices_for_user(&user).await?;
    devices.retain(|device| device.project_id.eq_ignore_ascii_case(&project));
    if let Some(device) = devices
        .iter()
        .find(|device| device.device_token == said.token)
    {
        return registered_again(&state, device, said).await;
    }
    if let Some(previous) = said.previous_token.as_deref() {
        let gone = devices.iter().find(|device| {
            !device.is_verified
                && device.device_token == previous
                && said.is_of_the_family_of(device)
        });
        if let Some(device) = gone {
            if take_over(&state, device, previous, &said).await? {
                let rings_through = said.rings_through;
                return Ok(registered(
                    &device.id,
                    true,
                    true,
                    Some(rings_through.unwrap_or(device.critical_alerts_enabled)),
                ));
            }
        }
        // The app registers again when its projects change: a registration a moment earlier
        // may have renewed the device since it was read. That one is this phone's.
        let renewed = devices_with_token(&state, &user, &said.token).await?;
        if let Some(device) = renewed
            .iter()
            .find(|device| device.project_id.eq_ignore_ascii_case(&project))
        {
            return Ok(registered(&device.id, true, device.is_verified, None));
        }
    }

    let is_phone = is_phone(&said.kind);
    let device = PushDeviceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project,
        user_id: user,
        device_token: said.token,
        platform: said.kind,
        device_name: Some(said.name),
        is_verified: true,
        // Ringing through silent mode is never something a registration turns on by itself.
        critical_alerts_enabled: said.rings_through.unwrap_or(false),
        critical_alert_sound: said
            .sound
            .unwrap_or(DEFAULT_CRITICAL_ALERT_SOUND)
            .to_string(),
        critical_alert_volume: said.volume.unwrap_or(DEFAULT_CRITICAL_ALERT_VOLUME),
    };
    state.store.upsert_push_device(device.clone()).await?;
    give_default_rules(&state, &device.project_id, &device.user_id, &device.id).await;
    Ok(registered(
        &device.id,
        false,
        true,
        is_phone.then_some(device.critical_alerts_enabled),
    ))
}

/// A device that is registered already, registered again.
///
/// A browser's answers how it is: one whose subscription is gone gets a new one, and says so
/// with `/user-push/subscription-change`.
///
/// A phone's is verified again when it was not, as Expo renewed the token the app just asked it
/// for, and takes what the phone says a critical page does on it now. Its row is written even
/// when nothing in it changes: a push sent before now may still be answered that the token was
/// gone, and what the row says it was last written tells that answer from one about the token
/// as it is now (`deactivate_gone_push_device`).
async fn registered_again(
    state: &CoreDomainState,
    device: &PushDeviceRecord,
    said: Registration,
) -> Result<Json<Value>, DomainError> {
    let is_phone = is_phone(&device.platform);
    // The name is the device's own. One stored before this server kept names takes the one it
    // says now.
    let name = device.device_name.is_none().then_some(said.name);
    if !is_phone {
        if name.is_some() {
            let named = PushDeviceChange {
                device_name: name,
                ..PushDeviceChange::default()
            };
            state.store.change_push_device(&device.id, named).await?;
        }
        return Ok(registered(&device.id, true, device.is_verified, None));
    }
    let change = PushDeviceChange {
        device_name: name,
        is_verified: Some(true),
        critical_alerts_enabled: said.rings_through,
        only_with_token: Some(said.token),
        ..PushDeviceChange::default()
    };
    match state.store.change_push_device(&device.id, change).await {
        Ok(true) => Ok(registered(
            &device.id,
            true,
            true,
            Some(said.rings_through.unwrap_or(device.critical_alerts_enabled)),
        )),
        // Changed since it was read: said as it is now.
        Ok(false) => {
            let now = state.store.get_push_device(&device.id).await?;
            Ok(registered(
                &device.id,
                true,
                now.as_ref().is_some_and(|now| now.is_verified),
                now.map(|now| now.critical_alerts_enabled),
            ))
        }
        // The phone is paged as it was. Without the flag in the answer, the app tells the
        // server outright.
        Err(error) if device.is_verified => {
            tracing::error!(device = %device.id, %error, "a phone's registration was not written on its device");
            Ok(registered(&device.id, true, true, None))
        }
        Err(error) => Err(error),
    }
}

/// A phone that kept its data and got a new token takes over the device it was, with the rules
/// its owner set up for it, under the name and with the alarm it registers with now.
///
/// Only a device that no longer receives notifications: one that does may be a phone still in
/// use - an iPad set up from an iPhone's backup says the iPhone's token - and taking it over
/// would stop paging that phone. Whether the device was still like that, and is renewed now.
async fn take_over(
    state: &CoreDomainState,
    device: &PushDeviceRecord,
    previous_token: &str,
    said: &Registration,
) -> Result<bool, DomainError> {
    let change = PushDeviceChange {
        device_token: Some(said.token.clone()),
        platform: Some(said.kind.clone()),
        device_name: Some(said.name.clone()),
        is_verified: Some(true),
        gives_default_rules: false,
        critical_alerts_enabled: said.rings_through,
        critical_alert_sound: said.sound.map(str::to_string),
        critical_alert_volume: said.volume,
        only_with_token: Some(previous_token.to_string()),
        only_while_verified: Some(false),
    };
    state.store.change_push_device(&device.id, change).await
}

/// `POST /user-push/unregister`: the app's sign-out, on a phone that is to be paged for nobody
/// any more. Its devices of every project go, and a token with none is answered the same.
pub(super) async fn push_unregister(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let (_, user) = person_who_may_change(&state, &headers, query, Some(payload.clone())).await?;
    let token = required_device_token(&payload)?;
    for device in devices_with_token(&state, &user, token).await? {
        state.store.delete_push_device(&device.id).await?;
    }
    Ok(Json(json!({
        "success": true,
        "message": "Device unregistered successfully",
    })))
}

/// `POST /user-push/subscription-change`: a browser replaced its push subscription, or lost it,
/// as the Dashboard's service worker reports it.
///
/// `null` for the new one is a browser that has none any more: its devices stop being verified
/// now, rather than at the next page that does not reach them. Otherwise every web device with
/// the old one, in the projects the person is still a member of, carries the new one from now
/// on. Where this browser has already registered with the new one, the old device is marked
/// instead, or every notification would come twice.
pub(super) async fn push_subscription_change(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let (props, user) =
        person_who_may_change(&state, &headers, query, Some(payload.clone())).await?;
    let old = token_of(&payload, "oldDeviceToken")
        .ok_or_else(|| DomainError::BadData("oldDeviceToken is required".to_string()))?;
    let new = payload.get("newDeviceToken").ok_or_else(|| {
        DomainError::BadData(
            "newDeviceToken is required: the new subscription, or null when the browser has none"
                .to_string(),
        )
    })?;
    let new = match new {
        Value::Null => None,
        new => Some(web_push_subscription(new)?),
    };
    // The one it had is the one it has: nothing was replaced.
    let devices = if new == Some(old) {
        Vec::new()
    } else {
        state.store.list_push_devices_for_user(&user).await?
    };
    let carrying = |token: &str| {
        let token = token.to_string();
        devices
            .iter()
            .filter(move |device| device.device_token == token)
    };
    let not_receiving = || PushDeviceChange {
        is_verified: Some(false),
        only_with_token: Some(old.to_string()),
        only_while_verified: Some(true),
        ..PushDeviceChange::default()
    };

    let mut updated = 0u32;
    for device in carrying(old).filter(|device| device.platform == BROWSER) {
        let Some(new) = new else {
            let marked = state
                .store
                .change_push_device(&device.id, not_receiving())
                .await?;
            updated += u32::from(marked);
            continue;
        };
        if !state
            .store
            .is_active_project_member(&device.project_id, &user)
            .await?
        {
            continue;
        }
        if assert_project_standing_for_member(&state, &headers, &props, &device.project_id, &user)
            .await
            .is_err()
        {
            continue;
        }
        let is_registered_again =
            carrying(new).any(|other| other.project_id.eq_ignore_ascii_case(&device.project_id));
        if is_registered_again {
            state
                .store
                .change_push_device(&device.id, not_receiving())
                .await?;
            continue;
        }
        let renewed = PushDeviceChange {
            device_token: Some(new.to_string()),
            is_verified: Some(true),
            only_with_token: Some(old.to_string()),
            ..PushDeviceChange::default()
        };
        let is_renewed = state.store.change_push_device(&device.id, renewed).await?;
        updated += u32::from(is_renewed);
    }
    Ok(Json(json!({ "success": true, "devicesUpdated": updated })))
}

/// `POST /user-push/{deviceId}/test-notification`: a test a person sends to a device of theirs,
/// in the device's project, as a real page to it would be sent. A phone whose critical alerts
/// are on gets a critical one: its owner silences it to hear whether pages will reach them.
pub(super) async fn push_test_notification(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (props, user) = person_who_may_change(&state, &headers, query, None).await?;
    assert_push_is_on(&state).await?;
    let device = device_of(&state, &device_id, &user).await?;
    assert_may_send_test_in(&state, &headers, &props, &device.project_id, &user).await?;
    if !device.is_verified {
        let message = if is_phone(&device.platform) {
            PHONE_NOT_RECEIVING_MESSAGE
        } else {
            BROWSER_NOT_RECEIVING_MESSAGE
        };
        return Err(DomainError::BadData(message.to_string()));
    }
    let is_critical = is_phone(&device.platform) && device.critical_alerts_enabled;
    if let Some(pool) = state.store.pg_pool() {
        send_test_push(&state, pool, &device, is_critical).await?;
    }
    Ok(Json(json!({
        "success": true,
        "message": "Test notification sent successfully",
        "isCriticalAlert": is_critical,
    })))
}

async fn send_test_push(
    state: &CoreDomainState,
    pool: &PgPool,
    device: &PushDeviceRecord,
    is_critical: bool,
) -> Result<(), DomainError> {
    let (title, body) = if is_critical {
        (
            "Test Critical Alert from OneUptime",
            "This is a test critical alert. If your device is silenced or in Do Not Disturb and you heard this, on-call pages will reach you.",
        )
    } else {
        (
            "Test Notification from OneUptime",
            "This is a test notification to verify your device is working correctly.",
        )
    };
    let target = ExpoPushTarget {
        to: device.device_token.clone(),
        title: title.to_string(),
        body: body.to_string(),
        url: Some("/dashboard".to_string()),
        level: if is_critical {
            PushDeliveryLevel::Critical
        } else {
            PushDeliveryLevel::Standard
        },
        // With the alarm, and as loud, as a real page would be.
        sound_name: Some(device.critical_alert_sound.clone()),
        volume: Some(device.critical_alert_volume as f32 / 100.0),
        platform: if device.platform == "ios" {
            ExpoPlatform::Ios
        } else {
            ExpoPlatform::Android
        },
        category_id: None,
        data: BTreeMap::from([("type".to_string(), "generic".to_string())]),
    };
    let about = NotificationAbout {
        project_id: Uuid::parse_str(&device.project_id).ok(),
        user_id: Uuid::parse_str(&device.user_id).ok(),
        ..NotificationAbout::default()
    };
    let presentation = PushPresentation {
        tag: Some("test-notification".to_string()),
        ..PushPresentation::default()
    };
    let outcome = build_live_channel_dispatcher(state, pool)
        .send_push_with_presentation(
            target,
            Some(&device.platform),
            device.device_name.as_deref(),
            &about,
            &presentation,
        )
        .await;
    if outcome.sent {
        return Ok(());
    }
    Err(DomainError::BadData(format!(
        "Failed to send test notification: {}",
        outcome.status_message
    )))
}

/// The phones of `user` registered with this token, one per project. A token no device has is
/// refused, and so is a browser's, which cannot ring through silent mode: a setting kept for it
/// would read back as though it did something.
async fn phones_with_token(
    state: &CoreDomainState,
    user: &str,
    token: &str,
) -> Result<Vec<PushDeviceRecord>, DomainError> {
    let mut devices = devices_with_token(state, user, token).await?;
    if devices.is_empty() {
        return Err(DomainError::BadData(
            "No registered device was found for this device token.".to_string(),
        ));
    }
    devices.retain(|device| is_phone(&device.platform));
    if devices.is_empty() {
        return Err(DomainError::BadData(
            "Critical alerts are only available on iOS and Android devices.".to_string(),
        ));
    }
    Ok(devices)
}

/// Makes `change` on each of `devices`: how many it was made on.
async fn change_each(
    state: &CoreDomainState,
    devices: &[PushDeviceRecord],
    change: &PushDeviceChange,
) -> Result<u32, DomainError> {
    let mut changed = 0u32;
    for device in devices {
        let is_changed = state
            .store
            .change_push_device(&device.id, change.clone())
            .await?;
        changed += u32::from(is_changed);
    }
    Ok(changed)
}

/// `POST /user-push/critical-alerts`: whether critical pages ring through silent mode on a
/// phone, in every project it is registered in. A request that does not say which phone, or
/// what it wants, is refused: read as "off", it would leave somebody asleep through a page.
pub(super) async fn push_critical_alerts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let (_, user) = person_who_may_change(&state, &headers, query, Some(payload.clone())).await?;
    let token = required_device_token(&payload)?;
    let stated = payload
        .get("isEnabled")
        .filter(|stated| !stated.is_null())
        .ok_or_else(|| DomainError::BadData("isEnabled is required".to_string()))?;
    let is_enabled = stated_critical_alert_flag(Some(stated)).ok_or_else(|| {
        DomainError::BadData("isEnabled must be either true or false.".to_string())
    })?;
    let phones = phones_with_token(&state, &user, token).await?;
    let change = PushDeviceChange {
        critical_alerts_enabled: Some(is_enabled),
        ..PushDeviceChange::default()
    };
    let updated = change_each(&state, &phones, &change).await?;
    Ok(Json(json!({
        "success": true,
        "isCriticalAlertEnabled": is_enabled,
        "devicesUpdated": updated,
    })))
}

/// `POST /user-push/critical-alert-preferences`: the alarm a phone's critical pages play, and
/// how loud, in every project it is registered in. Either may be left out to keep the one it
/// has; one this server cannot play is refused by name.
pub(super) async fn push_critical_alert_preferences(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let (_, user) = person_who_may_change(&state, &headers, query, Some(payload.clone())).await?;
    let token = required_device_token(&payload)?;
    let chosen = |key: &str| payload.get(key).filter(|chosen| !chosen.is_null());
    let sound = chosen("sound")
        .map(|sound| {
            known_sound(sound).ok_or_else(|| {
                DomainError::BadData(format!(
                    "sound must be one of: {}.",
                    CRITICAL_ALERT_SOUND_NAMES.join(", ")
                ))
            })
        })
        .transpose()?;
    let volume = chosen("volume")
        .map(|volume| {
            known_volume(volume).ok_or_else(|| {
                DomainError::BadData("volume must be a whole number from 10 to 100.".to_string())
            })
        })
        .transpose()?;
    if sound.is_none() && volume.is_none() {
        return Err(DomainError::BadData(
            "Give a critical alert sound, a critical alert volume, or both.".to_string(),
        ));
    }
    let phones = phones_with_token(&state, &user, token).await?;
    let change = PushDeviceChange {
        critical_alert_sound: sound.map(str::to_string),
        critical_alert_volume: volume,
        ..PushDeviceChange::default()
    };
    let updated = change_each(&state, &phones, &change).await?;
    let mut answer = json!({ "success": true, "devicesUpdated": updated });
    if let Some(sound) = sound {
        answer["criticalAlertSound"] = json!(sound);
    }
    if let Some(volume) = volume {
        answer["criticalAlertVolume"] = json!(volume);
    }
    Ok(Json(answer))
}

/// `POST /user-push/{deviceId}/verify`: pages a device again, with its owner's default rules if
/// it has none, while they are a member of its project.
pub(super) async fn push_verify(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (props, user) = person_who_may_change(&state, &headers, query, None).await?;
    let device = device_of(&state, &device_id, &user).await?;
    assert_is_member(&state, &headers, &props, &device.project_id, &user).await?;
    set_verified(&state, &device, true).await?;
    give_default_rules(&state, &device.project_id, &device.user_id, &device.id).await;
    if let Some(methods) = &state.paging_methods {
        methods.clear_readiness_cache(Some(&device.project_id));
    }
    Ok(Json(json!({})))
}

/// `POST /user-push/{deviceId}/unverify`: stops paging a device. Somebody who has left its
/// project may do this too.
pub(super) async fn push_unverify(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (_, user) = person_who_may_change(&state, &headers, query, None).await?;
    let device = device_of(&state, &device_id, &user).await?;
    set_verified(&state, &device, false).await?;
    if let Some(methods) = &state.paging_methods {
        methods.clear_readiness_cache(Some(&device.project_id));
    }
    Ok(Json(json!({})))
}

async fn set_verified(
    state: &CoreDomainState,
    device: &PushDeviceRecord,
    is_verified: bool,
) -> Result<bool, DomainError> {
    let change = PushDeviceChange {
        is_verified: Some(is_verified),
        gives_default_rules: is_verified,
        ..PushDeviceChange::default()
    };
    state.store.change_push_device(&device.id, change).await
}

/// A device added as any other record is, by an API client or Terraform, is held to what a
/// phone's or a browser's own registration is held to (`UserPushService`): one nothing can be
/// sent to would stay silent when its owner is paged.
pub(crate) struct PushDeviceHooks;

impl PushDeviceHooks {
    /// The rows of `table_name` that match, read as the server.
    async fn rows(
        ctx: HookContext<'_>,
        table_name: &str,
        query: Map<String, Value>,
        column: &str,
    ) -> Result<Vec<PgRow>, DbError> {
        let table = find_table(table_name)
            .ok_or_else(|| DbError::Database(format!("There is no {table_name} table.")))?;
        let select = Map::from_iter([(column.to_string(), Value::Bool(true))]);
        let props = InteractionProps::root_no_hooks();
        let found = ctx
            .service
            .find_by(table, query, Some(&select), None, 0, 1, &props, false)
            .await?;
        Ok(found.rows)
    }
}

#[async_trait]
impl ModelHooks for PushDeviceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let refuse = |refusal: &str| Err(DbError::BadData(refusal.to_string()));
        let settings = Self::rows(ctx, "GlobalConfig", Map::new(), "disablePushNotifications");
        if settings
            .await?
            .iter()
            .any(|settings| settings.get("disablePushNotifications") == Some(&Value::Bool(true)))
        {
            return refuse(PUSH_TURNED_OFF_MESSAGE);
        }
        let device = &create_by.data;
        let Some(token) = token_of(device, "deviceToken") else {
            return refuse(DEVICE_TOKEN_REQUIRED_MESSAGE);
        };
        match device.get("deviceType") {
            None | Some(Value::Null) => return refuse("Device type is required"),
            Some(Value::String(kind)) if kind.is_empty() => {
                return refuse("Device type is required")
            }
            Some(kind)
                if kind
                    .as_str()
                    .is_some_and(|kind| DEVICE_KINDS.contains(&kind)) => {}
            Some(_) => return refuse(&unknown_kind()),
        }
        let written = |column: &str| device.get(column).filter(|value| !value.is_null());
        if written("criticalAlertSound").is_some_and(|sound| known_sound(sound).is_none()) {
            return refuse(&format!(
                "Critical alert sound must be one of: {}.",
                CRITICAL_ALERT_SOUND_NAMES.join(", ")
            ));
        }
        if written("criticalAlertVolume").is_some_and(|volume| known_volume(volume).is_none()) {
            return refuse("Critical alert volume must be a whole number from 10 to 100.");
        }

        let user = relation_id::read_consistent(device, &["userId", "user"], "User")?
            .or_else(|| create_by.props.user_id.clone());
        let project = relation_id::read_consistent(device, &["projectId", "project"], "Project")?
            .or_else(|| create_by.props.normalized_tenant_id());
        if let (Some(user), Some(project)) = (user, project) {
            let same = Map::from_iter([
                ("deviceToken".to_string(), json!(token)),
                ("userId".to_string(), json!(user)),
                ("projectId".to_string(), json!(project)),
            ]);
            if !Self::rows(ctx, "UserPush", same, "_id").await?.is_empty() {
                return refuse("This device is already registered for push notifications");
            }
        }
        Ok(OnCreate::new(create_by))
    }
}
