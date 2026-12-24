//! The sound of a call the gateway places: what it offers, and what the other end agrees to.

use std::sync::Arc;
use std::time::Duration;

use crate::rtp::RtpSession;
use crate::sdp::{
    build_sdp_offer, generate_default_sdes_offers, parse_sdp_answer, ParsedSdpAnswer,
    SdpCryptoAttribute, SdpOfferInput,
};
use crate::srtp::{scrub_sdp_crypto_keys, SipSrtpMode, SrtpContext};
use crate::transport::SipEndpointConfig;
use crate::GatewayError;

/// The SRTP contexts an answer agrees to (`negotiateOutboundSrtp`): for the
/// first of its keys whose suite one of ours has (the same tag first), ours
/// to send and theirs to receive. None when SRTP is off, or optional and
/// not agreed; an error when it is required and not agreed.
fn negotiate_outbound_srtp(
    srtp_mode: SipSrtpMode,
    local_offers: &[SdpCryptoAttribute],
    answer: &ParsedSdpAnswer,
) -> Result<Option<(SrtpContext, SrtpContext)>, GatewayError> {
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
            return Ok(Some((
                SrtpContext::new(local.suite, &local.master_key, &local.master_salt, None)?,
                SrtpContext::new(remote.suite, &remote.master_key, &remote.master_salt, None)?,
            )));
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

/// The gateway's end of a call's sound.
pub(crate) struct Sound {
    rtp: Arc<RtpSession>,
    srtp_mode: SipSrtpMode,
    keys: Vec<SdpCryptoAttribute>,
    /// The description the other end is sent (SDP).
    pub(crate) offer: String,
}

impl Sound {
    /// Opens an audio port on `rtp`, for which it waits up to `wait`, and words the offer. The
    /// other end is to send its sound to `local_address`.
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
        let srtp_mode = endpoint.srtp();
        let keys = match srtp_mode {
            SipSrtpMode::Off => Vec::new(),
            _ => generate_default_sdes_offers(),
        };
        let offer = build_sdp_offer(&SdpOfferInput {
            local_ip: local_address.to_string(),
            local_rtp_port: port,
            srtp_mode,
            crypto_attributes: keys.clone(),
            ..SdpOfferInput::default()
        });
        Ok(Self {
            rtp,
            srtp_mode,
            keys,
            offer,
        })
    }

    /// Takes the other end's answer to the offer: the sound goes where it says from now on. When
    /// the two have none in common, it is the SIP status of that and why.
    pub(crate) async fn agree(&self, answer: &str) -> Result<(), (u16, String)> {
        let answer = parse_sdp_answer(answer).map_err(|error| (500, error.to_string()))?;
        let keys = negotiate_outbound_srtp(self.srtp_mode, &self.keys, &answer)
            .map_err(|error| (488, scrub_sdp_crypto_keys(&error.to_string())))?;
        if let Some((send, receive)) = keys {
            self.rtp.configure_srtp(send, receive);
        }
        self.rtp
            .configure_remote(
                &answer.remote_ip,
                answer.remote_rtp_port,
                answer.codec,
                answer.codec_payload_type,
                answer.telephone_event_payload_type,
            )
            .await;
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
    fn negotiate_outbound_srtp_matches_by_suite_when_tag_differs_and_handles_optional_none(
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
            crypto_attributes: vec![SdpCryptoAttribute {
                tag: 99,
                suite: first_offer.suite,
                inline_key_material: String::new(),
                master_key: [0x55_u8; 16],
                master_salt: [0x66_u8; 14],
            }],
        };
        assert!(
            negotiate_outbound_srtp(
                SipSrtpMode::Required,
                &local_offers,
                &answer_same_suite_diff_tag
            )?
            .is_some(),
            "suite-level fallback must negotiate SRTP when remote tag differs"
        );
        // Optional mode with no crypto attributes returns Ok(None).
        answer_same_suite_diff_tag.crypto_attributes.clear();
        assert!(negotiate_outbound_srtp(
            SipSrtpMode::Optional,
            &local_offers,
            &answer_same_suite_diff_tag
        )?
        .is_none());
        Ok(())
    }
}
