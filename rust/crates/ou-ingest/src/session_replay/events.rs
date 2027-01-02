//! Reads the events of a chunk, which nest as deep as the page that they show.

use super::*;
use crate::session_replay_scrub::MAX_REPLAY_SCRUB_DEPTH;

/// The most lists and objects inside one another that a chunk may hold, the list of its events
/// among them: as far as a project's scrub rules read it, some 250 elements of a page.
const MAX_LEVELS: usize = MAX_REPLAY_SCRUB_DEPTH + 1;

/// The events of a chunk, or why nothing of it is kept, as the recording health of its application
/// says it: what cannot be read whole cannot be masked either.
pub(super) fn read_events(
    env: &SessionReplayChunkEnvelope,
    payload: &[u8],
) -> Result<Vec<Value>, &'static str> {
    // Recorders up to 12.0 sent a large page in parts. None of them can be read by itself.
    if env.snapshot_part_total > 1 {
        return Err("snapshot-fragment-unsupported");
    }
    if levels_of(payload) > MAX_LEVELS {
        return Err("scrub-incomplete");
    }
    let read = read_json(payload).or_else(|refusal| match js_json::readable(payload) {
        Some(text) => read_json(text.as_bytes()),
        None => Err(refusal),
    });
    match read {
        Ok(Value::Array(events)) => Ok(events),
        Ok(_) => Err("payload-not-an-event-array"),
        Err(_) => Err("payload-undecodable"),
    }
}

/// Reads `json` whole. `serde_json` stops by itself at 128 levels, some 60 elements of a page.
fn read_json(json: &[u8]) -> Result<Value, serde_json::Error> {
    let json = serde_json::with_ordinary_keys(json);
    let mut json = serde_json::Deserializer::from_slice(&json);
    json.disable_recursion_limit();
    let value = Value::deserialize(&mut json)?;
    json.end()?;
    Ok(value)
}

/// How many lists and objects of `json` stand inside one another at most.
fn levels_of(json: &[u8]) -> usize {
    let (mut open, mut most) = (0_usize, 0);
    let (mut in_text, mut is_escaped) = (false, false);
    for byte in json {
        match byte {
            _ if is_escaped => is_escaped = false,
            b'\\' if in_text => is_escaped = true,
            b'"' => in_text = !in_text,
            b'[' | b'{' if !in_text => {
                open += 1;
                most = most.max(open);
            }
            b']' | b'}' if !in_text => open = open.saturating_sub(1),
            _ => {}
        }
    }
    most
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brackets_in_a_text_are_no_levels() {
        for (json, levels) in [
            ("1", 0),
            ("[]", 1),
            (r#"[{"a":[1]},{}]"#, 3),
            (r#"["[[[", "\"[[", {"{": "\\"}, "["]"#, 2),
            ("]][[", 2),
        ] {
            assert_eq!(levels_of(json.as_bytes()), levels, "{json}");
        }
    }
}
