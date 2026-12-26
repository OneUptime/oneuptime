//! The Home of the app in a chat (Node's `WorkspaceHome`), the first thing it shows somebody: what
//! concerns them right now. Slack's Home tab and the bot's card in Microsoft Teams draw it from
//! the same pieces:
//!
//! > 👋 Hi Ana
//! > Here's what is happening in **Acme Production**.
//! > \[Declare incident] \[Page someone] \[Schedule maintenance] \[Who's on call]
//! > 📟 **Your on-call**
//! > 🟢 You're on call in Primary until Fri, Oct 17 at 9:00 AM.
//! > 🚨 **Open incidents**
//! > - INC-12 Checkout is down · Critical · Identified · since Oct 8 at 5:15 PM
//! > ✅ **No open alerts.**
//! > Updated at 5:15 PM · Open OneUptime · Type /oneuptime help to see every command
//!
//! A part they may not read says so, as does one that could not be read. The rest shows.

use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::DbError;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Value};

use crate::chat_answers::connect_button;
use crate::chat_commands::{ChatCommand, CommandStyle};
use crate::chat_members::find_if_allowed;
use crate::chat_open_records::{OpenKind, OpenRecords};
use crate::chat_reader::{moment_of, text_of, ChatReader, Row};
use crate::workspace_bot_posts::{PostBlock, PostButton};
use crate::workspace_message_time::{date_and_time, time};
use crate::workspace_refusal::workspace_display_name;

/// How many records each list shows. It links to the rest.
const MAX_RECORDS: usize = 5;

/// How many of the schedules somebody is on call in it names.
const MAX_SHIFTS: usize = 5;

/// What the Home's buttons send, in each chat's own action ids.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HomeButtons {
    pub(crate) declare_incident: &'static str,
    pub(crate) page_someone: &'static str,
    /// Microsoft Teams has none: a card shows few buttons.
    pub(crate) schedule_maintenance: Option<&'static str>,
    pub(crate) who_is_on_call: &'static str,
    /// Microsoft Teams: a card does not change by itself.
    pub(crate) refresh: Option<&'static str>,
}

impl HomeButtons {
    fn block(self) -> PostBlock {
        let buttons = [
            ("🚨 Declare incident", Some(self.declare_incident)),
            ("📟 Page someone", Some(self.page_someone)),
            ("🛠️ Schedule maintenance", self.schedule_maintenance),
            ("👥 Who's on call", Some(self.who_is_on_call)),
            ("🔄 Refresh", self.refresh),
        ];
        let buttons = buttons.into_iter().filter_map(|(title, action_id)| {
            let action_id = action_id?;
            Some(PostButton {
                title: title.to_owned(),
                action_id: action_id.to_owned(),
                value: String::new(),
                url: None,
                is_primary: action_id == self.declare_incident,
            })
        });
        PostBlock::Buttons(buttons.collect())
    }
}

/// A part of the Home.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part<T> {
    Read(T),
    /// They may not read it.
    Refused,
    Failed,
}

impl<T> Part<T> {
    fn of(what: &str, read: Result<Option<T>, DbError>) -> Self {
        match read {
            Ok(Some(read)) => Self::Read(read),
            Ok(None) => Self::Refused,
            Err(error) => {
                tracing::error!(%error, "Could not read {what} for somebody's Home in a chat.");
                Self::Failed
            }
        }
    }
}

/// A shift of theirs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shift {
    schedule: String,
    link: Option<String>,
    /// When it ends, or when their next one starts.
    at: Option<DateTime<Utc>>,
}

/// The schedules they are on call in, or their next shift.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Shifts {
    now: Vec<Shift>,
    /// They are on call in more.
    is_cut: bool,
    next: Option<Shift>,
}

/// Somebody's Home.
#[derive(Debug, Clone)]
pub(crate) struct Home<'a> {
    first_name: Option<String>,
    project_name: Option<String>,
    shifts: Part<Shifts>,
    incidents: Part<OpenRecords>,
    alerts: Part<OpenRecords>,
    read_at: DateTime<Utc>,
    /// The project's home in the Dashboard.
    link: Option<String>,
    product_name: &'a str,
}

impl<'a> ChatReader<'a> {
    /// The member's Home, as it is now.
    pub(crate) async fn home(&self) -> Home<'a> {
        let ((first_name, project_name), shifts, incidents, alerts) = tokio::join!(
            self.names(),
            self.shifts(),
            self.open_records(OpenKind::Incidents, MAX_RECORDS),
            self.open_records(OpenKind::Alerts, MAX_RECORDS),
        );
        Home {
            first_name,
            project_name,
            shifts: Part::of("the on-call shifts", shifts),
            incidents: Part::of("the open incidents", incidents),
            alerts: Part::of("the open alerts", alerts),
            read_at: Utc::now(),
            link: self.page("home/"),
            product_name: self.product_name,
        }
    }

    /// The member's first name, and their project's name.
    async fn names(&self) -> (Option<String>, Option<String>) {
        let read: Result<(Option<String>, Option<String>), sqlx::Error> = sqlx::query_as(
            r#"SELECT (SELECT "name"::text FROM "User" WHERE "_id" = $1),
                      (SELECT "name"::text FROM "Project" WHERE "_id" = $2)"#,
        )
        .bind(self.member.user_id)
        .bind(self.member.project_id)
        .fetch_one(self.pool)
        .await;
        let (person, project) = read.unwrap_or_else(|error| {
            tracing::warn!(%error, "Could not read whom a Home in a chat greets.");
            (None, None)
        });
        let project = project.map(|name| name.trim().to_owned());
        (
            person.and_then(|name| name.split_whitespace().next().map(str::to_owned)),
            project.filter(|name| !name.is_empty()),
        )
    }

    /// The member's shifts, from each schedule's roster. None when they may read no schedule.
    async fn shifts(&self) -> Result<Option<Shifts>, DbError> {
        let now = self.shifts_where("currentUserIdOnRoster", "rosterHandoffAt", "name");
        let Some(mut now) = now.await? else {
            return Ok(None);
        };
        if !now.is_empty() {
            let is_cut = now.len() > MAX_SHIFTS;
            now.truncate(MAX_SHIFTS);
            return Ok(Some(Shifts {
                now,
                is_cut,
                next: None,
            }));
        }
        let starts_at = "rosterNextStartAt";
        let next = self.shifts_where("nextUserIdOnRoster", starts_at, starts_at);
        Ok(next.await?.map(|next| Shifts {
            next: next.into_iter().next(),
            ..Shifts::default()
        }))
    }

    /// The schedules whose `person` is the member, in the order of `by`. `at` is the shift's
    /// moment.
    async fn shifts_where(
        &self,
        person: &str,
        at: &str,
        by: &str,
    ) -> Result<Option<Vec<Shift>>, DbError> {
        let select = ["_id", "name", at].map(|column| (column.to_owned(), Value::Bool(true)));
        let schedules = find_if_allowed(
            self.service,
            self.member,
            "OnCallDutyPolicySchedule",
            Row::from_iter([(person.to_owned(), json!(self.member.user_id))]),
            &Row::from_iter(select),
            &Row::from_iter([(by.to_owned(), Value::from("ASC"))]),
            u32::try_from(MAX_SHIFTS + 1).unwrap_or(u32::MAX),
        )
        .await?;
        let shift = |schedule: &Row| Shift {
            schedule: text_of(schedule, "name")
                .unwrap_or("Unnamed schedule")
                .to_owned(),
            link: text_of(schedule, "_id")
                .and_then(|id| self.page(&format!("on-call-duty/schedules/{id}"))),
            at: moment_of(schedule, at),
        };
        Ok(schedules.map(|schedules| schedules.iter().map(shift).collect()))
    }
}

impl Home<'_> {
    /// The Home as a chat draws it.
    pub(crate) fn blocks(&self, style: CommandStyle<'_>, buttons: HomeButtons) -> Vec<PostBlock> {
        let mut blocks = vec![self.greeting()];
        blocks.extend(self.project_line());
        blocks.extend(self.body(style, buttons));
        blocks
    }

    pub(crate) fn greeting(&self) -> PostBlock {
        greeting(self.first_name.as_deref())
    }

    /// Which project it is of; none when its name could not be read.
    pub(crate) fn project_line(&self) -> Option<PostBlock> {
        let project = self.project_name.as_ref()?;
        let line = FeedMarkdown::template(
            &["Here's what is happening in **", "**", ""],
            &[
                MarkdownArg::Text(project),
                MarkdownArg::Text(full_stop_after(project)),
            ],
        );
        Some(PostBlock::Markdown(line.into_string()))
    }

    /// The rest of it. What somebody can do comes first: the lists can be long.
    pub(crate) fn body(&self, style: CommandStyle<'_>, buttons: HomeButtons) -> Vec<PostBlock> {
        let mut blocks = vec![
            buttons.block(),
            PostBlock::Divider,
            PostBlock::Markdown("📟 **Your on-call**".to_owned()),
            PostBlock::Markdown(self.shifts().into_string()),
            PostBlock::Divider,
        ];
        blocks.extend(self.list(&self.incidents, OpenKind::Incidents));
        blocks.extend(self.list(&self.alerts, OpenKind::Alerts));
        blocks.extend([
            PostBlock::Divider,
            PostBlock::Context(self.footer(style).into_string()),
        ]);
        blocks
    }

    fn shifts(&self) -> MarkdownText {
        let shifts =
            match &self.shifts {
                Part::Read(shifts) => shifts,
                Part::Refused => return FeedMarkdown::template(
                    &["You do not have permission to see the on-call schedules in this project."],
                    &[],
                ),
                Part::Failed => {
                    return FeedMarkdown::template(
                        &["", " couldn't read your on-call shifts just now."],
                        &[MarkdownArg::Text(self.product_name)],
                    )
                }
            };
        match (shifts.now.as_slice(), &shifts.next) {
            ([shift], _) if !shifts.is_cut => {
                let when = shift.when("until");
                let stop = if shift.at.is_some() {
                    "."
                } else {
                    full_stop_after(&shift.schedule)
                };
                FeedMarkdown::template(
                    &["🟢 You're on call in ", "", "", ""],
                    &[
                        MarkdownArg::Markdown(&shift.name()),
                        MarkdownArg::Markdown(&when),
                        MarkdownArg::Text(stop),
                    ],
                )
            }
            ([], Some(next @ Shift { at: Some(at), .. })) => FeedMarkdown::template(
                &[
                    "⚪ You're not on call right now. Your next shift starts ",
                    ", in ",
                    "",
                    "",
                ],
                &[
                    MarkdownArg::Markdown(&date_and_time(*at)),
                    MarkdownArg::Markdown(&next.name()),
                    MarkdownArg::Text(full_stop_after(&next.schedule)),
                ],
            ),
            ([], _) => FeedMarkdown::template(
                &["⚪ You're not on call right now, and no shift of yours is coming up."],
                &[],
            ),
            (now, _) => {
                let schedules = counted(now.len(), shifts.is_cut, "schedule");
                let mut lines = vec![FeedMarkdown::template(
                    &["🟢 You're on call in ", ":"],
                    &[MarkdownArg::Text(&schedules)],
                )];
                lines.extend(now.iter().map(|shift| {
                    FeedMarkdown::template(
                        &["- ", "", ""],
                        &[
                            MarkdownArg::Markdown(&shift.name()),
                            MarkdownArg::Markdown(&shift.when("until")),
                        ],
                    )
                }));
                let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
                FeedMarkdown::join(&lines, "\n")
            }
        }
    }

    /// A list under its title, or why there is none; one line when nothing is open.
    fn list(&self, list: &Part<OpenRecords>, kind: OpenKind) -> Vec<PostBlock> {
        let noun = match kind {
            OpenKind::Alerts => "alerts",
            _ => "incidents",
        };
        let said = match list {
            Part::Read(list) if list.len() == 0 => {
                return vec![PostBlock::Markdown(kind.empty().into_string())]
            }
            Part::Read(list) => list.lines(self.product_name),
            Part::Refused => FeedMarkdown::template(
                &[
                    "You do not have permission to see the ",
                    " in this project.",
                ],
                &[MarkdownArg::Text(noun)],
            ),
            Part::Failed => FeedMarkdown::template(
                &["", " couldn't read the open ", " just now."],
                &[
                    MarkdownArg::Text(self.product_name),
                    MarkdownArg::Text(noun),
                ],
            ),
        };
        vec![
            PostBlock::Markdown(kind.title().into_string()),
            PostBlock::Markdown(said.into_string()),
        ]
    }

    /// "Updated at 5:15 PM · Open OneUptime · Type help to see every command"
    fn footer(&self, style: CommandStyle<'_>) -> MarkdownText {
        let updated = time(self.read_at);
        let updated =
            FeedMarkdown::template(&["Updated at ", ""], &[MarkdownArg::Markdown(&updated)]);
        let open = self.link.as_ref().map(|link| {
            FeedMarkdown::template(
                &["[Open ", "](", ")"],
                &[
                    MarkdownArg::Text(self.product_name),
                    MarkdownArg::Text(link),
                ],
            )
        });
        let help = style.typed(&style.usage(ChatCommand::Help.name()));
        let help = FeedMarkdown::template(
            &["Type ", " to see every command"],
            &[MarkdownArg::Markdown(&help)],
        );
        let parts: Vec<MarkdownArg<'_>> = [Some(&updated), open.as_ref(), Some(&help)]
            .into_iter()
            .flatten()
            .map(MarkdownArg::Markdown)
            .collect();
        FeedMarkdown::join(&parts, " · ")
    }

    /// The Home for a notification: their shifts, and what is open. It says "nothing" only of
    /// what was read.
    pub(crate) fn text(&self) -> String {
        let mut said = Vec::new();
        let now = match &self.shifts {
            Part::Read(shifts) => Some((shifts.now.as_slice(), shifts.is_cut)),
            Part::Refused | Part::Failed => None,
        };
        match now {
            Some(([shift], false)) => {
                said.push(format!("You're on call in {}", shift.schedule));
            }
            Some((shifts @ [_, ..], is_cut)) => {
                let schedules = counted(shifts.len(), is_cut, "schedule");
                said.push(format!("You're on call in {schedules}"));
            }
            Some(([], _)) | None => {}
        }
        let lists = [
            (&self.incidents, "open incident"),
            (&self.alerts, "open alert"),
        ];
        let open: Vec<String> = lists
            .iter()
            .filter_map(|(list, noun)| match list {
                Part::Read(list) if list.len() > 0 => {
                    Some(counted(list.len(), list.is_cut(), noun))
                }
                _ => None,
            })
            .collect();
        if !open.is_empty() {
            said.push(capitalised(&open.join(", ")));
        }
        if let Some((first, rest)) = said.split_first() {
            return rest.iter().fold(first.clone(), |said, part| {
                format!("{said}{} {part}", full_stop_after(&said))
            });
        }
        let are_read = lists.iter().all(|(list, _)| matches!(list, Part::Read(_)));
        match (are_read, now) {
            (false, _) => format!("Your {} Home", self.product_name),
            (true, Some(_)) => "Nothing is open, and you're not on call".to_owned(),
            (true, None) => "Nothing is open".to_owned(),
        }
    }
}

impl Shift {
    fn name(&self) -> MarkdownText {
        let name = MarkdownArg::Text(&self.schedule);
        match &self.link {
            Some(link) => {
                FeedMarkdown::template(&["[", "](", ")"], &[name, MarkdownArg::Text(link)])
            }
            None => FeedMarkdown::template(&["**", "**"], &[name]),
        }
    }

    /// " until Fri at 9:00 AM"; nothing when that is not known.
    fn when(&self, word: &str) -> MarkdownText {
        self.at.map_or_else(MarkdownText::default, |at| {
            FeedMarkdown::template(
                &[&format!(" {word} "), ""],
                &[MarkdownArg::Markdown(&date_and_time(at))],
            )
        })
    }
}

/// "👋 Hi Ana", or "👋 Hi there" to somebody without a name.
pub(crate) fn greeting(first_name: Option<&str>) -> PostBlock {
    PostBlock::Header(format!("👋 Hi {}", first_name.unwrap_or("there")))
}

/// The full stop after a name that ends a sentence: none after "Acme Inc."
fn full_stop_after(name: &str) -> &'static str {
    if name.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    }
}

/// "1 schedule", "2 schedules", "more than 5 schedules"
fn counted(count: usize, is_more: bool, noun: &str) -> String {
    let more = if is_more { "more than " } else { "" };
    let plural = if count == 1 && !is_more { "" } else { "s" };
    format!("{more}{count} {noun}{plural}")
}

fn capitalised(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// The Home of somebody who has not connected their account: what it would show them, and the
/// button that connects it. Without its link, where to connect in the Dashboard.
pub(crate) fn not_connected_blocks(
    workspace: WorkspaceType,
    product_name: &str,
    connect_url: Option<&str>,
) -> Vec<PostBlock> {
    let chat = workspace_display_name(workspace);
    let connect = FeedMarkdown::template(
        &[
            "🔗 **Connect your ",
            " account** to see your on-call shifts and the open incidents and alerts here, and to declare incidents and page people from ",
            ".",
        ],
        &[MarkdownArg::Text(chat), MarkdownArg::Text(chat)],
    );
    let mut blocks = vec![PostBlock::Header(format!("👋 Welcome to {product_name}"))];
    blocks.extend(connect_blocks(
        workspace,
        product_name,
        &connect,
        connect_url,
    ));
    blocks
}

/// Asks somebody to connect their account: `why`, and the button that does it. Without its link,
/// where to connect in the Dashboard.
pub(crate) fn connect_blocks(
    workspace: WorkspaceType,
    product_name: &str,
    why: &MarkdownText,
    connect_url: Option<&str>,
) -> [PostBlock; 2] {
    let chat = workspace_display_name(workspace);
    let mut why = why.as_str().to_owned();
    if connect_url.is_some() {
        why.push_str(" It takes one click.");
    }
    let how = match connect_url {
        Some(url) => connect_button(workspace, url),
        None => PostBlock::Markdown(
            FeedMarkdown::template(
                &[
                    "In ",
                    ", go to **User Settings → Workspace → ",
                    "** and press **Connect my account with ",
                    "**.",
                ],
                &[
                    MarkdownArg::Text(product_name),
                    MarkdownArg::Text(chat),
                    MarkdownArg::Text(chat),
                ],
            )
            .into_string(),
        ),
    };
    [PostBlock::Markdown(why), how]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: i64) -> Option<DateTime<Utc>> {
        DateTime::from_timestamp(1_766_534_400 + hour * 3_600, 0)
    }

    fn shift(schedule: &str, at: Option<DateTime<Utc>>) -> Shift {
        Shift {
            schedule: schedule.to_owned(),
            link: None,
            at,
        }
    }

    fn home(shifts: Part<Shifts>) -> Home<'static> {
        Home {
            first_name: Some("Ana".to_owned()),
            project_name: Some("Acme Inc.".to_owned()),
            shifts,
            incidents: Part::Refused,
            alerts: Part::Failed,
            read_at: at(9).unwrap_or_default(),
            link: Some("https://oneuptime.example.com/home/".to_owned()),
            product_name: "Acme Ops",
        }
    }

    fn on_call(now: Vec<Shift>, is_cut: bool) -> Part<Shifts> {
        Part::Read(Shifts {
            now,
            is_cut,
            next: None,
        })
    }

    #[test]
    fn somebody_is_told_their_shifts() {
        const NINE: &str =
            "{{DATE(2025-12-24T09:00:00Z, SHORT)}} at {{TIME(2025-12-24T09:00:00Z)}}";
        let next = |shift: Option<Shift>| {
            Part::Read(Shifts {
                next: shift,
                ..Shifts::default()
            })
        };
        let several = || vec![shift("Primary", at(9)), shift("Backup", None)];
        for (shifts, told) in [
            (
                on_call(vec![shift("Primary", at(9))], false),
                format!("🟢 You're on call in **Primary** until {NINE}."),
            ),
            (
                on_call(vec![shift("Primary", None)], false),
                "🟢 You're on call in **Primary**.".to_owned(),
            ),
            // The name brings its own full stop.
            (
                on_call(vec![shift("Acme Inc.", None)], false),
                "🟢 You're on call in **Acme Inc.**".to_owned(),
            ),
            (
                on_call(several(), false),
                format!("🟢 You're on call in 2 schedules:\n- **Primary** until {NINE}\n- **Backup**"),
            ),
            (
                on_call(several(), true),
                format!("🟢 You're on call in more than 2 schedules:\n- **Primary** until {NINE}\n- **Backup**"),
            ),
            (
                next(Some(shift("Primary", at(9)))),
                format!("⚪ You're not on call right now. Your next shift starts {NINE}, in **Primary**."),
            ),
            (
                next(Some(shift("Primary", None))),
                "⚪ You're not on call right now, and no shift of yours is coming up.".to_owned(),
            ),
            (
                next(None),
                "⚪ You're not on call right now, and no shift of yours is coming up.".to_owned(),
            ),
            (
                Part::Refused,
                "You do not have permission to see the on-call schedules in this project."
                    .to_owned(),
            ),
            (
                Part::Failed,
                "Acme Ops couldn't read your on-call shifts just now.".to_owned(),
            ),
        ] {
            assert_eq!(home(shifts).shifts().into_string(), told);
        }
    }

    #[test]
    fn a_notification_says_nothing_only_of_what_was_read() {
        let none = || on_call(Vec::new(), false);
        for (shifts, text) in [
            (none(), "Your Acme Ops Home"),
            (
                on_call(vec![shift("Primary", None)], false),
                "You're on call in Primary",
            ),
            (
                on_call(vec![shift("A", None), shift("B", None)], true),
                "You're on call in more than 2 schedules",
            ),
        ] {
            assert_eq!(home(shifts).text(), text);
        }
        for (count, is_more, said) in [
            (1, false, "1 open alert"),
            (2, false, "2 open alerts"),
            (5, true, "more than 5 open alerts"),
        ] {
            assert_eq!(counted(count, is_more, "open alert"), said);
        }
        assert_eq!(capitalised("more than 5"), "More than 5");
        assert_eq!(capitalised(""), "");
    }

    #[test]
    fn the_home_starts_with_what_somebody_can_do() {
        const BUTTONS: HomeButtons = HomeButtons {
            declare_incident: "declare",
            page_someone: "page",
            schedule_maintenance: None,
            who_is_on_call: "who",
            refresh: Some("refresh"),
        };
        let shown = home(Part::Refused).blocks(CommandStyle::MicrosoftTeams, BUTTONS);
        assert_eq!(shown[0], PostBlock::Header("👋 Hi Ana".to_owned()));
        assert_eq!(
            shown[1],
            PostBlock::Markdown("Here's what is happening in **Acme Inc.**".to_owned())
        );
        let buttons = match &shown[2] {
            PostBlock::Buttons(buttons) => buttons.as_slice(),
            _ => &[],
        };
        let buttons: Vec<(&str, bool)> = buttons
            .iter()
            .map(|button| (button.action_id.as_str(), button.is_primary))
            .collect();
        assert_eq!(
            buttons,
            [
                ("declare", true),
                ("page", false),
                ("who", false),
                ("refresh", false)
            ]
        );
        for said in [
            "You do not have permission to see the incidents in this project.",
            "Acme Ops couldn't read the open alerts just now.",
        ] {
            assert!(
                shown.contains(&PostBlock::Markdown(said.to_owned())),
                "{said}"
            );
        }
        assert_eq!(
            shown.last(),
            Some(&PostBlock::Context(
                "Updated at {{TIME(2025-12-24T09:00:00Z)}} · [Open Acme Ops](https://oneuptime.example.com/home/) · Type **help** to see every command"
                    .to_owned()
            ))
        );
        assert_eq!(greeting(None), PostBlock::Header("👋 Hi there".to_owned()));
    }
}
