//! The connection to an Oracle database, as a project saves it.

use crate::connect_string::ConnectString;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::fmt;
use url::Url;

const INCOMPLETE: &str = "The Oracle connection needs a user, a password and where to connect: oracle://reader:password@db.internal:1521/ORCLPDB1, or JSON { user, password, connectString }.";

/// How an Oracle database is reached, and as whom.
#[derive(Clone, PartialEq, Eq)]
pub struct OracleSettings {
    /// The user.
    pub user: String,
    /// The user's password.
    pub password: String,
    /// Where the database is.
    pub connect_string: ConnectString,
}

impl fmt::Debug for OracleSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OracleSettings")
            .field("user", &self.user)
            .field("connect_string", &self.connect_string)
            .finish_non_exhaustive()
    }
}

impl OracleSettings {
    /// Reads `oracle://user:password@host:1521/SERVICE`, or JSON with `user`, `password` and
    /// `connectString`, or says what is wrong with it.
    pub fn read(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let read = if text.starts_with('{') {
            of_json(text)
        } else {
            of_url(text)
        };
        let is_there = |[user, password, place]: &[String; 3]| {
            !user.is_empty() && !password.is_empty() && !place.is_empty()
        };
        let [user, password, place] = read.filter(is_there).ok_or(INCOMPLETE)?;
        Ok(Self {
            user,
            password,
            connect_string: ConnectString::read(&place)?,
        })
    }
}

/// The user, the password and the connect string.
fn of_json(text: &str) -> Option<[String; 3]> {
    let read: Value = serde_json::from_str(text).ok()?;
    let first_of = |names: &[&str]| {
        let mut values = names.iter().filter_map(|name| read.get(name));
        match values.find(|value| !value.is_null()) {
            Some(Value::String(text)) => text.clone(),
            Some(other) => other.to_string(),
            None => String::new(),
        }
    };
    Some([
        first_of(&["user", "username"]).trim().to_string(),
        first_of(&["password"]),
        first_of(&["connectString", "connectionString"]),
    ])
}

/// The same.
fn of_url(text: &str) -> Option<[String; 3]> {
    let (scheme, address) = text.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("oracle") {
        return None;
    }
    // A host of a scheme that `url` knows is read as a host, and in lower case.
    let url = Url::parse(&format!("http://{address}")).ok()?;
    let decoded = |part: &str| percent_decode_str(part).decode_utf8_lossy().into_owned();
    let service = decoded(url.path().trim_start_matches('/'));
    if service.is_empty() {
        return None;
    }
    let (host, port) = (url.host_str()?, url.port().unwrap_or(1521));
    Some([
        decoded(url.username()),
        decoded(url.password().unwrap_or_default()),
        format!("{host}:{port}/{service}"),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_and_json_are_read_alike() -> Result<(), String> {
        let place = ConnectString::read("db.example.com:1522/ORCLPDB1")?;
        for text in [
            "oracle://reader:p%40ss@db.example.com:1522/ORCLPDB1",
            " ORACLE://reader:p%40ss@DB.example.com:1522/ORCLPDB1 ",
            r#"{"user":"reader","password":"p@ss","connectString":"db.example.com:1522/ORCLPDB1"}"#,
            r#"{"username":" reader ","password":"p@ss","connectionString":" db.example.com:1522/ORCLPDB1 "}"#,
            r#"{"user":null,"username":"reader","password":"p@ss","connectString":"db.example.com:1522/ORCLPDB1"}"#,
        ] {
            let read = OracleSettings::read(text)?;
            let user_and_password = (read.user.as_str(), read.password.as_str());
            assert_eq!(user_and_password, ("reader", "p@ss"), "{text}");
            assert_eq!(read.connect_string, place, "{text}");
            let shown = format!("{read:?}");
            assert!(shown.contains("db.example.com") && !shown.contains("p@ss"));
        }
        let read = OracleSettings::read("oracle://reader:12345@[2001:db8::1]/ORCL")?;
        assert_eq!(
            read.connect_string,
            ConnectString::read("[2001:db8::1]:1521/ORCL")?
        );
        let read = OracleSettings::read(
            r#"{"user":"reader","password":12345,"connectString":"db.example.com/ORCL"}"#,
        )?;
        assert_eq!(read.password, "12345");
        Ok(())
    }

    #[test]
    fn a_connection_without_all_its_parts_is_refused() {
        for text in [
            "",
            "not-an-oracle-string",
            "reader/\u{5bc6}\u{7801}@db.example.com:1521/ORCL",
            "{invalid-json",
            "[]",
            "oracle://reader@db.example.com:1521/ORCL",
            "oracle://:secret@db.example.com:1521/ORCL",
            "oracle://reader:secret@db.example.com:1521",
            "oracle://reader:secret@/ORCL",
            "oracle://:bad[url",
            "postgres://reader:secret@db.example.com/shop",
            r#"{"user":"reader","password":"","connectString":"db.example.com/ORCL"}"#,
            r#"{"user":"reader","password":"secret"}"#,
        ] {
            let said = OracleSettings::read(text).err();
            assert_eq!(said.as_deref(), Some(INCOMPLETE), "{text}");
        }
        let said = OracleSettings::read(
            r#"{"user":"reader","password":"secret","connectString":"db.example.com"}"#,
        );
        assert!(said.is_err_and(|why| why.contains("names no service")));
    }
}
