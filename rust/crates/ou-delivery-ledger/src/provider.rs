//! What a message was handed to, where a chat message went, and which custom channel took it,
//! as `notification.send.count` says them (the Node release's `NotificationDeliveryProvider`,
//! `NotificationDestination` and `NotificationCustomChannelIdentity`). They are attributes of
//! OneUptime's own metrics for whoever runs OneUptime, and never counted in Valkey.

/// What a message was handed to (`NotificationDeliveryProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeliveryProvider {
    /// Not handed to any: it was not sent, or failed before one was picked.
    None,
    Twilio,
    /// The installation's own HTTP gateway for SMS and calls.
    SmsAndCallGateway,
    HttpTemplate,
    Smpp,
    Snpp,
    AwsEndUserMessaging,
    AmazonSns,
    Telnyx,
    Vonage,
    Plivo,
    AzureCommunicationServices,
    Sinch,
    SipVoiceGateway,
    Smtp,
    SendGrid,
    AmazonSes,
    Mailgun,
    Postmark,
    Resend,
    MicrosoftGraph,
    /// Expo's push service, with this installation's Expo access token.
    Expo,
    /// Expo through OneUptime's push relay, for installations without a token.
    PushRelay,
    /// A browser's push service (VAPID).
    WebPush,
    /// A self-hosted or third-party UnifiedPush distributor (RFC 8291).
    UnifiedPush,
    MetaWhatsApp,
    TelegramBotApi,
    Slack,
    MicrosoftTeams,
    Mattermost,
    Matrix,
    Webhook,
    CustomChannel,
}

/// Each provider, as the metric's `notification.provider` says it.
const PROVIDERS: [(DeliveryProvider, &str); 33] = [
    (DeliveryProvider::None, "none"),
    (DeliveryProvider::Twilio, "twilio"),
    (DeliveryProvider::SmsAndCallGateway, "sms_and_call_gateway"),
    (DeliveryProvider::HttpTemplate, "http_template"),
    (DeliveryProvider::Smpp, "smpp"),
    (DeliveryProvider::Snpp, "snpp"),
    (
        DeliveryProvider::AwsEndUserMessaging,
        "aws_end_user_messaging",
    ),
    (DeliveryProvider::AmazonSns, "amazon_sns"),
    (DeliveryProvider::Telnyx, "telnyx"),
    (DeliveryProvider::Vonage, "vonage"),
    (DeliveryProvider::Plivo, "plivo"),
    (
        DeliveryProvider::AzureCommunicationServices,
        "azure_communication_services",
    ),
    (DeliveryProvider::Sinch, "sinch"),
    (DeliveryProvider::SipVoiceGateway, "sip_voice_gateway"),
    (DeliveryProvider::Smtp, "smtp"),
    (DeliveryProvider::SendGrid, "sendgrid"),
    (DeliveryProvider::AmazonSes, "amazon_ses"),
    (DeliveryProvider::Mailgun, "mailgun"),
    (DeliveryProvider::Postmark, "postmark"),
    (DeliveryProvider::Resend, "resend"),
    (DeliveryProvider::MicrosoftGraph, "microsoft_graph"),
    (DeliveryProvider::Expo, "expo"),
    (DeliveryProvider::PushRelay, "push_relay"),
    (DeliveryProvider::WebPush, "web_push"),
    (DeliveryProvider::UnifiedPush, "unified_push"),
    (DeliveryProvider::MetaWhatsApp, "meta_whatsapp"),
    (DeliveryProvider::TelegramBotApi, "telegram_bot_api"),
    (DeliveryProvider::Slack, "slack"),
    (DeliveryProvider::MicrosoftTeams, "microsoft_teams"),
    (DeliveryProvider::Mattermost, "mattermost"),
    (DeliveryProvider::Matrix, "matrix"),
    (DeliveryProvider::Webhook, "webhook"),
    (DeliveryProvider::CustomChannel, "custom_channel"),
];

impl DeliveryProvider {
    /// As the metric says it: "sms_and_call_gateway".
    pub fn as_str(self) -> &'static str {
        PROVIDERS
            .iter()
            .find(|(provider, _)| *provider == self)
            .map_or("none", |(_, text)| *text)
    }
}

/// Where a Slack, Microsoft Teams or Mattermost message went, and which webhook messages went
/// to a status page subscriber (`NotificationDestination`). Every other message goes to one
/// person, or to a project's own endpoint, and says no destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeliveryDestination {
    /// To one person: the notification methods' own.
    DirectMessage,
    /// Into a channel, or a Teams group chat, as the project's bot.
    Channel,
    /// To an incoming webhook somebody made: a status page subscriber's.
    IncomingWebhook,
    /// A webhook message to a status page subscriber's own endpoint.
    StatusPageSubscriber,
}

impl DeliveryDestination {
    /// As the metric's `notification.destination` says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DirectMessage => "direct_message",
            Self::Channel => "channel",
            Self::IncomingWebhook => "incoming_webhook",
            Self::StatusPageSubscriber => "status_page_subscriber",
        }
    }
}

/// The most of a custom channel's name an attribute carries (`MAX_CUSTOM_CHANNEL_NAME_LENGTH`).
pub const MAX_CUSTOM_CHANNEL_NAME_LENGTH: usize = 100;

/// Which custom channel a message went to (`NotificationCustomChannelIdentity`): the one value
/// of a metric's attributes that is not of a bounded set, since custom channels belong to the
/// installation, its admin adds a handful, and telling them apart is the point.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CustomChannelIdentity {
    /// The channel's id.
    pub id: String,
    /// Its name, as an attribute carries it: trimmed, at most
    /// [`MAX_CUSTOM_CHANNEL_NAME_LENGTH`] characters, and `None` when blank.
    pub name: Option<String>,
}

impl CustomChannelIdentity {
    /// The channel `id` named `name`; `None` for no id (`addCustomChannelAttributes`).
    pub fn of(id: impl Into<String>, name: Option<&str>) -> Option<Self> {
        let id = id.into();
        if id.is_empty() {
            return None;
        }
        let name = name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| name.chars().take(MAX_CUSTOM_CHANNEL_NAME_LENGTH).collect());
        Some(Self { id, name })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl DeliveryProvider {
        /// Every provider, in the Node release's order.
        fn all() -> impl Iterator<Item = Self> {
            PROVIDERS.iter().map(|(provider, _)| *provider)
        }
    }

    #[test]
    fn each_provider_is_named_as_node_named_it_once() {
        let names: Vec<&str> = DeliveryProvider::all()
            .map(DeliveryProvider::as_str)
            .collect();
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len());
        assert_eq!(
            DeliveryProvider::SmsAndCallGateway.as_str(),
            "sms_and_call_gateway"
        );
        assert_eq!(DeliveryProvider::AmazonSes.as_str(), "amazon_ses");
        assert_eq!(
            DeliveryDestination::IncomingWebhook.as_str(),
            "incoming_webhook"
        );
        assert_eq!(
            DeliveryDestination::StatusPageSubscriber.as_str(),
            "status_page_subscriber"
        );
    }

    #[test]
    fn a_custom_channels_name_is_trimmed_and_cut() {
        assert_eq!(CustomChannelIdentity::of("", Some("Ops")), None);
        assert_eq!(
            CustomChannelIdentity::of("c1", Some("  ")),
            Some(CustomChannelIdentity {
                id: "c1".to_string(),
                name: None
            })
        );
        let long = "é".repeat(150);
        let identity = CustomChannelIdentity::of("c1", Some(&format!(" {long} ")));
        assert_eq!(
            identity
                .and_then(|identity| identity.name)
                .map(|name| name.chars().count()),
            Some(MAX_CUSTOM_CHANNEL_NAME_LENGTH)
        );
    }
}
