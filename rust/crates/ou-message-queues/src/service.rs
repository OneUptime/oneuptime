//! What `MessageQueueService` decides of a queue's row before it writes it: the system a
//! sighting stores, the destination it shows and the broker address it may keep.

use crate::identity::{has_control_character, MessageQueueIdentity};
use crate::system::{messaging_identity_system, normalize_messaging_system};
use crate::text;

/// `ColumnLength.ShortText`: a `varchar(100)` column.
pub const SHORT_TEXT_LENGTH: usize = 100;

/// `ColumnLength.LongText`: a `varchar(500)` column.
pub const LONG_TEXT_LENGTH: usize = 500;

/// `getSightingSystem`: the sighting's own specific system when it belongs to the identity's
/// family (`activemq` for a `jms` identity), else the family itself - a row never stores a
/// system outside the family its identifier names.
pub fn sighting_system(system: &str, identity: &MessageQueueIdentity) -> String {
    match normalize_messaging_system(system) {
        Some(specific)
            if messaging_identity_system(&specific).as_deref()
                == Some(identity.system.as_str()) =>
        {
            specific
        }
        _ => identity.system.clone(),
    }
}

/// `getDisplayDestination`: the destination as the sighting spells it, trimmed, when it is
/// the one the identity names; the identity's canonical destination otherwise.
pub fn display_destination(destination: &str, identity: &MessageQueueIdentity) -> String {
    let display = text::trim(destination);
    if !display.is_empty() && text::canonical(display) == identity.destination {
        display.to_string()
    } else {
        identity.destination.clone()
    }
}

/// `cleanBrokerAddress`: a broker address as the row may store it - trimmed, clamped to the
/// column, none when blank or when it holds a control character.
pub fn clean_broker_address(value: Option<&str>) -> Option<String> {
    let address = text::trim(value?);
    if address.is_empty() || has_control_character(address) {
        return None;
    }
    Some(text::truncate_to_length(address, LONG_TEXT_LENGTH))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::to_message_queue_identity;

    fn identity(system: &str, destination: &str) -> Option<MessageQueueIdentity> {
        to_message_queue_identity(system, None, destination)
    }

    #[test]
    fn a_row_keeps_a_specific_system_of_its_family_only() -> Result<(), &'static str> {
        let jms = identity("activemq", "Orders").ok_or("an ActiveMQ queue has an identity")?;
        assert_eq!(jms.system, "jms");
        assert_eq!(sighting_system("ActiveMQ", &jms), "activemq");
        assert_eq!(sighting_system("kafka", &jms), "jms");
        assert_eq!(sighting_system("", &jms), "jms");
        Ok(())
    }

    #[test]
    fn a_row_shows_the_spelling_its_sighting_used() -> Result<(), &'static str> {
        let kafka = identity("kafka", "Orders").ok_or("a Kafka topic has an identity")?;
        assert_eq!(display_destination("  Orders ", &kafka), "Orders");
        assert_eq!(display_destination("payments", &kafka), "orders");
        assert_eq!(display_destination("", &kafka), "orders");
        Ok(())
    }

    #[test]
    fn a_broker_address_is_kept_only_when_it_can_be_shown() {
        assert_eq!(
            clean_broker_address(Some(" kafka:9092 ")),
            Some("kafka:9092".to_string())
        );
        assert_eq!(clean_broker_address(Some("  ")), None);
        assert_eq!(clean_broker_address(Some("a\u{7}b")), None);
        assert_eq!(clean_broker_address(None), None);
        assert_eq!(
            clean_broker_address(Some(&"b".repeat(600))).map(|a| a.len()),
            Some(500)
        );
    }
}
