//! Methods that a person's notification rules name and no page can go to: an address, a number or
//! an account that is not verified, a device that no longer receives push notifications, a custom
//! channel that is turned off. The log has a line for each, by which the Dashboard says it in the
//! reader's language (`OnCallTestPageLine.ts`, `OnCallPageLine.ts`), and the emails about a page
//! that no rule could send say how it is set right.

use super::{DispatchChannel, DispatchTargetMethod};
use ou_notifications::email_templates::SafeHtml;
use uuid::Uuid;

/// What the log says of a page to a phone that no longer receives push notifications
/// (`PUSH_NOT_SENT_TO_APP_THAT_NO_LONGER_RECEIVES_MESSAGE`).
const PHONE_GONE_LINE: &str = "Push notification not sent: this device no longer receives push notifications. Open the mobile app on it to register it again.";

/// The same of a browser (`PUSH_NOT_SENT_TO_BROWSER_THAT_NO_LONGER_RECEIVES_MESSAGE`).
const BROWSER_GONE_LINE: &str = "Push notification not sent: this browser no longer receives push notifications. Register it again from User Settings > Notification Methods > Push in that browser.";

/// Where people see to their methods.
const METHODS_PAGE: &str = "User Settings > Notification Methods";

/// Where a server admin sees to the custom channels.
const CUSTOM_CHANNELS_PAGE: &str =
    "the Admin Dashboard, under Settings > Notifications > Custom Channels";

/// Why no page can go to a method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    NotVerified,
    /// The mobile app's push token, or the browser's subscription, is gone.
    PhoneGone,
    BrowserGone,
    /// A server admin turned the custom channel off.
    TurnedOff,
    /// Its address was encrypted with another secret than this server has.
    Unreadable,
}

impl Why {
    /// What `line` says, when it is one that [`UnusableMethod::line`] writes of a method on
    /// `channel`.
    pub(crate) fn read(line: &str, channel: DispatchChannel) -> Option<Self> {
        // No name holds it.
        const NAME: &str = "\0";
        let is_said_by = |why: &Self| {
            let written = UnusableMethod {
                channel,
                method_id: Uuid::nil(),
                why: *why,
                name: NAME.to_string(),
            }
            .line();
            match written.split_once(NAME) {
                Some((start, end)) => line
                    .strip_prefix(start)
                    .is_some_and(|rest| rest.ends_with(end)),
                None => line == written,
            }
        };
        let whys: &[Self] = match channel {
            DispatchChannel::Push => &[Self::PhoneGone, Self::BrowserGone],
            DispatchChannel::CustomChannel => &[Self::TurnedOff, Self::Unreadable],
            DispatchChannel::Webhook => &[Self::Unreadable],
            _ => &[Self::NotVerified],
        };
        whys.iter().copied().find(is_said_by)
    }
}

/// A method that no page can go to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UnusableMethod {
    pub(super) channel: DispatchChannel,
    pub(super) method_id: Uuid,
    pub(super) why: Why,
    /// The address, the number, or what the device or the channel is called. May be empty.
    pub(super) name: String,
}

/// Whom an email about a person's methods is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reader {
    Themselves,
    /// Somebody else, who reads no address and no number of theirs.
    AnOwner,
}

impl UnusableMethod {
    /// What the log says of a page that a rule sends there.
    pub(super) fn line(&self) -> String {
        let name = self.name.as_str();
        match (self.why, self.channel) {
            (Why::PhoneGone, _) => PHONE_GONE_LINE.to_string(),
            (Why::BrowserGone, _) => BROWSER_GONE_LINE.to_string(),
            (Why::TurnedOff, _) if name.is_empty() => {
                "Not sent: the custom channel is turned off.".to_string()
            }
            (Why::TurnedOff, _) => format!("Not sent: {name} is turned off."),
            (Why::Unreadable, DispatchChannel::CustomChannel) => format!(
                "Not sent: this server can no longer read the settings of {name}. A server admin can enter them again in {CUSTOM_CHANNELS_PAGE}."
            ),
            (Why::Unreadable, _) => format!(
                "Not sent: this server can no longer read the address of the webhook. Remove it in {METHODS_PAGE} and add it again."
            ),
            (Why::NotVerified, DispatchChannel::Email) => {
                format!("Email notification not sent because email {name} is not verified.")
            }
            (Why::NotVerified, DispatchChannel::Sms) => {
                format!("SMS not sent because phone {name} is not verified.")
            }
            (Why::NotVerified, DispatchChannel::Call) => {
                format!("Call not sent because phone {name} is not verified.")
            }
            (Why::NotVerified, DispatchChannel::WhatsApp) => {
                format!("WhatsApp message not sent because phone {name} is not verified.")
            }
            (Why::NotVerified, app) => {
                let app = app.name();
                format!("{app} message not sent because the {app} account is not verified.")
            }
        }
    }

    /// What an email to `reader` says of it: which method it is, why no page goes there, and how
    /// that is set right.
    pub(super) fn sentence(&self, reader: Reader) -> SafeHtml {
        let (whose, they) = match reader {
            Reader::Themselves => ("Your", "you"),
            Reader::AnOwner => ("Their", "they"),
        };
        let name = self.name.as_str();
        let called = if name.is_empty() {
            String::new()
        } else {
            format!(r#" "{name}""#)
        };
        let not_verified = |what: &str, by: &str| {
            let which = match reader {
                Reader::Themselves => format!("{what} {name}"),
                Reader::AnOwner => what.to_string(),
            };
            format!("{whose} {which} is not verified{by}: {they} can verify it in {METHODS_PAGE}.")
        };
        let sentence = match (self.why, self.channel) {
            (Why::PhoneGone, _) => format!(
                "{whose} phone{called} no longer receives push notifications: {they} can open the mobile app on it to register it again."
            ),
            (Why::BrowserGone, _) => format!(
                "{whose} browser{called} no longer receives push notifications: {they} can register it again in that browser, in {METHODS_PAGE} > Push."
            ),
            (Why::TurnedOff, _) => format!(
                "The custom channel{called} is turned off: a server admin can turn it on in {CUSTOM_CHANNELS_PAGE}."
            ),
            (Why::Unreadable, DispatchChannel::CustomChannel) => format!(
                "This server can no longer read the settings of the custom channel{called}: a server admin can enter them again in {CUSTOM_CHANNELS_PAGE}."
            ),
            (Why::Unreadable, _) => format!(
                "This server can no longer read the address of {} webhook: {they} can remove it in {METHODS_PAGE} and add it again.",
                whose.to_lowercase()
            ),
            (Why::NotVerified, DispatchChannel::Email) => not_verified("email address", ""),
            (Why::NotVerified, DispatchChannel::Sms) => not_verified("phone number", " for SMS"),
            (Why::NotVerified, DispatchChannel::Call) => not_verified("phone number", " for calls"),
            (Why::NotVerified, DispatchChannel::WhatsApp) => {
                not_verified("phone number", " for WhatsApp")
            }
            (Why::NotVerified, DispatchChannel::Telegram) => {
                format!("{whose} Telegram account is not verified: {they} can verify it in {METHODS_PAGE}.")
            }
            (Why::NotVerified, app) => format!(
                "{whose} {} account is not verified: {they} can remove it in {METHODS_PAGE} and add it again.",
                app.name()
            ),
        };
        SafeHtml::new().text(&sentence)
    }

    /// Whether its person sees to it, and not a server admin.
    pub(super) fn is_theirs(&self) -> bool {
        self.channel != DispatchChannel::CustomChannel
    }
}

/// The methods of a person, and the custom channels.
#[derive(Default)]
pub(super) struct UserMethods {
    /// Those that a page can go to, in the order of the fallback.
    pub(super) usable: Vec<DispatchTargetMethod>,
    pub(super) unusable: Vec<UnusableMethod>,
}

impl UserMethods {
    /// Those of the methods `named` that a page can go to, and those that none can. One that was
    /// removed is neither.
    pub(super) fn of_rule(
        &self,
        named: impl IntoIterator<Item = (DispatchChannel, Uuid)>,
    ) -> (Vec<&DispatchTargetMethod>, Vec<&UnusableMethod>) {
        let (mut usable, mut unusable) = (Vec::new(), Vec::new());
        for (channel, id) in named {
            let is_usable = |method: &&DispatchTargetMethod| {
                method.channel == channel && method.method_id == id
            };
            let is_unusable =
                |method: &&UnusableMethod| method.channel == channel && method.method_id == id;
            usable.extend(self.usable.iter().find(is_usable));
            unusable.extend(self.unusable.iter().find(is_unusable));
        }
        (usable, unusable)
    }
}

/// A line of the log for a page that a rule did not send, as the method cannot be used.
pub(super) struct UnusableLine {
    pub(super) id: Uuid,
    pub(super) rule_id: Uuid,
    pub(super) method: UnusableMethod,
}

impl UnusableLine {
    pub(super) fn new(rule_id: Uuid, method: &UnusableMethod) -> Self {
        Self {
            id: Uuid::now_v7(),
            rule_id,
            method: method.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_read_back_whatever_the_method_is_called() {
        use DispatchChannel::{Call, CustomChannel, Email, Push, Slack, Sms, Webhook, WhatsApp};
        for (channel, why, name) in [
            (Email, Why::NotVerified, "ada@example.com"),
            (Sms, Why::NotVerified, "+1 555 010 0100"),
            (Call, Why::NotVerified, "+1 555 010 0100"),
            (WhatsApp, Why::NotVerified, "+1 555 010 0100"),
            (Slack, Why::NotVerified, "ada"),
            (Push, Why::PhoneGone, "Pixel"),
            (Push, Why::BrowserGone, "Firefox"),
            (CustomChannel, Why::TurnedOff, "Radio is turned off."),
            (CustomChannel, Why::TurnedOff, ""),
            (CustomChannel, Why::Unreadable, "Radio"),
            (Webhook, Why::Unreadable, "Lamp"),
        ] {
            let line = UnusableMethod {
                channel,
                method_id: Uuid::nil(),
                why,
                name: name.to_string(),
            }
            .line();
            assert_eq!(Why::read(&line, channel), Some(why), "{line}");
        }
        // Another channel's line, and a provider's own words, say nothing of a method.
        assert_eq!(Why::read(PHONE_GONE_LINE, Email), None);
        assert_eq!(Why::read("The mailbox is full.", Email), None);
    }
}
