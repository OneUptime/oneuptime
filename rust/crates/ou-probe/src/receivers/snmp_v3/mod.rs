//! SNMPv3 traps and informs, as the User-based Security Model takes them (RFC 3412 section 7.2,
//! RFC 3414 section 3.2; Node: `packages/Probe/Utils/Snmp/V3/SnmpV3NotificationProcessor.ts`).
//!
//! A message is checked in this order: its user, its security level, its digest, its time. Only
//! then is it decrypted and read, so that nothing in a forged message counts but its user name.
//!
//! A trap is signed for the engine of the device that sends it. An inform is signed for the
//! probe's: the device asks for the probe's engine ID, boots and time first, with a message that
//! names no engine, and the Report that refuses that message tells them. A message that wants an
//! answer gets one also when it is refused; a trap never gets one.

mod engine;
mod refusals;
mod users;

pub(super) use engine::engine_id;
pub(super) use refusals::{written, Refusals};
pub use users::{parse_v3_users_from_receiver_response, SnmpV3TrapUser};

use crate::monitors::snmp::{
    acknowledge_snmp_inform, decode_snmp_v3_envelope, decode_snmp_v3_scoped_pdu,
    encode_snmp_v3_scoped_pdu, open_snmp_v3_scoped_pdu, read_snmp_v3_scoped_pdu,
    seal_snmp_v3_message, verify_snmp_v3_hmac, SnmpError, SnmpMessage, SnmpV3AuthProtocol,
    SnmpV3Envelope, SnmpV3Pdu, SnmpV3PrivProtocol, SnmpV3SecurityContext, SnmpValue, SnmpVarbind,
    PDU_INFORM_REQUEST, PDU_REPORT, PDU_TRAP_V2, SNMP_V3_ENCRYPTED, SNMP_V3_REPORTABLE,
    SNMP_V3_SIGNED,
};
use crate::wire::SnmpSecurityLevel;
use chrono::{DateTime, Utc};
use engine::{engine_time, ENGINE_BOOTS, MAX_BOOTS_AND_TIME};
use rand::Rng;
use refusals::RefusalReason;
use serde_json::Value;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use users::{User, Users};

/// How far a message's time may be from its engine's, in seconds (RFC 3414 section 2.2.3).
const TIME_WINDOW: i64 = 150;
/// The engines whose time is known: past it, the one heard of longest ago is forgotten
/// (`MAX_REMOTE_ENGINES`).
const MAX_CLOCKS: usize = 10_000;
/// The longest a user name can be, and what the probe's page shows of one.
const USER_NAME_LENGTH: usize = 32;

/// What the receiver makes of a message, and what it answers.
pub(super) struct Judged {
    pub(super) outcome: Outcome,
    pub(super) answer: Option<Vec<u8>>,
}

pub(super) enum Outcome {
    Taken(Box<Notification>),
    Refused {
        reason: &'static str,
        /// As the message names it, made safe to show.
        user_name: String,
        /// Whether it is the first of its sender, reason and user.
        is_first: bool,
    },
    /// A device asked for the probe's engine ID, boots and time.
    Asked,
    Ignored(&'static str),
}

/// A trap or an inform.
pub(super) struct Notification {
    pub(super) message: SnmpMessage,
    /// The engine of the device that sent it, when the message names it.
    pub(super) engine_id: Option<Vec<u8>>,
    /// Who holds the login it is signed with. None for one that is not signed: anyone can send
    /// its user name.
    pub(super) signed_by: Option<Value>,
}

/// What the receiver knows of SNMPv3: its users, the devices' time and what it refused.
#[derive(Debug)]
pub(super) struct SnmpV3 {
    users: Users,
    /// The boots and the time that each engine named last, by engine ID.
    clocks: HashMap<Vec<u8>, Clock>,
    refusals: Refusals,
    /// How many messages were refused for each reason: the `usmStats` counters.
    refused: HashMap<RefusalReason, u32>,
    /// Another one for each message that the probe encrypts.
    salt: u64,
}

#[derive(Debug)]
struct Clock {
    boots: i64,
    time: i64,
    named_at: DateTime<Utc>,
}

/// A message that is being judged.
struct Received<'a> {
    datagram: &'a [u8],
    envelope: SnmpV3Envelope<'a>,
    /// The probe's.
    engine_id: &'a [u8],
    at: DateTime<Utc>,
}

/// The user that signed a message, with the keys for the message's engine.
struct Signer {
    user: Arc<User>,
    auth: (SnmpV3AuthProtocol, Vec<u8>),
    privacy: Option<(SnmpV3PrivProtocol, Vec<u8>)>,
}

/// Why a message is not taken.
enum NotTaken {
    Refused {
        reason: RefusalReason,
        /// Its PDU, when that was encrypted and is read.
        pdu: Option<Box<SnmpMessage>>,
        /// Who the Report is signed for.
        signer: Option<Box<Signer>>,
    },
    /// It asks for the probe's engine ID, boots and time.
    Asked,
    Ignored(&'static str),
}

impl From<RefusalReason> for NotTaken {
    fn from(reason: RefusalReason) -> Self {
        Self::Refused {
            reason,
            pdu: None,
            signer: None,
        }
    }
}

impl Default for SnmpV3 {
    fn default() -> Self {
        Self {
            users: Users::default(),
            clocks: HashMap::new(),
            refusals: Refusals::default(),
            refused: HashMap::new(),
            salt: rand::thread_rng().gen(),
        }
    }
}

impl SnmpV3 {
    /// Takes these users instead of the ones before.
    pub(super) fn replace_users(&mut self, users: Vec<SnmpV3TrapUser>) {
        self.users.replace(users);
    }

    pub(super) fn user_count(&self) -> usize {
        self.users.count()
    }

    /// The users, to make their keys beside the receiver.
    pub(super) fn users(&self) -> Vec<Arc<User>> {
        self.users.all()
    }

    /// The refusals of the last day, as the probe's report names them.
    pub(super) fn reported_refusals(&mut self, now: DateTime<Utc>) -> Vec<Value> {
        self.refusals.reported(now)
    }

    /// Judges the message that `sender` sent to the probe, whose engine ID is `engine_id`.
    pub(super) fn judge(
        &mut self,
        engine_id: &[u8],
        datagram: &[u8],
        sender: IpAddr,
        now: DateTime<Utc>,
    ) -> Judged {
        let Ok(envelope) = decode_snmp_v3_envelope(datagram) else {
            return Judged {
                outcome: Outcome::Ignored("it is no SNMPv3 message"),
                answer: None,
            };
        };
        let received = Received {
            datagram,
            envelope,
            engine_id,
            at: now,
        };
        let user_name = shown(&received.envelope.user_name);
        match self.take(&received, sender) {
            Ok((notification, answer)) => {
                self.refusals.put_right(&sender.to_string(), &user_name);
                Judged {
                    outcome: Outcome::Taken(Box::new(notification)),
                    answer,
                }
            }
            Err(NotTaken::Ignored(why)) => Judged {
                outcome: Outcome::Ignored(why),
                answer: None,
            },
            Err(NotTaken::Asked) => Judged {
                answer: self.report(&received, RefusalReason::UnknownEngineId, None, None),
                outcome: Outcome::Asked,
            },
            Err(NotTaken::Refused {
                reason,
                pdu,
                signer,
            }) => Judged {
                answer: self.report(&received, reason, pdu.as_deref(), signer.as_deref()),
                outcome: Outcome::Refused {
                    is_first: self
                        .refusals
                        .count(&sender.to_string(), reason, &user_name, now),
                    reason: reason.name(),
                    user_name,
                },
            },
        }
    }

    /// The checks, in the order of the RFC.
    fn take(
        &mut self,
        received: &Received<'_>,
        sender: IpAddr,
    ) -> Result<(Notification, Option<Vec<u8>>), NotTaken> {
        let envelope = &received.envelope;
        let level = envelope.security_level;
        if envelope.flags & (SNMP_V3_SIGNED | SNMP_V3_ENCRYPTED) == SNMP_V3_ENCRYPTED {
            return Err(NotTaken::Ignored("it is encrypted and not signed"));
        }
        let numbers = 0..=MAX_BOOTS_AND_TIME;
        if !numbers.contains(&envelope.engine_boots) || !numbers.contains(&envelope.engine_time) {
            return Err(NotTaken::Ignored("its boots or its time is out of range"));
        }
        received.names_the_right_engine()?;

        let mut users = self.users.named(&envelope.user_name, sender);
        if users.is_empty() {
            return Err(RefusalReason::UnknownUser.into());
        }
        users.retain(|user| user.takes(level));
        if users.is_empty() {
            return Err(RefusalReason::UnsupportedSecurityLevel.into());
        }

        let signer = if level == SnmpSecurityLevel::NoAuthNoPriv {
            None
        } else {
            let signer = users.iter().find_map(|user| received.signer(user));
            let signer = signer.ok_or(RefusalReason::WrongDigest)?;
            if !self.is_in_time(received) {
                // The probe's time is signed, so that the device can set its own by it.
                return Err(NotTaken::Refused {
                    reason: RefusalReason::NotInTimeWindow,
                    pdu: None,
                    signer: received.is_for_this_probe().then(|| Box::new(signer)),
                });
            }
            Some(signer)
        };

        let (scoped, message) = received.read(signer.as_ref())?;
        let is_inform = message.pdu_tag == PDU_INFORM_REQUEST;
        if !is_inform && message.pdu_tag != PDU_TRAP_V2 {
            return Err(NotTaken::Ignored("it is neither a trap nor an inform"));
        }
        if is_inform && !received.is_for_this_probe() {
            return Err(NotTaken::Refused {
                reason: RefusalReason::UnknownEngineId,
                pdu: Some(Box::new(message)),
                signer: None,
            });
        }
        let answer = is_inform.then(|| self.acknowledge(received, &scoped, signer.as_ref()));

        // An inform is signed for the probe: the device's engine, if any, is its context's.
        let engine_id = if is_inform || envelope.engine_id.is_empty() {
            message.v3.as_ref().map(|v3| v3.context_engine_id.clone())
        } else {
            Some(envelope.engine_id.clone())
        };
        let notification = Notification {
            message,
            engine_id: engine_id.filter(|id| !id.is_empty() && id != received.engine_id),
            signed_by: signer.and_then(|signer| signer.user.of.signed_by.clone()),
        };
        Ok((notification, answer.and_then(encoded)))
    }

    /// Whether a signed message is of now (RFC 3414 section 3.2 step 7), and not one that was
    /// recorded and is sent again. The time of an inform is the probe's. The time of a trap is the
    /// device's, which its messages move on: only signed ones, so that a forged one cannot.
    fn is_in_time(&mut self, received: &Received<'_>) -> bool {
        let envelope = &received.envelope;
        let (boots, time) = (envelope.engine_boots, envelope.engine_time);
        if received.is_for_this_probe() {
            return boots == ENGINE_BOOTS && (time - engine_time(received.at)).abs() <= TIME_WINDOW;
        }
        if let Some(known) = self.clocks.get(&envelope.engine_id) {
            if known.boots == MAX_BOOTS_AND_TIME || boots < known.boots {
                return false;
            }
            if boots == known.boots && time < known.time {
                let passed = (received.at - known.named_at).num_seconds().max(0);
                let time_there = (known.time + passed).min(MAX_BOOTS_AND_TIME);
                return time_there - time <= TIME_WINDOW;
            }
        } else if self.clocks.len() >= MAX_CLOCKS {
            let oldest = self.clocks.iter().min_by_key(|(_, clock)| clock.named_at);
            if let Some(oldest) = oldest.map(|(engine_id, _)| engine_id.clone()) {
                self.clocks.remove(&oldest);
            }
        }
        let clock = Clock {
            boots,
            time,
            named_at: received.at,
        };
        self.clocks.insert(envelope.engine_id.clone(), clock);
        true
    }

    /// The Report of a refusal (RFC 3412 section 7.1), for a message that wants an answer: the
    /// counter of the reason, with the probe's engine ID, boots and time.
    fn report(
        &mut self,
        received: &Received<'_>,
        reason: RefusalReason,
        pdu: Option<&SnmpMessage>,
        signer: Option<&Signer>,
    ) -> Option<Vec<u8>> {
        let count = self.refused.entry(reason).or_default();
        *count = count.wrapping_add(1);
        if !received.wants_an_answer() {
            return None;
        }
        let envelope = &received.envelope;
        let read_now = match pdu {
            Some(_) => None,
            None => decode_snmp_v3_scoped_pdu(envelope, None).ok(),
        };
        let pdu = pdu.or(read_now.as_ref());
        let context = pdu.and_then(|pdu| pdu.v3.as_ref());
        let scoped_pdu = encode_snmp_v3_scoped_pdu(
            received.engine_id,
            context.map_or("", |v3| v3.context_name.as_str()),
            SnmpV3Pdu {
                pdu_tag: PDU_REPORT,
                request_id: pdu.map_or(envelope.msg_id, |pdu| pdu.request_id),
                error_status_or_non_rep: 0,
                error_index_or_max_rep: 0,
                varbinds: &[SnmpVarbind {
                    oid: reason.counter_oid(),
                    value: SnmpValue::Counter32(*count),
                }],
            },
        );
        encoded(scoped_pdu.and_then(|scoped_pdu| {
            let security = SnmpV3SecurityContext {
                user_name: signer.map_or("", |_| envelope.user_name.as_str()),
                auth: signer.map(|signer| (signer.auth.0, signer.auth.1.as_slice())),
                ..received.security_of_an_answer()
            };
            seal_snmp_v3_message(envelope.msg_id, false, security, scoped_pdu)
        }))
    }

    /// The acknowledgement of an inform, whose opened PDU is `scoped`: signed and encrypted as the
    /// inform is.
    fn acknowledge(
        &mut self,
        received: &Received<'_>,
        scoped: &[u8],
        signer: Option<&Signer>,
    ) -> Result<Vec<u8>, SnmpError> {
        self.salt = self.salt.wrapping_add(1);
        let mut salt = self.salt.to_be_bytes();
        let privacy = signer.and_then(|signer| signer.privacy.as_ref());
        if matches!(privacy, Some((SnmpV3PrivProtocol::Des, _))) {
            // RFC 3414 section 8.1.1.1: the first half of a DES salt is the engine's boots.
            salt[..4].copy_from_slice(&(ENGINE_BOOTS as u32).to_be_bytes());
        }
        let security = SnmpV3SecurityContext {
            user_name: &received.envelope.user_name,
            auth: signer.map(|signer| (signer.auth.0, signer.auth.1.as_slice())),
            privacy: privacy.map(|(cipher, key)| (*cipher, key.as_slice(), salt)),
            ..received.security_of_an_answer()
        };
        let response = acknowledge_snmp_inform(scoped)?;
        seal_snmp_v3_message(received.envelope.msg_id, false, security, response)
    }
}

impl<'a> Received<'a> {
    fn is_for_this_probe(&self) -> bool {
        self.envelope.engine_id == self.engine_id
    }

    fn wants_an_answer(&self) -> bool {
        self.envelope.flags & SNMP_V3_REPORTABLE != 0
    }

    /// Refuses a message that is not signed and wants an answer when it is for another engine or
    /// for none: a question for the probe's engine ID, or an inform. A signed one is told for an
    /// inform once its digest is right.
    fn names_the_right_engine(&self) -> Result<(), NotTaken> {
        let envelope = &self.envelope;
        if !self.wants_an_answer() || envelope.flags & SNMP_V3_SIGNED != 0 {
            return Ok(());
        }
        let names_nothing = envelope.engine_id.is_empty() || envelope.user_name.is_empty();
        let pdu = decode_snmp_v3_scoped_pdu(envelope, None).ok();
        match pdu.map(|pdu| pdu.pdu_tag) {
            Some(PDU_TRAP_V2) => Ok(()),
            Some(PDU_INFORM_REQUEST) if self.is_for_this_probe() => Ok(()),
            Some(PDU_INFORM_REQUEST) if !names_nothing => {
                Err(RefusalReason::UnknownEngineId.into())
            }
            Some(PDU_INFORM_REQUEST) => Err(NotTaken::Asked),
            _ if self.is_for_this_probe() && !names_nothing => Ok(()),
            _ => Err(NotTaken::Asked),
        }
    }

    /// `user`, with its keys for the message's engine, when it signed the message.
    fn signer(&self, user: &Arc<User>) -> Option<Signer> {
        let envelope = &self.envelope;
        let (protocol, _) = user.of.auth.as_ref()?;
        if envelope.auth_params.len() != protocol.digest_len() {
            return None;
        }
        let (protocol, key) = user.auth_key(&envelope.engine_id)?;
        if !verify_snmp_v3_hmac(self.datagram, &envelope.auth_params, &key, protocol) {
            return None;
        }
        let is_encrypted = envelope.security_level == SnmpSecurityLevel::AuthPriv;
        Some(Signer {
            user: Arc::clone(user),
            auth: (protocol, key),
            privacy: is_encrypted
                .then(|| user.privacy_key(&envelope.engine_id))
                .flatten(),
        })
    }

    /// The PDU with its context, as it came and read. A wrong key decrypts to noise: what cannot
    /// be read then was not decrypted.
    fn read(&self, signer: Option<&Signer>) -> Result<(Vec<u8>, SnmpMessage), NotTaken> {
        let envelope = &self.envelope;
        let is_encrypted = envelope.security_level == SnmpSecurityLevel::AuthPriv;
        let key = signer.and_then(|signer| signer.privacy.as_ref());
        let key = key.map(|(cipher, key)| (*cipher, key.as_slice()));
        let is_as_it_says = is_encrypted == (envelope.msg_data_tag == 0x04);
        let read = is_as_it_says
            .then(|| open_snmp_v3_scoped_pdu(envelope, key).ok())
            .flatten()
            .and_then(|scoped| {
                let message = read_snmp_v3_scoped_pdu(envelope, &scoped).ok()?;
                let is_a_pdu = (0xa0..=0xa8).contains(&message.pdu_tag);
                is_a_pdu.then(|| (scoped.into_owned(), message))
            });
        read.ok_or_else(|| {
            if is_encrypted {
                RefusalReason::DecryptionError.into()
            } else {
                NotTaken::Ignored("its PDU cannot be read")
            }
        })
    }

    /// What every answer names: the probe's engine, with its boots and its time.
    fn security_of_an_answer(&self) -> SnmpV3SecurityContext<'a> {
        SnmpV3SecurityContext {
            engine_id: self.engine_id,
            engine_boots: ENGINE_BOOTS,
            engine_time: engine_time(self.at),
            user_name: "",
            context_name: "",
            auth: None,
            privacy: None,
        }
    }
}

fn encoded(answer: Result<Vec<u8>, SnmpError>) -> Option<Vec<u8>> {
    answer
        .inspect_err(|error| {
            tracing::warn!("Could not write an answer to an SNMPv3 message: {error}")
        })
        .ok()
}

/// A name that came in a message from anyone who can reach the probe, as its page may show it.
pub(super) fn shown(name: &str) -> String {
    ou_config::js::utf16_prefix(name, USER_NAME_LENGTH)
        .chars()
        .map(|character| match character {
            '\0'..='\u{1f}' | '\u{7f}' => '?',
            shown => shown,
        })
        .collect()
}
