//! Where a form in Slack was opened, carried in the form itself (Node's `SlackModalMetadata`).
//! Slack sends a submitted form without the channel it was opened in, so its `private_metadata`
//! holds where to answer and which project it is of, beside what the form is about.

use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The most `private_metadata` Slack takes.
const MAX_METADATA_LENGTH: usize = 3_000;

/// Tells what is written here from a bare value that happens to be JSON.
const MARK: &str = "oneuptime";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FormOrigin {
    pub(crate) channel_id: Option<String>,
    pub(crate) thread_ts: Option<String>,
    pub(crate) project_id: Option<Uuid>,
    /// Whether it was opened from a message that only its presser sees.
    pub(crate) is_private: bool,
}

impl FormOrigin {
    /// The metadata of a form about `value`. The bare value when there is nothing to say of
    /// where it was opened, or when that does not fit.
    pub(crate) fn write(&self, value: &str) -> String {
        let origin: Map<String, Value> = [
            ("channelId", self.channel_id.as_ref().map(|id| json!(id))),
            ("threadTs", self.thread_ts.as_ref().map(|ts| json!(ts))),
            ("projectId", self.project_id.map(|id| json!(id))),
            ("private", self.is_private.then(|| json!(1))),
        ]
        .into_iter()
        .filter_map(|(key, said)| Some((key.to_owned(), said?)))
        .collect();
        if origin.is_empty() {
            return value.to_owned();
        }
        let mut written = Map::from_iter([
            (MARK.to_owned(), json!(1)),
            ("value".to_owned(), json!(value)),
        ]);
        written.extend(origin);
        let written = Value::Object(written).to_string();
        if ou_markdown::utf16_len(&written) <= MAX_METADATA_LENGTH {
            written
        } else {
            value.to_owned()
        }
    }

    /// What a submitted form is about, and where it was opened.
    pub(crate) fn read(metadata: &str) -> (String, Self) {
        let written = serde_json::from_str::<Map<String, Value>>(metadata)
            .ok()
            .filter(|written| written.get(MARK) == Some(&json!(1)));
        let Some(written) = written else {
            return (metadata.to_owned(), Self::default());
        };
        let text = |key: &str| {
            let text = written.get(key)?.as_str()?;
            (!text.is_empty()).then(|| text.to_owned())
        };
        let origin = Self {
            channel_id: text("channelId"),
            thread_ts: text("threadTs"),
            project_id: text("projectId").and_then(|id| Uuid::try_parse(&id).ok()),
            is_private: written.get("private") == Some(&json!(1)),
        };
        (text("value").unwrap_or_default(), origin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_says_where_it_was_opened() {
        let origin = FormOrigin {
            channel_id: Some("C0OPS".to_owned()),
            thread_ts: Some("1700000000.000100".to_owned()),
            project_id: Some(Uuid::from_u128(7)),
            is_private: true,
        };
        let written = origin.write("incident:1");
        assert_eq!(
            serde_json::from_str::<Value>(&written).ok(),
            Some(json!({
                "oneuptime": 1,
                "value": "incident:1",
                "channelId": "C0OPS",
                "threadTs": "1700000000.000100",
                "projectId": "00000000-0000-0000-0000-000000000007",
                "private": 1,
            }))
        );
        assert_eq!(
            FormOrigin::read(&written),
            ("incident:1".to_owned(), origin.clone())
        );
        assert_eq!(
            FormOrigin::read(&origin.write("")),
            (String::new(), origin.clone())
        );

        // Nothing to say, or no room for it.
        assert_eq!(FormOrigin::default().write("incident:1"), "incident:1");
        let long = "x".repeat(MAX_METADATA_LENGTH - 10);
        assert_eq!(origin.write(&long), long);
    }

    #[test]
    fn a_bare_value_is_the_value() {
        for bare in [
            "",
            "0197",
            "{}",
            r#"{"oneuptime":2,"value":"x"}"#,
            "[1]",
            "{",
        ] {
            assert_eq!(
                FormOrigin::read(bare),
                (bare.to_owned(), FormOrigin::default()),
                "{bare}"
            );
        }
        // As the Node server wrote one, with a project that is none.
        let private = FormOrigin {
            is_private: true,
            ..FormOrigin::default()
        };
        assert_eq!(
            FormOrigin::read(r#"{"oneuptime":1,"value":"v","private":1,"projectId":"p"}"#),
            ("v".to_owned(), private)
        );
    }
}
