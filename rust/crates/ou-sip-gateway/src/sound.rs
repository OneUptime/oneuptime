//! The sound of a call: what the gateway offers or answers, and what the two ends agree on
//! (RFC 3264).

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use crate::rtp::{Cipher, RtpSession};
use crate::sdp::{
    build_sdp_answer, build_sdp_offer, generate_default_sdes_offers, generate_sdp_crypto_attribute,
    parse_sdp_answer, unix_seconds, ParsedSdpAnswer, SdpAnswerInput, SdpCryptoAttribute,
    SdpOfferInput, NOWHERE,
};
use crate::srtp::{scrub_sdp_crypto_keys, SipSrtpMode, SrtpContext};
use crate::transport::SipEndpointConfig;
use crate::GatewayError;

/// Reads what the other end says of its sound. The gateway speaks G.711 alone.
fn read(description: &str) -> Result<ParsedSdpAnswer, (u16, String)> {
    let theirs = parse_sdp_answer(description).map_err(|error| (500, error.to_string()))?;
    match &theirs.without_g711 {
        Some(formats) => Err((
            488,
            format!(
                "The gateway speaks G.711 alone (PCMU or PCMA), and the telephone system offers other sound formats: {formats}."
            ),
        )),
        None => Ok(theirs),
    }
}

/// The keys two ends encrypt their sound with.
#[derive(Debug, Clone)]
struct Keys {
    ours: SdpCryptoAttribute,
    theirs: SdpCryptoAttribute,
}

/// The keys an answer agrees to (`negotiateOutboundSrtp`): for the first of
/// its keys whose suite one of ours has (the same tag first). None when SRTP
/// is off, or optional and not agreed; an error when it is required and not
/// agreed.
fn keys_of_answer(
    srtp_mode: SipSrtpMode,
    local_offers: &[SdpCryptoAttribute],
    answer: &ParsedSdpAnswer,
) -> Result<Option<Keys>, GatewayError> {
    if srtp_mode == SipSrtpMode::Off {
        return Ok(None);
    }
    for remote in &answer.crypto_attributes {
        let local = local_offers
            .iter()
            .find(|local| local.tag == remote.tag && local.suite == remote.suite)
            .or_else(|| {
                local_offers
                    .iter()
                    .find(|local| local.suite == remote.suite)
            });
        if let Some(local) = local {
            return Ok(Some(Keys {
                ours: local.clone(),
                theirs: remote.clone(),
            }));
        }
    }
    if srtp_mode == SipSrtpMode::Required {
        return Err(GatewayError::Message(
            "SRTP is required by policy, but the remote peer did not negotiate a matching SDES-SRTP crypto suite."
                .to_string(),
        ));
    }
    Ok(None)
}

fn is_same_key(one: &SdpCryptoAttribute, other: &SdpCryptoAttribute) -> bool {
    (one.suite, one.master_key, one.master_salt)
        == (other.suite, other.master_key, other.master_salt)
}

/// How sound is encrypted from now on with `key`, when it was with `before`.
fn cipher(
    key: Option<&SdpCryptoAttribute>,
    before: Option<&SdpCryptoAttribute>,
) -> Result<Cipher, GatewayError> {
    Ok(match key {
        None => Cipher::Plain,
        Some(key) if before.is_some_and(|before| is_same_key(before, key)) => Cipher::AsBefore,
        Some(key) => Cipher::With(SrtpContext::new(
            key.suite,
            &key.master_key,
            &key.master_salt,
            None,
        )?),
    })
}

/// What the two ends agreed on.
struct Agreed {
    theirs: ParsedSdpAnswer,
    keys: Option<Keys>,
}

impl Agreed {
    /// Whether `theirs` has the other end where it was.
    fn is_where_it_was(&self, theirs: &ParsedSdpAnswer) -> bool {
        (&self.theirs.remote_ip, self.theirs.remote_rtp_port)
            == (&theirs.remote_ip, theirs.remote_rtp_port)
    }
}

/// The gateway's end of a call's sound.
pub(crate) struct Sound {
    rtp: Arc<RtpSession>,
    srtp_mode: SipSrtpMode,
    local_address: String,
    port: u16,
    session_id: String,
    /// How often the gateway has described its sound.
    version: u64,
    offer: String,
    /// The keys the offer names, one for each suite.
    offered_keys: Vec<SdpCryptoAttribute>,
    agreed: Option<Agreed>,
}

impl Sound {
    /// The sound of `rtp`, which listens on `port`. The other end is to send its own to
    /// `local_address`.
    pub(crate) fn on(
        rtp: Arc<RtpSession>,
        port: u16,
        local_address: &str,
        srtp_mode: SipSrtpMode,
    ) -> Self {
        Self {
            rtp,
            srtp_mode,
            local_address: local_address.to_string(),
            port,
            session_id: unix_seconds(),
            version: 0,
            offer: String::new(),
            offered_keys: Vec::new(),
            agreed: None,
        }
    }

    /// Opens an audio port on `rtp`, for which it waits up to `wait`, and words the offer.
    pub(crate) async fn open(
        rtp: Arc<RtpSession>,
        endpoint: &SipEndpointConfig,
        local_address: &str,
        wait: Duration,
    ) -> Result<Self, GatewayError> {
        let port = rtp
            .open_in_time(
                endpoint.rtp_bind_ip(),
                endpoint.rtp_port_min,
                endpoint.rtp_port_max,
                wait,
            )
            .await?;
        let mut sound = Self::on(rtp, port, local_address, endpoint.srtp());
        sound.offer_anew();
        Ok(sound)
    }

    /// The call it is of, and from where the telephone system signals: its sound comes from
    /// there too when an address translation is on the way.
    pub(crate) fn belongs_to(&self, call_id: &str, system: Option<IpAddr>) {
        self.rtp.belongs_to(call_id, system);
    }

    /// Whether the two ends have agreed on it.
    pub(crate) fn is_agreed(&self) -> bool {
        self.agreed.is_some()
    }

    /// The description the other end was sent last (SDP).
    pub(crate) fn offer(&self) -> &str {
        &self.offer
    }

    /// Describes the sound once more, to one who asks for it.
    pub(crate) fn offer_anew(&mut self) -> &str {
        self.version += 1;
        self.offered_keys = match self.srtp_mode {
            SipSrtpMode::Off => Vec::new(),
            _ => generate_default_sdes_offers(),
        };
        self.offer = build_sdp_offer(&SdpOfferInput {
            local_ip: self.local_address.clone(),
            local_rtp_port: self.port,
            session_id: Some(self.session_id.clone()),
            session_version: Some(self.version),
            srtp_mode: self.srtp_mode,
            crypto_attributes: self.offered_keys.clone(),
            ..SdpOfferInput::default()
        });
        &self.offer
    }

    /// Takes the other end's answer to the offer: the sound goes where it says from now on. When
    /// the two have none in common, it is the SIP status of that and why.
    pub(crate) async fn agree(&mut self, answer: &str) -> Result<(), (u16, String)> {
        let theirs = read(answer)?;
        let not_acceptable = |error: GatewayError| (488, scrub_sdp_crypto_keys(&error.to_string()));
        let keys =
            keys_of_answer(self.srtp_mode, &self.offered_keys, &theirs).map_err(not_acceptable)?;
        self.follow(theirs, keys).await.map_err(not_acceptable)
    }

    /// Answers the other end's offer: the sound goes where it says from now on. When the two have
    /// none in common it is why, and the sound stays as it was.
    pub(crate) async fn answer_to(&mut self, offer: &str) -> Result<String, String> {
        let theirs = read(offer).map_err(|(_, why)| why)?;
        let keys = match theirs.crypto_attributes.first() {
            Some(key) if self.srtp_mode != SipSrtpMode::Off => Some(Keys {
                ours: self.key_beside(key, &theirs),
                theirs: key.clone(),
            }),
            _ if theirs.takes_srtp_alone() || self.srtp_mode == SipSrtpMode::Required => {
                return Err(format!(
                    "the other end offers {} {} a key, and SIP_SRTP_MODE is {}",
                    theirs.media_protocol,
                    if theirs.crypto_attributes.is_empty() {
                        "without"
                    } else {
                        "with"
                    },
                    self.srtp_mode.as_str()
                ));
            }
            _ => None,
        };
        let answer = build_sdp_answer(&SdpAnswerInput {
            local_ip: &self.local_address,
            local_rtp_port: self.port,
            session_id: &self.session_id,
            session_version: self.version + 1,
            offer: &theirs,
            key: keys.as_ref().map(|keys| &keys.ours),
        });
        self.follow(theirs, keys)
            .await
            .map_err(|error| scrub_sdp_crypto_keys(&error.to_string()))?;
        self.version += 1;
        Ok(answer)
    }

    /// Our key beside `key` of the other end: the one we have, for as long as nothing about the
    /// other end changes.
    fn key_beside(&self, key: &SdpCryptoAttribute, theirs: &ParsedSdpAnswer) -> SdpCryptoAttribute {
        let agreed = self.agreed.as_ref();
        let had = agreed
            .filter(|agreed| agreed.is_where_it_was(theirs))
            .and_then(|agreed| agreed.keys.as_ref())
            .filter(|keys| is_same_key(&keys.theirs, key));
        match had {
            Some(keys) => SdpCryptoAttribute {
                tag: key.tag,
                ..keys.ours.clone()
            },
            None => generate_sdp_crypto_attribute(key.tag, key.suite),
        }
    }

    /// Has the sound go as `theirs` says, encrypted with `keys`.
    async fn follow(
        &mut self,
        mut theirs: ParsedSdpAnswer,
        keys: Option<Keys>,
    ) -> Result<(), GatewayError> {
        let before = self.agreed.as_ref();
        if let Some(before) = before.filter(|_| theirs.remote_ip == NOWHERE) {
            // On hold, it is where it was.
            theirs.remote_ip.clone_from(&before.theirs.remote_ip);
            theirs.remote_rtp_port = before.theirs.remote_rtp_port;
        }
        let had = before.and_then(|before| before.keys.as_ref());
        let send = cipher(
            keys.as_ref().map(|keys| &keys.ours),
            had.map(|had| &had.ours),
        )?;
        // One who moved counts its packets anew.
        let stayed = before.is_some_and(|before| before.is_where_it_was(&theirs));
        let receive = cipher(
            keys.as_ref().map(|keys| &keys.theirs),
            had.filter(|_| stayed).map(|had| &had.theirs),
        )?;
        self.rtp.follow(&theirs, send, receive).await;
        self.agreed = Some(Agreed { theirs, keys });
        Ok(())
    }

    /// The call is over, and others may have its audio port.
    pub(crate) fn close(&self) {
        self.rtp.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_of_an_answer_match_by_suite_when_tag_differs_and_handles_optional_none(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let local_offers = generate_default_sdes_offers();
        let first_offer = local_offers.first().ok_or("no local offers")?;
        let mut answer_same_suite_diff_tag = ParsedSdpAnswer {
            remote_ip: "127.0.0.1".to_owned(),
            remote_rtp_port: 10000,
            codec: crate::sdp::NegotiatedCodec::Pcmu,
            codec_payload_type: 0,
            telephone_event_payload_type: Some(101),
            media_protocol: "RTP/SAVP".to_owned(),
            is_srtp: true,
            direction: crate::sdp::SdpDirection::SendRecv,
            without_g711: None,
            crypto_attributes: vec![SdpCryptoAttribute {
                tag: 99,
                suite: first_offer.suite,
                inline_key_material: String::new(),
                master_key: [0x55_u8; 16],
                master_salt: [0x66_u8; 14],
            }],
        };
        assert!(
            keys_of_answer(
                SipSrtpMode::Required,
                &local_offers,
                &answer_same_suite_diff_tag
            )?
            .is_some(),
            "suite-level fallback must negotiate SRTP when remote tag differs"
        );
        // Optional mode with no crypto attributes returns Ok(None).
        answer_same_suite_diff_tag.crypto_attributes.clear();
        assert!(keys_of_answer(
            SipSrtpMode::Optional,
            &local_offers,
            &answer_same_suite_diff_tag
        )?
        .is_none());
        Ok(())
    }

    /// One end of a call that wants its sound encrypted, and what it hears.
    struct End {
        rtp: Arc<RtpSession>,
        sound: Sound,
        heard: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    }

    impl End {
        async fn new() -> Result<Self, GatewayError> {
            let rtp = Arc::new(RtpSession::new());
            let port = rtp.open("127.0.0.1", None, None).await?;
            let (hears, heard) = tokio::sync::mpsc::unbounded_channel();
            rtp.on_raw_frame(move |frame| {
                let _ = hears.send(frame.payload.clone());
            });
            let sound = Sound::on(Arc::clone(&rtp), port, "127.0.0.1", SipSrtpMode::Required);
            Ok(Self { rtp, sound, heard })
        }

        /// Asks `other` for its sound, and takes the answer.
        async fn asks(&mut self, other: &mut Self) -> Result<(), String> {
            let offer = self.sound.offer_anew().to_string();
            let answer = other.sound.answer_to(&offer).await?;
            self.sound.agree(&answer).await.map_err(|(_, why)| why)
        }
    }

    /// Fails unless each hears what the other says.
    async fn hear_each_other(one: &mut End, other: &mut End, says: u8) -> Result<(), String> {
        one.rtp.send_payload(&[says; 160], None, true, None);
        other.rtp.send_payload(&[says + 1; 160], None, true, None);
        for (end, sound) in [(other, says), (one, says + 1)] {
            let heard = tokio::time::timeout(Duration::from_secs(5), end.heard.recv()).await;
            if heard != Ok(Some(vec![sound; 160])) {
                return Err(format!("{sound} was not heard: {heard:?}"));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_encrypted_call_is_agreed_on_anew() -> Result<(), Box<dyn std::error::Error>> {
        let (mut one, mut other) = (End::new().await?, End::new().await?);
        one.asks(&mut other).await?;
        hear_each_other(&mut one, &mut other, 1).await?;

        // Asked for the same once more, nothing changes: the key stays.
        let offer = one.sound.offer().to_string();
        let keys = |sdp: &str| parse_sdp_answer(sdp).map(|sound| sound.crypto_attributes);
        let answers = [
            other.sound.answer_to(&offer).await?,
            other.sound.answer_to(&offer).await?,
        ];
        assert_eq!(keys(&answers[0])?, keys(&answers[1])?);
        hear_each_other(&mut one, &mut other, 3).await?;

        other.asks(&mut one).await?;
        hear_each_other(&mut one, &mut other, 5).await?;

        // The call goes to somebody else, who has a key of their own.
        let mut third = End::new().await?;
        third.asks(&mut one).await?;
        hear_each_other(&mut one, &mut third, 7).await?;

        // What is not encrypted is refused, and nothing changes.
        let plain: String = third
            .sound
            .offer()
            .lines()
            .filter(|line| !line.starts_with("a=crypto"))
            .map(|line| format!("{}\r\n", line.replace("RTP/SAVP", "RTP/AVP")))
            .collect();
        assert_eq!(
            one.sound.answer_to(&plain).await,
            Err(
                "the other end offers RTP/AVP without a key, and SIP_SRTP_MODE is required"
                    .to_string()
            )
        );
        hear_each_other(&mut one, &mut third, 9).await?;
        Ok(())
    }
}
