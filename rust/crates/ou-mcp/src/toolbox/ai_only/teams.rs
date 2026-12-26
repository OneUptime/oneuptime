//! The project's teams and who is in them (`Common/Server/Utils/AI/Toolbox/TeamTools.ts`).

use ou_ai::read_widgets::{Column, ReadCard, ReadWidget};
use ou_ai::setup_actions::words::{term, text as said, PluralTemplate, Sentence};
use ou_db_pg::PgRow;
use serde_json::{json, Map, Value};

use super::super::args::Args;
use super::super::citation::CitationTarget;
use super::super::error::ToolError;
use super::super::read::{
    ids_of, moment_text, object, part, related, saying_what_is_hidden, text, value_of, Page, Reader,
};
use super::super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::super::shown::{cells_of, cells_with, figure, named};
use super::super::ToolOutput;

/// The most members an answer names: with the team's own row, as many rows as one shows.
const MAX_MEMBERS: u32 = 49;

/// What a team is cited as (`AI_READ_CITATION_PLURALS.team`).
const TEAM: PluralTemplate = PluralTemplate {
    one: "Team \"{{name}}\" ({{count}} member)",
    other: "Team \"{{name}}\" ({{count}} members)",
};

/// How a member stands to a team, and what an answer calls it.
const STANDINGS: [(&str, &str); 2] = [
    ("member", "Member"),
    ("invited (not yet accepted)", "Invited (not yet accepted)"),
];

/// Who is in the team `name`, under an answer; one of nobody is a card (`getEmptyTeamCardWords`).
fn members_shown(name: &str, description: Option<String>, members: &[Row]) -> ReadWidget {
    if members.is_empty() {
        let description = description.unwrap_or_else(|| "—".to_owned());
        return ReadCard {
            title: "Team".to_owned(),
            heading: name.to_owned(),
            kind: "Team",
            line: vec![Sentence::plain("No members").into()],
            facts: vec![(term("Description").into(), said(description).into())],
            status_color: None,
        }
        .into();
    }
    let columns = [
        Column::text("name", "Member"),
        Column::text("email", "Email"),
        Column::text("status", "Status"),
    ];
    let cells = cells_with(members, &columns, |key, value| match key {
        "status" => named(value, &STANDINGS),
        _ => value.into(),
    });
    let title = Sentence::of("Team: {{name}}", vec![("name", said(name))]);
    ReadWidget::table(&title, &columns, cells).noting(description)
}

/// A person as they are named: by their name, or else by their id. An address is left out of
/// everything a model reads, so it names nobody.
fn name_of(member: &PgRow) -> String {
    related(member, "user", "name")
        .filter(|name| !name.trim().is_empty())
        .or_else(|| related(member, "user", "_id"))
        .unwrap_or_else(|| "Unknown user".to_owned())
}

/// One team: who is in it, and who is invited and has not answered yet.
async fn one_team(read: Reader<'_>, id: &str, page: Page) -> Result<ToolOutput, ToolError> {
    let target = CitationTarget::page("Teams");
    let team = read
        .records(
            "Team",
            json!({ "_id": id }),
            json!({ "_id": true, "name": true, "description": true, "createdAt": true }),
            json!({}),
            Page::first(1),
        )
        .await?
        .into_iter()
        .next();
    let Some(team) = team else {
        let none: [Row; 0] = [];
        return Ok(ToolOutput::of(
            serialize_rows(&none, HIDE_ALL),
            Sentence::of("Team {{id}}", vec![("id", said(id))]),
            target,
        ));
    };
    let query = json!({ "teamId": id, "projectId": read.project_id() });
    let mut hidden = Vec::new();
    let members = part(
        read.records(
            "TeamMember",
            query.clone(),
            json!({
                "_id": true, "hasAcceptedInvitation": true,
                "user": { "_id": true, "name": true, "email": true },
            }),
            json!({ "createdAt": "ASC" }),
            page,
        )
        .await,
        "members",
        &mut hidden,
    )?;
    let total = match hidden.is_empty() {
        true => Some(read.count("TeamMember", object(query)).await?),
        false => None,
    };
    let mut rows: Vec<Row> = vec![vec![
        ("section", json!("team")),
        ("id", value_of(&team, "_id")),
        ("name", value_of(&team, "name")),
        ("description", value_of(&team, "description")),
        ("memberCount", json!(total)),
        ("createdAt", moment_text(&team, "createdAt")),
    ]];
    rows.extend(members.iter().map(|member| {
        let has_joined = value_of(member, "hasAcceptedInvitation") != Value::Bool(false);
        vec![
            ("section", json!("member")),
            ("name", json!(name_of(member))),
            ("email", json!(related(member, "user", "email"))),
            (
                "status",
                json!(match has_joined {
                    true => "member",
                    false => "invited (not yet accepted)",
                }),
            ),
        ]
    }));
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = saying_what_is_hidden(
        &hidden,
        page.saying_which_rows(members.len(), total.unwrap_or_default(), &result.text),
    );
    let name = text(&team, "name").unwrap_or_else(|| id.to_owned());
    let values = vec![("name", said(name.as_str()))];
    let label = match total {
        Some(count) => Sentence::counting(TEAM, i64::try_from(count).unwrap_or(i64::MAX), values),
        // Whoever asks may not read who is in it.
        None => Sentence::of("Team: {{name}}", values),
    };
    let shown = (total == Some(members.len() as u64) || !members.is_empty())
        .then(|| members_shown(&name, text(&team, "description"), &rows[1..]));
    Ok(ToolOutput::of(result, label, target).showing(shown))
}

/// `query_teams`: the project's teams by name, each with how many are in it; or one of them, with
/// its members.
pub(super) async fn query_teams(read: Reader<'_>, args: Args<'_>) -> Result<ToolOutput, ToolError> {
    if let Some(id) = args.string("teamId") {
        let page = Page::asked(&args, MAX_MEMBERS, MAX_MEMBERS);
        return one_team(read, id, page).await;
    }
    let page = Page::asked(&args, 10, 25);
    let teams = read
        .records(
            "Team",
            json!({}),
            json!({ "_id": true, "name": true, "description": true }),
            json!({ "name": "ASC" }),
            page,
        )
        .await?;
    let total = read.count("Team", Map::new()).await?;
    let mut hidden = Vec::new();
    let members = part(
        read.count_of_each("TeamMember", "teamId", &ids_of(&teams), json!({}))
            .await,
        "how many are in each team",
        &mut hidden,
    )?;
    let rows: Vec<Row> = teams
        .iter()
        .enumerate()
        .map(|(at, team)| {
            vec![
                ("id", value_of(team, "_id")),
                ("name", value_of(team, "name")),
                ("description", value_of(team, "description")),
                ("memberCount", json!(members.get(at))),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = saying_what_is_hidden(
        &hidden,
        page.saying_which_rows(rows.len(), total, &result.text),
    );
    let is_paged = total > rows.len() as u64;
    let columns = [
        Column::text("name", "Name"),
        Column::number("memberCount", "Members"),
        Column::text("description", "Description"),
    ];
    let count = ("count", figure(rows.len()));
    let listed = (!rows.is_empty()).then(|| {
        let title = Sentence::of("Teams ({{count}})", vec![count.clone()]);
        let table = ReadWidget::table(&title, &columns, cells_of(&rows, &columns));
        match is_paged {
            true => table.saying(&Sentence::of(
                "Showing {{shown}} of {{total}} teams",
                vec![("shown", figure(rows.len())), ("total", figure(total))],
            )),
            false => table,
        }
    });
    let label = match is_paged {
        true => Sentence::of(
            "Teams ({{count}} of {{total}})",
            vec![count, ("total", figure(total))],
        ),
        false => Sentence::of("Teams ({{count}} found)", vec![count]),
    };
    Ok(ToolOutput::of(result, label, CitationTarget::page("Teams")).showing(listed))
}
