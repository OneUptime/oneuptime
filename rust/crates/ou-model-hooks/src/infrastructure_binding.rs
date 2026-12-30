//! Which host, cluster or vCenter a monitor watches, by its id (`InfrastructureResourceBinding`).
//!
//! A step names what it watches by the name its telemetry is matched on, and somebody may rename
//! that on its settings page. A step with the old name alone would read nothing from then on, and
//! nothing would say why. So every save keeps the id of the resource beside its name: a name the
//! save leaves as it was keeps its resource, renamed or not, and any other is tied to the one it
//! names, whatever its case.
//!
//! A name is stored as it was written, since Terraform compares it with its configuration. Only
//! a client that sends the id back, as the Dashboard does, gets the name the resource has now.

use crate::archivable_value_guard::same_text;
use crate::monitor_steps_identity::{non_empty_str, steps_in, steps_in_mut};
use ou_db_pg::{find_table, relation_id, DbError, InteractionProps, PgService};
use ou_monitor_text::infrastructure::{InfrastructureType, RESOURCE_ID};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// What a step says of the resource it watches.
#[derive(Debug, Clone)]
struct Watched {
    name: String,
    id: Option<String>,
}

impl Watched {
    /// By a step's settings of its type; nothing when it has none.
    fn by(kind: &InfrastructureType, step: &Map<String, Value>) -> Option<Self> {
        let settings = step.get(kind.settings)?.as_object()?;
        let name = settings.get(kind.name_field).and_then(Value::as_str);
        Some(Self {
            name: name.unwrap_or_default().to_string(),
            id: non_empty_str(settings.get(RESOURCE_ID)),
        })
    }
}

/// The resources of one kind that a project has.
struct Resources<'a> {
    service: &'a PgService,
    project_id: &'a str,
    kind: &'static InfrastructureType,
}

impl Resources<'_> {
    /// The one with `value` in `column`, under the name it has now.
    async fn find(&self, column: &str, value: Value) -> Result<Option<(String, String)>, DbError> {
        let Some(table) = find_table(self.kind.table) else {
            return Ok(None);
        };
        let query = Map::from_iter([
            ("projectId".to_string(), json!(self.project_id)),
            (column.to_string(), value),
        ]);
        let select = Map::from_iter(
            ["_id", self.kind.name_column].map(|column| (column.to_string(), Value::Bool(true))),
        );
        let root = InteractionProps::root_no_hooks();
        let found = self
            .service
            .find_by(table, query, Some(&select), None, 0, 1, &root, false)
            .await?;
        Ok(found.rows.first().and_then(|resource| {
            let id = relation_id::read(resource.get("_id")?)?;
            Some((id, non_empty_str(resource.get(self.kind.name_column))?))
        }))
    }

    /// The resource a step is tied to once `written` takes the place of `stored`.
    async fn tie(&self, written: Watched, stored: Option<Watched>) -> Result<Watched, DbError> {
        let name = written.name.trim();
        if name.is_empty() {
            // Every resource of the kind.
            return Ok(Watched {
                id: None,
                ..written
            });
        }
        let kept = stored.filter(|stored| stored.name.trim().to_lowercase() == name.to_lowercase());
        let held = kept.and_then(|stored| written.id.clone().or(stored.id));
        if let Some(held) = held.filter(|id| Uuid::try_parse(id).is_ok()) {
            if let Some((id, name_now)) = self.find("_id", json!(held)).await? {
                let takes_name_now =
                    written.id.is_some() && !self.kind.is_matched_alike(name, &name_now);
                return Ok(Watched {
                    name: if takes_name_now {
                        name_now
                    } else {
                        written.name
                    },
                    id: Some(id),
                });
            }
        }
        let named = self.find(self.kind.name_column, same_text(name)).await?;
        Ok(Watched {
            name: written.name,
            id: named.map(|(id, _)| id),
        })
    }
}

/// Ties each step of a monitor to the resource it names (`bindMonitorSteps`). `stored` are the
/// steps that the write replaces, matched by their ids.
pub(crate) async fn bind_steps(
    service: &PgService,
    project_id: &str,
    monitor_type: &str,
    steps: &mut Value,
    stored: Option<&Value>,
) -> Result<(), DbError> {
    let Some(kind) = InfrastructureType::of(monitor_type) else {
        return Ok(());
    };
    let resources = Resources {
        service,
        project_id,
        kind,
    };
    for step in steps_in_mut(steps) {
        let Some(written) = Watched::by(kind, step) else {
            continue;
        };
        let id = non_empty_str(step.get("id"));
        let stored = stored
            .into_iter()
            .flat_map(steps_in)
            .find(|stored| id.is_some() && non_empty_str(stored.get("id")) == id)
            .and_then(|stored| Watched::by(kind, stored));
        let was_named = written.name.clone();
        let tied = resources.tie(written, stored).await?;
        let Some(settings) = step.get_mut(kind.settings).and_then(Value::as_object_mut) else {
            continue;
        };
        if tied.name != was_named {
            settings.insert(kind.name_field.to_string(), json!(tied.name));
        }
        match tied.id {
            Some(id) => settings.insert(RESOURCE_ID.to_string(), json!(id)),
            None => settings.remove(RESOURCE_ID),
        };
    }
    Ok(())
}
