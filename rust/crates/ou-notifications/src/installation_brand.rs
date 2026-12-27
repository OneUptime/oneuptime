//! WHAT THIS INSTALLATION CALLS ITSELF IN WHAT IT SENDS (Node's `ProductBrandingText`).
//!
//! An Enterprise installation can go by its own name. Messages are written with OneUptime's in
//! many places, and every text message, call and push message gets the installation's where it
//! leaves the server, so that a new one cannot forget it. The chat apps, and the pages a link in
//! a message opens, ask here too.
//!
//! Only the Enterprise module knows the name, and whether the license allows it, so the server
//! hands this crate the question at start ([`set_installation_brand`]), as it does for the emails
//! (`set_own_branding_gate`). The Community Edition answers nothing, and goes by OneUptime's name.

use std::borrow::Cow;
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};

use crate::email_templates::{replace_product_name, ONEUPTIME_PRODUCT_NAME};
use crate::push_support::DEFAULT_WEB_PUSH_ICON;
use crate::voice_sms::TwimlStep;

/// What the installation has of its own, as far as its license allows it. The rest is OneUptime's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallationBrand {
    pub product_name: Option<String>,
    /// Its logo for light backgrounds: a path on this host.
    pub logo_url: Option<String>,
    /// The icon of its browser tabs: a path on this host.
    pub icon_url: Option<String>,
}

type AskForBrand = Arc<dyn Fn() -> InstallationBrand + Send + Sync>;

static ASK_FOR_BRAND: RwLock<Option<AskForBrand>> = RwLock::new(None);

/// Sets what says how the installation names and shows itself now. The server calls this at
/// start, before it sends anything; called again, the last one set is the one asked.
///
/// `ask` is called for every message: it answers from what is already in memory.
pub fn set_installation_brand(ask: Arc<dyn Fn() -> InstallationBrand + Send + Sync>) {
    *ASK_FOR_BRAND.write() = Some(ask);
}

/// How the installation names and shows itself right now: as OneUptime until the server says
/// otherwise.
pub fn installation_brand() -> InstallationBrand {
    // Called outside the lock, so that it may wait for whatever it likes.
    let ask = ASK_FOR_BRAND.read().clone();
    ask.map(|ask| ask()).unwrap_or_default()
}

/// The name alone, for an answer that borrows it for as long as it is written. The names the
/// installation has gone by since the server started are kept for good: there are a few.
pub(crate) fn installation_name() -> &'static str {
    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let Some(name) = installation_brand().product_name else {
        return ONEUPTIME_PRODUCT_NAME;
    };
    let mut names = NAMES.lock();
    if let Some(known) = names.iter().copied().find(|known| *known == name) {
        return known;
    }
    let new: &'static str = name.leak();
    names.push(new);
    new
}

impl InstallationBrand {
    /// What the installation calls itself.
    pub fn name(&self) -> &str {
        self.product_name
            .as_deref()
            .unwrap_or(ONEUPTIME_PRODUCT_NAME)
    }

    /// What a chat's link to a page of the installation says (`getViewInProductTitle`).
    pub fn view_in_product(&self) -> String {
        format!("View in {}", self.name())
    }

    /// `text` with the installation's name for OneUptime's wherever that stands as a word: in a
    /// value that says it too, and never in an address. A text that names the installation
    /// already stays as it is, so what was written for a log can be sent as well.
    pub fn text<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let Some(name) = self.product_name.as_deref() else {
            return Cow::Borrowed(text);
        };
        if !name.contains(ONEUPTIME_PRODUCT_NAME) {
            return Cow::Owned(replace_product_name(text, name));
        }
        // A name like "OneUptime by Acme" is not put into itself.
        let around: Vec<String> = text
            .split(name)
            .map(|part| replace_product_name(part, name))
            .collect();
        Cow::Owned(around.join(name))
    }

    /// All that a call says, with the installation's name.
    pub(crate) fn steps(&self, steps: &[TwimlStep]) -> Vec<TwimlStep> {
        let mut steps = steps.to_vec();
        if self.product_name.is_some() {
            for said in steps.iter_mut().flat_map(TwimlStep::said_mut) {
                *said = self.text(said).into_owned();
            }
        }
        steps
    }

    /// The icon of a push message: the installation's in place of none, and of OneUptime's.
    pub(crate) fn push_icon<'a>(&'a self, icon: Option<&'a str>) -> Option<&'a str> {
        icon.filter(|icon| !icon.is_empty() && *icon != DEFAULT_WEB_PUSH_ICON)
            .or(self.icon_url.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice_sms::CallSentence;

    fn called(name: &str) -> InstallationBrand {
        InstallationBrand {
            product_name: Some(name.to_owned()),
            ..InstallationBrand::default()
        }
    }

    #[test]
    fn a_text_says_the_installation_s_name_where_it_said_oneuptime() {
        let acme = called("Acme Ops");
        for (text, sent) in [
            ("OneUptime: DB down.", "Acme Ops: DB down."),
            ("OneUptime's page", "Acme Ops's page"),
            (
                "Turn off in OneUptime, or open https://OneUptime.example.com/OneUptime",
                "Turn off in Acme Ops, or open https://OneUptime.example.com/OneUptime",
            ),
            ("Nothing to name", "Nothing to name"),
            ("", ""),
        ] {
            assert_eq!(acme.text(text), sent);
            assert_eq!(InstallationBrand::default().text(text), text);
        }
        assert_eq!(acme.name(), "Acme Ops");
        assert_eq!(InstallationBrand::default().name(), "OneUptime");
    }

    #[test]
    fn a_name_that_holds_oneuptime_s_is_put_in_once() {
        for name in ["OneUptime by Acme", "Acme OneUptime", "OneUptime"] {
            let brand = called(name);
            let logged = brand.text("OneUptime: turn off in OneUptime.").into_owned();
            assert_eq!(logged, format!("{name}: turn off in {name}."));
            assert_eq!(brand.text(&logged), logged);
        }
    }

    #[test]
    fn a_call_says_the_name_in_every_sentence() {
        let sentence = |text: &str| CallSentence {
            text: text.to_owned(),
            ..CallSentence::default()
        };
        let say = |name: &str| {
            vec![
                TwimlStep::Say {
                    message: format!("A call from {name}."),
                },
                TwimlStep::SaySpoken {
                    message: format!("Your {name} code."),
                    record_number: None,
                    code: Some("482913".to_owned()),
                },
                TwimlStep::Gather {
                    action_url: "https://status.example.com/OneUptime".to_owned(),
                    num_digits: 1,
                    timeout_seconds: 10,
                    intro_message: format!("{name} asks."),
                    no_input_message: Some(format!("{name} heard nothing.")),
                },
                TwimlStep::SayAndAsk {
                    sentences: vec![sentence(&format!("This is {name}.")), sentence("DB down.")],
                    question: format!("Does {name} go on?"),
                    action_url: "https://status.example.com/key".to_owned(),
                    timeout_seconds: 10,
                    no_input_message: format!("{name} hangs up."),
                },
                TwimlStep::Pause { seconds: 1 },
                TwimlStep::Hangup,
            ]
        };
        assert_eq!(called("Acme Ops").steps(&say("OneUptime")), say("Acme Ops"));
        assert_eq!(
            InstallationBrand::default().steps(&say("OneUptime")),
            say("OneUptime")
        );
    }

    #[test]
    fn a_push_message_shows_the_installation_s_icon_for_oneuptime_s() {
        let acme = InstallationBrand {
            icon_url: Some("/api/branding/favicon".to_owned()),
            ..InstallationBrand::default()
        };
        for (icon, shown) in [
            (None, Some("/api/branding/favicon")),
            (Some(""), Some("/api/branding/favicon")),
            (Some(DEFAULT_WEB_PUSH_ICON), Some("/api/branding/favicon")),
            (Some("/own.png"), Some("/own.png")),
        ] {
            assert_eq!(acme.push_icon(icon), shown);
        }
        assert_eq!(InstallationBrand::default().push_icon(None), None);
    }
}
