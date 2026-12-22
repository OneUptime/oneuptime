//! Call summaries, transcripts, and video call labels for incident postmortem drafts.

use super::*;

// ============================================================================
// The incident's calls (CallSummaryContext.formatForPrompt)
// ============================================================================

/// About as much of the calls' transcripts as the incident's channel gets
/// (`MAX_TRANSCRIPT_IN_POSTMORTEM_CHARACTERS`).
pub const MAX_TRANSCRIPT_IN_POSTMORTEM_CHARACTERS: usize = 30_000;

/// The calls as a section of a postmortem's incident data; "" for none: for each call what
/// OneUptime AI read in it, cause first and marked for what it is - suggested by AI and not
/// confirmed, used as the root cause by a responder, or dismissed - or, for a call whose
/// transcript was not read, the transcript itself, redacted and held to a length.
pub fn format_calls_for_prompt(calls: &[DraftCall]) -> String {
    if calls.is_empty() {
        return String::new();
    }
    let mut text = String::from("# Incident Calls\n\n");
    let mut transcript_budget = MAX_TRANSCRIPT_IN_POSTMORTEM_CHARACTERS;
    for call in calls {
        text.push_str(&format!("## {} ({})\n\n", call.call_label, call.details));
        if let Some(summary) = &call.summary {
            text.push_str(&format_call_summary(
                summary,
                call.suggestion_status.as_deref(),
            ));
            continue;
        }
        let (transcript, used) = format_transcript(&call.transcript_lines, transcript_budget);
        transcript_budget = transcript_budget.saturating_sub(used);
        text.push_str(&transcript);
    }
    text
}

fn format_call_summary(summary: &DraftCallSummary, suggestion_status: Option<&str>) -> String {
    let mut text = String::from("What OneUptime AI read in the call's transcript:\n\n");
    if summary.root_cause_suggested {
        let standing = match suggestion_status {
            Some("Accepted") => "used as the root cause by a responder",
            Some("Dismissed") => "dismissed by a responder: do not present it as the cause",
            _ => "suggested by AI, not confirmed by a responder: a hypothesis",
        };
        let basis = if summary.root_cause_stated_on_call {
            "stated on the call"
        } else {
            "inferred from the discussion"
        };
        text.push_str(&format!(
            "- Root cause from the call ({standing}; {basis}): {}\n",
            summary.root_cause_summary.as_deref().unwrap_or_default()
        ));
        for citation in &summary.root_cause_citations {
            let line = readable_line(None, citation.speaker.as_deref(), &citation.text);
            let time = citation
                .time
                .as_deref()
                .filter(|t| !t.is_empty())
                .map(|t| format!("[{t}] "))
                .unwrap_or_default();
            text.push_str(&format!("  - {time}{}\n", redact(&line)));
        }
    } else {
        text.push_str(
            "- Root cause: the call did not discuss what caused the incident enough to tell.\n",
        );
    }
    if !summary.findings.is_empty() {
        text.push_str("- Findings:\n");
        for finding in &summary.findings {
            let kind = if finding.is_confirmed {
                "confirmed on the call"
            } else {
                "hypothesis"
            };
            text.push_str(&format!("  - ({kind}) {}\n", finding.text));
        }
    }
    push_points(&mut text, "Steps tried", &summary.steps_tried);
    push_points(&mut text, "Decisions", &summary.decisions);
    let actions: Vec<DraftSummaryPoint> = summary
        .actions
        .iter()
        .map(|action| DraftSummaryPoint {
            text: match non_empty(action.owner.as_deref()) {
                Some(owner) => format!("{} (owner: {owner})", action.text),
                None => action.text.clone(),
            },
            ..action.clone()
        })
        .collect();
    push_points(&mut text, "Follow-up actions", &actions);
    push_points(&mut text, "Open questions", &summary.open_questions);
    text.push('\n');
    text
}

fn push_points(text: &mut String, title: &str, points: &[DraftSummaryPoint]) {
    if points.is_empty() {
        return;
    }
    text.push_str(&format!("- {title}:\n"));
    for point in points {
        text.push_str(&format!("  - {}\n", point.text));
    }
}

/// The transcript itself, redacted, up to `budget` characters, and how many it used.
pub(super) fn format_transcript(lines: &[DraftTranscriptLine], budget: usize) -> (String, usize) {
    const LEFT_OUT: &str =
        "(The transcript is left out: the calls above used the space for transcripts.)\n\n";
    if budget == 0 {
        return (LEFT_OUT.to_string(), 0);
    }
    let mut text = String::from("The call's transcript (OneUptime AI has not read it):\n\n");
    let mut used = 0usize;
    let mut included = 0usize;
    for line in lines {
        let written = format!(
            "{}\n",
            redact(&readable_line(
                line.offset_in_seconds,
                line.speaker.as_deref(),
                &line.text
            ))
        );
        let length = js_length(&written);
        if used + length > budget {
            break;
        }
        text.push_str(&written);
        used += length;
        included += 1;
    }
    if included == 0 && !lines.is_empty() {
        return (LEFT_OUT.to_string(), 0);
    }
    if included < lines.len() {
        text.push_str(&format!(
            "(…the last {} of {} lines are left out.)\n",
            lines.len() - included,
            lines.len()
        ));
    }
    text.push('\n');
    (text, used)
}

/// `ToolResultSerializer.redactAndOmitEmbeddedData`: what a model is never shown of a line.
fn redact(text: &str) -> String {
    ToolResultSerializer::redact_and_omit_embedded_data(text, RedactionOptions::default()).text
}

/// `TranscriptText.toReadableLine`: "[00:12:03] Priya Shah: words".
pub fn readable_line(offset_in_seconds: Option<f64>, speaker: Option<&str>, text: &str) -> String {
    let time = offset_in_seconds
        .map(|offset| format!("[{}] ", format_offset(offset)))
        .unwrap_or_default();
    let speaker = non_empty(speaker)
        .map(|speaker| format!("{speaker}: "))
        .unwrap_or_default();
    format!("{time}{speaker}{text}")
}

/// `TranscriptText.formatOffset`: HH:MM:SS, the hours zero-padded to two digits.
pub fn format_offset(offset_in_seconds: f64) -> String {
    let total = if offset_in_seconds.is_finite() && offset_in_seconds > 0.0 {
        // A transcript's clock reads hours as up to three digits: the cast cannot overflow.
        offset_in_seconds.floor() as u64
    } else {
        0
    };
    format!(
        "{:02}:{:02}:{:02}",
        total / 3600,
        (total % 3600) / 60,
        total % 60
    )
}

/// `TranscriptText.parseClock`: a clock as captions and transcripts write it - "1:02:03",
/// "01:02:03.500", "00:01:02,500", "12:03" - in seconds, or `None`.
pub fn parse_clock(value: &str) -> Option<f64> {
    const MAX_CLOCK_LENGTH: usize = 16;
    let trimmed = value.trim();
    if trimmed.is_empty() || js_length(trimmed) > MAX_CLOCK_LENGTH {
        return None;
    }
    let is_digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let (main, fraction) = match trimmed.rfind(['.', ',']) {
        Some(at) => {
            let fraction = &trimmed[at + 1..];
            if !is_digits(fraction) || fraction.len() > 3 {
                return None;
            }
            (&trimmed[..at], Some(fraction))
        }
        None => (trimmed, None),
    };
    let fields: Vec<&str> = main.split(':').collect();
    if fields.len() < 2 || fields.len() > 3 {
        return None;
    }
    if fields.iter().any(|f| !is_digits(f) || f.len() > 3) {
        return None;
    }
    let numbers: Vec<u32> = fields
        .iter()
        .map(|f| f.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    for index in 1..numbers.len() {
        if numbers[index] >= 60 || fields[index].len() != 2 {
            return None;
        }
    }
    let seconds = if numbers.len() == 3 {
        f64::from(numbers[0]) * 3600.0 + f64::from(numbers[1]) * 60.0 + f64::from(numbers[2])
    } else {
        f64::from(numbers[0]) * 60.0 + f64::from(numbers[1])
    };
    match fraction {
        Some(fraction) => Some(seconds + format!("0.{fraction}").parse::<f64>().ok()?),
        None => Some(seconds),
    }
}

/// `TranscriptText.deserialize`: a stored transcript - one remark a line, time, tab, speaker,
/// tab, words - read back into its remarks. A line written some other way is all words.
pub fn deserialize_transcript(stored: Option<&str>) -> Vec<DraftTranscriptLine> {
    let Some(stored) = stored.filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for line in stored.split('\n') {
        if line.is_empty() {
            continue;
        }
        let mut fields = line.splitn(3, '\t');
        let (Some(clock), Some(speaker), Some(text)) =
            (fields.next(), fields.next(), fields.next())
        else {
            let text = line.trim();
            if !text.is_empty() {
                lines.push(DraftTranscriptLine {
                    text: text.to_string(),
                    ..DraftTranscriptLine::default()
                });
            }
            continue;
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let speaker = speaker.trim();
        lines.push(DraftTranscriptLine {
            offset_in_seconds: if clock.is_empty() {
                None
            } else {
                parse_clock(clock)
            },
            speaker: (!speaker.is_empty()).then(|| speaker.to_string()),
            text: text.to_string(),
        });
    }
    lines
}

/// A transcript's length (`VideoCallTranscriptInfo`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TranscriptInfo {
    /// How many remarks.
    pub line_count: u64,
    /// How many people spoke.
    pub speaker_count: u64,
    /// How long the call ran, when the transcript has times.
    pub duration_in_seconds: Option<u64>,
}

/// `TranscriptText.getInfo`: a transcript's length, counted from its remarks.
pub fn transcript_info_of(lines: &[DraftTranscriptLine]) -> TranscriptInfo {
    let mut speakers: HashSet<String> = HashSet::new();
    let mut first: Option<f64> = None;
    let mut last: Option<f64> = None;
    for line in lines {
        if let Some(speaker) = non_empty(line.speaker.as_deref()) {
            speakers.insert(speaker.to_lowercase());
        }
        if let Some(offset) = line.offset_in_seconds {
            if first.is_none_or(|f| offset < f) {
                first = Some(offset);
            }
            if last.is_none_or(|l| offset > l) {
                last = Some(offset);
            }
        }
    }
    let duration_in_seconds = match (first, last) {
        // A call's length in seconds: the cast cannot overflow.
        (Some(first), Some(last)) if last > first => Some((last - first).round() as u64),
        _ => None,
    };
    TranscriptInfo {
        line_count: lines.len() as u64,
        speaker_count: speakers.len() as u64,
        duration_in_seconds,
    }
}

/// `TranscriptText.readInfo`: a transcript's info as stored (a JSON column), read defensively;
/// `None` when it is not there.
pub fn read_transcript_info(value: Option<&Value>) -> Option<TranscriptInfo> {
    let json = value?.as_object()?;
    let count = |key: &str| -> u64 {
        json.get(key)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0)
            // A count of remarks or seconds: the cast cannot overflow.
            .map_or(0, |n| n.floor() as u64)
    };
    let duration = count("durationInSeconds");
    Some(TranscriptInfo {
        line_count: count("lineCount"),
        speaker_count: count("speakerCount"),
        duration_in_seconds: (duration > 0).then_some(duration),
    })
}

/// `TranscriptText.describeInfo`: "52 minutes, 6 speakers, 312 remarks".
pub fn describe_transcript_info(info: &TranscriptInfo) -> String {
    let mut parts = Vec::new();
    if let Some(duration) = info.duration_in_seconds.filter(|d| *d >= 60) {
        // Minutes of a call: the casts cannot lose anything that matters.
        let minutes = (duration as f64 / 60.0).round() as u64;
        parts.push(format!(
            "{minutes} {}",
            if minutes == 1 { "minute" } else { "minutes" }
        ));
    }
    if info.speaker_count > 0 {
        parts.push(format!(
            "{} {}",
            info.speaker_count,
            if info.speaker_count == 1 {
                "speaker"
            } else {
                "speakers"
            }
        ));
    }
    parts.push(format!(
        "{} {}",
        ou_ai::prompt_text::format_count(usize::try_from(info.line_count).unwrap_or(usize::MAX)),
        if info.line_count == 1 {
            "remark"
        } else {
            "remarks"
        }
    ));
    parts.join(", ")
}

/// `getVideoCallLabel`: what one call is called where a prompt names it - its provider's noun
/// ("Zoom meeting"), or, for a link of one's own, its own title or its connection's name.
pub fn video_call_label(
    provider: Option<&str>,
    title: Option<&str>,
    connection_name: Option<&str>,
) -> String {
    let noun = match provider {
        Some("Zoom") => "Zoom meeting",
        Some("GoogleMeet") => "Google Meet call",
        Some("MicrosoftTeams") => "Microsoft Teams meeting",
        Some("SlackHuddle") => "Slack huddle",
        _ => "video call",
    };
    if provider == Some("CustomLink") {
        return [title, connection_name]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|text| !text.is_empty())
            .unwrap_or(noun)
            .to_string();
    }
    noun.to_string()
}

// ============================================================================
// A stored call summary, read back (readCallSummary)
// ============================================================================

const MAX_CALL_SUMMARY_POINTS: usize = 12;
const MAX_CALL_SUMMARY_CITATIONS: usize = 5;
const MAX_CALL_SUMMARY_ROOT_CAUSE_LENGTH: usize = 1_200;
const MAX_CALL_SUMMARY_POINT_LENGTH: usize = 600;
const MAX_CALL_SUMMARY_CITATION_LENGTH: usize = 2_000;
const MAX_CALL_SUMMARY_OWNER_LENGTH: usize = 120;

/// `readCallSummary`: a stored summary read back, keeping only what it should hold; `None`
/// when it has no root cause to read.
pub fn read_call_summary(value: Option<&Value>) -> Option<DraftCallSummary> {
    let json = value?.as_object()?;
    let root = json.get("rootCause")?.as_object()?;
    let citations = read_citations(root.get("citations"));
    let summary = read_text(root.get("summary"), MAX_CALL_SUMMARY_ROOT_CAUSE_LENGTH);
    let suggested = root.get("outcome").and_then(Value::as_str) == Some("Suggested")
        && !summary.is_empty()
        && !citations.is_empty();
    let mut read = DraftCallSummary {
        root_cause_suggested: suggested,
        ..DraftCallSummary::default()
    };
    if suggested {
        read.root_cause_summary = Some(summary);
        read.root_cause_stated_on_call =
            root.get("basis").and_then(Value::as_str) == Some("StatedOnCall");
        read.root_cause_citations = citations;
    }
    read.findings = read_points(json.get("findings"))
        .into_iter()
        .map(|(mut point, raw)| {
            point.is_confirmed = raw.get("kind").and_then(Value::as_str) == Some("Confirmed")
                && !point.citations.is_empty();
            point
        })
        .collect();
    read.steps_tried = points_only(read_points(json.get("stepsTried")));
    read.decisions = points_only(read_points(json.get("decisions")));
    read.actions = read_points(json.get("actions"))
        .into_iter()
        .map(|(mut point, raw)| {
            let owner = read_text(raw.get("owner"), MAX_CALL_SUMMARY_OWNER_LENGTH);
            point.owner = (!owner.is_empty()).then_some(owner);
            point
        })
        .collect();
    read.open_questions = points_only(read_points(json.get("openQuestions")));
    Some(read)
}

fn points_only(points: Vec<(DraftSummaryPoint, Map<String, Value>)>) -> Vec<DraftSummaryPoint> {
    points.into_iter().map(|(point, _)| point).collect()
}

fn read_points(value: Option<&Value>) -> Vec<(DraftSummaryPoint, Map<String, Value>)> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut points = Vec::new();
    for item in items {
        let Some(json) = item.as_object() else {
            continue;
        };
        let text = read_text(json.get("text"), MAX_CALL_SUMMARY_POINT_LENGTH);
        if text.is_empty() {
            continue;
        }
        points.push((
            DraftSummaryPoint {
                text,
                citations: read_citations(json.get("citations")),
                ..DraftSummaryPoint::default()
            },
            json.clone(),
        ));
        if points.len() >= MAX_CALL_SUMMARY_POINTS {
            break;
        }
    }
    points
}

fn read_citations(value: Option<&Value>) -> Vec<DraftCitation> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut citations = Vec::new();
    for item in items {
        let Some(json) = item.as_object() else {
            continue;
        };
        let is_line = json
            .get("line")
            .and_then(Value::as_f64)
            .is_some_and(|line| line.fract() == 0.0 && line >= 1.0);
        let text = read_text(json.get("text"), MAX_CALL_SUMMARY_CITATION_LENGTH);
        if !is_line || text.is_empty() {
            continue;
        }
        let time = read_text(json.get("time"), 16);
        let speaker = read_text(json.get("speaker"), 120);
        citations.push(DraftCitation {
            time: (!time.is_empty()).then_some(time),
            speaker: (!speaker.is_empty()).then_some(speaker),
            text,
        });
        if citations.len() >= MAX_CALL_SUMMARY_CITATIONS {
            break;
        }
    }
    citations
}

/// A text read back trimmed, cut with "…" past `max_length` characters.
pub(super) fn read_text(value: Option<&Value>, max_length: usize) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let trimmed = text.trim();
    if js_length(trimmed) <= max_length {
        return trimmed.to_string();
    }
    let mut kept = String::new();
    let mut units = 0usize;
    for c in trimmed.chars() {
        if units + c.len_utf16() > max_length.saturating_sub(1) {
            break;
        }
        units += c.len_utf16();
        kept.push(c);
    }
    format!("{}…", kept.trim_end())
}
