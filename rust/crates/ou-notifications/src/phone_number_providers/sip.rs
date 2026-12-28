//! The numbers of a project's own SIP Voice Gateway (Node
//! `Providers/SipVoiceGateway/SipVoiceGatewayIncomingCallProvider.ts`): the ones its settings
//! list, which the customer's phone system owns. Nothing is asked of anybody for them.

use url::Url;

use super::{missing, PhoneNumberError, ProviderSettings};
use crate::voice_sms::{OwnedPhoneNumber, PurchasedPhoneNumber};

const NOT_SEARCHED: &str = "SIP Voice Gateway uses on-premises DIDs provisioned on your SIP PBX (such as Wazo, Asterisk, FreePBX, Cisco CUCM, or Avaya). Add your local DIDs under Inbound SIP DIDs and choose Assign Existing Number instead.";
const NOT_BOUGHT: &str = "SIP Voice Gateway does not purchase cloud phone numbers. Provision the DID on your SIP PBX and assign it as an existing number.";

pub(super) struct SipGateway {
    numbers: Vec<String>,
    gateway_url: String,
}

impl SipGateway {
    pub(super) fn new(settings: &ProviderSettings) -> Result<Self, PhoneNumberError> {
        let gateway_url = settings
            .setting("gatewayUrl")
            .ok_or_else(|| missing("SIP Voice Gateway: Gateway URL is required."))?;
        if !Url::parse(&gateway_url).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) {
            return Err(missing(
                "SIP Voice Gateway: Gateway URL must be a valid http:// or https:// URL.",
            ));
        }
        let is_port = |port: f64| port.fract() == 0.0 && (1.0..=65535.0).contains(&port);
        if settings
            .number("sipPbxPort")
            .is_some_and(|port| !is_port(port))
        {
            return Err(missing(
                "SIP Voice Gateway: SIP PBX Port must be an integer between 1 and 65535.",
            ));
        }
        let listed = settings.setting("inboundPhoneNumbers").unwrap_or_default();
        let mut numbers: Vec<String> = Vec::new();
        for number in listed.split([',', '\n']).map(str::trim) {
            if !number.is_empty() && !numbers.iter().any(|known| known == number) {
                numbers.push(number.to_owned());
            }
        }
        if numbers.is_empty() {
            // The number its calls go out from takes them too.
            let own = settings
                .setting("fromNumber")
                .or_else(|| settings.setting("callerId"));
            numbers.extend(own);
        }
        Ok(Self {
            numbers,
            gateway_url: gateway_url.trim_end_matches('/').to_owned(),
        })
    }

    pub(super) fn not_searched() -> PhoneNumberError {
        PhoneNumberError::Refused(NOT_SEARCHED.to_owned())
    }

    pub(super) fn not_bought() -> PhoneNumberError {
        PhoneNumberError::Refused(NOT_BOUGHT.to_owned())
    }

    pub(super) fn owned(&self) -> Vec<OwnedPhoneNumber> {
        self.numbers
            .iter()
            .map(|number| OwnedPhoneNumber {
                sid: format!("sip:{number}"),
                phone_number: number.clone(),
                friendly_name: format!("{number} (On-Prem SIP)"),
                voice_url: Some(self.gateway_url.clone()),
            })
            .collect()
    }

    /// The number as the policy keeps it. The phone system is told nothing: its administrator
    /// routes the number to the gateway.
    pub(super) fn assign(id: &str) -> Result<PurchasedPhoneNumber, PhoneNumberError> {
        let number = id.strip_prefix("sip:").unwrap_or(id).trim();
        if number.is_empty() {
            return Err(missing("SIP Voice Gateway: phone number is required."));
        }
        Ok(PurchasedPhoneNumber {
            sid: format!("sip:{number}"),
            phone_number: number.to_owned(),
        })
    }
}
