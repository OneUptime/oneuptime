//! What a select, a sort or a filter by a field its record does not have is answered, in the words
//! of Node's `SelectPermission`, `SortValidator` and `QueryPermission`: for the first two, with the
//! fields there are.

use super::SortDirection;
use crate::kept_columns::{kept_to_owners_column_refusal, kept_to_owners_relation_refusal};
use crate::metadata::{
    find_column, find_relation, is_excluded_for_read, is_owner_only_column, list_order_spec,
    target_table_of,
};
use crate::pending_invitee_profiles::is_account_date_column;
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::rbac::{
    effective_column_permissions, effective_relation_permissions, is_excluded_for_read_with_props,
    is_protected, RbacEngine, LAST_MODIFIED_BY_USER_RELATION,
};
use crate::related_columns::is_read_by_every_reader_of_relation;
use ou_schema_ir::{PgRelationDescriptor, PgTableDescriptor};
use serde_json::Value;

/// Columns every sort may name but no refusal offers: a list holds no deleted record, and a
/// version counts writes.
const NOT_OFFERED: [&str; 2] = ["deletedAt", "version"];

/// How much of a text the caller sent a refusal quotes back.
const MAX_QUOTED_LENGTH: usize = 60;

/// A select of a field `table` does not have. The Terraform providers customers run read the
/// field out of these words, and ask again without it (`droppableSelectColumnPatterns` in
/// `Scripts/TerraformProvider`), so that one newer than the server still reads the record.
pub(super) fn select_refusal(table: &PgTableDescriptor, field: &str) -> DbError {
    DbError::BadData(format!(
        "Invalid select clause. Cannot select on \"{field}\". This column does not exist on {}. Here are the columns you can select on instead: {}",
        table.singular_name,
        table.field_order().join(", ")
    ))
}

/// A filter on a field `table` does not have. `is_related` tells that a relation leads to `table`.
pub(super) fn filter_refusal(table: &PgTableDescriptor, field: &str, is_related: bool) -> DbError {
    let kind = table.singular_name;
    DbError::BadData(if is_related {
        format!("Column {field} not found on {kind}")
    } else {
        format!("Invalid column on {kind} - {field}. Column does not exist.")
    })
}

/// A sort of `listed` by a field that `table`, which `relations` lead to, does not have. It offers
/// the fields the caller may read, and through a relation those its every reader may.
pub(super) fn sort_refusal(
    listed: &PgTableDescriptor,
    table: &PgTableDescriptor,
    relations: &[String],
    field: &str,
    props: &InteractionProps,
) -> DbError {
    let field = quoted(field);
    if !relations.is_empty() {
        return DbError::BadData(format!(
            "{} have no field {field} to sort {} by, through {}. Sort by one of these fields of {}: {}.",
            table.plural_name,
            listed.plural_name,
            quoted(&relations.join(".")),
            table.singular_name,
            related_fields_to_sort_by(table).join(", ")
        ));
    }
    let (columns, relations) = fields_to_sort_by(listed, props);
    // One of the record's own where it has one: every record names who last modified it.
    let example = relations
        .iter()
        .find(|relation| relation.property_name != LAST_MODIFIED_BY_USER_RELATION)
        .or_else(|| relations.first())
        .and_then(|relation| Some((relation.property_name, target_table_of(relation)?)));
    let through_a_relation = example.map_or_else(String::new, |(relation, target)| {
        let names: Vec<&str> = relations.iter().map(|rel| rel.property_name).collect();
        let suggested = SuggestedField::of(target);
        format!(
            " Or sort by a field of a related record ({}), as in {}.",
            names.join(", "),
            suggested.example(relation)
        )
    });
    DbError::BadData(format!(
        "{} have no field {field} to sort by. Sort by one of these fields: {}.{through_a_relation}",
        listed.plural_name,
        columns.join(", ")
    ))
}

/// A sort of `listed` by the related record at `path` with `order` alone, not by one of its fields.
pub(super) fn related_record_sort_refusal(
    listed: &PgTableDescriptor,
    path: &str,
    related: &PgTableDescriptor,
    order: &Value,
) -> DbError {
    let suggested = SuggestedField::of(related);
    DbError::BadData(format!(
        "{} cannot be sorted by \"{path}\" with {order}: it is a related record ({}), and a related record sorts the list by one of its own fields. Send {} to sort by {}, or name another of its fields: {}.",
        listed.plural_name,
        related.singular_name,
        suggested.example(path),
        suggested.sorts_by,
        related_fields_to_sort_by(related).join(", ")
    ))
}

/// Text the caller sent, quoted, and cut short when it runs long.
fn quoted(text: &str) -> String {
    let mut shown: String = text.chars().take(MAX_QUOTED_LENGTH).collect();
    if shown.len() < text.len() {
        shown.push_str("...");
    }
    Value::String(shown).to_string()
}

/// The columns of `listed` the caller may sort by, and its relations of one record: those they
/// may read (every one, for root and a master admin). Never a secret, a column kept to its owners
/// or one read only by its own person.
fn fields_to_sort_by(
    listed: &PgTableDescriptor,
    props: &InteractionProps,
) -> (Vec<&'static str>, Vec<&'static PgRelationDescriptor>) {
    let is_privileged = props.is_root || props.is_master_admin;
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    let read = DatabaseRequestType::Read;
    let mut columns = Vec::new();
    let mut relations = Vec::new();
    for &name in listed.field_order() {
        if NOT_OFFERED.contains(&name) {
            continue;
        }
        if let Some(column) = find_column(listed, name) {
            let is_read = is_privileged
                || (!is_owner_only_column(listed.table_name, name)
                    && (is_excluded_for_read_with_props(name, props)
                        || held.reads_column(
                            listed,
                            &effective_column_permissions(listed, column, read),
                        )));
            if is_read
                && !is_protected(listed, column)
                && kept_to_owners_column_refusal(listed, column, props, &held).is_none()
            {
                columns.push(name);
            }
        } else if let Some(relation) = find_relation(listed, name) {
            let is_read = is_privileged
                || held.reads_column(
                    listed,
                    &effective_relation_permissions(listed, relation, read),
                );
            if is_read
                && relation.relation_type == "many-to-one"
                && kept_to_owners_relation_refusal(listed, relation, props, &held).is_none()
            {
                relations.push(relation);
            }
        }
    }
    (columns, relations)
}

/// The fields of a related record a sort through a relation may name: those every reader of the
/// relation reads, and the id and times every select may name of a record that has readers. Never a
/// secret, a column read only by its own person, or a person's account dates.
fn related_fields_to_sort_by(related: &PgTableDescriptor) -> Vec<&'static str> {
    related
        .field_order()
        .iter()
        .copied()
        .filter(|name| !NOT_OFFERED.contains(name))
        .filter(|name| {
            find_column(related, name).is_some_and(|column| {
                !is_protected(related, column)
                    && !is_owner_only_column(related.table_name, name)
                    && !is_account_date_column(related.table_name, name)
                    && (is_read_by_every_reader_of_relation(column)
                        || (is_excluded_for_read(name)
                            && !effective_column_permissions(
                                related,
                                column,
                                DatabaseRequestType::Read,
                            )
                            .is_empty()))
            })
        })
        .collect()
}

/// The field of a related record a refusal suggests to sort by.
struct SuggestedField {
    field: &'static str,
    direction: SortDirection,
    sorts_by: &'static str,
}

impl SuggestedField {
    /// Its place in its list, for a record of a list people put in order (a severity, a state);
    /// else the field it is called by; else when it was created; else its id.
    fn of(related: &PgTableDescriptor) -> Self {
        let fields = related_fields_to_sort_by(related);
        let in_order =
            list_order_spec(related.table_name).filter(|spec| fields.contains(&spec.column));
        if let Some(spec) = in_order {
            return Self {
                field: spec.column,
                direction: SortDirection::of_list(spec),
                sorts_by: "its place in its list, top first",
            };
        }
        let called_by = [
            related.display_name_column,
            related.slugify_column,
            Some("name"),
            Some("title"),
        ]
        .into_iter()
        .flatten()
        .find(|name| fields.contains(name));
        let (field, sorts_by) = match called_by {
            Some(name) => (name, "its name, A to Z"),
            None if fields.contains(&"createdAt") => {
                ("createdAt", "when it was created, oldest first")
            }
            None => (
                "_id",
                "its id, which keeps the records of each one together",
            ),
        };
        Self {
            field,
            direction: SortDirection::Asc,
            sorts_by,
        }
    }

    /// A sort by the field through the relations of `path`, as a request writes it:
    /// `{ "incidentSeverity": { "order": "ASC" } }`.
    fn example(&self, path: &str) -> String {
        path.split('.')
            .chain([self.field])
            .rev()
            .fold(format!("\"{}\"", self.direction.as_sql()), |inner, name| {
                format!("{{ \"{name}\": {inner} }}")
            })
    }
}

#[cfg(test)]
mod tests {
    use crate::props::{UserPermission, UserTenantAccessPermission};
    use crate::query::{compile_sort_for, sanitize_select, ParamBinder};
    use crate::{DbError, InteractionProps};
    use ou_schema_ir::find_pg_table;
    use serde_json::{json, Value};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const PERSON: &str = "22222222-2222-4222-8222-222222222222";

    /// A person of `PROJECT` with the permission alone.
    fn holding(permission: &str) -> InteractionProps {
        let mut props = InteractionProps::for_user(PERSON, Some(PROJECT));
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(permission)],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    fn refused<T: std::fmt::Debug>(answer: Result<T, DbError>) -> String {
        match answer {
            Err(DbError::BadData(message)) => message,
            other => format!("not refused as bad data: {other:?}"),
        }
    }

    /// The field a Terraform provider takes out of a refused read, to ask again without it: what
    /// its patterns match (`droppableSelectColumnPatterns` of its generated client).
    fn field_the_provider_leaves_out(message: &str) -> Option<String> {
        let generator =
            include_str!("../../../../../Scripts/TerraformProvider/Core/ProviderGenerator.ts");
        [
            "select on - ",
            r#"Cannot select on \\\\?""#,
            "Unknown column: ",
            "TableColumnMetadata not found for ",
        ]
        .into_iter()
        .find_map(|words| {
            assert!(
                generator.contains(&format!(r"regexp.MustCompile(\`{words}([A-Za-z0-9_]+)")),
                "the provider reads other words than {words}"
            );
            let (_, rest) = message.split_once(&words.replace(r"\\\\?", ""))?;
            let field = rest
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()?;
            Some(field.to_string())
        })
    }

    /// A provider newer than the server names fields the server does not know yet: it still reads
    /// the record, without them.
    #[test]
    fn a_terraform_provider_reads_the_field_out_of_a_refused_select() -> TestResult {
        let label = find_pg_table("Label").ok_or("Label")?;
        let asked = json!({"_id": true, "name": true, "fieldOfNextYear": true});
        let message = refused(sanitize_select(label, asked.as_object()));
        assert_eq!(
            message,
            "Invalid select clause. Cannot select on \"fieldOfNextYear\". This column does not exist on Label. Here are the columns you can select on instead: _id, createdAt, updatedAt, deletedAt, version, createdByActorType, createdByActorId, lastModifiedAt, lastModifiedByActorType, lastModifiedByActorId, lastModifiedByUser, lastModifiedByUserId, name, project, projectId, slug, nameSortKey, description, createdByUser, createdByUserId, color, isArchived, archivedAt, archivedByUser, archivedByUserId"
        );
        assert_eq!(
            field_the_provider_leaves_out(&message).as_deref(),
            Some("fieldOfNextYear")
        );
        Ok(())
    }

    /// Node's sentences, which its `SortValidator` gave for the same sorts and callers.
    #[test]
    fn a_sort_by_a_field_there_is_not_names_the_fields_there_are() -> TestResult {
        let label = find_pg_table("Label").ok_or("Label")?;
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let said = |table, sort: Value, props: &InteractionProps| {
            let binder = &mut ParamBinder::new();
            refused(compile_sort_for(
                table,
                "t0",
                sort.as_object(),
                None,
                props,
                binder,
            ))
        };
        let unknown = json!({"nope": "ASC"});
        assert_eq!(
            said(label, unknown.clone(), &holding("ProjectMember")),
            "Labels have no field \"nope\" to sort by. Sort by one of these fields: _id, createdAt, updatedAt, createdByActorType, createdByActorId, lastModifiedAt, lastModifiedByActorType, lastModifiedByActorId, lastModifiedByUserId, name, projectId, slug, description, createdByUserId, color, isArchived, archivedAt, archivedByUserId. Or sort by a field of a related record (lastModifiedByUser, project, createdByUser, archivedByUser), as in { \"project\": { \"name\": \"ASC\" } }."
        );
        // Only what the caller may read is offered.
        assert_eq!(
            said(label, unknown.clone(), &holding("ReadProjectIncident")),
            "Labels have no field \"nope\" to sort by. Sort by one of these fields: _id, createdAt, updatedAt."
        );
        assert!(said(label, unknown, &InteractionProps::root()).contains(", nameSortKey, "));

        let root = InteractionProps::root();
        assert_eq!(
            said(incident, json!({"currentIncidentState": {"nope": "ASC"}}), &root),
            "Incident States have no field \"nope\" to sort Incidents by, through \"currentIncidentState\". Sort by one of these fields of Incident State: _id, createdAt, updatedAt, projectId, name, color, isCreatedState, isAcknowledgedState, isResolvedState, order, isArchived."
        );
        assert_eq!(
            said(incident, json!({"currentIncidentState": "DESC"}), &root),
            "Incidents cannot be sorted by \"currentIncidentState\" with \"DESC\": it is a related record (Incident State), and a related record sorts the list by one of its own fields. Send { \"currentIncidentState\": { \"order\": \"ASC\" } } to sort by its place in its list, top first, or name another of its fields: _id, createdAt, updatedAt, projectId, name, color, isCreatedState, isAcknowledgedState, isResolvedState, order, isArchived."
        );
        // A field nobody would name is quoted back in part.
        let long = said(label, json!({ "x".repeat(500): "ASC" }), &root);
        assert!(long.contains(&format!("no field \"{}...\" to sort by", "x".repeat(60))));
        Ok(())
    }
}
