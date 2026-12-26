//! `query_data_stores`: the stores OneUptime watches, the greatest risk first, or one of them
//! with what was found in it, who can reach it and what is wrong with it.

use super::rows::{access_row, finding_row, store_issue_row, store_row};
use super::{
    access, any_of, columns, fields, holding, listed, one_of, readable, store_asked,
    store_not_found, text, Answer, DataTypes, Reads, Told, MOST_ROWS,
};
use crate::data_security::actions::words::CitationTarget;
use crate::data_security::kinds::provider;
use crate::data_security::posture::exposure;
use crate::data_security::reconciler::status;
use crate::data_security::risk::Sensitivity;
use ou_ai::read_widgets::shown::figure;
use ou_ai::read_widgets::Column;
use ou_ai::setup_actions::words::{list, plain_name, term, text as said, Sentence};
use ou_ai::tool_serialize::{arg_string, Page, Row};
use ou_db_pg::{DbError, PgRow};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The most places one answer tells what was found in, and the most ways in it names.
const MOST_FINDINGS: u32 = 25;
const MOST_WAYS_IN: usize = 25;

/// What is read of a store.
pub(super) const STORE_COLUMNS: [&str; 16] = [
    "_id",
    "name",
    "kind",
    "provider",
    "region",
    "environment",
    "sensitivity",
    "sensitivityOverride",
    "dataTypeIds",
    "exposure",
    "openIssueCount",
    "highestIssueSeverity",
    "riskScore",
    "contentScannedAt",
    "configurationReadAt",
    "isPublicByDesign",
];

/// What is read of what was found: never the masked samples, as nobody needs a value to say where
/// data is.
const FINDING_COLUMNS: [&str; 12] = [
    "dataTypeId",
    "dataTypeName",
    "location",
    "locationKind",
    "confidence",
    "matchCount",
    "valueCount",
    "distinctValues",
    "isScrubbed",
    "isAiSuggested",
    "isConfirmed",
    "lastSeenAt",
];

/// The most sensitive first.
const SENSITIVITIES: [Sensitivity; 4] = [
    Sensitivity::Restricted,
    Sensitivity::Confidential,
    Sensitivity::Internal,
    Sensitivity::Public,
];

const EXPOSURES: [&str; 7] = [
    exposure::PUBLIC,
    exposure::OTHER_ACCOUNTS,
    exposure::INTERNET_REACHABLE,
    exposure::PRIVATE,
    exposure::UNKNOWN,
    exposure::NOT_CHECKED,
    exposure::CANNOT_BE_CHECKED,
];

const PROVIDERS: [&str; 5] = [
    provider::AWS,
    provider::AZURE,
    provider::GCP,
    provider::SELF_MANAGED,
    provider::ONEUPTIME,
];

pub(super) async fn query_data_stores(
    reads: Reads<'_>,
    args: &Map<String, Value>,
) -> Result<Answer, DbError> {
    if let Some(id) = store_asked(args)? {
        return one_store(reads, id, args).await;
    }
    let sensitivity = one_of(args, "sensitivity", &SENSITIVITIES.map(Sensitivity::as_str))?
        .and_then(Sensitivity::parse);
    let exposure = one_of(args, "exposure", &EXPOSURES)?;
    let provider = one_of(args, "provider", &PROVIDERS)?;
    let name = arg_string(args, "name");
    let mut types = DataTypes::of(reads);
    let data_types = match arg_string(args, "dataType") {
        Some(called) => types.called(called).await?,
        None => Vec::new(),
    };

    let mut query = fields(json!({ "isArchived": false }));
    let mut filters = Vec::new();
    if let Some(sensitivity) = sensitivity {
        let least = term(sensitivity.as_str());
        filters.push(Sentence::of(
            "{{sensitivity}} or above",
            vec![("sensitivity", least)],
        ));
    }
    if let Some(data_type) = data_types.first() {
        let names = types.naming(&data_types).await?;
        let held = said(names.name_of(data_type, None));
        filters.push(Sentence::of(
            "holding {{dataType}}",
            vec![("dataType", held)],
        ));
    }
    if let Some(exposure) = exposure {
        query.insert("exposure".to_string(), json!(exposure));
        filters.push(Sentence::of("{{name}}", vec![("name", term(exposure))]));
    }
    if let Some(provider) = provider {
        query.insert("provider".to_string(), json!(provider));
        filters.push(plain_name(provider));
    }
    if let Some(name) = name {
        query.insert("name".to_string(), holding(name));
        filters.push(Sentence::of(
            "named like \"{{name}}\"",
            vec![("name", said(name))],
        ));
    }
    hold_to(&mut query, sensitivity, &data_types);

    let page = Page::asked(args, 15, MOST_ROWS);
    let total = reads.count("DataStore", query.clone()).await?;
    let stores = reads
        .records(
            "DataStore",
            query,
            &columns(&STORE_COLUMNS),
            Some("riskScore"),
            page,
        )
        .await?;
    let held: Vec<String> = stores
        .iter()
        .flat_map(|store| listed(store, "dataTypeIds"))
        .collect();
    let names = types.naming(&held).await?;
    let rows: Vec<Row> = stores.iter().map(|store| store_row(store, names)).collect();
    let count = ("count", figure(total));
    let label = match filters.is_empty() {
        true => Sentence::of("Data stores - {{count}} found", vec![count]),
        false => Sentence::of(
            "Data stores ({{filters}}) - {{count}} found",
            vec![("filters", list(filters)), count],
        ),
    };
    let target = json!({ "type": "DataStores" });
    let title = Sentence::of(
        "Data stores ({{count}})",
        vec![("count", figure(rows.len()))],
    );
    let columns = [
        Column::text("name", "Store"),
        Column::text("kind", "Kind"),
        Column::text("sensitivity", "Sensitivity"),
        Column::text("exposure", "Exposure"),
        Column::number("openIssues", "Open issues"),
        Column::number("riskScore", "Risk"),
    ];
    Ok(Answer::page_of(label, page, &rows, total, target).with_table(&title, &columns, &rows))
}

/// Holds `query` to the stores at `sensitivity` or above, as a person set it, else as the scans
/// found it, and to those that hold one of `data_types`.
fn hold_to(
    query: &mut Map<String, Value>,
    sensitivity: Option<Sensitivity>,
    data_types: &[String],
) {
    let mut ways = vec![Map::new()];
    // Every store is Public or above.
    if let Some(least) = sensitivity.filter(|least| *least > Sensitivity::Public) {
        let levels: Vec<&str> = SENSITIVITIES
            .into_iter()
            .filter(|level| *level >= least)
            .map(Sensitivity::as_str)
            .collect();
        ways = vec![
            fields(json!({ "sensitivityOverride": any_of(&levels) })),
            fields(json!({
                "sensitivityOverride": { "_type": "EqualToOrNull", "value": "" },
                "sensitivity": any_of(&levels),
            })),
        ];
    }
    if !data_types.is_empty() {
        ways = ways
            .iter()
            .flat_map(|way| {
                data_types.iter().map(move |id| {
                    let mut way = way.clone();
                    // The list holds the id in its quotes, and so no other id that contains it.
                    way.insert("dataTypeIds".to_string(), holding(&json!(id).to_string()));
                    way
                })
            })
            .collect();
    }
    match ways.as_mut_slice() {
        [only] => query.append(only),
        _ => {
            query.insert(
                "filterGroups".to_string(),
                json!({ "_type": "FilterGroups", "match": "AnyOf", "groups": ways }),
            );
        }
    }
}

/// Which of `total` rows a part of an answer gives, `shown` of them after `skip` others, `more`
/// saying where the rest is read.
fn counted(skip: u32, shown: usize, total: u64, more: &str) -> String {
    let skip = u64::from(skip);
    match shown as u64 {
        shown if total <= shown => total.to_string(),
        0 => format!("none after {skip} of {total}"),
        shown => format!("{}\u{2013}{} of {total}; {more}", skip + 1, skip + shown),
    }
}

/// One store with what was found where, who can reach it and its open issues. `skip` reads
/// further in what was found: the others have a read of their own.
async fn one_store(
    reads: Reads<'_>,
    id: Uuid,
    args: &Map<String, Value>,
) -> Result<Answer, DbError> {
    let store = reads
        .record("DataStore", id, &columns(&STORE_COLUMNS))
        .await?
        .ok_or_else(store_not_found)?;
    let of_store = json!({ "dataStoreId": id.to_string() });
    let page = Page {
        limit: MOST_FINDINGS,
        ..Page::asked(args, MOST_FINDINGS, MOST_FINDINGS)
    };
    let found = readable(findings(reads, &of_store, page).await)?;
    let ways_in = readable(access::of_store(reads, id, false).await)?;
    let issues = readable(open_issues(reads, &of_store).await)?;

    let mut types = DataTypes::of(reads);
    let mut ids = listed(&store, "dataTypeIds");
    if let Some((found, _)) = &found {
        ids.extend(
            found
                .iter()
                .map(|finding| text(finding, "dataTypeId").to_string()),
        );
    }
    let names = types.naming(&ids).await?;

    let mut told = Told::rows(&[store_row(&store, names)]);
    match &found {
        Some((found, total)) => {
            let count = counted(page.skip, found.len(), *total, "pass skip to read further");
            told.add(&format!("\n\nWhat was found ({count}):\n"));
            let rows: Vec<Row> = found
                .iter()
                .map(|finding| finding_row(finding, names))
                .collect();
            told.add_rows(&rows);
        }
        None => told.add("\n\nWhat was found: not readable with your permissions."),
    }
    match &ways_in {
        Some(entries) => {
            let rows: Vec<Row> = entries
                .sorted
                .iter()
                .take(MOST_WAYS_IN)
                .map(access_row)
                .collect();
            let more = "query_data_store_access lists them all";
            let count = counted(0, rows.len(), entries.total, more);
            told.add(&format!("\n\nWho can reach it ({count}):\n"));
            told.add_rows(&rows);
        }
        None => told.add("\n\nWho can reach it: not readable with your permissions."),
    }
    match &issues {
        Some((issues, total)) => {
            let more = "query_data_security_issues lists them all";
            let count = counted(0, issues.len(), *total, more);
            told.add(&format!("\n\nOpen issues ({count}):\n"));
            told.add_rows(&issues.iter().map(store_issue_row).collect::<Vec<Row>>());
        }
        None => told.add("\n\nOpen issues: not readable with your permissions."),
    }
    let name = match text(&store, "name") {
        "" => id.to_string(),
        name => name.to_string(),
    };
    Ok(Answer {
        label: Sentence::of("Data store {{name}}", vec![("name", said(name))]),
        told,
        row_count: 1,
        target: CitationTarget::data_store(id).to_json(),
        widget: None,
    })
}

/// What was found in a store and not set aside, the most matches first, and how many places
/// there are.
async fn findings(
    reads: Reads<'_>,
    of_store: &Value,
    page: Page,
) -> Result<(Vec<PgRow>, u64), DbError> {
    let mut query = fields(of_store.clone());
    query.insert("isSuppressed".to_string(), json!(false));
    let total = reads.count("DataStoreFinding", query.clone()).await?;
    let found = reads
        .records(
            "DataStoreFinding",
            query,
            &columns(&FINDING_COLUMNS),
            Some("matchCount"),
            page,
        )
        .await?;
    Ok((found, total))
}

/// The open issues of a store, the greatest risk first, and how many there are.
async fn open_issues(reads: Reads<'_>, of_store: &Value) -> Result<(Vec<PgRow>, u64), DbError> {
    let mut query = fields(of_store.clone());
    query.insert("status".to_string(), json!(status::OPEN));
    let total = reads.count("DataSecurityIssue", query.clone()).await?;
    let found = reads
        .records(
            "DataSecurityIssue",
            query,
            &columns(&["_id", "title", "checkId", "severity", "riskScore"]),
            Some("riskScore"),
            Page::first(MOST_ROWS),
        )
        .await?;
    Ok((found, total))
}
