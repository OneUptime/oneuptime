use super::*;
use crate::webhook_address::mask_webhook_address;
use ou_runtime::job_places::WaitsOutside;
use std::fmt;

// ============================================================================
// 3. Discord (Pinned `discord.com` / `discordapp.com`, 2,000-char fit)
// ============================================================================

/// Validates that `raw_url` is strictly a Discord webhook URL on `discord.com`
/// or `discordapp.com` (`https://.../api/webhooks/...`, also with the version of
/// the API, as `/api/v10/webhooks/...`; no credentials/port).
pub fn is_valid_discord_webhook_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https"
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return false;
    }
    // An `https` URL always names a host.
    let lower = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let host_ok = matches!(
        lower.as_str(),
        "discord.com"
            | "discordapp.com"
            | "ptb.discord.com"
            | "canary.discord.com"
            | "ptb.discordapp.com"
            | "canary.discordapp.com"
    );
    let path = parsed.path().strip_prefix("/api/").unwrap_or_default();
    let is_version = |part: &str| {
        let number = part.strip_prefix('v').unwrap_or_default();
        !number.is_empty() && number.bytes().all(|digit| digit.is_ascii_digit())
    };
    let path = match path.split_once('/') {
        Some((version, path)) if is_version(version) => path,
        _ => path,
    };
    host_ok && path.starts_with("webhooks/")
}

// ============================================================================
// 4. Expo Push (+ Relay 410/422/200 + Receipts 300/req + Token Scrubbing)
// ============================================================================

/// Push notification interruption / DND bypass level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushDeliveryLevel {
    /// Standard notification respecting Focus/DND.
    Standard,
    /// Critical alert bypassing iOS mute/Focus and Android DND channel.
    Critical,
}

/// The kind of device an Expo push goes to (Node `PushDeviceType`): Android reads
/// the channel a push names, iOS has none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExpoPlatform {
    /// An Android device (`android`).
    #[default]
    Android,
    /// An iPhone or iPad (`ios`).
    Ios,
}

/// The categories of push the On-Call app draws actions under, and so the only ones
/// a push names (Node `PushNotificationCategory.ts`): an on-call page's
/// Acknowledge and Escalate, an observer's page and a test page.
pub const PUSH_NOTIFICATION_CATEGORIES: [&str; 3] =
    ["ON_CALL_PAGE", "ON_CALL_OBSERVER_PAGE", "ON_CALL_TEST_PAGE"];

/// Single push message addressed to one Expo token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpoPushTarget {
    /// Expo push token (`ExponentPushToken[...]` or `ExpoPushToken[...]`).
    pub to: String,
    /// Notification title.
    pub title: String,
    /// Notification body text.
    pub body: String,
    /// Optional deep-link URL (preserved uncut during payload fitting).
    #[serde(default)]
    pub url: Option<String>,
    /// Critical vs Standard alert level.
    pub level: PushDeliveryLevel,
    /// The critical alarm sound the device chose (`default`, `klaxon`, `siren`,
    /// `digital`, `smoke_alarm`, `rising`); any other value is the system default.
    #[serde(default)]
    pub sound_name: Option<String>,
    /// Critical volume (`0.1..=1.0`, default `1.0`), sent in whole percent.
    #[serde(default)]
    pub volume: Option<f32>,
    /// The device's kind: an iPhone is sent no Android channel.
    #[serde(default)]
    pub platform: ExpoPlatform,
    /// The actions the app draws under the push (one of
    /// [`PUSH_NOTIFICATION_CATEGORIES`]); any other is left out.
    #[serde(default)]
    pub category_id: Option<String>,
    /// What the app is handed with the push (Node `PushNotificationMessage.data`):
    /// the record it is about and where it opens. `url` is added to it.
    #[serde(default)]
    pub data: BTreeMap<String, String>,
}

/// What Expo said of one push, from Expo itself or as the push relay passes it on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpoPushTicket {
    /// `"ok"` or `"error"`.
    pub status: String,
    /// Ticket ID for subsequent receipt polling (present when `status == "ok"`).
    pub id: Option<String>,
    /// Error code (e.g. `DeviceNotRegistered`).
    pub error_code: Option<String>,
    /// Human-readable message.
    pub message: Option<String>,
}

impl ExpoPushTicket {
    /// Reads Expo's ticket, or a relay's refusal, which has the shape of an error ticket.
    fn read(answer: &Value) -> Self {
        let text = |path: &str| answer.pointer(path).and_then(Value::as_str);
        Self {
            status: text("/status").unwrap_or("error").to_owned(),
            id: text("/id").map(str::to_owned),
            error_code: text("/details/error").map(str::to_owned),
            message: text("/message").map(scrub_expo_push_tokens),
        }
    }
}

/// Expo's code for a push token that is gone (Node `EXPO_DEVICE_NOT_REGISTERED`).
pub(crate) const EXPO_DEVICE_NOT_REGISTERED: &str = "DeviceNotRegistered";

/// What Expo says of a device that is gone, in words (Node
/// `EXPO_DEVICE_NOT_REGISTERED_EXPLANATION`): the relay's answer for one, too.
pub(crate) const EXPO_DEVICE_NOT_REGISTERED_EXPLANATION: &str = "Expo says this device is no longer registered for push notifications (DeviceNotRegistered): the mobile app was removed from it, or its push token is no longer valid.";

/// What is said of a push to a phone that is gone: what happened, what was done about it, and what
/// the person does next (Node `EXPO_PUSH_TOKEN_GONE_MESSAGE`).
pub(crate) fn expo_device_gone_message() -> String {
    format!("{EXPO_DEVICE_NOT_REGISTERED_EXPLANATION} The device is marked as not receiving notifications; open the mobile app on it to register it again.")
}

/// Whether a relay's `410` says Expo refused the token as gone (Node
/// `PushNotificationService.isRelayDeviceNotRegisteredAnswer`): its body names
/// `DeviceNotRegistered` in `details.error`. A `410` from anything else in the way — a
/// proxy, a relay URL pointed somewhere else — says nothing about the token.
fn is_relay_device_not_registered(answer: &Value) -> bool {
    answer.pointer("/details/error").and_then(Value::as_str) == Some(EXPO_DEVICE_NOT_REGISTERED)
}

/// Whether a relay's `422` is Expo's refusal of the push (Node
/// `PushNotificationService.getRelayExpoRefusal`): Expo's `message`, and a `details`
/// object whose `error`, when it has one, is a code. A `422` from anything else in the
/// way says nothing about the push.
fn is_relay_expo_refusal(answer: &Value) -> bool {
    let Some(Value::Object(details)) = answer.get("details") else {
        return false;
    };
    answer.get("message").is_some_and(Value::is_string)
        && details
            .get("error")
            .is_none_or(|code| code.as_str().is_some_and(|code| !code.is_empty()))
}

/// A receipt id as Expo issues them, held to 1 to 128 letters, digits and hyphens (Node
/// `PushNotificationService.isExpoPushReceiptId`).
pub(crate) fn is_expo_push_receipt_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Expo's push token forms (`Expo.isExpoPushToken`): `ExponentPushToken[...]`,
/// `ExpoPushToken[...]`, or the bare 8-4-4-4-12 form of letters and digits.
pub(crate) fn is_expo_push_token(token: &str) -> bool {
    let bracketed = (token.starts_with("ExponentPushToken[")
        || token.starts_with("ExpoPushToken["))
        && token.ends_with(']');
    bracketed || uuid_push_token_end(token.as_bytes(), 0) == Some(token.len())
}

/// Receipt status returned by Expo receipt polling (`300`/req).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpoPushReceipt {
    /// Ticket ID.
    pub ticket_id: String,
    /// `"ok"` or `"error"`.
    pub status: String,
    /// Optional error code (e.g. `DeviceNotRegistered`).
    pub error_code: Option<String>,
    /// Expo's words, without any push token.
    pub message: Option<String>,
}

/// What a push token is replaced with where people read about a send (Node
/// `PushNotificationService.withoutPushToken`).
pub(crate) const PUSH_TOKEN_MARKER: &str = "[push token]";

/// Where the `ExponentPushToken[...]` or `ExpoPushToken[...]` (any case) starting at
/// `start` ends, if one does. What is inside the brackets stops at an opening bracket as
/// well as at the closing one: a token never holds one.
pub(super) fn bracketed_push_token_end(text: &[u8], start: usize) -> Option<usize> {
    let rest = &text[start..];
    let open = ["ExponentPushToken[", "ExpoPushToken["]
        .iter()
        .find(|prefix| {
            rest.get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
        })?
        .len();
    let close = rest[open..].iter().position(|b| matches!(b, b'[' | b']'))?;
    (rest[open + close] == b']').then_some(start + open + close + 1)
}

/// Where the bare UUID form of a push token (`8-4-4-4-12` letters and digits, standing
/// as a word of its own) starting at `start` ends, if one does.
pub(super) fn uuid_push_token_end(text: &[u8], start: usize) -> Option<usize> {
    let is_word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    if start > 0 && is_word(&text[start - 1]) {
        return None;
    }
    let end = start + 36;
    let shaped = text.get(start..end)?.iter().enumerate().all(|(at, b)| {
        if matches!(at, 8 | 13 | 18 | 23) {
            *b == b'-'
        } else {
            b.is_ascii_alphanumeric()
        }
    });
    (shaped && !text.get(end).is_some_and(is_word)).then_some(end)
}

/// Every Expo push token in `text` — either bracketed form, any case, and the bare UUID
/// form Expo also takes — replaced with `[push token]`, as Node's
/// `PushNotificationService.withoutAnyPushToken` replaces them, in time in line with
/// the text (#7291): a bracket left unclosed is no token, and stays as it is.
pub fn scrub_expo_push_tokens(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        match bracketed_push_token_end(bytes, index).or_else(|| uuid_push_token_end(bytes, index)) {
            Some(end) => {
                out.push_str(&text[copied..index]);
                out.push_str(PUSH_TOKEN_MARKER);
                copied = end;
                index = end;
            }
            None => index += 1,
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// The critical alarm sounds the OneUptime app bundles (Node
/// `Common/Types/PushNotification/CriticalAlertSound.ts`): the sound's key, the file
/// an iOS push names, and the Android channel the app created with that sound — Android
/// plays a channel's sound and ignores the payload's. The first is the system default.
pub(super) const CRITICAL_ALERT_SOUNDS: [(&str, &str, &str); 6] = [
    ("default", "default", "oncall_critical"),
    ("klaxon", "oneuptime_klaxon.wav", "oncall_critical_klaxon"),
    ("siren", "oneuptime_siren.wav", "oncall_critical_siren"),
    (
        "digital",
        "oneuptime_digital.wav",
        "oncall_critical_digital",
    ),
    (
        "smoke_alarm",
        "oneuptime_smoke_alarm.wav",
        "oncall_critical_smoke_alarm",
    ),
    ("rising", "oneuptime_rising.wav", "oncall_critical_rising"),
];

/// Whether a push's data value is an address it opens, which is never cut (Node
/// `PushNotificationService.ts` `isAddress`): `http(s)://`, `//` or `/`.
pub(crate) fn is_push_address(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || value.starts_with('/')
}

/// The Android channel every push that is not critical is sent on
/// (`AndroidNotificationChannel.High`).
pub(super) const ANDROID_HIGH_CHANNEL: &str = "oncall_high";

/// The volume of a critical page as iOS takes it (Node `toCriticalAlertSoundVolume`):
/// in whole percent from 10 to 100, full when none is given; full volume is `1`, as
/// JavaScript writes it.
pub(super) fn critical_alert_volume(volume: Option<f32>) -> Value {
    let percent = volume
        .filter(|v| v.is_finite())
        .map_or(100.0, |v| (f64::from(v) * 100.0).round().clamp(10.0, 100.0));
    if percent >= 100.0 {
        Value::from(1)
    } else {
        Value::from(percent / 100.0)
    }
}

/// Builds the Expo push JSON payload as Node's `PushNotificationService`
/// (`fitMessage`, `getExpoDeliveryOptions`, `buildExpoDataPayload` and
/// `sendExpoPushBatch`) does: a critical page plays its alarm sound at its volume,
/// breaks through Focus (`interruptionLevel: critical`) and goes on the Android
/// channel of that sound; any other push plays the default sound on the
/// `oncall_high` channel. An iPhone has no channels and is sent `default`. The push
/// names its category when it is one the app knows, and hands the app its data with
/// the address it opens as `url`.
pub fn build_expo_message_json(target: &ExpoPushTarget) -> Value {
    // Node `fitMessage`: the title, the body and the data's texts are held to
    // MAX_PUSH_TEXT_BYTES together, less what the rest of the data takes as JSON; an
    // address in the data is never cut.
    let text_keys: Vec<&String> = target
        .data
        .iter()
        .filter(|(_, value)| !is_push_address(value))
        .map(|(key, _)| key)
        .collect();
    let mut texts = vec![target.title.clone(), target.body.clone()];
    let mut other_data = Map::new();
    for (key, value) in &target.data {
        if text_keys.contains(&key) {
            texts.push(value.clone());
            other_data.insert(key.clone(), Value::from(""));
        } else {
            other_data.insert(key.clone(), Value::from(value.as_str()));
        }
    }
    let budget = MAX_PUSH_TEXT_BYTES.saturating_sub(Value::Object(other_data).to_string().len());
    let fitted = fit_push_texts(&texts, budget);
    let mut data = Map::new();
    for (key, value) in &target.data {
        let at = text_keys.iter().position(|k| *k == key);
        let value = at.and_then(|i| fitted.get(i + 2)).unwrap_or(value);
        data.insert(key.clone(), Value::from(value.as_str()));
    }
    if let Some(url) = target.url.as_deref().filter(|url| !url.is_empty()) {
        data.insert("url".to_owned(), Value::from(url));
    }
    let ios = target.platform == ExpoPlatform::Ios;
    let mut message = json!({
        "to": target.to,
        "title": fitted[0],
        "body": fitted[1],
        "data": data,
        "sound": "default",
        "priority": "high",
        "channelId": if ios { "default" } else { ANDROID_HIGH_CHANNEL },
    });
    if target.level == PushDeliveryLevel::Critical {
        let (_, ios_sound_name, android_channel_id) = CRITICAL_ALERT_SOUNDS
            .iter()
            .copied()
            .find(|(sound, _, _)| Some(*sound) == target.sound_name.as_deref())
            .unwrap_or(CRITICAL_ALERT_SOUNDS[0]);
        message["sound"] = json!({
            "critical": true,
            "name": ios_sound_name,
            "volume": critical_alert_volume(target.volume)
        });
        message["channelId"] = json!(if ios { "default" } else { android_channel_id });
        message["interruptionLevel"] = json!("critical");
    }
    if let Some(category) = target
        .category_id
        .as_deref()
        .filter(|c| PUSH_NOTIFICATION_CATEGORIES.contains(c))
    {
        message["categoryId"] = json!(category);
    }
    message
}

/// Builds what the On-Call app is sent through UnifiedPush: the texts, the data, the channel and
/// the category that Expo hands an Android phone ([`build_expo_message_json`]), so that the app
/// shows a page the same way whichever of the two brings it. What is said to Expo itself is left
/// out: a push app takes no more than 4,096 bytes, encrypted.
pub(crate) fn build_unified_push_message_json(target: &ExpoPushTarget) -> Value {
    let message = build_expo_message_json(target);
    let for_the_app = ["title", "body", "data", "channelId", "categoryId"];
    for_the_app
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), message.get(name)?.clone())))
        .collect()
}

/// What a message calls the push relay.
const THE_RELAY: &str = "The push relay";

/// What the push relay answered when it is no answer for the push or its receipts.
fn relay_error(answer: &ProviderAnswer) -> MessagingError {
    if answer.status.is_success() {
        let raw = String::from_utf8_lossy(&answer.body);
        tracing::warn!(
            provider = THE_RELAY,
            status = answer.status.as_u16(),
            tries = answer.tries,
            answer = %scrubbed_provider_text(&scrub_expo_push_tokens(&raw), &[]),
            "push relay returned an unexpected success answer"
        );
        return MessagingError::Provider {
            provider: THE_RELAY.to_owned(),
            status_code: answer.status.as_u16(),
            tries: answer.tries,
            message: "This is not the answer of a push relay. Check PUSH_NOTIFICATION_RELAY_URL."
                .to_owned(),
            code: None,
        };
    }
    ProviderRefusal {
        provider: THE_RELAY,
        reason_fields: &["/message", "/error"],
        secrets: &[],
        code: None,
        scrub_push_tokens: true,
    }
    .read(answer)
}

/// What Expo answered when it refused a push or receipts request.
fn expo_refusal(
    provider: &str,
    answer: &ProviderAnswer,
    access_token: Option<&str>,
) -> MessagingError {
    let token = access_token.map(str::trim).unwrap_or_default();
    ProviderRefusal {
        provider,
        reason_fields: &["/errors/0/message"],
        secrets: &[token],
        code: None,
        scrub_push_tokens: true,
    }
    .read(answer)
}

/// How long the push relay may take to answer (Node `PUSH_RELAY_SEND_TIMEOUT_MS`): longer
/// than its own wait for Expo, so that a relay which gave up on Expo is heard saying so.
const PUSH_RELAY_TIMEOUT: Duration = Duration::from_secs(35);

/// How long Expo may take over a push, asked again or not (Node `EXPO_PUSH_SEND_TIMEOUT_MS`).
const EXPO_PUSH_TIMEOUT: Duration = Duration::from_secs(30);

/// Sends pushes to phones: to Expo with this server's access token, or through OneUptime's
/// push relay. The two are different APIs: Expo takes a list of pushes and answers tickets,
/// the relay takes one push and answers for that one.
#[derive(Clone)]
pub struct ExpoPushClient {
    /// Send endpoint (`https://exp.host/--/api/v2/push/send` or relay/mock URL).
    pub send_url: String,
    /// Receipts endpoint (`https://exp.host/--/api/v2/push/getReceipts` or relay/mock URL).
    pub receipts_url: String,
    /// Optional Expo access token.
    pub access_token: Option<String>,
    is_relay: bool,
    tries: Tries,
    client: Client,
}

impl fmt::Debug for ExpoPushClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExpoPushClient")
            .field("send_url", &self.send_url)
            .field("receipts_url", &self.receipts_url)
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("is_relay", &self.is_relay)
            .field("tries", &self.tries)
            .field("client", &self.client)
            .finish()
    }
}

impl ExpoPushClient {
    /// A client that sends to Expo itself.
    pub fn new(
        send_url: impl Into<String>,
        receipts_url: impl Into<String>,
        access_token: Option<String>,
    ) -> Self {
        Self {
            send_url: send_url.into(),
            receipts_url: receipts_url.into(),
            access_token,
            is_relay: false,
            tries: WayOut::Push.tries(),
            client: non_redirecting_client(Duration::from_secs(20)),
        }
    }

    /// A client that sends through the push relay of another OneUptime server
    /// (`/push-relay/send`, `/push-relay/receipts`), which holds the access token.
    pub fn through_relay(send_url: impl Into<String>, receipts_url: impl Into<String>) -> Self {
        Self {
            send_url: send_url.into(),
            receipts_url: receipts_url.into(),
            access_token: None,
            is_relay: true,
            tries: WayOut::Push.tries(),
            client: non_redirecting_client(PUSH_RELAY_TIMEOUT),
        }
    }

    /// Sends a push again sooner, for tests that do not wait.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_first_wait(mut self, first_wait: Duration) -> Self {
        self.tries.first_wait = first_wait;
        self
    }

    /// Whether this client sends through the push relay.
    pub fn is_relay(&self) -> bool {
        self.is_relay
    }

    /// Sends `targets` and answers what Expo said of them, in their order: 100 in a request to
    /// Expo, each in a request of its own to the relay.
    pub async fn send_batch(
        &self,
        targets: &[ExpoPushTarget],
    ) -> Result<Vec<ExpoPushTicket>, MessagingError> {
        let mut tickets = Vec::with_capacity(targets.len());
        if self.is_relay {
            for target in targets {
                tickets.push(self.send_to_relay(target).await?);
            }
            return Ok(tickets);
        }
        for chunk in targets.chunks(EXPO_PUSH_CHUNK_SIZE) {
            let messages = chunk.iter().map(build_expo_message_json).collect();
            let answered = tokio::time::timeout(EXPO_PUSH_TIMEOUT, self.send_to_expo(messages))
                .outside()
                .await
                .map_err(|_| {
                    let seconds = EXPO_PUSH_TIMEOUT.as_secs();
                    MessagingError::Transport(format!(
                        "Expo did not answer the push within {seconds} seconds."
                    ))
                })??;
            tickets.extend(answered.iter().map(ExpoPushTicket::read));
        }
        Ok(tickets)
    }

    /// Hands one push to the relay (Node `PushNotificationService.sendViaRelay`). The relay says
    /// that Expo took it, with the id of its receipt when there is one, that the device is gone
    /// (`410`), or how else Expo refused it (`422`). Any other answer is the relay's own failure.
    async fn send_to_relay(
        &self,
        target: &ExpoPushTarget,
    ) -> Result<ExpoPushTicket, MessagingError> {
        let message = build_expo_message_json(target);
        let answered = self.ask(&self.send_url, &message, self.tries).await?;
        let status = answered.status.as_u16();
        let answer: Value = serde_json::from_slice(&answered.body).unwrap_or(Value::Null);
        if answered.status.is_success() && answer.is_object() {
            return Ok(ExpoPushTicket {
                status: "ok".to_owned(),
                id: answer
                    .get("receiptId")
                    .and_then(Value::as_str)
                    .filter(|id| is_expo_push_receipt_id(id))
                    .map(str::to_owned),
                error_code: None,
                message: None,
            });
        }
        if (status == 410 && is_relay_device_not_registered(&answer))
            || (status == 422 && is_relay_expo_refusal(&answer))
        {
            return Ok(ExpoPushTicket::read(&answer));
        }
        Err(relay_error(&answered))
    }

    /// The whole answer of Expo, or of the relay, to `body`: again and again, as `tries` has it.
    async fn ask(
        &self,
        url: &str,
        body: &Value,
        tries: Tries,
    ) -> Result<ProviderAnswer, MessagingError> {
        let request = || {
            let request = self
                .client
                .post(url)
                .header(http::header::ACCEPT, "application/json")
                .json(body);
            match &self.access_token {
                Some(token) => request.bearer_auth(token),
                None => request,
            }
        };
        let who = if self.is_relay { THE_RELAY } else { "Expo" };
        let answer = tries
            .answer(request, WEBHOOK_MAX_RESPONSE_BYTES, true)
            .await
            .map_err(|unanswered| not_answered(who, unanswered))?;
        match answer.broken_off {
            Some(error) => {
                let tries = answer.tries;
                Err(not_answered(who, NoAnswer { error, tries }))
            }
            None => Ok(answer),
        }
    }

    /// The receipts of `ticket_ids`, 300 in a request. One that is not ready yet is left out.
    pub async fn poll_receipts(
        &self,
        ticket_ids: &[String],
    ) -> Result<Vec<ExpoPushReceipt>, MessagingError> {
        let mut results = Vec::new();
        for chunk in ticket_ids.chunks(EXPO_RECEIPT_CHUNK_SIZE) {
            let ids = json!({ "ids": chunk });
            let answered = if self.is_relay {
                self.ask_relay_for_receipts(&ids).await?
            } else {
                self.ask_expo_for_receipts(&ids).await?
            };
            for (ticket_id, receipt) in answered {
                let text = |path: &str| receipt.pointer(path).and_then(Value::as_str);
                results.push(ExpoPushReceipt {
                    ticket_id,
                    status: text("/status").unwrap_or("error").to_owned(),
                    error_code: text("/details/error").map(str::to_owned),
                    message: text("/message").map(scrub_expo_push_tokens),
                });
            }
        }
        Ok(results)
    }

    /// The relay's receipts (Node `getExpoPushReceiptsThroughRelay`), under `receipts`.
    async fn ask_relay_for_receipts(
        &self,
        ids: &Value,
    ) -> Result<Map<String, Value>, MessagingError> {
        let answered = self.ask(&self.receipts_url, ids, Tries::ONE).await?;
        let answer: Value = serde_json::from_slice(&answered.body).unwrap_or(Value::Null);
        match answer.get("receipts") {
            Some(Value::Object(receipts)) if answered.status.is_success() => Ok(receipts.clone()),
            _ => Err(relay_error(&answered)),
        }
    }

    /// Expo's receipts, under `data`.
    async fn ask_expo_for_receipts(
        &self,
        ids: &Value,
    ) -> Result<Map<String, Value>, MessagingError> {
        let answered = self.ask(&self.receipts_url, ids, Tries::ONE).await?;
        if !answered.status.is_success() {
            return Err(expo_refusal(
                "ExpoReceipts",
                &answered,
                self.access_token.as_deref(),
            ));
        }
        let answer: Value = serde_json::from_slice(&answered.body).unwrap_or(Value::Null);
        Ok(match answer.get("data") {
            Some(Value::Object(receipts)) => receipts.clone(),
            _ => Map::new(),
        })
    }

    /// Whether pushes are sent with an Expo access token (Node
    /// `PushNotificationService.hasExpoAccessToken`): what the push relay sends with.
    pub fn has_access_token(&self) -> bool {
        self.access_token
            .as_deref()
            .is_some_and(|token| !token.is_empty())
    }

    /// Expo's `data` to `body`, as `expo-server-sdk`'s `requestAsync` reads it: when Expo answers
    /// `200` with JSON naming no `errors`. Any other answer fails, with every push token in it
    /// scrubbed.
    async fn expo_data(
        &self,
        url: &str,
        provider: &str,
        body: &Value,
        tries: Tries,
    ) -> Result<Value, MessagingError> {
        let answered = self.ask(url, body, tries).await?;
        let refuse = || expo_refusal(provider, &answered, self.access_token.as_deref());
        if answered.status != StatusCode::OK {
            return Err(refuse());
        }
        let answer: Value = serde_json::from_slice(&answered.body).map_err(|_| refuse())?;
        if answer.get("errors").is_some_and(is_js_truthy) {
            return Err(refuse());
        }
        Ok(answer.get("data").cloned().unwrap_or(Value::Null))
    }

    /// Hands `messages` to Expo and answers its tickets, one for each.
    async fn send_to_expo(&self, messages: Vec<Value>) -> Result<Vec<Value>, MessagingError> {
        let count = messages.len();
        let payload = Value::Array(messages);
        match self
            .expo_data(&self.send_url, "ExpoPush", &payload, self.tries)
            .await?
        {
            Value::Array(tickets) if tickets.len() == count => Ok(tickets),
            other => {
                let got = match &other {
                    Value::Array(tickets) => tickets.len().to_string(),
                    _ => "none".to_owned(),
                };
                let token = self
                    .access_token
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default();
                tracing::warn!(
                    provider = "ExpoPush",
                    expected = count,
                    answer = %scrubbed_provider_text(&scrub_expo_push_tokens(&other.to_string()), &[token]),
                    "Expo returned an unexpected push tickets answer"
                );
                Err(MessagingError::Provider {
                    provider: "ExpoPush".to_owned(),
                    status_code: 200,
                    tries: 1,
                    message: format!(
                        "Expected Expo to respond with {count} {} but got {got}.",
                        if count == 1 { "ticket" } else { "tickets" }
                    ),
                    code: None,
                })
            }
        }
    }

    /// Sends one push, as Node's push relay hands it to Expo
    /// (`PushNotificationService.sendRelayPushNotification`), and answers Expo's ticket for it.
    pub async fn send_relay_push(&self, message: &Value) -> Result<Value, MessagingError> {
        let tickets = self.send_to_expo(vec![message.clone()]).await?;
        Ok(tickets.into_iter().next().unwrap_or_default())
    }

    /// The receipts Expo holds for `receipt_ids`, by id, as `expo-server-sdk`'s
    /// `getPushNotificationReceiptsAsync` reads them: a receipt not ready yet is not
    /// among them, and an answer that is no map of them fails.
    pub async fn fetch_receipts(
        &self,
        receipt_ids: &[String],
    ) -> Result<Map<String, Value>, MessagingError> {
        match self
            .expo_data(
                &self.receipts_url,
                "ExpoReceipts",
                &json!({ "ids": receipt_ids }),
                Tries::ONE,
            )
            .await?
        {
            Value::Object(receipts) => Ok(receipts),
            other => {
                let token = self
                    .access_token
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default();
                tracing::warn!(
                    provider = "ExpoReceipts",
                    answer = %scrubbed_provider_text(&scrub_expo_push_tokens(&other.to_string()), &[token]),
                    "Expo returned an unexpected receipts answer"
                );
                Err(MessagingError::Provider {
                    provider: "ExpoReceipts".to_owned(),
                    status_code: 200,
                    tries: 1,
                    message: "Expected Expo to respond with a map from receipt IDs to receipts."
                        .to_owned(),
                    code: None,
                })
            }
        }
    }
}

// ============================================================================
// 5. Web Push (Strict 6-Host WHATWG Allowlist + VAPID ES256 + 404/410 Unverify)
// ============================================================================

/// Validates a browser Web Push subscription endpoint strictly against the 6-host
/// WHATWG allowlist (`push.services.mozilla.com`, `fcm.googleapis.com`,
/// `android.googleapis.com`, `jmt17.google.com`, `notify.windows.com`,
/// `push.apple.com`), HTTPS only, no embedded credentials, no custom port.
pub fn is_allowed_web_push_endpoint(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https"
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return false;
    }
    // An `https` URL always names a host.
    let lower = parsed
        .host_str()
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    ALLOWED_WEB_PUSH_HOSTS
        .iter()
        .any(|allowed| lower == *allowed || lower.ends_with(&format!(".{allowed}")))
}

/// Builds an RFC 8292 VAPID `Authorization: vapid t=<ES256_jwt>, k=<pub>` header
/// using an ECDSA P-256 PKCS#8 private key.
pub fn build_vapid_authorization(
    endpoint: &str,
    subject: &str,
    pkcs8_private_key_der: &[u8],
    now_secs: i64,
) -> Result<String, MessagingError> {
    let parsed = Url::parse(endpoint).map_err(|e| MessagingError::Validation(e.to_string()))?;
    let origin = parsed.origin().ascii_serialization();
    let key_pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8_private_key_der)
            .map_err(|e| MessagingError::Crypto(format!("invalid VAPID P-256 key: {e}")))?;

    let header = json!({ "typ": "JWT", "alg": "ES256" });
    let claims = json!({
        "aud": origin,
        "exp": now_secs + 12 * 3_600,
        "sub": subject,
    });
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string().as_bytes()),
        URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes())
    );
    let rng = SystemRandom::new();
    let sig = key_pair
        .sign(&rng, signing_input.as_bytes())
        .map_err(crypto_error)?;
    let jwt = format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()));
    let pub_b64 = URL_SAFE_NO_PAD.encode(key_pair.public_key().as_ref());
    Ok(format!("vapid t={jwt}, k={pub_b64}"))
}

/// Delivery outcome for Web Push & UnifiedPush HTTP POSTs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushEndpointOutcome {
    /// Endpoint accepted the notification (2xx).
    Delivered,
    /// The push service answered `404` or `410`, which is kept here: the subscription is gone,
    /// and its devices stop being verified.
    UnverifySubscription(u16),
}

/// Sends an RFC 8291 encrypted Web Push notification with VAPID ES256 auth and
/// strict 6-host allowlist enforcement.
#[allow(clippy::too_many_arguments)]
pub async fn send_web_push(
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    plaintext_payload: &[u8],
    vapid_subject: &str,
    vapid_pkcs8_der: &[u8],
    enforce_allowlist: bool,
    urgency: &str,
) -> Result<PushEndpointOutcome, MessagingError> {
    if enforce_allowlist && !is_allowed_web_push_endpoint(endpoint) {
        let endpoint = mask_webhook_address(endpoint);
        return Err(MessagingError::Validation(format!(
            "Web Push endpoint '{endpoint}' is not on an allowed browser push service host"
        )));
    }
    let encrypted = encrypt_rfc8291_aes128gcm(plaintext_payload, p256dh, auth, None)?;
    let auth_header = build_vapid_authorization(
        endpoint,
        vapid_subject,
        vapid_pkcs8_der,
        chrono::Utc::now().timestamp(),
    )?;

    let client = non_redirecting_client(Duration::from_secs(15));
    let request = || {
        client
            .post(endpoint)
            .header(http::header::AUTHORIZATION, &auth_header)
            .header(http::header::CONTENT_ENCODING, "aes128gcm")
            .header(http::header::CONTENT_TYPE, "application/octet-stream")
            .header("ttl", "86400")
            .header("urgency", urgency)
            .body(encrypted.clone())
    };
    push_to_endpoint(
        "WebPush",
        "The browser's push service",
        &["/message", "/reason", "/error/message"],
        &[endpoint],
        request,
    )
    .await
}

/// What came of the push that `request` hands to a subscription's endpoint. A message calls its
/// server `who` when it is not reached, and `provider` when it refuses the push.
pub(super) async fn push_to_endpoint(
    provider: &str,
    who: &str,
    reason_fields: &[&str],
    secrets: &[&str],
    request: impl Fn() -> RequestBuilder,
) -> Result<PushEndpointOutcome, MessagingError> {
    let answer = WayOut::Push
        .tries()
        .answer(request, WEBHOOK_MAX_RESPONSE_BYTES, false)
        .await
        .map_err(|unanswered| not_answered(who, unanswered))?;
    let code = answer.status.as_u16();
    if answer.status.is_success() {
        Ok(PushEndpointOutcome::Delivered)
    } else if code == 404 || code == 410 {
        Ok(PushEndpointOutcome::UnverifySubscription(code))
    } else {
        Err(ProviderRefusal {
            provider,
            reason_fields,
            secrets,
            code: None,
            scrub_push_tokens: false,
        }
        .read(&answer))
    }
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::ExpoPushClient;

    #[test]
    fn expo_push_client_redacts_access_token_in_debug() {
        let client = ExpoPushClient::new(
            "https://exp.host/--/api/v2/push/send",
            "https://exp.host/--/api/v2/push/getReceipts",
            Some("expo-access-secret-21433".to_owned()),
        );
        let rendered = format!("{client:?}");
        assert!(rendered.contains("access_token: Some(\"[REDACTED]\")"));
        assert!(!rendered.contains("expo-access-secret-21433"));
    }
}
