//! Which of the project's code repositories OneUptime AI may use for one incident or alert
//! (Node's `Types/CodeRepository/CodeRepositoryAllowance`): read while it investigates or
//! fixes, and open a pull request in.
//!
//! An investigation rule and an auto remediation rule each name the code repositories
//! OneUptime AI may use for what they match:
//!
//! - no rule set up: every connected repository;
//! - a matching rule that names none: every connected repository;
//! - matching rules that name some: the repositories any of them names.
//!
//! Only the project's own repositories are ever used, whatever a rule names.

use std::collections::HashSet;

use serde_json::Value;

use crate::js;

/// How many repositories one rule may name. A rule that would name more means all of
/// them: leaving the list empty says so.
pub const MAX_CODE_REPOSITORIES_PER_RULE: usize = 100;

/// Why a rule naming more than [`MAX_CODE_REPOSITORIES_PER_RULE`] repositories is refused.
pub const RULE_TOO_MANY_CODE_REPOSITORIES_MESSAGE: &str = "A rule can name at most 100 code repositories. Leave the list empty to let OneUptime AI use all of them.";

/// The repositories OneUptime AI may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeRepositoryAllowance {
    /// Every connected repository of the project.
    pub is_every_repository: bool,
    /// Otherwise these (lower-case ids), and only these.
    pub repository_ids: Vec<String>,
}

/// Every connected repository of the project.
pub const EVERY_CODE_REPOSITORY: CodeRepositoryAllowance = CodeRepositoryAllowance {
    is_every_repository: true,
    repository_ids: Vec::new(),
};

/// No repository at all.
pub const NO_CODE_REPOSITORY: CodeRepositoryAllowance = CodeRepositoryAllowance {
    is_every_repository: false,
    repository_ids: Vec::new(),
};

/// An id from a stored value, a relation row (`{ _id }` or `{ id }`), an id as the wire
/// writes one, a dropdown option (`{ value }`) or a text: trimmed and lower-cased, "" for
/// anything else.
fn read_id(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => js::trim(text).to_lowercase(),
        Some(Value::Object(row)) => read_id(
            ["_id", "id", "value"]
                .iter()
                .find_map(|key| row.get(*key).filter(|value| !value.is_null())),
        ),
        _ => String::new(),
    }
}

/// The repository ids a rule's list holds (rows, ids or option values), each once.
pub fn read_code_repository_ids(value: Option<&Value>) -> Vec<String> {
    let values: Vec<&Value> = match value {
        Some(Value::Array(items)) => items.iter().collect(),
        None | Some(Value::Null) => Vec::new(),
        Some(item) => vec![item],
    };
    let mut known = HashSet::new();
    values
        .into_iter()
        .map(|item| read_id(Some(item)))
        .filter(|id| !id.is_empty() && known.insert(id.clone()))
        .collect()
}

/// Why a rule cannot be saved with this list of repositories, or `None` when it can.
/// Whether each is the project's own is checked with every other reference the rule
/// writes.
pub fn get_rule_code_repositories_problem(value: Option<&Value>) -> Option<&'static str> {
    (read_code_repository_ids(value).len() > MAX_CODE_REPOSITORIES_PER_RULE)
        .then_some(RULE_TOO_MANY_CODE_REPOSITORIES_MESSAGE)
}

/// The repositories OneUptime AI may use for a signal, from the `codeRepositories` of the
/// rules that match it. `rules_set_up` is false when the project has no rule of this kind
/// at all: then every repository may be used. With rules set up and none matching, none
/// may (nothing would have started a run).
pub fn get_code_repository_allowance(
    rules_set_up: bool,
    matching_rules: &[Option<&Value>],
) -> CodeRepositoryAllowance {
    if !rules_set_up {
        return EVERY_CODE_REPOSITORY;
    }
    if matching_rules.is_empty() {
        return NO_CODE_REPOSITORY;
    }
    let mut repository_ids: Vec<String> = Vec::new();
    for code_repositories in matching_rules {
        let rule_repository_ids = read_code_repository_ids(*code_repositories);
        if rule_repository_ids.is_empty() {
            return EVERY_CODE_REPOSITORY;
        }
        for id in rule_repository_ids {
            if !repository_ids.contains(&id) {
                repository_ids.push(id);
            }
        }
    }
    CodeRepositoryAllowance {
        is_every_repository: false,
        repository_ids,
    }
}

/// The allowance a run stores and reads back (`AIRun.taskContext`): the ids it names, or
/// `None` for every repository.
pub fn to_stored_code_repository_ids(allowance: &CodeRepositoryAllowance) -> Option<Vec<String>> {
    (!allowance.is_every_repository).then(|| allowance.repository_ids.clone())
}

/// The allowance a run stored. A stored list that is not a list of ids reads as every
/// repository only when nothing was stored at all.
pub fn from_stored_code_repository_ids(stored: Option<&Value>) -> CodeRepositoryAllowance {
    match stored {
        None | Some(Value::Null) => EVERY_CODE_REPOSITORY,
        Some(_) => CodeRepositoryAllowance {
            is_every_repository: false,
            repository_ids: read_code_repository_ids(stored),
        },
    }
}

/// Whether the allowance lets OneUptime AI use this repository. No allowance given:
/// nothing narrows what may be read.
pub fn is_code_repository_allowed(
    allowance: Option<&CodeRepositoryAllowance>,
    repository_id: Option<&Value>,
) -> bool {
    let Some(allowance) = allowance.filter(|allowance| !allowance.is_every_repository) else {
        return true;
    };
    let id = read_id(repository_id);
    !id.is_empty() && allowance.repository_ids.contains(&id)
}

/// Whether the allowance lets OneUptime AI use any repository at all.
pub fn allows_any_code_repository(allowance: Option<&CodeRepositoryAllowance>) -> bool {
    allowance.is_none_or(|allowance| {
        allowance.is_every_repository || !allowance.repository_ids.is_empty()
    })
}

/// The repositories of a list the allowance lets OneUptime AI use, in the list's order.
pub fn keep_allowed_code_repositories<T>(
    allowance: Option<&CodeRepositoryAllowance>,
    repositories: Vec<T>,
    get_id: impl Fn(&T) -> Option<Value>,
) -> Vec<T> {
    repositories
        .into_iter()
        .filter(|repository| is_code_repository_allowed(allowance, get_id(repository).as_ref()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "11111111-1111-4111-8111-111111111111";
    const B: &str = "22222222-2222-4222-8222-222222222222";

    #[test]
    fn ids_are_read_from_rows_ids_options_and_text_each_once() {
        let list = json!([
            format!(" {} ", A.to_uppercase()),
            {"_id": A},
            {"_id": null, "id": B},
            {"_type": "ObjectID", "value": B},
            {"value": {"_id": A}},
            7,
            [],
            "",
            {"other": A},
        ]);
        assert_eq!(
            read_code_repository_ids(Some(&list)),
            vec![A.to_string(), B.to_string()]
        );
        assert_eq!(
            read_code_repository_ids(Some(&json!(A))),
            vec![A.to_string()]
        );
        assert!(read_code_repository_ids(Some(&Value::Null)).is_empty());
        assert!(read_code_repository_ids(None).is_empty());
    }

    #[test]
    fn a_rule_names_at_most_a_hundred_repositories() {
        let ids: Vec<String> = (0..101).map(|at| format!("repository-{at}")).collect();
        assert_eq!(
            get_rule_code_repositories_problem(Some(&json!(ids))),
            Some(RULE_TOO_MANY_CODE_REPOSITORIES_MESSAGE)
        );
        assert_eq!(
            get_rule_code_repositories_problem(Some(&json!(ids[..100]))),
            None
        );
        assert_eq!(get_rule_code_repositories_problem(None), None);
        assert_eq!(
            RULE_TOO_MANY_CODE_REPOSITORIES_MESSAGE,
            format!("A rule can name at most {MAX_CODE_REPOSITORIES_PER_RULE} code repositories. Leave the list empty to let OneUptime AI use all of them.")
        );
    }

    #[test]
    fn the_matching_rules_decide_the_repositories() {
        let only_a = json!([A]);
        let a_and_b = json!([{"_id": B}, A]);
        assert_eq!(
            get_code_repository_allowance(false, &[]),
            EVERY_CODE_REPOSITORY
        );
        assert_eq!(get_code_repository_allowance(true, &[]), NO_CODE_REPOSITORY);
        assert_eq!(
            get_code_repository_allowance(true, &[Some(&only_a), None]),
            EVERY_CODE_REPOSITORY
        );
        assert_eq!(
            get_code_repository_allowance(true, &[Some(&only_a), Some(&a_and_b)]),
            CodeRepositoryAllowance {
                is_every_repository: false,
                repository_ids: vec![A.to_string(), B.to_string()],
            }
        );
    }

    #[test]
    fn a_run_stores_and_reads_back_its_allowance() {
        let some = CodeRepositoryAllowance {
            is_every_repository: false,
            repository_ids: vec![A.to_string()],
        };
        assert_eq!(to_stored_code_repository_ids(&EVERY_CODE_REPOSITORY), None);
        assert_eq!(
            to_stored_code_repository_ids(&some),
            Some(vec![A.to_string()])
        );
        assert_eq!(from_stored_code_repository_ids(None), EVERY_CODE_REPOSITORY);
        assert_eq!(
            from_stored_code_repository_ids(Some(&Value::Null)),
            EVERY_CODE_REPOSITORY
        );
        assert_eq!(from_stored_code_repository_ids(Some(&json!([A]))), some);
        assert_eq!(
            from_stored_code_repository_ids(Some(&json!(true))),
            NO_CODE_REPOSITORY
        );
    }

    #[test]
    fn only_the_allowed_repositories_are_kept_in_their_order() {
        let some = CodeRepositoryAllowance {
            is_every_repository: false,
            repository_ids: vec![B.to_string()],
        };
        assert!(is_code_repository_allowed(None, None));
        assert!(is_code_repository_allowed(
            Some(&EVERY_CODE_REPOSITORY),
            None
        ));
        assert!(is_code_repository_allowed(
            Some(&some),
            Some(&json!(B.to_uppercase()))
        ));
        assert!(!is_code_repository_allowed(Some(&some), Some(&json!(A))));
        assert!(!is_code_repository_allowed(Some(&some), None));

        assert!(allows_any_code_repository(None));
        assert!(allows_any_code_repository(Some(&EVERY_CODE_REPOSITORY)));
        assert!(allows_any_code_repository(Some(&some)));
        assert!(!allows_any_code_repository(Some(&NO_CODE_REPOSITORY)));

        let repositories = vec![(B, 1), (A, 2), (B, 3)];
        let kept = keep_allowed_code_repositories(Some(&some), repositories.clone(), |(id, _)| {
            Some(json!(id))
        });
        assert_eq!(kept, vec![(B, 1), (B, 3)]);
        assert_eq!(
            keep_allowed_code_repositories(None, repositories.clone(), |_| None),
            repositories
        );
    }

    #[test]
    fn many_repositories_of_a_rule_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let twice = json!([ids.as_slice(), &[ids[0].clone()]].concat());
        assert_eq!(read_code_repository_ids(Some(&twice)), ids);
    }
}
