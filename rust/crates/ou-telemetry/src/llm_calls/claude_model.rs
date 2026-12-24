//! Which Claude model an id names, in whichever form a cloud or a gateway writes it
//! (`Common/Utils/LLM/ClaudeModelId.ts`).

/// A Claude model's family and version, as `ClaudeModelId.parse` reads them from a model name
/// (`claude-opus-4-7`, `us.anthropic.claude-sonnet-5-5-v1:0`, `claude-haiku-5`): the first
/// `claude-<family>` not inside a longer word, with an optional major version and a minor
/// version of one or two digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaudeModelVersion {
    /// `opus`, `sonnet`, `haiku`, `fable` or `mythos`.
    pub family: &'static str,
    /// None of an id without a version, such as `claude-mythos-preview`.
    pub major: Option<u32>,
    /// 0 when the id has none.
    pub minor: u32,
}

const CLAUDE_MODEL_FAMILIES: [&str; 5] = ["opus", "sonnet", "haiku", "fable", "mythos"];

/// `/(?:^|[^a-z0-9])claude-(opus|sonnet|haiku|fable|mythos)(?:-(\d+)(?:[-.](\d{1,2})(?!\d))?)?(?![a-z])/i`.
pub fn claude_model_version(model: &str) -> Option<ClaudeModelVersion> {
    let lower = model.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    lower.match_indices("claude-").find_map(|(at, _)| {
        let starts_word = at == 0 || !bytes[at - 1].is_ascii_alphanumeric();
        let rest = &lower[at + "claude-".len()..];
        let family = CLAUDE_MODEL_FAMILIES
            .into_iter()
            .find(|family| starts_word && rest.starts_with(family))?;
        let (major, minor) = claude_version_of(&rest[family.len()..])?;
        Some(ClaudeModelVersion {
            family,
            major,
            minor,
        })
    })
}

/// The version after a Claude family name, as the pattern's backtracking settles it: of the
/// `-<major>[-.<minor>]` readings, longest first, the first not followed by a letter (nor, for a
/// minor, a digit); else no version, when no letter follows the family; else no match.
fn claude_version_of(text: &str) -> Option<(Option<u32>, u32)> {
    let not_letter = |rest: &str| !rest.starts_with(|c: char| c.is_ascii_alphabetic());
    let leading_digits =
        |part: &str| part.len() - part.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let version = text.strip_prefix('-').unwrap_or_default();
    for major_len in (1..=leading_digits(version)).rev() {
        let (major, after_major) = version.split_at(major_len);
        // Digits too many for a number are a version past every other.
        let major = major.parse::<u32>().unwrap_or(u32::MAX);
        let minor_part = after_major.strip_prefix(['-', '.']).unwrap_or_default();
        for minor_len in (1..=leading_digits(minor_part).min(2)).rev() {
            let (minor, after_minor) = minor_part.split_at(minor_len);
            if leading_digits(after_minor) == 0 && not_letter(after_minor) {
                return Some((Some(major), minor.parse().unwrap_or_default()));
            }
        }
        if not_letter(after_major) {
            return Some((Some(major), 0));
        }
    }
    not_letter(text).then_some((None, 0))
}

impl ClaudeModelVersion {
    /// The model's id as Anthropic's API writes it, without a date or what a cloud adds
    /// (`ClaudeModelId.canonicalId`): `claude-opus-4-5`, `claude-sonnet-4`. None of an id without
    /// a version.
    pub(crate) fn api_id(&self) -> Option<String> {
        let id = format!("claude-{}-{}", self.family, self.major?);
        Some(if self.minor > 0 {
            format!("{id}-{}", self.minor)
        } else {
            id
        })
    }
}
