//! The SNMPv3 users whose traps and informs the probe takes: those of the devices and sites it
//! watches, as OneUptime names them every half a minute. What it costs to make a key of a
//! passphrase, a hash of a megabyte, is paid once for each user (Node:
//! `packages/Probe/Utils/Snmp/V3/SnmpV3UserTable.ts`).

use crate::monitors::snmp::{
    fit_snmp_v3_priv_key, localize_snmp_v3_password_key, parse_snmp_v3_auth_protocol,
    parse_snmp_v3_priv_protocol, parse_snmp_v3_security_level, snmp_v3_password_key,
    SnmpV3AuthProtocol, SnmpV3PrivProtocol,
};
use crate::wire::SnmpSecurityLevel;
use serde_json::{json, Map, Value};
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, OnceLock};

/// The most users of one name that a message is tried with (`MAX_CANDIDATES_PER_MESSAGE`).
const MAX_USERS_TRIED: usize = 64;

/// Configured SNMPv3 USM user allowed to authenticate/decrypt incoming v3 traps/informs.
#[derive(Clone)]
pub struct SnmpV3TrapUser {
    /// USM user name (`securityName`).
    pub user_name: String,
    /// Minimum required security level.
    pub security_level: SnmpSecurityLevel,
    /// Optional auth protocol + passphrase (required for `authNoPriv`/`authPriv`).
    pub auth: Option<(SnmpV3AuthProtocol, String)>,
    /// Optional privacy protocol + passphrase (required for `authPriv`).
    pub priv_config: Option<(SnmpV3PrivProtocol, String)>,
    /// The addresses of the devices that carry it. Traps from them are tried with it first.
    pub addresses: Vec<IpAddr>,
    /// Optional credential holder metadata echoed onto `SnmpTrap.signedBy`.
    pub signed_by: Option<Value>,
}

/// What makes a user: two with the same name, level and keys are one.
type Login = (
    String,
    SnmpSecurityLevel,
    Option<(SnmpV3AuthProtocol, String)>,
    Option<(SnmpV3PrivProtocol, String)>,
);

impl SnmpV3TrapUser {
    fn login(&self) -> Login {
        (
            self.user_name.clone(),
            self.security_level,
            self.auth.clone(),
            self.priv_config.clone(),
        )
    }
}

impl std::fmt::Debug for SnmpV3TrapUser {
    /// Without the keys: nothing that is logged may show one.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnmpV3TrapUser")
            .field("user_name", &self.user_name)
            .field("security_level", &self.security_level)
            .finish_non_exhaustive()
    }
}

/// Parses the `/probe/snmp-trap/receiver` JSON response into authorized [`SnmpV3TrapUser`] entries.
///
/// Accepts the server's `users` array (`username`/`userName`, `securityLevel`, `authProtocol`,
/// `authKey`, `privProtocol`, `privKey`, optional `addresses`, `projectId`,
/// `signedBy`/`heldBy`), skipping malformed entries or credentials with unrecognized protocols or
/// missing keys. The `engineId` that the first Rust servers send is passed over: a device that
/// was replaced has another one, and signs with the same keys. Those servers name a login once
/// for each engine ID of its devices: it is one user, held by all of them.
pub fn parse_v3_users_from_receiver_response(body: &Value) -> Vec<SnmpV3TrapUser> {
    let Some(arr) = body.get("users").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<SnmpV3TrapUser> = Vec::with_capacity(arr.len());
    let mut places = HashMap::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(user_name) = obj
            .get("username")
            .or_else(|| obj.get("userName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
        else {
            continue;
        };
        let security_level = match obj.get("securityLevel").and_then(Value::as_str) {
            Some(raw) => match parse_snmp_v3_security_level(raw) {
                Ok(lvl) => lvl,
                Err(_) => continue,
            },
            None => SnmpSecurityLevel::NoAuthNoPriv,
        };

        let auth = if security_level == SnmpSecurityLevel::NoAuthNoPriv {
            None
        } else {
            let Some(auth_key) = obj
                .get("authKey")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
            else {
                continue;
            };
            let auth_proto = match obj
                .get("authProtocol")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => match parse_snmp_v3_auth_protocol(raw) {
                    Ok(p) => p,
                    Err(_) => continue,
                },
                None => SnmpV3AuthProtocol::Md5,
            };
            Some((auth_proto, auth_key))
        };

        let priv_config = if security_level != SnmpSecurityLevel::AuthPriv {
            None
        } else {
            let Some(priv_key) = obj
                .get("privKey")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
            else {
                continue;
            };
            let priv_proto = match obj
                .get("privProtocol")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => match parse_snmp_v3_priv_protocol(raw) {
                    Ok(p) => p,
                    Err(_) => continue,
                },
                None => SnmpV3PrivProtocol::Des,
            };
            Some((priv_proto, priv_key))
        };

        let addresses = obj
            .get("addresses")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|address| address.as_str()?.trim().parse().ok())
            .collect();

        let signed_by = obj
            .get("signedBy")
            .or_else(|| obj.get("heldBy"))
            .filter(|v| v.is_object())
            .cloned()
            .or_else(|| {
                obj.get("projectId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|pid| json!({ "projectIds": [pid] }))
            });

        let user = SnmpV3TrapUser {
            user_name,
            security_level,
            auth,
            priv_config,
            addresses,
            signed_by,
        };
        match places.entry(user.login()) {
            Entry::Vacant(place) => {
                place.insert(out.len());
                out.push(user);
            }
            Entry::Occupied(place) => {
                if let Some(known) = out.get_mut(*place.get()) {
                    known.addresses.extend(user.addresses);
                    known.signed_by = holders_of_both(known.signed_by.take(), user.signed_by);
                }
            }
        }
    }
    out
}

/// Who holds a login that two entries name (`SnmpV3CredentialHolderUtil.merge`): the projects,
/// devices and sites of both. A list that one entry does not know is not known, and one longer
/// than a server takes is left out.
fn holders_of_both(one: Option<Value>, other: Option<Value>) -> Option<Value> {
    let (one, other) = (one?, other?);
    let mut holders = Map::new();
    for (list, most) in [("projectIds", 1000), ("deviceIds", 256), ("siteIds", 64)] {
        let (Some(ids), Some(more)) = (one[list].as_array(), other[list].as_array()) else {
            continue;
        };
        let mut ids = ids.clone();
        for id in more {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        if ids.len() <= most {
            holders.insert(list.to_string(), Value::Array(ids));
        }
    }
    holders
        .contains_key("projectIds")
        .then_some(Value::Object(holders))
}

/// A user with the keys of its passphrases.
pub(in crate::receivers) struct User {
    pub(super) of: SnmpV3TrapUser,
    keys: Arc<PasswordKeys>,
}

/// The keys of a user's passphrases, the same for every engine: made when they are first needed.
#[derive(Default)]
struct PasswordKeys {
    auth: OnceLock<Vec<u8>>,
    privacy: OnceLock<Vec<u8>>,
}

impl User {
    /// The protocol and the key that sign a message of the engine `engine_id`.
    pub(super) fn auth_key(&self, engine_id: &[u8]) -> Option<(SnmpV3AuthProtocol, Vec<u8>)> {
        let (protocol, passphrase) = self.of.auth.as_ref()?;
        let key = self
            .keys
            .auth
            .get_or_init(|| snmp_v3_password_key(passphrase, *protocol));
        let key = localize_snmp_v3_password_key(key, engine_id, *protocol);
        Some((*protocol, key))
    }

    /// The cipher and the key that encrypt a message of the engine `engine_id`. The key is made
    /// with the hash of the authentication protocol (RFC 3414 section 2.6).
    pub(super) fn privacy_key(&self, engine_id: &[u8]) -> Option<(SnmpV3PrivProtocol, Vec<u8>)> {
        let (hash, _) = self.of.auth.as_ref()?;
        let (cipher, passphrase) = self.of.priv_config.as_ref()?;
        let key = self
            .keys
            .privacy
            .get_or_init(|| snmp_v3_password_key(passphrase, *hash));
        let key = localize_snmp_v3_password_key(key, engine_id, *hash);
        Some((*cipher, fit_snmp_v3_priv_key(key, *hash, *cipher)))
    }

    /// Whether a message sent at `level` may be this user's: the level is the user's or a higher
    /// one, for the traps of an `authPriv` user are encrypted, and the user has the keys for it.
    pub(super) fn takes(&self, level: SnmpSecurityLevel) -> bool {
        rank(level) >= rank(self.of.security_level)
            && (level == SnmpSecurityLevel::NoAuthNoPriv || self.of.auth.is_some())
            && (level != SnmpSecurityLevel::AuthPriv || self.of.priv_config.is_some())
    }

    /// Makes the keys that are not made yet.
    pub(in crate::receivers) fn prepare_keys(&self) {
        self.auth_key(&[]);
        self.privacy_key(&[]);
    }
}

fn rank(level: SnmpSecurityLevel) -> u8 {
    match level {
        SnmpSecurityLevel::NoAuthNoPriv => 0,
        SnmpSecurityLevel::AuthNoPriv => 1,
        SnmpSecurityLevel::AuthPriv => 2,
    }
}

/// The users by name.
#[derive(Default)]
pub(super) struct Users {
    by_name: HashMap<String, Vec<Arc<User>>>,
}

impl std::fmt::Debug for Users {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Users")
            .field("count", &self.count())
            .finish()
    }
}

impl Users {
    /// Takes these users instead of the ones before. A user that stays keeps its keys.
    pub(super) fn replace(&mut self, users: Vec<SnmpV3TrapUser>) {
        let mut keys: HashMap<Login, Arc<PasswordKeys>> = self
            .by_name
            .drain()
            .flat_map(|(_, users)| users)
            .map(|user| (user.of.login(), Arc::clone(&user.keys)))
            .collect();
        for of in users {
            let keys = keys.remove(&of.login()).unwrap_or_default();
            let named_alike = self.by_name.entry(of.user_name.clone()).or_default();
            named_alike.push(Arc::new(User { of, keys }));
        }
    }

    pub(super) fn count(&self) -> usize {
        self.by_name.values().map(Vec::len).sum()
    }

    pub(super) fn all(&self) -> Vec<Arc<User>> {
        self.by_name.values().flatten().cloned().collect()
    }

    /// The users that a message sent as `name` from `sender` may be of: many projects may name
    /// their user alike, so those of the devices at that address come first.
    pub(super) fn named(&self, name: &str, sender: IpAddr) -> Vec<Arc<User>> {
        let users = self
            .by_name
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let is_of_sender = |user: &&Arc<User>| user.of.addresses.contains(&sender);
        let (of_sender, others): (Vec<_>, Vec<_>) = users.iter().partition(is_of_sender);
        let in_order = of_sender.into_iter().chain(others);
        in_order.take(MAX_USERS_TRIED).cloned().collect()
    }
}
