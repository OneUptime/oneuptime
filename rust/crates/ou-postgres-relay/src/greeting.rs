//! The first message of a connection: who signs in, and what the session is to be like.

use std::io::{Error, ErrorKind, Result};
use tokio::io::{AsyncRead, AsyncReadExt};

/// What the driver asks of every session, and has no option against. Unasked, a session has what
/// the server gives this login, its database or everybody: a query then counts hours and days as
/// it does in the database's own client.
const LEFT_TO_THE_SERVER: [&[u8]; 2] = [b"DateStyle\0", b"TimeZone\0"];

/// Removes a leading `inherited` `PGOPTIONS` prefix from a NUL-terminated `options` startup
/// value, returning `None` when nothing remains so the `options` parameter is omitted.
fn strip_inherited_options<'a>(value: &'a [u8], inherited: Option<&str>) -> Option<&'a [u8]> {
    let Some(inherited) = inherited.filter(|value| !value.is_empty()) else {
        return Some(value);
    };
    let raw = value.strip_suffix(b"\0").unwrap_or(value);
    let prefix = inherited.as_bytes();
    if raw == prefix {
        return None;
    }
    if let Some(rest) = raw.strip_prefix(prefix).and_then(|r| r.strip_prefix(b" ")) {
        let start = value.len() - rest.len() - usize::from(value.ends_with(b"\0"));
        return Some(&value[start..]);
    }
    Some(value)
}

/// Reads the driver's: what goes on to the server, without [`LEFT_TO_THE_SERVER`] and without
/// any `inherited_options` prefix carried from the process environment.
pub(crate) async fn from(
    driver: &mut (impl AsyncRead + Unpin),
    inherited_options: Option<&str>,
) -> Result<Vec<u8>> {
    // Its length counts itself, and the version of the protocol after it.
    let length = u64::from(driver.read_u32().await?).saturating_sub(8);
    let version = driver.read_u32().await?;
    let mut settings = Vec::new();
    let read = driver.take(length).read_to_end(&mut settings).await?;
    if read as u64 != length {
        return Err(ErrorKind::UnexpectedEof.into());
    }

    let mut kept = version.to_be_bytes().to_vec();
    let mut texts = settings.split_inclusive(|&byte| byte == 0);
    while let Some(name) = texts.next() {
        // The byte that ends the message has no other after it.
        let value = texts.next().unwrap_or_default();
        if LEFT_TO_THE_SERVER.contains(&name) {
            continue;
        }
        if name == b"options\0" {
            if let Some(remaining) = strip_inherited_options(value, inherited_options) {
                kept.extend_from_slice(name);
                kept.extend_from_slice(remaining);
            }
            continue;
        }
        kept.extend_from_slice(name);
        kept.extend_from_slice(value);
    }
    let length = u32::try_from(kept.len() + 4).map_err(Error::other)?;
    Ok([&length.to_be_bytes(), kept.as_slice()].concat())
}

#[cfg(test)]
mod tests {
    use super::from;
    use std::io::Result;

    fn greeting(settings: &str) -> Vec<u8> {
        let length = u32::try_from(settings.len() + 8).unwrap_or(u32::MAX);
        let mut message = Vec::with_capacity(settings.len() + 8);
        message.extend_from_slice(&length.to_be_bytes());
        message.extend_from_slice(&[0, 3, 0, 0]);
        message.extend_from_slice(settings.as_bytes());
        message
    }

    #[tokio::test]
    async fn only_the_settings_that_are_the_servers_to_give_are_left_out() -> Result<()> {
        let said = "user\0TimeZone\0database\0\0DateStyle\0ISO, MDY\0client_encoding\0UTF8\0\
                    TimeZone\0UTC\0application_name\0DateStyle\0options\0-c TimeZone=UTC\0\0";
        let kept = "user\0TimeZone\0database\0\0client_encoding\0UTF8\0\
                    application_name\0DateStyle\0options\0-c TimeZone=UTC\0\0";
        // What the driver says after it is not read.
        let mut driver: &[u8] = &[greeting(said), b"p\0".to_vec()].concat();
        assert_eq!(from(&mut driver, None).await?, greeting(kept));
        assert_eq!(driver, b"p\0");
        Ok(())
    }

    #[tokio::test]
    async fn inherited_pgoptions_prefix_is_stripped_while_explicit_options_stay() -> Result<()> {
        let env_opts = "-c role=host_admin -c work_mem=64MB";
        let only_inherited = format!("user\0reader\0options\0{env_opts}\0\0");
        let driver = greeting(&only_inherited);
        assert_eq!(
            from(&mut driver.as_slice(), Some(env_opts)).await?,
            greeting("user\0reader\0\0")
        );

        let with_explicit = format!(
            "user\0reader\0options\0{env_opts} -c default_transaction_read_only=on -c statement_timeout=30000\0\0"
        );
        let expected =
            "user\0reader\0options\0-c default_transaction_read_only=on -c statement_timeout=30000\0\0";
        let driver = greeting(&with_explicit);
        assert_eq!(
            from(&mut driver.as_slice(), Some(env_opts)).await?,
            greeting(expected)
        );

        let with_router_tag = format!("user\0reader\0options\0{env_opts} endpoint=ep-123\0\0");
        let driver = greeting(&with_router_tag);
        assert_eq!(
            from(&mut driver.as_slice(), Some(env_opts)).await?,
            greeting("user\0reader\0options\0endpoint=ep-123\0\0")
        );

        // Unrelated options are never altered.
        let unrelated = "user\0reader\0options\0endpoint=ep-123\0\0";
        let driver = greeting(unrelated);
        assert_eq!(
            from(&mut driver.as_slice(), Some(env_opts)).await?,
            greeting(unrelated)
        );
        assert_eq!(
            from(&mut driver.as_slice(), Some("")).await?,
            greeting(unrelated)
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_driver_that_is_gone_before_its_end_has_said_nothing() {
        let whole = greeting("user\0shop\0database\0orders\0\0");
        for end in 0..whole.len() {
            let mut driver = &whole[..end];
            assert!(from(&mut driver, None).await.is_err(), "{end}");
        }
    }
}
