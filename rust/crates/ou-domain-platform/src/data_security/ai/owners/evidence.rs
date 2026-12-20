//! Who the evidence of a store's owners names, in OneUptime (Node's
//! `Utils/DataSecurity/DataStoreOwnerEvidence.ts` at `9d77202ce4e`).
//!
//! The server reads what points to an owner ([`super::reader`]); this turns those facts into
//! evidence, each piece mapped to the project's own people and teams - plain code, no AI:
//!
//! - an email address is a member of the project with that email;
//! - a name is a team of the project with that name, as [`owner_name_forms`] folds names; a name
//!   two teams answer to is no one's;
//! - a service's owners are its owners in OneUptime, already.
//!
//! Every person and team named is a candidate, numbered in the order the evidence names them -
//! teams "T1", people "P1" - with the evidence that names each and whether they can open the store
//! at all: through the permissions their teams hold on data stores, held to the store's labels.
//!
//! Pure: the reads are the server's.

use super::proposal::{
    find_email_addresses, is_owner_tag_key, owner_name_forms, sorted_tags, Candidate, Evidence,
    EvidenceSource, OwnerKind, OwnerRef, Unmatched, MAX_CANDIDATES, MAX_EVIDENCE,
};
use ou_model_hooks::feed::member_name;
use std::collections::HashMap;

/// A member of the project (`DataStoreOwnerPerson`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Person {
    /// Their id, lower case.
    pub id: String,
    /// Their name as their account holds it, empty for none.
    pub name: String,
    /// Their address, lower case: what evidence that names an address is matched by.
    pub email: String,
    /// Their teams' ids, lower case.
    pub team_ids: Vec<String>,
}

/// A team of the project (`DataStoreOwnerTeam`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Team {
    /// Its id, lower case.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// A permission a team holds that reads data stores (`DataStoreReadGrant`): for every store (no
/// labels) or only the stores with one of its labels; a block takes the stores it covers away.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadGrant {
    /// Its labels' ids, lower case.
    pub label_ids: Vec<String>,
    /// Whether it blocks.
    pub is_block: bool,
}

/// The project's people and teams, as the evidence is mapped to them, and who among them can
/// open which store (`DataStoreOwnerDirectory`).
#[derive(Debug, Clone, Default)]
pub struct Directory {
    people_by_email: HashMap<String, Person>,
    people_by_id: HashMap<String, Person>,
    teams_by_id: HashMap<String, Team>,
    /// By the team's whole name, folded.
    teams_by_name: HashMap<String, Vec<Team>>,
    /// By its name without "team".
    teams_by_short_name: HashMap<String, Vec<Team>>,
    grants_by_team: HashMap<String, Vec<ReadGrant>>,
}

impl Directory {
    /// The directory of `people` and `teams`, each team's permissions that read data stores by
    /// its id in `grants_by_team`.
    pub fn new(
        people: Vec<Person>,
        teams: Vec<Team>,
        grants_by_team: HashMap<String, Vec<ReadGrant>>,
    ) -> Self {
        let mut directory = Self::default();
        for person in people {
            if !person.email.is_empty() {
                directory.people_by_email.insert(
                    ou_database_agent::js::js_trim(&person.email).to_lowercase(),
                    person.clone(),
                );
            }
            directory
                .people_by_id
                .insert(person.id.to_lowercase(), person);
        }
        for team in teams {
            directory
                .teams_by_id
                .insert(team.id.to_lowercase(), team.clone());
            let forms = owner_name_forms(&team.name);
            if let Some((whole, shorter)) = forms.split_first() {
                directory
                    .teams_by_name
                    .entry(whole.clone())
                    .or_default()
                    .push(team.clone());
                for form in shorter {
                    directory
                        .teams_by_short_name
                        .entry(form.clone())
                        .or_default()
                        .push(team.clone());
                }
            }
        }
        directory.grants_by_team = grants_by_team
            .into_iter()
            .map(|(team_id, grants)| (team_id.to_lowercase(), grants))
            .collect();
        directory
    }

    /// `getPersonByEmail`.
    pub fn person_by_email(&self, email: &str) -> Option<&Person> {
        self.people_by_email
            .get(&ou_database_agent::js::js_trim(email).to_lowercase())
    }

    /// `getPerson`.
    pub fn person(&self, id: &str) -> Option<&Person> {
        self.people_by_id.get(&id.to_lowercase())
    }

    /// `getTeam`.
    pub fn team(&self, id: &str) -> Option<&Team> {
        self.teams_by_id.get(&id.to_lowercase())
    }

    /// `getTeamByName`: the team a name names - the one team whose whole name it is, else the one
    /// whose name it is without "team". A name two teams answer to alike names neither: a guess is
    /// no evidence.
    pub fn team_by_name(&self, name: &str) -> Option<&Team> {
        let forms = owner_name_forms(name);
        let (whole, shorter) = forms.split_first()?;
        let first: Vec<&Team> = self
            .teams_by_name
            .get(whole)
            .map(|teams| teams.iter().collect())
            .unwrap_or_default();
        let mut second: Vec<&Team> = self
            .teams_by_short_name
            .get(whole)
            .map(|teams| teams.iter().collect())
            .unwrap_or_default();
        for form in shorter {
            if let Some(teams) = self.teams_by_name.get(form) {
                second.extend(teams.iter());
            }
        }
        for level in [first, second] {
            let mut matches: Vec<&Team> = Vec::new();
            for team in level {
                if !matches
                    .iter()
                    .any(|known| known.id.to_lowercase() == team.id.to_lowercase())
                {
                    matches.push(team);
                }
            }
            match matches.as_slice() {
                [one] => return Some(one),
                [] => {}
                _ => return None,
            }
        }
        None
    }

    /// `canTeamOpenStore`: whether a team can open a store with these labels.
    pub fn can_team_open_store(&self, team_id: &str, store_label_ids: &[String]) -> bool {
        let Some(grants) = self.grants_by_team.get(&team_id.to_lowercase()) else {
            return false;
        };
        let labels: Vec<String> = store_label_ids.iter().map(|id| id.to_lowercase()).collect();
        let covers = |grant: &ReadGrant| {
            grant.label_ids.is_empty()
                || grant
                    .label_ids
                    .iter()
                    .any(|id| labels.contains(&id.to_lowercase()))
        };
        if grants.iter().any(|grant| grant.is_block && covers(grant)) {
            return false;
        }
        grants.iter().any(|grant| !grant.is_block && covers(grant))
    }

    /// `canOpenStore`: whether an owner - a team, or a person through any of their teams - can
    /// open it.
    pub fn can_open_store(&self, owner: &OwnerRef, store_label_ids: &[String]) -> bool {
        match owner.kind {
            OwnerKind::Team => self.can_team_open_store(&owner.id, store_label_ids),
            OwnerKind::User => self.person(&owner.id).is_some_and(|person| {
                person
                    .team_ids
                    .iter()
                    .any(|team_id| self.can_team_open_store(team_id, store_label_ids))
            }),
        }
    }

    /// `getName`: a team by its name; a person as every line names a member - their name, else
    /// the part of their address before the "@", never their address.
    pub fn name_of(&self, owner: &OwnerRef) -> String {
        match owner.kind {
            OwnerKind::Team => self
                .team(&owner.id)
                .map(|team| team.name.clone())
                .unwrap_or_default(),
            OwnerKind::User => self
                .person(&owner.id)
                .map(|person| member_name(Some(&person.name), Some(&person.email)))
                .unwrap_or_default(),
        }
    }
}

/// A service that uses the store, or whose telemetry it is, and its owners
/// (`DataStoreOwnerServiceFact`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceFact {
    /// The service, lower case.
    pub service_id: String,
    /// Its name.
    pub service_name: String,
    /// The store is this service's own telemetry.
    pub is_telemetry: bool,
    /// Its owners, people.
    pub owner_user_ids: Vec<String>,
    /// Its owners, teams.
    pub owner_team_ids: Vec<String>,
}

/// The code owners of the file that declares the store, as the file writes them
/// (`DataStoreOwnerCodeFact`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeFact {
    /// Repository full name (`owner/repo`).
    pub repository_name: String,
    /// Path of the file declaring the store.
    pub file_path: String,
    /// Path of the CODEOWNERS file.
    pub code_owners_path: String,
    /// Owner entries from CODEOWNERS (`@org/team`, `alice@acme.com`, `@alice`).
    pub owners: Vec<String>,
}

/// Someone the cloud's change log names as having changed the store (`DataStoreOwnerChangeFact`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeFact {
    /// Who, as the cloud names them.
    pub actor: String,
    /// The last thing they did.
    pub operation: String,
    /// How many times.
    pub change_count: i64,
    /// When last, as an ISO text; "" when not known.
    pub last_changed_at: String,
}

/// Everything the server read that points to the store's owners (`DataStoreOwnerFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// The store's cloud tags, as one map.
    pub cloud_tags: Vec<(String, String)>,
    /// The services that use it.
    pub services: Vec<ServiceFact>,
    /// How many services the service map sees using it.
    pub services_using_it: usize,
    /// The code owners of the file that declares it.
    pub code_owners: Vec<CodeFact>,
    /// Who changed it.
    pub changes: Vec<ChangeFact>,
    /// The person who added it to OneUptime, when a person did.
    pub added_by_user_id: Option<String>,
}

/// The evidence of who owns a store, and the candidates it names (`DataStoreOwnerEvidenceSet`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvidenceSet {
    /// Each piece, "E1" first.
    pub evidence: Vec<Evidence>,
    /// Each person and team it names.
    pub candidates: Vec<Candidate>,
    /// How many services the service map sees using the store.
    pub services_using_it: usize,
}

/// The most services read for one store (`MAX_OWNER_SERVICES`).
pub const MAX_OWNER_SERVICES: usize = 5;
/// The most people who changed it read for one store (`MAX_OWNER_CHANGE_ACTORS`).
pub const MAX_OWNER_CHANGE_ACTORS: usize = 3;
/// The most code owners read for one declaring file (`MAX_OWNER_CODE_OWNERS`).
pub const MAX_OWNER_CODE_OWNERS: usize = 5;

/// `namesInTagValue`: the names a tag's value lists - "payments", or "payments, platform".
fn names_in_tag_value(value: &str) -> Vec<&str> {
    value
        .split([',', ';', '|'])
        .map(ou_database_agent::js::js_trim)
        .filter(|name| !name.is_empty())
        .take(5)
        .collect()
}

/// `tagEvidence`.
fn tag_evidence(tags: &[(String, String)], directory: &Directory) -> Vec<Evidence> {
    let mut drafts = Vec::new();
    for (key, value) in sorted_tags(tags) {
        let value = ou_database_agent::js::js_trim(&value).to_string();
        if value.is_empty() || !is_owner_tag_key(&key) {
            continue;
        }
        let mut owners: Vec<OwnerRef> = Vec::new();
        let emails = find_email_addresses(&value);
        let unmatched = if emails.is_empty() {
            for name in names_in_tag_value(&value) {
                if let Some(team) = directory.team_by_name(name) {
                    owners.push(OwnerRef::team(&team.id));
                }
            }
            owners.is_empty().then_some(Unmatched::NoTeamNamed)
        } else {
            for email in &emails {
                if let Some(person) = directory.person_by_email(email) {
                    owners.push(OwnerRef::user(&person.id));
                }
            }
            owners.is_empty().then_some(Unmatched::NoMemberWithEmail)
        };
        drafts.push(Evidence {
            source: Some(EvidenceSource::CloudTag),
            tag_key: Some(key),
            tag_value: Some(value),
            owners,
            unmatched,
            ..Evidence::default()
        });
    }
    drafts
}

/// `serviceEvidence`: the service whose telemetry the store is goes first.
fn service_evidence(services: &[ServiceFact], directory: &Directory) -> Vec<Evidence> {
    let mut ordered: Vec<&ServiceFact> = services.iter().collect();
    // A stable sort, as JavaScript's.
    ordered.sort_by_key(|service| !service.is_telemetry);
    ordered
        .into_iter()
        .take(MAX_OWNER_SERVICES)
        .map(|service| {
            let mut owners: Vec<OwnerRef> = service
                .owner_team_ids
                .iter()
                .filter(|id| directory.team(id).is_some())
                .map(|id| OwnerRef::team(id))
                .collect();
            owners.extend(
                service
                    .owner_user_ids
                    .iter()
                    .filter(|id| directory.person(id).is_some())
                    .map(|id| OwnerRef::user(id)),
            );
            let unmatched = owners.is_empty().then_some(Unmatched::ServiceHasNoOwners);
            Evidence {
                source: Some(EvidenceSource::ServiceOwners),
                service_id: Some(service.service_id.clone()),
                service_name: Some(service.service_name.clone()),
                is_service_telemetry: service.is_telemetry,
                owners,
                unmatched,
                ..Evidence::default()
            }
        })
        .collect()
}

/// Whether a CODEOWNERS entry is a team handle (`@org/team`, `isCodeOwnerTeam`).
fn is_code_owner_team(owner: &str) -> bool {
    owner.starts_with('@') && owner.contains('/')
}

/// `codeOwnerEvidence`: maps CODEOWNERS entries for declaring files to project teams/people.
fn code_owner_evidence(facts: &[CodeFact], directory: &Directory) -> Vec<Evidence> {
    let mut drafts: Vec<Evidence> = Vec::new();
    for fact in facts {
        for owner in fact.owners.iter().take(MAX_OWNER_CODE_OWNERS) {
            let mut base = Evidence {
                source: Some(EvidenceSource::CodeOwners),
                repository_name: Some(fact.repository_name.clone()),
                file_path: Some(fact.file_path.clone()),
                code_owners_path: Some(fact.code_owners_path.clone()),
                code_owner: Some(owner.clone()),
                owners: Vec::new(),
                ..Evidence::default()
            };
            if is_code_owner_team(owner) {
                match directory.team_by_name(owner) {
                    Some(found) => base.owners = vec![OwnerRef::team(&found.id)],
                    None => base.unmatched = Some(Unmatched::NoTeamNamed),
                }
                drafts.push(base);
                continue;
            }
            if owner.contains('@') && !owner.starts_with('@') {
                match directory.person_by_email(owner) {
                    Some(person) => base.owners = vec![OwnerRef::user(&person.id)],
                    None => base.unmatched = Some(Unmatched::NoMemberWithEmail),
                }
                drafts.push(base);
                continue;
            }
            // "@alice": a handle on the code host, no one OneUptime can match.
            base.unmatched = Some(Unmatched::UnknownHandle);
            drafts.push(base);
        }
    }
    drafts
}

/// `changeEvidence`: who changed the store, by the email address in what the cloud's change log
/// calls them. One it names no member of the project by - a role, an automation, someone outside
/// the project - says nothing of who owns it, and is left out.
fn change_evidence(changes: &[ChangeFact], directory: &Directory) -> Vec<Evidence> {
    let mut drafts: Vec<Evidence> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for change in changes {
        if drafts.len() >= MAX_OWNER_CHANGE_ACTORS {
            break;
        }
        let person = find_email_addresses(&change.actor)
            .iter()
            .find_map(|email| directory.person_by_email(email));
        let Some(person) = person.filter(|person| !seen.contains(&person.id)) else {
            continue;
        };
        seen.push(person.id.clone());
        drafts.push(Evidence {
            source: Some(EvidenceSource::ChangedBy),
            operation: Some(change.operation.clone()),
            change_count: Some(change.change_count),
            last_changed_at: Some(change.last_changed_at.clone()),
            owners: vec![OwnerRef::user(&person.id)],
            ..Evidence::default()
        });
    }
    drafts
}

/// `assembleDataStoreOwnerEvidence`: the evidence of who owns a store, and the candidates it
/// names, from what the server read of it.
pub fn assemble(facts: &Facts, directory: &Directory, store_label_ids: &[String]) -> EvidenceSet {
    let mut drafts = tag_evidence(&facts.cloud_tags, directory);
    drafts.extend(service_evidence(&facts.services, directory));
    drafts.extend(code_owner_evidence(&facts.code_owners, directory));
    drafts.extend(change_evidence(&facts.changes, directory));
    if let Some(user_id) = facts
        .added_by_user_id
        .as_deref()
        .filter(|user_id| directory.person(user_id).is_some())
    {
        drafts.push(Evidence {
            source: Some(EvidenceSource::AddedBy),
            owners: vec![OwnerRef::user(user_id)],
            ..Evidence::default()
        });
    }
    let evidence: Vec<Evidence> = drafts
        .into_iter()
        .take(MAX_EVIDENCE)
        .enumerate()
        .map(|(index, draft)| Evidence {
            id: format!("E{}", index + 1),
            ..draft
        })
        .collect();

    // Every owner named, teams first, each in the order it was first named.
    let mut named: Vec<(OwnerRef, Vec<String>)> = Vec::new();
    for item in &evidence {
        for owner in &item.owners {
            if let Some((_, evidence_ids)) = named
                .iter_mut()
                .find(|(known, _)| known.is(owner.kind, &owner.id))
            {
                if !evidence_ids.contains(&item.id) {
                    evidence_ids.push(item.id.clone());
                }
                continue;
            }
            named.push((owner.clone(), vec![item.id.clone()]));
        }
    }
    let candidate =
        |(owner, evidence_ids): &(OwnerRef, Vec<String>), reference: String| Candidate {
            kind: owner.kind,
            id: owner.id.clone(),
            reference,
            name: directory.name_of(owner),
            evidence_ids: evidence_ids.clone(),
            can_open_store: directory.can_open_store(owner, store_label_ids),
        };
    let teams = named
        .iter()
        .filter(|(owner, _)| owner.kind == OwnerKind::Team)
        .enumerate()
        .map(|(index, entry)| candidate(entry, format!("T{}", index + 1)));
    let people = named
        .iter()
        .filter(|(owner, _)| owner.kind == OwnerKind::User)
        .enumerate()
        .map(|(index, entry)| candidate(entry, format!("P{}", index + 1)));
    EvidenceSet {
        evidence,
        candidates: teams.chain(people).take(MAX_CANDIDATES).collect(),
        services_using_it: facts.services_using_it,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory() -> Directory {
        Directory::new(
            vec![
                Person {
                    id: "u1".to_string(),
                    name: "Example User".to_string(),
                    email: "user@example.com".to_string(),
                    team_ids: vec!["t1".to_string()],
                },
                Person {
                    id: "u2".to_string(),
                    name: String::new(),
                    email: "user2@example.com".to_string(),
                    team_ids: Vec::new(),
                },
            ],
            vec![
                Team {
                    id: "t1".to_string(),
                    name: "Payments Team".to_string(),
                },
                Team {
                    id: "t2".to_string(),
                    name: "Platform".to_string(),
                },
                Team {
                    id: "t3".to_string(),
                    name: "Platform Squad".to_string(),
                },
            ],
            HashMap::from([(
                "t1".to_string(),
                vec![
                    ReadGrant {
                        label_ids: Vec::new(),
                        is_block: false,
                    },
                    ReadGrant {
                        label_ids: vec!["secret".to_string()],
                        is_block: true,
                    },
                ],
            )]),
        )
    }

    #[test]
    fn a_name_names_the_one_team_it_is_and_no_team_two_answer_to() {
        let directory = directory();
        let id = |name: &str| directory.team_by_name(name).map(|team| team.id.clone());
        assert_eq!(id("payments").as_deref(), Some("t1"));
        assert_eq!(id("@acme/payments-team").as_deref(), Some("t1"));
        // "Platform" is a team's whole name, which wins over "Platform Squad"'s short one.
        assert_eq!(id("platform").as_deref(), Some("t2"));
        assert_eq!(id("billing"), None);
    }

    #[test]
    fn a_team_opens_a_store_its_grants_cover_and_no_block_takes_away() {
        let directory = directory();
        assert!(directory.can_team_open_store("T1", &[]));
        assert!(!directory.can_team_open_store("t1", &["SECRET".to_string()]));
        assert!(directory.can_open_store(&OwnerRef::user("u1"), &[]));
        assert!(!directory.can_open_store(&OwnerRef::user("u2"), &[]));
        assert_eq!(directory.name_of(&OwnerRef::user("u2")), "user2");
    }

    #[test]
    fn the_evidence_names_candidates_teams_first_in_the_order_they_were_named() {
        let facts = Facts {
            code_owners: Vec::new(),
            cloud_tags: vec![
                ("owner".to_string(), "user2@example.com".to_string()),
                ("team".to_string(), "payments, nobody".to_string()),
                ("contact".to_string(), "someone@else.com".to_string()),
                ("env".to_string(), "prod".to_string()),
            ],
            services: vec![
                ServiceFact {
                    service_id: "s1".to_string(),
                    service_name: "api".to_string(),
                    is_telemetry: false,
                    owner_user_ids: vec!["u1".to_string(), "gone".to_string()],
                    owner_team_ids: Vec::new(),
                },
                ServiceFact {
                    service_id: "s2".to_string(),
                    service_name: "web".to_string(),
                    is_telemetry: true,
                    owner_user_ids: Vec::new(),
                    owner_team_ids: Vec::new(),
                },
            ],
            services_using_it: 3,
            changes: vec![
                ChangeFact {
                    actor: "arn:aws:iam::1:role/deployer".to_string(),
                    operation: "PutBucketPolicy".to_string(),
                    change_count: 9,
                    last_changed_at: String::new(),
                },
                ChangeFact {
                    actor: "assumed-role/admin/user@example.com".to_string(),
                    operation: "PutBucketTagging".to_string(),
                    change_count: 2,
                    last_changed_at: "2026-12-01T00:00:00.000Z".to_string(),
                },
            ],
            added_by_user_id: Some("u2".to_string()),
        };
        let set = assemble(&facts, &directory(), &[]);
        let sources: Vec<(&str, Option<&str>, Vec<&str>)> = set
            .evidence
            .iter()
            .map(|item| {
                (
                    item.id.as_str(),
                    item.unmatched.map(Unmatched::as_str),
                    item.owners.iter().map(|owner| owner.id.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            sources,
            vec![
                ("E1", Some("NoMemberWithEmail"), vec![]),
                ("E2", None, vec!["u2"]),
                ("E3", None, vec!["t1"]),
                ("E4", Some("ServiceHasNoOwners"), vec![]),
                ("E5", None, vec!["u1"]),
                ("E6", None, vec!["u1"]),
                ("E7", None, vec!["u2"]),
            ]
        );
        assert_eq!(set.evidence[3].service_name.as_deref(), Some("web"));
        let candidates: Vec<(&str, &str, &str, Vec<&str>, bool)> = set
            .candidates
            .iter()
            .map(|candidate| {
                (
                    candidate.reference.as_str(),
                    candidate.id.as_str(),
                    candidate.name.as_str(),
                    candidate.evidence_ids.iter().map(String::as_str).collect(),
                    candidate.can_open_store,
                )
            })
            .collect();
        assert_eq!(
            candidates,
            vec![
                ("T1", "t1", "Payments Team", vec!["E3"], true),
                ("P1", "u2", "user2", vec!["E2", "E7"], false),
                ("P2", "u1", "Example User", vec!["E5", "E6"], true),
            ]
        );
        assert_eq!(set.services_using_it, 3);
    }
}
