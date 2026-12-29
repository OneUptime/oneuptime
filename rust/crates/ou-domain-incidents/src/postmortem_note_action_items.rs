//! The action items a postmortem's note lists (Node's `PostmortemNoteActionItems`, issue #6801),
//! and what the incident's feed says of them (`PostmortemActionItemMarkdown`).
//!
//! What counts as an action item:
//!
//! - the items of a section whose heading names action items, follow-ups, next steps, or
//!   corrective and preventive actions, in English or in another of the Dashboard's languages. A
//!   heading is a Markdown heading (`## Action Items`) or a line in bold on its own
//!   (`**Action Items:**`), and its section runs to the next heading of its level or above, so
//!   its own sub-headings (`### This week`) stay in it;
//! - in that section, each item of its outermost list - a nested item is a detail of the one
//!   above it - and each row of its table, the action read from the column named for it, or else
//!   the first one;
//! - a checked box (`- [x]`) or a Status column that says done is an item already done.
//!
//! An item's priority and due date are read from its table's row, or behind the action itself
//! (`(Priority: High, due 2026-11-20)`), and its link is the first one it has.
//!
//! What does not: a heading that only says prevention, a template's placeholder left as it was
//! (`[Action item 1]`), an empty or "none" item, and anything in a code block.
//!
//! The Dashboard reads the same note with Node's code, to offer how many items there are to
//! track, so this reads every title as that does: the patterns are Node's, each written as this
//! crate's regular expressions write it.

use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Utc};
use ou_db_pg::typed_values::web_address;
use ou_markdown::{first_web_link, FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::js;
use ou_model_hooks::report_schedule::{known_zone, resolve_local};
use regex_automata::meta::{BuildError, Regex};
use regex_automata::Input;
use serde_json::Value;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;
use tracing::error;
use unicode_normalization::UnicodeNormalization;

/// The longest title kept, in UTF-16 units: the title column's length.
const MAX_ACTION_ITEM_TITLE_LENGTH: usize = 500;

/// The longest link an action item keeps, in UTF-16 units.
pub(crate) const MAX_ACTION_ITEM_LINK_LENGTH: usize = 2048;

/// How much an action item matters, as its `priority` column has it.
const PRIORITIES: [&str; 3] = ["High", "Medium", "Low"];

/// The most items one note is read for: a longer section is not a list of actions.
const MAX_NOTE_ACTION_ITEMS: usize = 50;

/// The most titles a feed line names before it counts the rest.
const MAX_TITLES_IN_TRACKED_LINE: usize = 3;

/// One action item as a note lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoteActionItem {
    /// The action, as written, without its Markdown marks, its owner, its priority and its due
    /// date.
    pub(crate) title: String,
    /// Checked off in the note, or a Status column that says done.
    pub(crate) is_done: bool,
    /// `High`, `Medium` or `Low`, when the note gives it one of these.
    pub(crate) priority: Option<&'static str>,
    /// The day the note says it is due, when it is written as a date. A day, not a time: see
    /// [`due_date`].
    pub(crate) due_day: Option<NaiveDate>,
    /// Where its first link leads, when an action item can keep that.
    pub(crate) link: Option<String>,
}

/// Headings that name a postmortem's action items, by language. Matched as whole words anywhere
/// in the heading, once it is lowercased and its punctuation dropped (`Follow-up Actions:` reads
/// as `follow up actions`). Only words that mean actions still to take: "Actions" alone is as
/// often what was done during the incident.
const ACTION_ITEM_HEADING_WORDS: &[&str] = &[
    // English: what OneUptime AI's draft and the templates write, and common variants
    "action items",
    "action item",
    "follow ups",
    "follow up",
    "followups",
    "followup",
    "next steps",
    "corrective actions",
    "preventive actions",
    "preventative actions",
    "prevention actions",
    "how we prevent it",
    "remediation items",
    "to dos",
    "todos",
    "todo",
    // German
    "aktionspunkte",
    "maßnahmenplan",
    "nächste schritte",
    "folgemaßnahmen",
    "korrekturmaßnahmen",
    // French
    "points d action",
    "plan d action",
    "actions correctives",
    "actions préventives",
    "prochaines étapes",
    // Spanish
    "elementos de acción",
    "acciones correctivas",
    "acciones preventivas",
    "próximos pasos",
    // Italian
    "azioni correttive",
    "azioni preventive",
    "prossimi passi",
    // Portuguese
    "itens de ação",
    "ações corretivas",
    "ações preventivas",
    "próximos passos",
    // Dutch
    "actiepunten",
    "vervolgacties",
    "vervolgstappen",
    "volgende stappen",
    // Danish
    "handlingspunkter",
    "opfølgningspunkter",
    "næste skridt",
    // Norwegian
    "tiltakspunkter",
    "oppfølgingspunkter",
    "neste steg",
    // Swedish
    "åtgärdspunkter",
    "uppföljningspunkter",
    "nästa steg",
    // Russian
    "план действий",
    "корректирующие действия",
    "превентивные меры",
    "следующие шаги",
    // Hindi
    "कार्य आइटम",
    "कार्रवाई आइटम",
    "सुधारात्मक कार्रवाई",
    "अगले कदम",
    // Persian
    "موارد اقدام",
    "اقدامات اصلاحی",
    "اقدامات پیشگیرانه",
    "گام های بعدی",
    // Arabic
    "بنود العمل",
    "الإجراءات التصحيحية",
    "الإجراءات الوقائية",
    "الخطوات التالية",
];

/// Headings that name action items only when they are the whole heading: `## To Do` lists what
/// is still to do, `## How to do a rollback` does not.
const ACTION_ITEM_WHOLE_HEADINGS: &[&str] = &["to do", "tasks"];

/// Headings in languages written without spaces between words, matched anywhere in the heading.
const ACTION_ITEM_HEADING_SUBSTRINGS: &[&str] = &[
    // Japanese
    "アクションアイテム",
    "対応事項",
    "再発防止策",
    "今後の対応",
    // Korean
    "조치 사항",
    "조치사항",
    "액션 아이템",
    "후속 조치",
    "재발 방지",
    // Chinese (simplified, then traditional)
    "行动项",
    "后续行动",
    "改进措施",
    "待办事项",
    "行動項目",
    "後續行動",
    "改善措施",
    "待辦事項",
];

// A table's columns, by what they hold: the words of their header.
const ACTION_COLUMN_WORDS: &[&str] = &[
    "action",
    "action item",
    "item",
    "task",
    "what",
    "description",
    "title",
    "follow up",
];
const OWNER_COLUMN_WORDS: &[&str] = &[
    "owner",
    "owners",
    "assignee",
    "assigned to",
    "who",
    "responsible",
];
const PRIORITY_COLUMN_WORDS: &[&str] = &["priority"];
const DUE_COLUMN_WORDS: &[&str] = &["due", "due date", "deadline", "by when", "target date"];
const STATUS_COLUMN_WORDS: &[&str] = &["status", "state", "done"];

/// A Status cell that says the item is done.
const DONE_STATUS_WORDS: &[&str] = &[
    "done",
    "complete",
    "completed",
    "closed",
    "fixed",
    "resolved",
    "yes",
    "x",
    "✅",
    "✔",
    "✓",
];

/// An item that says there is nothing to do.
const EMPTY_ITEM_WORDS: &[&str] = &[
    "none",
    "n a",
    "na",
    "tbd",
    "nothing",
    "no action items",
    "not available in the incident record",
    "no data available",
];

/// `.` in Node's patterns: any character that ends no line.
const ANY: &str = r"[^\n\r\x{2028}\x{2029}]";

/// `\s` in Node's patterns, to put in a class: JavaScript's white space.
const SPACE: &str =
    r"\t-\r\x20\x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}";

/// What an underscore inside a word stands between, to put in a class.
const WORD: &str = r"\p{L}\p{N}_";

/// A digit as a Latin, a Persian or an Arabic note writes one.
const DIGIT: &str = "[0-9٠-٩۰-۹]";

/// A pattern whose matches are replaced by the groups of it that stay. A group after those is
/// what has to follow a match, and is no part of it.
struct Replacement {
    pattern: Regex,
    groups_kept: usize,
}

/// Node's patterns, built once.
struct Patterns {
    heading: Regex,
    bold_heading: Regex,
    fence: Regex,
    list_item: Regex,
    table_row: Regex,
    table_separator: Regex,
    day: Regex,
    inline_owner: Regex,
    inline_priority: Regex,
    inline_due: Regex,
    placeholder: Regex,
    empty_brackets: Regex,
    words: Regex,
    /// What takes Markdown's marks off, in the order it does.
    marks: Vec<Replacement>,
    /// The words of [`ACTION_ITEM_HEADING_WORDS`], a space on either side.
    heading_words: Vec<String>,
}

static PATTERNS: LazyLock<Option<Patterns>> = LazyLock::new(|| {
    Patterns::new()
        .inspect_err(|err| error!(error = %err, "The patterns that read action items do not build"))
        .ok()
});

/// An action item as a line of a list or a row of a table gives it.
#[derive(Default)]
struct WrittenItem<'a> {
    action: &'a str,
    is_done: bool,
    /// What the columns of its row say, and nothing where there are none.
    owner: &'a str,
    priority: &'a str,
    due: &'a str,
    link: Option<String>,
}

/// A note's line that starts a section.
struct Heading<'a> {
    /// 1 to 6 for `#` to `######`; 7 for a line in bold, below every `#`.
    level: usize,
    text: &'a str,
}

/// The action items a note lists, in the order it lists them, at most
/// [`MAX_NOTE_ACTION_ITEMS`] (`PostmortemNoteActionItems.read`).
pub(crate) fn read_action_items(note: &str) -> Vec<NoteActionItem> {
    PATTERNS
        .as_ref()
        .map(|patterns| patterns.read(note))
        .unwrap_or_default()
}

/// The items a note lists that are not tracked yet: none whose title is, but for case, spaces
/// and punctuation, one of `tracked_titles`. An item the note lists twice counts once
/// (`PostmortemNoteActionItems.getUntracked`).
pub(crate) fn untracked_action_items<'a>(
    items: &'a [NoteActionItem],
    tracked_titles: &[String],
) -> Vec<&'a NoteActionItem> {
    let Some(patterns) = PATTERNS.as_ref() else {
        return Vec::new();
    };
    let mut seen: HashSet<String> = tracked_titles
        .iter()
        .map(|title| patterns.comparable_title(title))
        .collect();
    items
        .iter()
        .filter(|item| {
            let title = patterns.comparable_title(&item.title);
            !title.is_empty() && seen.insert(title)
        })
        .collect()
}

/// A due day as the Due Date picker stores one: the start of that day in the reader's time zone.
/// A zone nobody knows reads as UTC (`PostmortemNoteActionItems.toDueDate`).
pub(crate) fn due_date(day: NaiveDate, timezone: &str) -> DateTime<Utc> {
    resolve_local(day.and_time(NaiveTime::MIN), known_zone(timezone))
}

/// What the feed says once the action items a note lists are tracked
/// (`actionItemsTrackedMarkdown`).
pub(crate) fn action_items_tracked_markdown(titles: &[&str]) -> MarkdownText {
    let named: Vec<MarkdownText> = titles
        .iter()
        .take(MAX_TITLES_IN_TRACKED_LINE)
        .map(|title| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(title)]))
        .collect();
    let named: Vec<MarkdownArg<'_>> = named.iter().map(MarkdownArg::Markdown).collect();
    let list = FeedMarkdown::join(&named, "; ");
    let count = titles.len().to_string();
    let more = (titles.len() - named.len()).to_string();
    match titles.len() {
        1 => FeedMarkdown::template(
            &["📝 Tracked the action item ", " from the postmortem."],
            &[MarkdownArg::Markdown(&list)],
        ),
        all if all > named.len() => FeedMarkdown::template(
            &[
                "📝 Tracked ",
                " action items from the postmortem: ",
                " and ",
                " more.",
            ],
            &[
                MarkdownArg::Text(&count),
                MarkdownArg::Markdown(&list),
                MarkdownArg::Text(&more),
            ],
        ),
        _ => FeedMarkdown::template(
            &["📝 Tracked ", " action items from the postmortem: ", "."],
            &[MarkdownArg::Text(&count), MarkdownArg::Markdown(&list)],
        ),
    }
}

/// What the feed says of an action item that was added (`actionItemAddedMarkdown`).
pub(crate) fn action_item_added_markdown(title: &str, owner: Option<&str>) -> MarkdownText {
    let title = MarkdownArg::Text(title);
    match owner {
        Some(owner) => FeedMarkdown::template(
            &["📝 Added the action item **", "**, owned by **", "**."],
            &[title, MarkdownArg::Text(owner)],
        ),
        None => FeedMarkdown::template(&["📝 Added the action item **", "**."], &[title]),
    }
}

/// Whether an action item in this status is no longer owed (`PostmortemActionItemStatusUtil
/// .isClosed`): it is done, or the team decided against it.
pub(crate) fn is_closed_action_item(status: &str) -> bool {
    matches!(status, "Done" | "WontDo")
}

/// What the feed says of an action item that was done, dropped or opened again
/// (`actionItemDoneMarkdown`, `actionItemWontDoMarkdown`, `actionItemReopenedMarkdown`).
pub(crate) fn action_item_status_markdown(title: &str, status: &str) -> MarkdownText {
    let said = match status {
        "Done" => ["✅ Marked the action item **", "** done."],
        "WontDo" => ["🚫 Decided not to do the action item **", "**."],
        _ => ["↩️ Reopened the action item **", "**."],
    };
    FeedMarkdown::template(&said, &[MarkdownArg::Text(title)])
}

/// What the feed says of an action item that has another owner now, or none
/// (`actionItemOwnerMarkdown`).
pub(crate) fn action_item_owner_markdown(title: &str, owner: Option<&str>) -> MarkdownText {
    let title = MarkdownArg::Text(title);
    match owner {
        Some(owner) => FeedMarkdown::template(
            &["👤 Gave the action item **", "** to **", "**."],
            &[title, MarkdownArg::Text(owner)],
        ),
        None => FeedMarkdown::template(
            &["👤 Took the owner off the action item **", "**."],
            &[title],
        ),
    }
}

/// What the feed says of a monitor made for an action item (`actionItemMonitorMarkdown`).
pub(crate) fn action_item_monitor_markdown(title: &str, monitor: &str) -> MarkdownText {
    FeedMarkdown::template(
        &[
            "📈 Created the monitor **",
            "** for the action item **",
            "**.",
        ],
        &[MarkdownArg::Text(monitor), MarkdownArg::Text(title)],
    )
}

/// What the feed says of an action item OneUptime AI was asked to do, with a test or with a
/// change of the code in `repository` (`actionItemCodeTaskMarkdown`).
pub(crate) fn action_item_code_task_markdown(
    title: &str,
    is_test: bool,
    repository: &str,
) -> MarkdownText {
    let asked = if is_test {
        "🧪 Asked OneUptime AI to write a test for the action item **"
    } else {
        "🤖 Asked OneUptime AI to open a pull request for the action item **"
    };
    FeedMarkdown::template(
        &[asked, "**, in **", "**."],
        &[MarkdownArg::Text(title), MarkdownArg::Text(repository)],
    )
}

/// What the feed says of an action item that was deleted (`actionItemDeletedMarkdown`).
pub(crate) fn action_item_deleted_markdown(title: &str) -> MarkdownText {
    FeedMarkdown::template(
        &["🗑️ Deleted the action item **", "**."],
        &[MarkdownArg::Text(title)],
    )
}

impl Patterns {
    fn new() -> Result<Self, Box<BuildError>> {
        let marks = [
            // Code, an image, a link, HTML, and what is in bold.
            ("`([^`]*)`".to_string(), 1),
            (r"!\[([^\]]*)\]\([^)]*\)".to_string(), 1),
            (r"\[([^\]]+)\]\([^)]*\)".to_string(), 1),
            ("<[^>]+>".to_string(), 0),
            (format!(r"\*\*({ANY}+?)\*\*"), 1),
            (format!(r"(^|[^{WORD}])__({ANY}+?)__([^{WORD}]|$)"), 2),
            // Emphasis, and what is struck out.
            (format!(r"\*([^{SPACE}](?:{ANY}*?[^{SPACE}])?)\*"), 1),
            (
                format!(r"(^|[^{WORD}])_([^{SPACE}](?:{ANY}*?[^{SPACE}])?)_([^{WORD}]|$)"),
                2,
            ),
            (format!("~~({ANY}+?)~~"), 1),
        ];
        let mut patterns = Self {
            heading: Regex::new(&format!(
                r"^ {{0,3}}(#{{1,6}})(?:[ \t]+({ANY}*?))?(?:[ \t]+#+)?[ \t]*$"
            ))?,
            bold_heading: Regex::new(&format!(
                r"^ {{0,3}}(?:\*\*|__)({ANY}+?)(?:\*\*|__)[ \t]*:?[ \t]*$"
            ))?,
            fence: Regex::new("^ {0,3}(```|~~~)")?,
            list_item: Regex::new(&format!(
                r"^([ \t]*)(?:[-*+]|[0-9]{{1,9}}[.)])[ \t]+(?:\[([ xX])\][ \t]+)?({ANY}*)$"
            ))?,
            table_row: Regex::new(&format!(r"^[ \t]*\|{ANY}*\|[ \t]*$"))?,
            table_separator: Regex::new(
                r"^[ \t]*\|?(?:[ \t]*:?-+:?[ \t]*\|)+[ \t]*:?-*:?[ \t]*\|?[ \t]*$",
            )?,
            day: Regex::new(r"(?-u:\b)[0-9]{4}-[0-9]{2}-[0-9]{2}(?-u:\b)")?,
            inline_owner: Regex::new(&format!(
                r"[(\[,;{SPACE}-]+(?i-u:owner|assignee|assigned to)[ \t]*[:=][ \t]*([^,;)\]]+)[)\]]?"
            ))?,
            inline_priority: Regex::new(
                r"[ \t]*[(\[,;–—-][ \t]*(?i-u:priority[ \t]*[:=]?[ \t]*(high|medium|low)|(high|medium|low)[ \t]+priority)[ \t]*(?:[)\]]|([,;])|$)",
            )?,
            inline_due: Regex::new(&format!(
                r"[(\[,;{SPACE}-]+(?i-u:due(?: date)?|deadline|by)[ \t]*[:=]?[ \t]*({DIGIT}{{4}}-{DIGIT}{{2}}-{DIGIT}{{2}})[)\]]?"
            ))?,
            placeholder: Regex::new(r"^\[[^\]]*\]$")?,
            empty_brackets: Regex::new(&format!(r"[ \t]*\([{SPACE}]*\)$"))?,
            words: Regex::new(r"[\p{L}\p{N}\p{M}]+")?,
            marks: marks
                .iter()
                .map(|(pattern, groups_kept)| {
                    Ok(Replacement {
                        pattern: Regex::new(pattern)?,
                        groups_kept: *groups_kept,
                    })
                })
                .collect::<Result<_, Box<BuildError>>>()?,
            heading_words: Vec::new(),
        };
        patterns.heading_words = ACTION_ITEM_HEADING_WORDS
            .iter()
            .map(|phrase| format!(" {} ", patterns.words_of(phrase)))
            .collect();
        Ok(patterns)
    }

    fn read(&self, note: &str) -> Vec<NoteActionItem> {
        let note = note.replace("\r\n", "\n").replace('\r', "\n");
        let mut items = Vec::new();
        // The level of the action items section the line is in, if any.
        let mut section_level: Option<usize> = None;
        // What closes the code block the line is in, if any.
        let mut open_fence: Option<&str> = None;
        // The indent of the section's outermost list, once it has one.
        let mut list_indent: Option<usize> = None;
        // The lines of the table being read, header first.
        let mut table: Vec<&str> = Vec::new();

        for line in note.split('\n') {
            if let Some([_, Some(fence)]) = groups(&self.fence, line) {
                match open_fence {
                    None => {
                        items.extend(self.read_table(&std::mem::take(&mut table)));
                        open_fence = Some(fence);
                    }
                    Some(open) if js::trim(line).starts_with(open) => open_fence = None,
                    Some(_) => {}
                }
                continue;
            }
            if open_fence.is_some() {
                continue;
            }

            if let Some(heading) = self.read_heading(line) {
                items.extend(self.read_table(&std::mem::take(&mut table)));
                list_indent = None;
                // A sub-heading of the action items section keeps the section open.
                if section_level.is_none_or(|level| heading.level <= level) {
                    section_level = self
                        .is_action_item_heading(heading.text)
                        .then_some(heading.level);
                }
                continue;
            }
            if section_level.is_none() {
                continue;
            }

            if self.table_row.is_match(line) {
                table.push(line);
                continue;
            }
            items.extend(self.read_table(&std::mem::take(&mut table)));

            let Some([_, Some(indent), checked, Some(text)]) = groups(&self.list_item, line) else {
                continue;
            };
            let indent = indent.replace('\t', "    ").len();
            let outermost =
                *list_indent.insert(list_indent.map_or(indent, |outermost| outermost.min(indent)));
            // A nested item is a detail of the item above it.
            if indent == outermost {
                items.extend(self.read_item(WrittenItem {
                    action: text,
                    is_done: checked.is_some_and(|mark| mark.eq_ignore_ascii_case("x")),
                    link: first_web_link(text),
                    ..WrittenItem::default()
                }));
            }
        }
        items.extend(self.read_table(&table));
        items.truncate(MAX_NOTE_ACTION_ITEMS);
        items
    }

    fn read_heading<'a>(&self, line: &'a str) -> Option<Heading<'a>> {
        if let Some([_, Some(marks), text]) = groups(&self.heading, line) {
            return Some(Heading {
                level: marks.len(),
                text: text.unwrap_or_default(),
            });
        }
        let [_, text] = groups(&self.bold_heading, line)?;
        Some(Heading {
            level: 7,
            text: text?,
        })
    }

    /// Whether a heading's words name a postmortem's action items.
    fn is_action_item_heading(&self, heading: &str) -> bool {
        let words = self.words_of(heading);
        if words.is_empty() {
            return false;
        }
        if ACTION_ITEM_WHOLE_HEADINGS.contains(&words.as_str()) {
            return true;
        }
        let words = format!(" {words} ");
        if self
            .heading_words
            .iter()
            .any(|phrase| words.contains(phrase))
        {
            return true;
        }
        let heading: String = heading.nfc().collect();
        ACTION_ITEM_HEADING_SUBSTRINGS
            .iter()
            .any(|phrase| heading.contains(phrase))
    }

    /// The items of a table: a header row, its separator row, then a row for each.
    fn read_table(&self, lines: &[&str]) -> Vec<NoteActionItem> {
        let [header, separator, rows @ ..] = lines else {
            return Vec::new();
        };
        if !self.table_separator.is_match(*separator) {
            return Vec::new();
        }
        let header: Vec<String> = cells_of(header)
            .iter()
            .map(|cell| self.words_of(cell))
            .collect();
        let column = |names: &[&str]| {
            header
                .iter()
                .position(|cell| names.contains(&cell.as_str()))
        };
        let action = column(ACTION_COLUMN_WORDS).unwrap_or(0);
        let owner = column(OWNER_COLUMN_WORDS);
        let priority = column(PRIORITY_COLUMN_WORDS);
        let due = column(DUE_COLUMN_WORDS);
        let status = column(STATUS_COLUMN_WORDS);
        rows.iter()
            .filter_map(|row| {
                let cells = cells_of(row);
                let cell = |column: Option<usize>| {
                    column
                        .and_then(|column| cells.get(column))
                        .map_or("", String::as_str)
                };
                let status = cell(status);
                let status_words = self.words_of(status);
                let is_done = DONE_STATUS_WORDS.contains(&if status_words.is_empty() {
                    status
                } else {
                    status_words.as_str()
                });
                let action = cell(Some(action));
                // A column of its own can name the item's ticket. An owner's link is a person's.
                let link = first_web_link(action).or_else(|| {
                    let others = cells.iter().enumerate();
                    others
                        .filter(|(column, _)| Some(*column) != owner)
                        .find_map(|(_, cell)| first_web_link(cell))
                });
                self.read_item(WrittenItem {
                    action,
                    is_done,
                    owner: cell(owner),
                    priority: cell(priority),
                    due: cell(due),
                    link,
                })
            })
            .collect()
    }

    /// The item that is `written`. `None` for one that is empty, says there is nothing to do, or
    /// is a template's placeholder.
    fn read_item(&self, written: WrittenItem<'_>) -> Option<NoteActionItem> {
        let mut title = self.plain_text(written.action);
        // "Increase the pool (Owner: Ana, Priority: High, due 2026-11-20)": the title is the
        // action alone, and the priority and the date are read apart. The owner is a name, not a
        // person of the project: nobody is made to own the item by it.
        if self.plain_text(written.owner).is_empty() {
            if let Some(found) = self.inline_owner.find(&title) {
                title = without(&title, found.range());
            }
        }
        let mut due = written.due.to_string();
        if due.is_empty() {
            let day = groups(&self.inline_due, &title).and_then(|[_, day]| day);
            if let Some((day, found)) = day.zip(self.inline_due.find(&title)) {
                due = day.to_string();
                title = without(&title, found.range());
            }
        }
        let priority = if written.priority.is_empty() {
            let (action, priority) = self.without_priority(&title);
            title = action;
            priority
        } else {
            priority_named(&self.words_of(written.priority))
        };
        if let Some(found) = self.empty_brackets.find(&title) {
            title.truncate(found.start());
        }
        let title = js::trim(title.trim_end_matches([' ', '\t', ',', ';', '-']));
        if title.is_empty()
            || self.placeholder.is_match(title)
            || EMPTY_ITEM_WORDS.contains(&self.words_of(title).as_str())
        {
            return None;
        }
        Some(NoteActionItem {
            title: if js::length(title) > MAX_ACTION_ITEM_TITLE_LENGTH {
                let kept = js::slice(title, MAX_ACTION_ITEM_TITLE_LENGTH - 1);
                format!("{}…", kept.trim_end_matches(js::is_space))
            } else {
                title.to_string()
            },
            is_done: written.is_done,
            priority,
            due_day: self.day_in(&due),
            link: written
                .link
                .and_then(|link| web_address(Some(&Value::String(link))))
                .filter(|link| js::length(link) <= MAX_ACTION_ITEM_LINK_LENGTH),
        })
    }

    /// A title without the priority written behind its action (`(Priority: High)`, `- high
    /// priority`), and that priority.
    fn without_priority(&self, title: &str) -> (String, Option<&'static str>) {
        let mut found = self.inline_priority.create_captures();
        self.inline_priority.captures(title, &mut found);
        let Some(whole) = found.get_match() else {
            return (title.to_string(), None);
        };
        let word = found.get_group(1).or_else(|| found.get_group(2));
        // A comma behind it goes on with what comes next.
        let end = found.get_group(3).map_or(whole.end(), |comma| comma.start);
        (
            without(title, whole.start()..end),
            word.and_then(|word| priority_named(&title[word.range()])),
        )
    }

    /// A title as it is compared: its words, without a priority. Releases before action items had
    /// one tracked them with it in their titles.
    fn comparable_title(&self, title: &str) -> String {
        self.words_of(&self.without_priority(title).0)
    }

    /// The first date a text gives as `YYYY-MM-DD`, in Persian or Arabic digits too. A date that
    /// is no day (2026-02-30) is none.
    fn day_in(&self, text: &str) -> Option<NaiveDate> {
        let text: String = text.chars().map(latin_digit).collect();
        let found = self.day.find(&text)?;
        NaiveDate::parse_from_str(&text[found.range()], "%Y-%m-%d")
            .ok()
            // JavaScript reads the years before 100 as years of the 1900s, so Node finds that
            // none of their dates is a day.
            .filter(|day| day.year() >= 100)
    }

    /// A text without Markdown's marks: links as their text, emphasis and code as their words. An
    /// underscore inside a word stays: `db_pool_wait` is a metric's name, not emphasis.
    fn plain_text(&self, markdown: &str) -> String {
        let mut text = markdown.to_string();
        for mark in &self.marks {
            text = mark.replace_all(&text);
        }
        let mut plain = String::with_capacity(text.len());
        for ch in text.chars() {
            if !matches!(ch, ' ' | '\t') {
                plain.push(ch);
            } else if !plain.ends_with(' ') {
                plain.push(' ');
            }
        }
        js::trim(&plain).to_string()
    }

    /// A text's words in lower case, a space between each: what titles and headings are compared
    /// by.
    fn words_of(&self, text: &str) -> String {
        let text = text.nfc().collect::<String>().to_lowercase();
        let words: Vec<&str> = self
            .words
            .find_iter(&text)
            .map(|found| &text[found.range()])
            .collect();
        words.join(" ")
    }
}

impl Replacement {
    /// `text` with each match replaced by its groups that stay.
    fn replace_all(&self, text: &str) -> String {
        let mut groups = self.pattern.create_captures();
        let mut replaced = String::with_capacity(text.len());
        let mut from = 0;
        loop {
            self.pattern
                .search_captures(&Input::new(text).range(from..), &mut groups);
            let Some(found) = groups.get_match() else {
                break;
            };
            replaced.push_str(&text[from..found.start()]);
            for group in 1..=self.groups_kept {
                if let Some(kept) = groups.get_group(group) {
                    replaced.push_str(&text[kept.range()]);
                }
            }
            // Every pattern takes at least the marks it is for, so the next search starts after
            // them.
            from = groups
                .get_group(self.groups_kept + 1)
                .map_or(found.end(), |after| after.start);
        }
        replaced.push_str(&text[from..]);
        replaced
    }
}

/// The groups of the first match of `pattern` in `text`, the whole match first.
fn groups<'t, const N: usize>(pattern: &Regex, text: &'t str) -> Option<[Option<&'t str>; N]> {
    let mut found = pattern.create_captures();
    pattern.captures(text, &mut found);
    found.is_match().then(|| {
        std::array::from_fn(|group| found.get_group(group).map(|span| &text[span.range()]))
    })
}

/// `text` without what is at `found` in it, or the white space around the rest.
fn without(text: &str, found: Range<usize>) -> String {
    let rest = [&text[..found.start], &text[found.end..]].concat();
    js::trim(&rest).to_string()
}

/// The priority of an action item that `word` names, in capitals or not.
fn priority_named(word: &str) -> Option<&'static str> {
    PRIORITIES
        .into_iter()
        .find(|priority| priority.eq_ignore_ascii_case(word))
}

/// The cells of a table's row. A pipe after a backslash is a pipe the cell holds.
fn cells_of(row: &str) -> Vec<String> {
    let row = js::trim(row);
    let row = row.strip_prefix('|').unwrap_or(row);
    let row = match row.strip_suffix('|') {
        Some(cells) if !cells.ends_with('\\') => cells,
        _ => row,
    };
    let mut cells = vec![String::new()];
    let mut before = None;
    for ch in row.chars() {
        match cells.last_mut() {
            Some(cell) if ch != '|' => cell.push(ch),
            Some(cell) if before == Some('\\') => {
                cell.pop();
                cell.push('|');
            }
            _ => cells.push(String::new()),
        }
        before = Some(ch);
    }
    cells
        .iter()
        .map(|cell| js::trim(cell).to_string())
        .collect()
}

/// Persian (`۰`-`۹`) and Arabic (`٠`-`٩`) digits as the Latin ones.
fn latin_digit(ch: char) -> char {
    let digit = match ch {
        '٠'..='٩' => u32::from(ch) - u32::from('٠'),
        '۰'..='۹' => u32::from(ch) - u32::from('۰'),
        _ => return ch,
    };
    char::from_digit(digit, 10).unwrap_or(ch)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Dashboard's "Standard Postmortem" outline (`POSTMORTEM_TEMPLATES`), which OneUptime AI
    /// fills in and a project's own templates start from.
    const STANDARD: &str = "\
## Executive Summary
[Brief overview of the incident, its impact, and resolution]

## Incident Timeline
| Time | Event |
|------|-------|
| [Time] | [Event description] |

## Root Cause Analysis
[Detailed analysis of what caused the incident]

## Impact Assessment
- **Duration**: [How long the incident lasted]
- **Users Affected**: [Number or percentage of affected users]
- **Services Affected**: [List of affected services]

## Resolution
[Steps taken to resolve the incident]

## Action Items
- [ ] [Action item 1]
- [ ] [Action item 2]
- [ ] [Action item 3]

## Lessons Learned
[Key takeaways and improvements identified]";

    /// Its "Detailed Technical Postmortem", from the sections that hold lists on.
    const DETAILED: &str = "\
## Timeline
| Timestamp | Action | Owner |
|-----------|--------|-------|
| [Time] | [What happened] | [Who did it] |

## Root Cause
### Contributing Factors
1. [Factor 1]
2. [Factor 2]

## Mitigation & Resolution
### Immediate Actions
[Steps taken to stop the bleeding]

## Prevention
### What Went Well
- [Item 1]
- [Item 2]

### Where We Got Lucky
- [Item 1]

## Action Items
| Action | Owner | Priority | Due Date |
|--------|-------|----------|----------|
| [Action] | [Name] | [High/Medium/Low] | [Date] |

## Appendix
[Any additional technical details, logs, or graphs]";

    /// Its "Brief Postmortem", from the fix on.
    const BRIEF: &str = "\
## How We Fixed It
[Resolution steps]

## How We Prevent It
- [ ] [Prevention action 1]
- [ ] [Prevention action 2]";

    fn open(title: &str) -> NoteActionItem {
        NoteActionItem {
            title: title.to_string(),
            is_done: false,
            priority: None,
            due_day: None,
            link: None,
        }
    }

    fn done(title: &str) -> NoteActionItem {
        NoteActionItem {
            is_done: true,
            ..open(title)
        }
    }

    fn due(title: &str, (year, month, day): (i32, u32, u32)) -> NoteActionItem {
        NoteActionItem {
            due_day: NaiveDate::from_ymd_opt(year, month, day),
            ..open(title)
        }
    }

    fn matters(priority: &'static str, item: NoteActionItem) -> NoteActionItem {
        NoteActionItem {
            priority: Some(priority),
            ..item
        }
    }

    fn linked(link: &str, item: NoteActionItem) -> NoteActionItem {
        NoteActionItem {
            link: Some(link.to_string()),
            ..item
        }
    }

    fn titles(note: &str) -> Vec<String> {
        read_action_items(note)
            .into_iter()
            .map(|item| item.title)
            .collect()
    }

    #[test]
    fn an_outline_left_as_it_is_lists_no_action_items() {
        assert!(PATTERNS.is_some(), "the patterns build");
        for note in ["", "  \n\n ", STANDARD, DETAILED, BRIEF] {
            assert_eq!(read_action_items(note), [], "{note}");
        }
    }

    #[test]
    fn the_outlines_are_read_once_they_are_filled_in() {
        let standard = STANDARD
            .replace("[How long the incident lasted]", "2 hours")
            .replace(
                "- [ ] [Action item 1]",
                "- [x] Increase the connection pool from 10 to 20",
            )
            .replace(
                "- [ ] [Action item 2]",
                "- [X] Restart the primary database",
            )
            .replace(
                "- [ ] [Action item 3]",
                "- [ ] Alert on connection pool usage above 80%",
            );
        assert_eq!(
            read_action_items(&standard),
            [
                done("Increase the connection pool from 10 to 20"),
                done("Restart the primary database"),
                open("Alert on connection pool usage above 80%"),
            ]
        );

        // What went well, under Prevention, is no action, nor is a row of the timeline.
        let detailed = DETAILED
            .replace("- [Item 1]", "- Paging reached the right person")
            .replace(
                "| [What happened] | [Who did it] |",
                "| Failed over by hand | Kim |",
            )
            .replace(
                "| [Action] | [Name] | [High/Medium/Low] | [Date] |",
                "| Add a monitor for the queue depth | Ana Silva | High | 2026-11-20 |\n\
                 | Write a runbook for failing over | [Name] | Medium | next week |",
            );
        assert_eq!(
            read_action_items(&detailed),
            [
                matters(
                    "High",
                    due("Add a monitor for the queue depth", (2026, 11, 20))
                ),
                matters("Medium", open("Write a runbook for failing over")),
            ]
        );

        let brief = BRIEF.replace(
            "- [ ] [Prevention action 1]",
            "- [ ] Rate-limit the export endpoint",
        );
        assert_eq!(
            read_action_items(&brief),
            [open("Rate-limit the export endpoint")]
        );
    }

    #[test]
    fn a_section_runs_to_the_next_heading_of_its_level() {
        let note = "\
# Postmortem

- [ ] Before any section

## Action Items

### This week
1. Roll back the cache change
2) Page the database team on pool exhaustion

### This quarter
- Move sessions out of Postgres

## Appendix
- Graphs

**Action Items:**
- Applied the hotfix

**Lessons:**
- Alerts fired late";
        assert_eq!(
            titles(note),
            [
                "Roll back the cache change",
                "Page the database team on pool exhaustion",
                "Move sessions out of Postgres",
                "Applied the hotfix",
            ]
        );
        assert_eq!(
            titles(&note.replace('\n', "\r\n")),
            titles(note),
            "Windows line endings read as any other"
        );
    }

    #[test]
    fn a_heading_names_action_items_in_every_language_of_the_dashboard() {
        for heading in [
            "## Follow-ups",
            "## Follow-up Actions",
            "### Corrective Actions ###",
            "   ## Open Action Items",
            "## Action Items (owners and dates)",
            "## TODO",
            "## To Do",
            "## Tasks",
            "__Next steps__ :",
            "## Aktionspunkte",
            "## Nächste Schritte",
            "## Plan d'action",
            "## Prochaines e\u{301}tapes",
            "## Próximos pasos",
            "## Azioni correttive",
            "## Itens de ação",
            "## Actiepunten",
            "## Handlingspunkter",
            "## Neste steg",
            "## Åtgärdspunkter",
            "## Следующие шаги",
            "## アクションアイテム一覧",
            "## 재발 방지 대책",
            "## 后续行动",
            "## 行動項目",
            "## कार्य आइटम",
            "## گام\u{200c}های بعدی",
            "## الخطوات التالية",
        ] {
            let note = format!("{heading}\n- Fix the cache");
            assert_eq!(titles(&note), ["Fix the cache"], "{heading}");
        }
        for phrase in ACTION_ITEM_HEADING_WORDS
            .iter()
            .chain(ACTION_ITEM_HEADING_SUBSTRINGS)
        {
            let note = format!("# {phrase}\n- Fix the cache");
            assert_eq!(titles(&note), ["Fix the cache"], "{phrase}");
        }
        for heading in [
            "## How to do a rollback",
            "## Prevention",
            "## Actions taken during the incident",
            "## Next Update",
            "    ## Action Items",
            "##Action Items",
            "Action Items:",
        ] {
            let note = format!("{heading}\n- Restarted the pods");
            assert_eq!(read_action_items(&note), [], "{heading}");
        }
    }

    #[test]
    fn a_sections_outermost_list_holds_its_items() {
        let nested = "\
## Action Items
- [ ] Increase the pool size
  - [x] from 10 to 20
\t- in every region
- [x] Alert on pool usage
```
- not an item
## Lessons
```
Text between the items.
- Audit the vault";
        assert_eq!(
            read_action_items(nested),
            [
                open("Increase the pool size"),
                done("Alert on pool usage"),
                open("Audit the vault"),
            ]
        );
        assert_eq!(
            titles("## Action Items\n   - Increase the pool size\n   - Alert on pool usage"),
            ["Increase the pool size", "Alert on pool usage"],
            "an indented list, when the section has no other"
        );
        assert_eq!(
            titles("## Tasks\n- None.\n- N/A\n* TBD\n- [ ]\n- [ ] \n- [Action item 1]\n-No item\n+ Real one"),
            ["Real one"],
            "what says there is nothing to do is no item"
        );
    }

    #[test]
    fn a_title_is_the_action_without_marks_owner_or_date() {
        for (written, title) in [
            (
                "**Alert** on `db_pool_wait_seconds` above _two_ __seconds__",
                "Alert on db_pool_wait_seconds above two seconds",
            ),
            (
                "Read [the pool guide](/docs/pool) and ~~skip~~ <b>apply</b> it",
                "Read the pool guide and skip apply it",
            ),
            ("Write the runbook - owner: Kim", "Write the runbook"),
            ("Add a canary (Owner: @ana)", "Add a canary"),
            (
                "Add a canary (assignee = [Ana Silva](mailto:ana@acme.test))",
                "Add a canary",
            ),
            ("@ana to add a canary", "@ana to add a canary"),
            ("Raise co-owner limits", "Raise co-owner limits"),
        ] {
            let note = format!("## Action Items\n- [ ] {written}");
            assert_eq!(read_action_items(&note), [open(title)], "{written}");
        }
        let long = format!("## Action Items\n- {}", "😀".repeat(300));
        assert_eq!(
            titles(&long),
            [format!("{}…", "😀".repeat(249))],
            "cut to the 500 UTF-16 units the title column holds"
        );
        let many = format!("## Action Items\n{}", "- Item\n".repeat(60));
        assert_eq!(titles(&many).len(), MAX_NOTE_ACTION_ITEMS);
    }

    #[test]
    fn a_due_day_is_read_where_the_note_gives_a_date() {
        for (written, expected) in [
            (
                "Increase the pool (Owner: Ana Silva, due 2026-11-20)",
                due("Increase the pool", (2026, 11, 20)),
            ),
            (
                "Ship the fix by 2026-12-01",
                due("Ship the fix", (2026, 12, 1)),
            ),
            (
                "Ship the fix, deadline: 2026-12-01.",
                due("Ship the fix.", (2026, 12, 1)),
            ),
            (
                "۲ برابر کردن هشدار (due ۲۰۲۶-۱۱-۲۵)",
                due("۲ برابر کردن هشدار", (2026, 11, 25)),
            ),
            ("Ship the fix (due 2026-02-30)", open("Ship the fix")),
            (
                "Ship the fix (due next week)",
                open("Ship the fix (due next week)"),
            ),
        ] {
            let note = format!("## Action Items\n- [ ] {written}");
            assert_eq!(read_action_items(&note), [expected], "{written}");
        }

        let table = "\
## Action Items
| Task | Who | Status | Due |
|:-----|-----|:------:|-----|
| Rotate \\| audit the keys | Kim | Done ✅ | 2026-11-20 |
| Page the DB team | Ana | ✅ | ٢٠٢٦-١٢-٠١ |
| Fix it | | In progress | 2026-02-30 |
| | Ana | Done | 2026-11-20 |";
        assert_eq!(
            read_action_items(table),
            [
                NoteActionItem {
                    is_done: true,
                    ..due("Rotate | audit the keys", (2026, 11, 20))
                },
                NoteActionItem {
                    is_done: true,
                    ..due("Page the DB team", (2026, 12, 1))
                },
                open("Fix it"),
            ]
        );
        assert_eq!(
            read_action_items("## Tasks\n| Task |\n| Fix it |\n| Ship it |"),
            [],
            "rows without a separator row are no table"
        );
    }

    #[test]
    fn a_priority_is_read_from_its_column_or_behind_the_action() {
        for (written, priority, title) in [
            ("Raise the pool (Priority: High)", "High", "Raise the pool"),
            (
                "Raise the pool (**priority**: `medium`)",
                "Medium",
                "Raise the pool",
            ),
            ("Raise the pool [LOW PRIORITY]", "Low", "Raise the pool"),
            ("Raise the pool, high priority", "High", "Raise the pool"),
            ("Raise the pool – Priority = Low", "Low", "Raise the pool"),
            (
                "Raise the pool; priority medium, then the timeout",
                "Medium",
                "Raise the pool, then the timeout",
            ),
            (
                "Raise the pool (Owner: Ana, Priority: High, due 2026-02-30)",
                "High",
                "Raise the pool",
            ),
            (
                "Raise the pool (priority: low, owner: Ana)",
                "Low",
                "Raise the pool",
            ),
        ] {
            let note = format!("## Action Items\n- [ ] {written}");
            assert_eq!(
                read_action_items(&note),
                [matters(priority, open(title))],
                "{written}"
            );
        }
        // Words of the action itself, and priorities of another scale.
        for title in [
            "Give the pool a high priority alert",
            "Set the alert's priority: high",
            "Move exports to a low-priority queue",
            "Page on call - high priority alerts only",
            "Raise the pool (Priority: Critical)",
            "Raise the pool (P1)",
        ] {
            let note = format!("## Action Items\n- [ ] {title}");
            assert_eq!(read_action_items(&note), [open(title)], "{title}");
        }

        let table = "\
## Action Items
| Priority | Action | Owner |
|----------|--------|-------|
| 🔴 **High** | Raise the pool | Ana |
| medium | Audit the pool | Kim |
| | Alert on the pool (priority: low) | Kim |
| P1 | Document the pool | Kim |
| Low | Test the pool (priority: high) | Kim |";
        assert_eq!(
            read_action_items(table),
            [
                matters("High", open("Raise the pool")),
                matters("Medium", open("Audit the pool")),
                matters("Low", open("Alert on the pool")),
                open("Document the pool"),
                matters("Low", open("Test the pool (priority: high)")),
            ]
        );
    }

    #[test]
    fn an_items_first_link_is_kept_with_it() {
        let ticket = "https://tracker.example.com/browse/OPS-12";
        for (written, title) in [
            (
                format!("Raise the pool limit ([OPS-12]({ticket}))"),
                "Raise the pool limit (OPS-12)",
            ),
            (format!("[Raise the pool limit]({ticket} \"In the tracker\")"), "Raise the pool limit"),
            (format!("Raise the pool limit <{ticket}>"), "Raise the pool limit"),
            (
                format!("![The graph](https://files.example.com/a.png) Raise it, [OPS-12]({ticket}), [OPS-13](https://tracker.example.com/browse/OPS-13)"),
                "The graph Raise it, OPS-12, OPS-13",
            ),
        ] {
            let note = format!("## Action Items\n- [ ] {written}");
            assert_eq!(
                read_action_items(&note),
                [linked(ticket, open(title))],
                "{written}"
            );
        }
        // An address by itself is a link, and stays in the title it was written in.
        assert_eq!(
            read_action_items(&format!("## Tasks\n- Raise it, see {ticket}.")),
            [linked(ticket, open(&format!("Raise it, see {ticket}.")))]
        );
        // None, or one that an action item does not keep.
        let long = format!("https://tracker.example.com/{}", "a".repeat(2048));
        for link in [
            "/runbooks/pool",
            "mailto:ana@example.com",
            "javascript:alert",
            "https://tracker.example.com:99999/OPS-12",
            long.as_str(),
        ] {
            let note = format!("## Action Items\n- [ ] Raise the [pool limit]({link})");
            assert_eq!(
                read_action_items(&note),
                [open("Raise the pool limit")],
                "{link}"
            );
        }
        assert_eq!(
            read_action_items("## Tasks\n- ![The graph](https://files.example.com/a.png) Raise it"),
            [open("The graph Raise it")]
        );
    }

    #[test]
    fn a_tables_row_has_its_link_in_any_column_but_its_owners() {
        let table = "\
## Action Items
| Owner | Action | Ticket |
|-------|--------|--------|
| [Ana](https://chat.example.com/ana) | Raise the pool | [OPS-12](https://tracker.example.com/browse/OPS-12) |
| [Ana](https://chat.example.com/ana) | Audit [the pool](https://docs.example.com/pool) | https://tracker.example.com/browse/OPS-13 |
| [Ana](https://chat.example.com/ana) | Test the pool | |";
        assert_eq!(
            read_action_items(table),
            [
                linked(
                    "https://tracker.example.com/browse/OPS-12",
                    open("Raise the pool")
                ),
                linked("https://docs.example.com/pool", open("Audit the pool")),
                open("Test the pool"),
            ]
        );
    }

    #[test]
    fn a_due_day_starts_in_the_readers_time_zone() {
        let start = |(year, month, day), zone: &str| {
            NaiveDate::from_ymd_opt(year, month, day)
                .map(|day| due_date(day, zone).to_rfc3339())
                .unwrap_or_default()
        };
        for (day, zone, at) in [
            ((2026, 11, 20), "Europe/Berlin", "2026-11-19T23:00:00+00:00"),
            ((2026, 11, 20), "europe/berlin", "2026-11-19T23:00:00+00:00"),
            (
                (2026, 11, 20),
                "America/New_York",
                "2026-11-20T05:00:00+00:00",
            ),
            ((2026, 11, 20), "Mars/Olympus", "2026-11-20T00:00:00+00:00"),
            ((2026, 11, 20), "", "2026-11-20T00:00:00+00:00"),
            // A midnight the clocks skip, one they repeat, and a day the island never had.
            (
                (2017, 10, 15),
                "America/Sao_Paulo",
                "2017-10-15T03:00:00+00:00",
            ),
            ((2022, 11, 6), "America/Havana", "2022-11-06T04:00:00+00:00"),
            ((2011, 12, 30), "Pacific/Apia", "2011-12-30T10:00:00+00:00"),
        ] {
            assert_eq!(start(day, zone), at, "{day:?} in {zone}");
        }
    }

    #[test]
    fn an_item_already_tracked_by_its_title_is_left_out() {
        let listed = read_action_items(
            "## Action Items\n- Add a monitor\n- **Fix** the cache\n- fix the cache!\n- ???\n- Audit",
        );
        let untracked = |tracked: &[&str]| -> Vec<String> {
            let tracked: Vec<String> = tracked.iter().map(|title| title.to_string()).collect();
            untracked_action_items(&listed, &tracked)
                .into_iter()
                .map(|item| item.title.clone())
                .collect()
        };
        assert_eq!(untracked(&[]), ["Add a monitor", "Fix the cache", "Audit"]);
        assert_eq!(untracked(&["add a  MONITOR.", "Audit"]), ["Fix the cache"]);

        // Tracked by a release that left the priority in the title, or with one in its title and
        // another in its row.
        let listed = read_action_items(
            "## Tasks\n| Task | Priority |\n|---|---|\n| Raise it (priority: high) | |\n| Audit it (priority: high) | Low |",
        );
        let tracked = ["Raise it (Priority: High", "Audit it (priority: high)"].map(String::from);
        assert_eq!(untracked_action_items(&listed, &tracked).len(), 0);
    }

    #[test]
    fn the_feed_says_what_was_tracked_and_deleted() {
        for (titles, said) in [
            (
                &["Rotate the keys"][..],
                "📝 Tracked the action item **Rotate the keys** from the postmortem.",
            ),
            (
                &["Rotate the keys", "Add an alert"],
                "📝 Tracked 2 action items from the postmortem: **Rotate the keys**; **Add an alert**.",
            ),
            (
                &["A", "B", "C", "D", "E"],
                "📝 Tracked 5 action items from the postmortem: **A**; **B**; **C** and 2 more.",
            ),
        ] {
            assert_eq!(action_items_tracked_markdown(titles).as_str(), said);
        }
        assert_eq!(
            action_item_deleted_markdown("Rotate the keys").as_str(),
            "🗑️ Deleted the action item **Rotate the keys**."
        );
        // What a person typed stays text: no link, no image, no emphasis of its own.
        assert_eq!(
            action_item_deleted_markdown("[Rotate](https://e.test) **now**").as_str(),
            "🗑️ Deleted the action item **\\[Rotate\\](https://e.test) \\*\\*now\\*\\***."
        );
    }
}
