//! Linking an incident or an alert that is there to the infrastructure and services it is
//! about: added to what it is linked to already, as its Affected Resources on its page adds
//! them. Asked in a conversation about the record, or from a resource's page, the call names
//! neither.

use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::affected_resources::{self, LinkChange};
use super::names::{name_for_person, one_named};
use super::subject::Subject;
use super::{answer, bad_data, id_argument, optional_id, signed_in};
use crate::setup_actions::cards::{ActionCard, CardFact, FactValue, LinePart};
use crate::setup_actions::words::{list, text, CardWords, Sentence};
use crate::setup_actions::{arg_string, ActionFailure, ActionResult, Prepared, SetupActionContext};

/// The record the conversation is about, when it is one of this kind.
fn record_of_page(subject: Subject, ctx: &SetupActionContext) -> Option<Uuid> {
    let page = ctx.page.as_ref()?;
    (page.kind == subject.info().table)
        .then(|| Uuid::parse_str(page.entity_id.as_deref()?).ok())
        .flatten()
}

/// What the person approves: the record and the resources a conversation's page stands for
/// written out, the record by its number and the resources by their names.
pub(super) async fn prepare(
    subject: Subject,
    mut args: Map<String, Value>,
    ctx: &SetupActionContext,
) -> Prepared {
    let info = subject.info();
    affected_resources::write_out_page_resource(&mut args, ctx);
    if arg_string(&args, info.id_argument).is_none() {
        if let Some(id) = record_of_page(subject, ctx) {
            args.insert(info.id_argument.to_string(), json!(id.to_string()));
        }
    }
    let to_link = affected_resources::resolve(&args, ctx)
        .await
        .unwrap_or_default();
    let name = match id_argument(&args, info.id_argument) {
        Some(id) => name_for_person(ctx, info.id_argument, id).await,
        None => None,
    };
    Prepared {
        words: CardWords {
            named_arguments: name.iter().map(|_| info.id_argument.to_string()).collect(),
            title: name.map(|name| one_named(info.link_title, info.noun, Some(name))),
            description: affected_resources::lines_for_person("Adds {{resources}}.", &to_link),
            ..CardWords::default()
        },
        arguments: args,
        not_run_without_approval: None,
    }
}

/// Links them.
pub(super) async fn execute(
    subject: Subject,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let info = subject.info();
    let named = optional_id(args, info.id_argument)?;
    let id = match named.or_else(|| record_of_page(subject, ctx)) {
        Some(id) => id,
        None => subject.named_in(args)?,
    };
    signed_in(ctx, &format!("change the {}", info.noun))?;
    let record = subject.read(ctx, id, &[]).await?;
    let to_link = affected_resources::resolve(args, ctx).await?;
    if to_link.linked.is_empty() {
        return Err(bad_data(if to_link.not_linked.is_empty() {
            "Name the resources to link in affectedResources: { resourceType, resourceId } each, with the IDs query_telemetry_resources returns.".to_string()
        } else {
            format!("Nothing was linked. {}", to_link.not_linked.join(" "))
        }));
    }
    let LinkChange {
        lists,
        added,
        already_linked,
    } = affected_resources::change_of(subject, id, to_link.linked, ctx).await?;
    if !added.is_empty() {
        record.change(ctx, lists).await?;
    }

    let number = record.plain_number();
    let added_text = affected_resources::described(&added);
    let already_linked_text = affected_resources::described(&already_linked);
    let mut lines = vec![if added.is_empty() {
        format!(
            "{} {number} (\"{}\") was linked to all of these already; nothing changed.",
            info.table,
            record.title()
        )
    } else {
        format!(
            "Linked {} {number} (\"{}\") to {added_text}.",
            info.noun,
            record.title()
        )
    }];
    if !added.is_empty() && !already_linked.is_empty() {
        lines.push(format!("Already linked: {already_linked_text}."));
    }
    lines.extend(
        to_link
            .not_linked
            .iter()
            .map(|reason| format!("Not linked: {reason}")),
    );
    if affected_resources::has_fixable(&added) {
        lines.push(format!("If OneUptime AI found nothing to fix on this {} because it was linked to nothing, it tries again now, under the project's AI rules and each resource's own fix settings.", info.noun));
    }

    let of_resources = |resources| list(affected_resources::listed(resources));
    let line = if added.is_empty() {
        Sentence::of(
            "Already linked to {{resources}}",
            vec![("resources", of_resources(&already_linked))],
        )
    } else {
        Sentence::of(
            "Linked to {{resources}}",
            vec![("resources", of_resources(&added))],
        )
    };
    let facts = (!added.is_empty() && !already_linked.is_empty()).then(|| {
        vec![CardFact {
            label: "Already linked",
            value: FactValue::List(affected_resources::listed(&already_linked)),
        }]
    });
    let result = answer(
        &lines,
        &[
            (info.number_column, json!(record.number())),
            ("added", json!(added_text)),
            ("alreadyLinked", json!(already_linked_text)),
        ],
        Sentence::of(info.linked_citation, vec![(info.noun, text(number))]),
        Some(subject.view(id)),
        ActionCard {
            title: "Affected resources linked",
            heading: record.heading(),
            kind: info.table,
            line: vec![LinePart::Sentence(line)],
            facts,
            link: Some(subject.view(id)),
            test_page: None,
        },
    );
    Ok(ActionResult {
        row_count: added.len(),
        ..result
    })
}
