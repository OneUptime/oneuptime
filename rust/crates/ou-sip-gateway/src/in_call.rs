//! What the other end asks for inside a call (RFC 3261, 14.2; RFC 3311): that its sound goes
//! somewhere else from now on, that the call is on hold, or whether the gateway is still there.

use crate::sip_message::{parse_cseq_header, SipMessage};
use crate::sound::Sound;

/// The requests the gateway takes.
pub(crate) const ALLOW: &str = "INVITE, ACK, BYE, CANCEL, OPTIONS, UPDATE";

/// What a request inside a call is answered.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) status: (u16, &'static str),
    /// The gateway's description of its sound.
    pub(crate) sound: Option<String>,
}

impl Reply {
    pub(crate) const fn only(code: u16, reason: &'static str) -> Self {
        Self {
            status: (code, reason),
            sound: None,
        }
    }

    /// There is no such call.
    pub(crate) const NO_CALL: Self = Self::only(481, "Call/Transaction Does Not Exist");

    /// Its headers beside those every answer has. `contact` is where the gateway is.
    pub(crate) fn headers<'a>(&self, contact: &'a str) -> Vec<(&'a str, &'a str)> {
        let mut headers = Vec::new();
        if matches!(self.status.0, 200 | 405) {
            headers.push(("Allow", ALLOW));
        }
        if self.status.0 == 200 {
            headers.push(("Contact", contact));
        }
        if self.sound.is_some() {
            headers.push(("Content-Type", "application/sdp"));
        }
        headers
    }
}

/// A description of the gateway's sound the other end has not answered.
#[derive(Debug, PartialEq, Eq)]
enum OpenOffer {
    None,
    /// That of the INVITE the call was placed with.
    InTheCall,
    /// That of the answer to an INVITE with this number, which asked for it.
    InTheAnswerTo(u64),
}

/// The sound of a call, as the other end asks for it.
pub(crate) struct InCall {
    sound: Sound,
    /// The number of the other end's last request.
    cseq: u64,
    open_offer: OpenOffer,
}

impl InCall {
    /// A call the gateway places, whose INVITE offers `sound`.
    pub(crate) fn placed(sound: Sound) -> Self {
        Self {
            sound,
            cseq: 0,
            open_offer: OpenOffer::InTheCall,
        }
    }

    /// The call of a caller, whose INVITE had the number `cseq`.
    pub(crate) fn taken(sound: Sound, cseq: u64) -> Self {
        Self {
            sound,
            cseq,
            open_offer: OpenOffer::None,
        }
    }

    /// The call of a caller, whose INVITE had the number `cseq` and asked for `sound`: the
    /// caller's answer comes with the confirmation.
    pub(crate) fn asked(sound: Sound, cseq: u64) -> Self {
        Self {
            sound,
            cseq,
            open_offer: OpenOffer::InTheAnswerTo(cseq),
        }
    }

    pub(crate) fn sound(&self) -> &Sound {
        &self.sound
    }

    /// Takes the other end's answer to the gateway's description. When the two ends have no sound
    /// in common, it is the SIP status of that and why.
    pub(crate) async fn agree(&mut self, answer: &str) -> Result<(), (u16, String)> {
        self.open_offer = OpenOffer::None;
        self.sound.agree(answer).await
    }

    /// What `request` is answered: anything but BYE, CANCEL and ACK. What it asks for is done.
    pub(crate) async fn reply(&mut self, request: &SipMessage) -> Reply {
        let (cseq, _) = parse_cseq_header(request.header("cseq")).unwrap_or_default();
        if cseq < self.cseq {
            return Reply::only(500, "Request Out Of Order");
        }
        self.cseq = cseq;
        let is_invite = match request.method.as_deref() {
            Some("INVITE") => true,
            Some("UPDATE") => false,
            Some("OPTIONS") => return Reply::only(200, "OK"),
            _ => return Reply::only(405, "Method Not Allowed"),
        };
        let has_offer = !request.body.is_empty();
        if self.open_offer == OpenOffer::InTheCall && (is_invite || has_offer) {
            return Reply::only(491, "Request Pending");
        }
        let sound = if has_offer {
            match self.sound.answer_to(&request.body).await {
                Ok(answer) => {
                    self.open_offer = OpenOffer::None;
                    Some(answer)
                }
                // The call goes on as it was.
                Err(why) => {
                    tracing::warn!(
                        "Call {}: its sound stays as it was: {why}",
                        request.header("call-id").unwrap_or_default()
                    );
                    return Reply::only(488, "Not Acceptable Here");
                }
            }
        } else if is_invite {
            self.open_offer = OpenOffer::InTheAnswerTo(cseq);
            Some(self.sound.offer_anew().to_string())
        } else {
            None
        };
        Reply {
            status: (200, "OK"),
            sound,
        }
    }

    /// The other end confirms the answer to one of its INVITEs, and answers the gateway's
    /// description when it had asked for that.
    pub(crate) async fn confirmed(&mut self, ack: &SipMessage) {
        let (cseq, _) = parse_cseq_header(ack.header("cseq")).unwrap_or_default();
        if self.open_offer != OpenOffer::InTheAnswerTo(cseq) {
            return;
        }
        if let Err((_, why)) = self.agree(&ack.body).await {
            let call = ack.header("call-id").unwrap_or_default();
            if self.sound.is_agreed() {
                tracing::warn!("Call {call}: its sound stays as it was: {why}");
            } else {
                tracing::warn!("Inbound call {call} is ended, as it has no sound: {why}");
            }
        }
    }
}
