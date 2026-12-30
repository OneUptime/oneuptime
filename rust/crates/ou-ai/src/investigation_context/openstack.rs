//! What an investigation is told of an OpenStack cloud that its record is linked to, or that its
//! hosts, clusters and services run in ([`crate::investigation_facts`]).

use super::Subject;
use crate::investigation_facts::{
    installed_investigation_facts, InvestigatedRecord, InvestigatedResource, OpenStackFacts,
};
use ou_db_pg::ReadAudience;

/// Read once for a record, by the first part of its context that asks: the section about linked
/// infrastructure tells it, and the changes ask which part of the cloud the record is about.
pub(super) async fn of<'a>(audience: &ReadAudience, subject: &'a Subject) -> &'a OpenStackFacts {
    subject
        .openstack
        .get_or_init(|| read(audience, subject))
        .await
}

/// The part of a cloud that the record is about, by the id that the cloud's own events name it
/// with; none for a record that is linked to no cloud.
pub(super) async fn part_of<'a>(audience: &ReadAudience, subject: &'a Subject) -> Option<&'a str> {
    let mut linked = subject.resources.iter();
    if !linked.any(|resource| resource.kind.model == "OpenStackCloud") {
        return None;
    }
    of(audience, subject).await.part_id.as_deref()
}

async fn read(audience: &ReadAudience, subject: &Subject) -> OpenStackFacts {
    let Some(facts) = installed_investigation_facts() else {
        return OpenStackFacts::default();
    };
    let resources: Vec<InvestigatedResource> = subject
        .resources
        .iter()
        .map(|resource| InvestigatedResource {
            model: resource.kind.model,
            id: resource.id,
            name: resource.name.clone(),
            described: resource.describe(),
        })
        .collect();
    let record = InvestigatedRecord {
        audience,
        resources: &resources,
        series_labels: subject.series_labels.as_object(),
        monitor_steps: &subject.monitor_steps,
    };
    facts.openstack(record).await
}
