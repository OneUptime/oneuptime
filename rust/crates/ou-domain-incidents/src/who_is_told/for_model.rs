//! A monitor's "When this goes down" as OneUptime AI's `who_is_told` hands it to the model
//! (Node's `describeWhoIsToldForModel`, `WhoIsToldTools.ts`, #6829, #7525): each criteria and
//! what it does, whom it emails and pages and by what, and every break in the resolver's own
//! sentences - in the card's words, so Ask AI and the page never disagree.
//!
//! It reads the answer the monitor's page is handed (`WhoIsToldResult`, as the who-is-told route
//! writes it), as Node's read the same object.

use serde_json::Value;

use super::model::{Channel, PersonProblem};

/// A text field, or "" (`x.name`, `x.title`).
fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A list field, or none.
fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// A flag, `false` when absent.
fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A number as JavaScript writes it into a sentence.
fn number(value: &Value) -> String {
    match value {
        Value::Number(number) => number.as_i64().map_or_else(
            || {
                number
                    .as_f64()
                    .map_or_else(|| number.to_string(), |n| format!("{n}"))
            },
            |whole| whole.to_string(),
        ),
        other => other.as_str().unwrap_or_default().to_string(),
    }
}

/// Who an incident, an alert or a status change emails, by its source (`OWNERS_WORDS`).
fn owners_words(source: &str) -> &'static str {
    match source {
        "OwnerRules" => "the owners added by owner rules",
        "ProjectOwners" => "the Project Owners",
        "MonitorOwners" => "the monitor's owners",
        _ => "its owners",
    }
}

/// "the owners added by owner rules (Dana Reyes, team Platform)", with whom the page reaches
/// first and so is not emailed as an owner too (`describeOwners`, #8860), and that others are
/// told whom the person may not see.
fn describe_owners(owners: &Value) -> String {
    let named: Vec<String> = list(owners, "userNames")
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .chain(
            list(owners, "teamNames")
                .iter()
                .filter_map(Value::as_str)
                .map(|team| format!("team {team}")),
        )
        .chain(
            flag(owners, "hasHiddenOwners")
                .then(|| "owners of a resource the person may not read".to_string()),
        )
        .collect();
    let source = text(owners, "source");
    let who = owners_words(source);
    let paged: Vec<&str> = list(owners, "pagedOwners")
        .iter()
        .map(|owner| match text(owner, "name") {
            "" => "someone",
            name => name,
        })
        .collect();
    let not_them = if paged.is_empty() {
        String::new()
    } else {
        let one = paged.len() == 1;
        let as_what = match (source == "ProjectOwners", one) {
            (true, true) => "a Project Owner",
            (true, false) => "Project Owners",
            (false, true) => "an owner",
            (false, false) => "owners",
        };
        format!(
            "{}, whom the on-call page reaches first, so {} not emailed as {as_what} too",
            paged.join(", "),
            if one { "is" } else { "are" }
        )
    };
    if !paged.is_empty() && named.is_empty() {
        return format!("nobody as an owner: {not_them}");
    }
    let emailed = if named.is_empty() {
        who.to_string()
    } else {
        format!("{who} ({})", named.join(", "))
    };
    if paged.is_empty() {
        emailed
    } else {
        format!("{emailed} - not {not_them}")
    }
}

/// The owner rules that add owners to what opens, by name (`describeOwnerRules`).
fn describe_owner_rules(rules: &[Value]) -> String {
    rules
        .iter()
        .map(|rule| match text(rule, "name") {
            "" => "an owner rule the person may not read".to_string(),
            name => format!("\"{name}\""),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// An on-call rule by its name, or its place without it (`describeOnCallRule`, #7441).
fn describe_on_call_rule(rule: &Value) -> String {
    match text(rule, "name") {
        "" => "an on-call rule the person may not read".to_string(),
        name => format!("\"{name}\""),
    }
}

/// Rules by name - privacy, label or alert incident rules (`describeRules`).
fn describe_rules(rules: &[Value], what: &str) -> String {
    rules
        .iter()
        .map(|rule| match text(rule, "name") {
            "" => format!("{what} the person may not read"),
            name => format!("\"{name}\""),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a channel is called in a sentence (`getOnCallPageChannelName`): the channel's own value
/// when it is none OneUptime knows.
fn channel_name(channel: &str) -> String {
    Channel::ALL
        .iter()
        .find(|known| known.as_str() == channel)
        .map_or_else(|| channel.to_string(), |known| known.name().to_string())
}

/// Why a person can't be paged, after their name (`WHO_IS_TOLD_PERSON_PROBLEM_CLAUSES`); no
/// verified method when it says none.
fn problem_clause(problem: &str) -> &'static str {
    PersonProblem::ALL
        .iter()
        .find(|known| known.as_str() == problem)
        .map_or(PersonProblem::NoVerifiedMethod.clause(), |known| {
            known.clause()
        })
}

/// How a page reaches a person, or why it can't (`describePerson`, #7525).
fn describe_person(person: &Value) -> String {
    let name = match text(person, "name") {
        "" => "someone",
        name => name,
    };
    let through = match text(person, "reachedThrough") {
        "" => String::new(),
        reached => format!(" ({reached})"),
    };
    if !flag(person, "isReachable") {
        return format!(
            "{name}{through}: can't be paged, because {name} {}",
            problem_clause(text(person, "problem"))
        );
    }
    let channels: Vec<String> = list(person, "channels")
        .iter()
        .filter_map(Value::as_str)
        .map(channel_name)
        .collect();
    let fallback = if flag(person, "isFallback") {
        " (what the fallback picks of their verified methods, as no rule of theirs can page them for this severity)"
    } else {
        ""
    };
    format!("{name}{through}: by {}{fallback}", channels.join(", "))
}

/// What runs a policy: the criteria naming it, the grouping rule naming it, the on-call rules
/// that page it (`describeWhatRunsPolicy`).
fn describe_what_runs_policy(
    policy: &Value,
    rules: &[Value],
    grouping_rule: Option<&Value>,
) -> String {
    let mut runs: Vec<String> = Vec::new();
    if flag(policy, "isNamedByCriteria") {
        runs.push("named by the criteria".to_string());
    }
    let id = text(policy, "id");
    if grouping_rule.is_some_and(|rule| {
        list(rule, "episodePolicies")
            .iter()
            .any(|named| text(named, "id") == id)
    }) {
        runs.push("named by the grouping rule".to_string());
    }
    let rule_names: Vec<String> = list(policy, "ruleIds")
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|rule_id| rules.iter().find(|rule| text(rule, "id") == rule_id))
        .map(describe_on_call_rule)
        .collect();
    if !rule_names.is_empty() {
        runs.push(format!("run by {}", rule_names.join(", ")));
    }
    if runs.is_empty() {
        String::new()
    } else {
        format!(", {}", runs.join(" and "))
    }
}

/// The people a level reaches, or nobody.
fn describe_people(people: &[Value]) -> String {
    if people.is_empty() {
        "nobody right now".to_string()
    } else {
        people
            .iter()
            .map(describe_person)
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// A policy, what runs it, whom its first level and later levels page, how it repeats and who
/// it does not page (`describePolicy`).
fn describe_policy(policy: &Value, rules: &[Value], grouping_rule: Option<&Value>) -> String {
    let run_by = describe_what_runs_policy(policy, rules, grouping_rule);
    if flag(policy, "isHidden") {
        return format!(
            "an on-call policy the person may not read (paging is set up, and who is hidden){run_by}"
        );
    }
    let people = describe_people(list(policy, "people"));
    let later: Vec<String> = list(policy, "laterLevels")
        .iter()
        .map(|level| {
            let wait = level
                .get("escalateAfterInMinutes")
                .filter(|minutes| !minutes.is_null())
                .map(|minutes| format!(" (after {}\u{a0}min)", number(minutes)))
                .unwrap_or_default();
            format!(
                "level {}{wait}: {}",
                level.get("order").map(number).unwrap_or_default(),
                describe_people(list(level, "people"))
            )
        })
        .collect();
    let repeat = match policy.get("repeatPolicy") {
        Some(repeat) if flag(repeat, "isEnabled") => {
            if flag(repeat, "isBroken") {
                ". Repeat is turned on with 0 repeats (stops after one pass)".to_string()
            } else {
                let times = repeat
                    .get("repeatTimes")
                    .map(number)
                    .unwrap_or_else(|| "undefined".to_string());
                format!(
                    ". Repeats {times} time{} if unacknowledged",
                    if times == "1" { "" } else { "s" }
                )
            }
        }
        _ => String::new(),
    };
    let level_count = policy.get("levelCount").map(number).unwrap_or_default();
    let not_paged: Vec<&str> = list(policy, "notPaged")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    format!(
        "on-call policy \"{}\" ({level_count} escalation level{}){run_by}, whose first level pages: {people}{}{repeat}{}",
        text(policy, "name"),
        if level_count == "1" { "" } else { "s" },
        if later.is_empty() {
            String::new()
        } else {
            format!(". Later levels: {}", later.join("; "))
        },
        if not_paged.is_empty() {
            String::new()
        } else {
            format!(". Not paged: {}", not_paged.join("; "))
        }
    )
}

/// A chat notification rule and where it posts (`describeWorkspaceRule`).
fn describe_workspace_rule(rule: &Value) -> String {
    let workspace = match text(rule, "workspaceType") {
        "" => "workspace",
        workspace => workspace,
    };
    let channels: Vec<String> = list(rule, "channelNames")
        .iter()
        .filter_map(Value::as_str)
        .map(|channel| {
            if channel.starts_with('#') {
                channel.to_string()
            } else {
                format!("#{channel}")
            }
        })
        .collect();
    let name = text(rule, "name");
    if name.is_empty() && channels.is_empty() {
        return format!("a {workspace} notification rule the person may not read");
    }
    let mut destinations: Vec<String> = Vec::new();
    if !channels.is_empty() {
        destinations.push(channels.join(", "));
    }
    if flag(rule, "createsNewChannel") {
        destinations.push("a new channel".to_string());
    }
    let destination = if destinations.is_empty() {
        String::new()
    } else {
        format!(" ({})", destinations.join(" and "))
    };
    format!("{workspace} rule \"{name}\"{destination}")
}

/// The chat notification rules that post, each with where.
fn describe_workspace_rules(rules: &[Value]) -> String {
    rules
        .iter()
        .map(describe_workspace_rule)
        .collect::<Vec<_>>()
        .join(", ")
}

/// A grouping rule and the policies its episode is routed to (`describeGroupingRule`).
fn describe_grouping_rule(rule: &Value) -> String {
    let name = match text(rule, "name") {
        "" => "a grouping rule the person may not read".to_string(),
        name => format!("\"{name}\""),
    };
    let policies = list(rule, "episodePolicies");
    if policies.is_empty() {
        return format!("{name} (groups into an episode)");
    }
    let policies: Vec<String> = policies
        .iter()
        .map(|policy| match text(policy, "name") {
            "" => "an on-call policy the person may not read".to_string(),
            name => format!("\"{name}\""),
        })
        .collect();
    format!(
        "{name} (groups into an episode and routes to on-call policies: {})",
        policies.join(", ")
    )
}

/// Whether an alert leaves everybody it would tell to its episode (`isWhoIsToldLeftToEpisode`):
/// its grouping rule notifies on the episode instead, from the first alert on.
fn is_left_to_episode(rule: &Value) -> bool {
    let waits = rule
        .get("episode")
        .and_then(|episode| episode.get("recordsToOpen"))
        .and_then(Value::as_f64)
        .is_some_and(|count| count > 1.0);
    flag(rule, "notifiesOnEpisodeOnly") && !waits
}

/// What makes a record private that the person may not see: its rules, one they may not read either
/// as `unnamed`.
fn describe_what_hides(record: &Value, unnamed: &str) -> String {
    let rules = list(record, "privacyRules");
    if rules.is_empty() {
        return String::new();
    }
    format!("; made private by {}", describe_rules(rules, unnamed))
}

/// Whether the episode that `event` is grouped into is private and not the person's to see.
fn hides_its_episode(event: &Value) -> bool {
    let episode = event.pointer("/groupingRule/episode");
    episode.is_some_and(|episode| flag(episode, "isHidden"))
}

/// The same of anything that opens with `event`: itself, its episode, or the incident an alert
/// incident rule declares from it.
fn hides_a_record(event: &Value) -> bool {
    let declared = event.pointer("/declares/incident");
    flag(event, "isHidden") || hides_its_episode(event) || declared.is_some_and(hides_a_record)
}

/// The episode a grouping rule opens, whom it pages (`describeEpisode`, #12124) and emails, and
/// where it is posted. Of one that is private and not the person's to see only that it opens, how
/// bad it is and what makes it private.
fn describe_episode(rule: &Value, indent: &str) -> Vec<String> {
    let Some(episode) = rule.get("episode").filter(|episode| episode.is_object()) else {
        return Vec::new();
    };
    let records = if text(rule, "kind") == "Alert" {
        "alerts"
    } else {
        "incidents"
    };
    let when = match episode.get("recordsToOpen") {
        Some(count) if count.as_f64().is_some_and(|count| count != 0.0) => format!(
            " once {} matching {records} of its group are ongoing (until then, each pages only through its own policies)",
            number(count)
        ),
        _ => String::new(),
    };
    let is_hidden = flag(episode, "isHidden");
    let mut lines = vec![if is_hidden {
        format!(
            "{indent}- the episode it opens ({}){when} is private and not the person's to see, so who it tells is not shown to them{}",
            text(episode, "severityName"),
            describe_what_hides(episode, "an episode privacy rule")
        )
    } else {
        format!("{indent}- the episode it opens{when}:")
    }];
    if flag(rule, "notifiesOnEpisodeOnly") && !is_left_to_episode(rule) {
        lines.push(format!(
            "{indent}    - notifies instead of its alerts: once it is open, no alert in it pages through its own policies, emails its owners or posts in chat"
        ));
    }
    if is_hidden {
        return lines;
    }
    let rules = list(episode, "rules");
    if let Some(owners) = episode.get("owners").filter(|owners| owners.is_object()) {
        lines.push(format!("{indent}    - emails {}", describe_owners(owners)));
        lines.extend(describe_owners_not_reached(owners, indent));
    }
    let owner_rules = list(episode, "ownerRules");
    if !owner_rules.is_empty() {
        lines.push(format!(
            "{indent}    - episode owner rules that add its owners: {}",
            describe_owner_rules(owner_rules)
        ));
    }
    lines.push(if rules.is_empty() {
        format!("{indent}    - no episode on-call rule matches")
    } else {
        format!(
            "{indent}    - episode on-call rules that match: {}",
            rules
                .iter()
                .map(describe_on_call_rule)
                .collect::<Vec<_>>()
                .join(", ")
        )
    });
    let label_rules = list(episode, "labelRules");
    if !label_rules.is_empty() {
        lines.push(format!(
            "{indent}    - episode label rules whose labels decide which episode on-call rules page it: {}",
            describe_rules(label_rules, "an episode label rule")
        ));
    }
    let policies = list(episode, "policies");
    if policies.is_empty() {
        lines.push(format!(
            "{indent}    - pages nobody: neither the grouping rule nor an episode on-call rule runs a policy for it"
        ));
    }
    for policy in policies {
        lines.push(format!(
            "{indent}    - pages {}",
            describe_policy(policy, rules, Some(rule))
        ));
    }
    if flag(episode, "isPrivateOffStatusPages") {
        lines.push(format!(
            "{indent}    - is private, by an episode privacy rule: it shows on no status page and tells no subscriber"
        ));
    }
    lines.extend(describe_status_pages(episode, indent));
    let workspace_rules = list(episode, "workspaceRules");
    if !workspace_rules.is_empty() {
        lines.push(format!(
            "{indent}    - posts to chat channels: {}",
            describe_workspace_rules(workspace_rules)
        ));
    }
    lines
}

/// The owners the Created email of a record never reaches, in one line.
fn describe_owners_not_reached(owners: &Value, indent: &str) -> Option<String> {
    let not_reached = list(owners, "notReached");
    if not_reached.is_empty() {
        return None;
    }
    let owners: Vec<String> = not_reached.iter().map(describe_owner_not_reached).collect();
    Some(format!(
        "{indent}    - not emailed, as no Created email can reach them: {}",
        owners.join("; ")
    ))
}

/// An owner the Created email never reaches, why, and what named them
/// (`describeOwnerNotReached`, #7572).
fn describe_owner_not_reached(owner: &Value) -> String {
    let problem = text(owner, "problem");
    let problem_words = match problem {
        "NotInProject" => "a person who is not a member of the project",
        "TeamHasNobodyInProject" => "has nobody in it who is a member of the project",
        "TeamOfAnotherProject" => "a team of another project",
        _ => "",
    };
    let who = if problem == "TeamHasNobodyInProject" {
        let name = match text(owner, "name") {
            "" => "(no name)".to_string(),
            name => format!("\"{name}\""),
        };
        format!("team {name}, which {problem_words}")
    } else {
        problem_words.to_string()
    };
    let rule = |hidden: &str, kind: &str| {
        let name = owner.get("rule").map(|rule| text(rule, "name"));
        match name.filter(|name| !name.is_empty()) {
            Some(name) => format!("{kind} \"{name}\""),
            None => format!("{hidden} the person may not read"),
        }
    };
    match text(owner, "addedBy") {
        "Criteria" => format!("{who} (named by the criteria)"),
        "NetworkDevice" => format!("{who} (an owner of the network device the monitor watches)"),
        "OwnerRule" => {
            let rule = rule("an owner rule", "owner rule");
            format!("{who} (added by {rule})")
        }
        "GroupingRule" => {
            let rule = rule("a grouping rule", "grouping rule");
            format!("{who} (named as an episode owner in {rule})")
        }
        "EpisodeOwnerRule" => {
            let rule = rule("an episode owner rule", "episode owner rule");
            format!("{who} (added by {rule})")
        }
        _ => who,
    }
}

/// "an alert" or "an incident", by what opens (`opensWords`).
fn opens_words(event: &Value) -> &'static str {
    if text(event, "kind") == "Alert" {
        "an alert"
    } else {
        "an incident"
    }
}

/// A status page, and the monitor group it shows the monitor through (`describeStatusPage`).
fn describe_status_page(page: &Value) -> String {
    let name = match text(page, "name") {
        "" => "a status page the person may not read".to_string(),
        name => format!("\"{name}\""),
    };
    let groups = list(page, "groups");
    if groups.is_empty() {
        return name;
    }
    let groups: Vec<String> = groups
        .iter()
        .map(|group| match text(group, "name") {
            "" => "a monitor group the person may not read".to_string(),
            name => format!("\"{name}\""),
        })
        .collect();
    format!("{name} (through monitor group {})", groups.join(", "))
}

/// The status pages on which an incident or an episode shows, in one line.
fn describe_status_pages(shown: &Value, indent: &str) -> Option<String> {
    let pages: Vec<String> = list(shown, "statusPages")
        .iter()
        .map(describe_status_page)
        .collect();
    (!pages.is_empty())
        .then(|| format!("{indent}    - shows on status pages: {}", pages.join(", ")))
}

/// What a criteria opens, and everything it tells (`describeEvent`).
fn describe_event(event: &Value, indent: &str) -> Vec<String> {
    let opens = opens_words(event);
    let severity = text(event, "severityName");
    // A private record the person could not read once it exists (#7213).
    if flag(event, "isHidden") {
        return vec![format!(
            "{indent}  - opens {opens} ({severity}) that is private and not the person's to see, so who it tells is not shown to them{}",
            describe_what_hides(event, "a privacy rule")
        )];
    }
    let title = match text(event, "title") {
        "" => String::new(),
        title => format!(" titled \"{title}\""),
    };
    let owners = event.get("owners").unwrap_or(&Value::Null);
    let grouping_rule = event.get("groupingRule").filter(|rule| rule.is_object());
    let is_left = grouping_rule.is_some_and(is_left_to_episode);
    let mut lines = vec![if is_left {
        format!("{indent}  - opens {opens} ({severity}){title}; emails nobody, posts nothing in chat and runs none of its own on-call policies, as its grouping rule notifies on the episode instead of each alert (below)")
    } else {
        format!(
            "{indent}  - opens {opens} ({severity}){title}; emails {}",
            describe_owners(owners)
        )
    }];
    lines.extend(describe_owners_not_reached(owners, indent));
    let owner_rules = list(event, "ownerRules");
    if !owner_rules.is_empty() {
        lines.push(format!(
            "{indent}    - owner rules that add its owners: {}",
            describe_owner_rules(owner_rules)
        ));
    }
    if flag(event, "isPrivate") {
        let rules = list(event, "privacyRules");
        let why = if rules.is_empty() {
            "the criteria makes it private".to_string()
        } else {
            format!(
                "made private by {}",
                describe_rules(rules, "a privacy rule")
            )
        };
        lines.push(format!(
            "{indent}    - is private ({why}): it shows on no status page and tells no subscriber, and only its owners, Project Owners and Project Admins can see it"
        ));
    }
    // Label rules run before on-call rules: their labels decide which page it (#7212).
    let label_rules = list(event, "labelRules");
    if !label_rules.is_empty() {
        lines.push(format!(
            "{indent}    - label rules whose labels decide which on-call rules page it: {}",
            describe_rules(label_rules, "a label rule")
        ));
    }
    let rules = list(event, "rules");
    if !is_left {
        lines.push(if rules.is_empty() {
            format!("{indent}    - no on-call rule matches")
        } else {
            format!(
                "{indent}    - on-call rules that match: {}",
                rules
                    .iter()
                    .map(describe_on_call_rule)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        });
    }
    // An alert on-call rule with an Alert Owner condition matches on who owns the alert (#9407).
    for owner_match in list(event, "ownerMatches") {
        let rule_id = text(owner_match, "ruleId");
        let rule = rules
            .iter()
            .find(|rule| text(rule, "id") == rule_id)
            .map_or_else(
                || "an on-call rule the person may not read".to_string(),
                describe_on_call_rule,
            );
        let owners: Vec<&str> = list(owner_match, "ownerNames")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        lines.push(format!(
            "{indent}    - on-call rule {rule} matches because its Alert Owner condition picks owners of it: {}",
            owners.join(", ")
        ));
    }
    let policies = list(event, "policies");
    if policies.is_empty() && !is_left {
        let episode_pages = grouping_rule
            .and_then(|rule| rule.get("episode"))
            .is_some_and(|episode| !list(episode, "policies").is_empty());
        lines.push(if hides_its_episode(event) {
            format!("{indent}    - pages nobody itself: no on-call rule runs a policy for it - whom the episode it is grouped into pages is not shown to the person (below)")
        } else if episode_pages {
            format!("{indent}    - pages nobody itself: no on-call rule runs a policy for it - the episode it is grouped into pages (below)")
        } else {
            format!("{indent}    - pages nobody: no on-call rule runs a policy for it")
        });
    }
    for policy in policies {
        lines.push(format!(
            "{indent}    - pages {}",
            describe_policy(policy, rules, None)
        ));
    }
    lines.extend(describe_status_pages(event, indent));
    let workspace_rules = list(event, "workspaceRules");
    if !workspace_rules.is_empty() {
        lines.push(format!(
            "{indent}    - posts to chat channels: {}",
            describe_workspace_rules(workspace_rules)
        ));
    }
    if let Some(rule) = grouping_rule {
        lines.push(format!(
            "{indent}    - matched by grouping rule: {}",
            describe_grouping_rule(rule)
        ));
        lines.extend(describe_episode(rule, &format!("{indent}    ")));
    }
    // The incident an alert incident rule declares from it (#7216), said as any incident.
    if let Some(declaration) = event
        .get("declares")
        .filter(|declares| declares.is_object())
    {
        let rule = declaration
            .get("rule")
            .map(|rule| text(rule, "name"))
            .filter(|name| !name.is_empty())
            .map_or_else(
                || "an alert incident rule the person may not read".to_string(),
                |name| format!("alert incident rule \"{name}\""),
            );
        let wait = declaration
            .get("waitInMinutes")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let when = if wait > 0.0 {
            let minutes = declaration
                .get("waitInMinutes")
                .map(number)
                .unwrap_or_default();
            format!(
                "once it has stayed open {minutes} minute{}",
                if minutes == "1" { "" } else { "s" }
            )
        } else {
            "right away".to_string()
        };
        lines.push(format!(
            "{indent}    - {rule} turns it into an incident {when}, which:"
        ));
        let incident = declaration.get("incident").unwrap_or(&Value::Null);
        lines.extend(describe_event(incident, &format!("{indent}    ")));
    }
    lines
}

/// The resolver's answer as the model reads it (`describeWhoIsToldForModel`).
pub fn describe_for_model(result: &Value) -> String {
    let mut lines = vec![format!(
        "Who is told when monitor \"{}\" goes down (checked {}):",
        text(result, "monitorName"),
        text(result, "checkedAt")
    )];
    let criteria = list(result, "criteria");
    if criteria.is_empty() {
        lines.push("- No criteria changes its status or opens anything.".to_string());
    }
    for item in criteria {
        let status = match text(item, "statusName") {
            "" => String::new(),
            status => format!(": sets status {status}"),
        };
        let status_owners = item
            .get("statusOwners")
            .filter(|owners| owners.is_object())
            .map(|owners| format!("; emails {} of the change", describe_owners(owners)))
            .unwrap_or_default();
        lines.push(format!(
            "- Criteria \"{}\"{status}{status_owners}",
            text(item, "name")
        ));
        for event in list(item, "events") {
            lines.extend(describe_event(event, ""));
        }
        let status_rules = list(item, "statusWorkspaceRules");
        if !status_rules.is_empty() {
            lines.push(format!(
                "  - status change posts to chat channels: {}",
                describe_workspace_rules(status_rules)
            ));
        }
    }
    let workflows = list(result, "workflows");
    if !workflows.is_empty() {
        lines.push(format!(
            "Workflows triggered: {}",
            workflows
                .iter()
                .map(|workflow| match text(workflow, "name") {
                    "" => format!(
                        "a workflow the person may not read ({})",
                        text(workflow, "trigger")
                    ),
                    name => format!("\"{name}\" ({})", text(workflow, "trigger")),
                })
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let dependencies = list(result, "dependencies");
    if !dependencies.is_empty() {
        lines.push(format!(
            "Upstream monitor dependencies: {}",
            dependencies
                .iter()
                .map(|dependency| {
                    let name = match text(dependency, "monitorName") {
                        "" => "a monitor the person may not read".to_string(),
                        name => format!("\"{name}\""),
                    };
                    if flag(dependency, "isCurrentlySuppressing") {
                        let status = match text(dependency, "currentStatusName") {
                            "" => String::new(),
                            status => format!(", status: {status}"),
                        };
                        format!("{name} (currently suppressing alerts{status})")
                    } else {
                        format!("{name} (suppresses alerts when down)")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let windows = list(result, "maintenanceWindows");
    if !windows.is_empty() {
        lines.push(format!(
            "Scheduled maintenance windows: {}",
            windows
                .iter()
                .map(|window| {
                    let title = match text(window, "title") {
                        "" => "a maintenance window the person may not read".to_string(),
                        title => format!("\"{title}\""),
                    };
                    if flag(window, "isOngoing") {
                        format!("{title} (ongoing, currently suppressing alerts)")
                    } else {
                        format!("{title} (upcoming)")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let breaks = list(result, "breaks");
    if breaks.is_empty() {
        let mut events = criteria.iter().flat_map(|item| list(item, "events"));
        lines.push(if events.any(hides_a_record) {
            "Nothing that the person can see breaks the chain.".to_string()
        } else {
            "Nothing breaks the chain.".to_string()
        });
    } else {
        lines.push("Where the chain breaks:".to_string());
        for item in breaks {
            lines.push(format!("- {}", text(item, "message")));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_monitor_that_pages_people_is_told_in_the_cards_words() {
        let result = json!({
            "monitorName": "example.com",
            "checkedAt": "2026-12-19T10:00:00.000Z",
            "criteria": [{
                "name": "Offline",
                "statusName": "Offline",
                "statusOwners": { "source": "MonitorOwners", "userNames": [], "teamNames": [] },
                "events": [{
                    "kind": "Incident",
                    "title": "example.com is offline",
                    "severityName": "Critical",
                    "owners": {
                        "source": "Named",
                        "userNames": ["Ben Ito"],
                        "teamNames": ["Platform"],
                        "pagedOwners": [{ "userId": "u1", "name": "Ana Lopez" }],
                        "notReached": [
                            { "kind": "Team", "id": "t2", "name": "Ghosts", "problem": "TeamHasNobodyInProject", "addedBy": "OwnerRule", "rule": { "id": "r9", "name": "" } }
                        ]
                    },
                    "ownerRules": [{ "id": "r9", "name": "" }],
                    "rules": [{ "id": "r1", "name": "Critical pages" }, { "id": "r2", "name": "" }],
                    "policies": [{
                        "id": "p1",
                        "name": "Default",
                        "isHidden": false,
                        "isNamedByCriteria": true,
                        "ruleIds": ["r1", "r2"],
                        "levelCount": 2,
                        "people": [
                            { "userId": "u1", "name": "Ana Lopez", "reachedThrough": "Schedule Primary", "channels": ["SMS", "Call", "Push"], "isFallback": false, "isReachable": true },
                            { "userId": "u2", "name": "Cy Diaz", "channels": [], "isFallback": false, "isReachable": false, "problem": "OptedOut" }
                        ],
                        "notPaged": [],
                        "laterLevels": [{ "order": 2, "escalateAfterInMinutes": 15, "people": [], "notPaged": [] }],
                        "repeatPolicy": { "isEnabled": true, "repeatTimes": 1, "isBroken": false }
                    }],
                    "statusPages": [{ "id": "s1", "name": "Public", "groups": [{ "id": "g1", "name": "" }] }],
                    "workspaceRules": [{ "id": "w1", "name": "Incidents", "workspaceType": "Slack", "channelNames": ["ops"], "createsNewChannel": true, "eventKind": "Incident" }]
                }]
            }],
            "breaks": [{ "kind": "PersonUnreachable", "message": "Cy Diaz opted out of pages of this severity.", "fix": "OnCallReadiness" }]
        });
        assert_eq!(
            describe_for_model(&result),
            [
                "Who is told when monitor \"example.com\" goes down (checked 2026-12-19T10:00:00.000Z):",
                "- Criteria \"Offline\": sets status Offline; emails the monitor's owners of the change",
                "  - opens an incident (Critical) titled \"example.com is offline\"; emails its owners (Ben Ito, team Platform) - not Ana Lopez, whom the on-call page reaches first, so is not emailed as an owner too",
                "    - not emailed, as no Created email can reach them: team \"Ghosts\", which has nobody in it who is a member of the project (added by an owner rule the person may not read)",
                "    - owner rules that add its owners: an owner rule the person may not read",
                "    - on-call rules that match: \"Critical pages\", an on-call rule the person may not read",
                "    - pages on-call policy \"Default\" (2 escalation levels), named by the criteria and run by \"Critical pages\", an on-call rule the person may not read, whose first level pages: Ana Lopez (Schedule Primary): by SMS, phone call, push notification; Cy Diaz: can't be paged, because Cy Diaz opted out of pages of this severity. Later levels: level 2 (after 15\u{a0}min): nobody right now. Repeats 1 time if unacknowledged",
                "    - shows on status pages: \"Public\" (through monitor group a monitor group the person may not read)",
                "    - posts to chat channels: Slack rule \"Incidents\" (#ops and a new channel)",
                "Where the chain breaks:",
                "- Cy Diaz opted out of pages of this severity.",
            ]
            .join("\n")
        );
    }

    #[test]
    fn owners_the_person_may_not_see_are_told_of_without_a_name() {
        let owners = |names: Value| json!({ "source": "Named", "userNames": names, "teamNames": [], "hasHiddenOwners": true });
        assert_eq!(
            describe_owners(&owners(json!(["Dana Reyes"]))),
            "its owners (Dana Reyes, owners of a resource the person may not read)"
        );
        assert_eq!(
            describe_owners(&owners(json!([]))),
            "its owners (owners of a resource the person may not read)"
        );
    }

    #[test]
    fn an_owner_whom_no_email_reaches_is_told_with_the_rule_that_names_them() {
        for (added_by, rule, words) in [
            ("OwnerRule", "Payments", "added by owner rule \"Payments\""),
            (
                "OwnerRule",
                "",
                "added by an owner rule the person may not read",
            ),
            (
                "GroupingRule",
                "Database alerts",
                "named as an episode owner in grouping rule \"Database alerts\"",
            ),
            (
                "GroupingRule",
                "",
                "named as an episode owner in a grouping rule the person may not read",
            ),
            (
                "EpisodeOwnerRule",
                "Payments",
                "added by episode owner rule \"Payments\"",
            ),
            (
                "EpisodeOwnerRule",
                "",
                "added by an episode owner rule the person may not read",
            ),
        ] {
            let owner = json!({
                "problem": "NotInProject", "addedBy": added_by, "rule": { "id": "r1", "name": rule }
            });
            assert_eq!(
                describe_owner_not_reached(&owner),
                format!("a person who is not a member of the project ({words})")
            );
        }
    }

    #[test]
    fn a_monitor_that_opens_nothing_says_so() {
        let result = json!({
            "monitorName": "api",
            "checkedAt": "2026-12-19T10:00:00.000Z",
            "criteria": [],
            "breaks": [],
            "workflows": [{ "id": "f1", "name": "", "trigger": "IncidentCreated" }],
            "dependencies": [{ "monitorId": "m2", "monitorName": "db", "isCurrentlySuppressing": true, "currentStatusName": "Offline" }],
            "maintenanceWindows": [{ "id": "x", "title": "Upgrade", "isOngoing": false, "suppressesAlerts": true }]
        });
        assert_eq!(
            describe_for_model(&result),
            [
                "Who is told when monitor \"api\" goes down (checked 2026-12-19T10:00:00.000Z):",
                "- No criteria changes its status or opens anything.",
                "Workflows triggered: a workflow the person may not read (IncidentCreated)",
                "Upstream monitor dependencies: \"db\" (currently suppressing alerts, status: Offline)",
                "Scheduled maintenance windows: \"Upgrade\" (upcoming)",
                "Nothing breaks the chain.",
            ]
            .join("\n")
        );
    }

    #[test]
    fn describe_for_model_covers_all_owner_privacy_grouping_declaration_and_channel_branches() {
        let declared_incident = json!({
            "kind": "Incident",
            "severityName": "Sev 1",
            "isPrivate": true,
            "privacyRules": [{ "name": "Sec Privacy" }],
            "owners": {
                "source": "ProjectOwners",
                "userNames": ["Eve"],
                "teamNames": [],
                "pagedOwners": [{ "name": "Frank" }]
            },
            "rules": [],
            "policies": [{
                "id": "p-rep",
                "name": "Repeat Policy",
                "levelCount": 3,
                "people": [{ "name": "Grace", "isReachable": false, "problem": "UnknownProblem" }],
                "repeatPolicy": { "isEnabled": true, "repeatTimes": 3, "isBroken": false }
            }],
            "groupingRule": {
                "kind": "Incident",
                "name": "",
                "episodePolicies": [],
                "episode": {
                    "recordsToOpen": 0,
                    "rules": [{ "id": "er1", "name": "Ep Rule" }],
                    "policies": []
                }
            }
        });
        let grouping_rule = json!({
            "kind": "Alert",
            "name": "Group Payments",
            "episodePolicies": [
                { "id": "ep1", "name": "Ep Primary" },
                { "id": "ep2", "name": "" }
            ],
            "episode": {
                "recordsToOpen": 3,
                "rules": [],
                "labelRules": [{ "id": "elr1", "name": "Ep Label" }],
                "policies": [
                    {
                        "id": "ep1",
                        "name": "Ep Primary",
                        "isHidden": false,
                        "levelCount": 1,
                        "people": [
                            { "name": "", "channels": ["CustomCh"], "isFallback": true, "isReachable": true }
                        ],
                        "laterLevels": [{ "order": 2.5, "escalateAfterInMinutes": 5, "people": [] }],
                        "repeatPolicy": { "isEnabled": true, "isBroken": true },
                        "notPaged": ["Dave (quiet hours)"]
                    },
                    {
                        "id": "ep2",
                        "isHidden": true
                    }
                ]
            }
        });
        let high_alert = json!({
            "kind": "Alert",
            "severityName": "High",
            "title": "",
            "isPrivate": true,
            "privacyRules": [],
            "owners": {
                "source": "OwnerRules",
                "userNames": [],
                "teamNames": [],
                "pagedOwners": [{ "userId": "u1", "name": "Alice" }],
                "notReached": [
                    { "problem": "NotInProject", "addedBy": "Criteria" },
                    { "problem": "TeamOfAnotherProject", "addedBy": "NetworkDevice" },
                    { "problem": "TeamHasNobodyInProject", "name": "", "addedBy": "OwnerRule", "rule": { "name": "Core Owners" } },
                    { "problem": "OtherProblem", "addedBy": "Unknown" }
                ]
            },
            "ownerRules": [{ "id": "or1", "name": "Core Owners" }],
            "labelRules": [{ "id": "lr1", "name": "Prod Labels" }],
            "rules": [{ "id": "r1", "name": "Alert Pager" }],
            "ownerMatches": [
                { "ruleId": "r1", "ownerNames": ["Alice", "Bob"] },
                { "ruleId": "missing", "ownerNames": ["Carol"] }
            ],
            "policies": [],
            "statusPages": [{ "id": "s1", "name": "", "groups": [{ "id": "g1", "name": "Core" }] }],
            "workspaceRules": [
                { "workspaceType": "", "name": "", "channelNames": [] },
                { "workspaceType": "Slack", "name": "Alerts", "channelNames": ["#alerts"], "createsNewChannel": false }
            ],
            "groupingRule": grouping_rule,
            "declares": {
                "rule": { "name": "Escalate Alert" },
                "waitInMinutes": 1,
                "incident": declared_incident
            }
        });
        let low_alert = json!({
            "kind": "Alert",
            "severityName": "Low",
            "owners": { "source": "Named", "userNames": [], "teamNames": [] },
            "rules": [],
            "policies": [],
            "declares": {
                "rule": { "name": "" },
                "waitInMinutes": 0,
                "incident": {
                    "kind": "Incident",
                    "severityName": "Sev 3",
                    "isHidden": true,
                    "privacyRules": []
                }
            }
        });
        let result = json!({
            "monitorName": "payments-api",
            "checkedAt": "2026-12-20T12:00:00.000Z",
            "criteria": [
                {
                    "name": "High Error Rate",
                    "statusName": "",
                    "statusOwners": {
                        "source": "ProjectOwners",
                        "userNames": [],
                        "teamNames": [],
                        "pagedOwners": [
                            { "userId": "u1", "name": "Alice" },
                            { "userId": "u2", "name": "" }
                        ]
                    },
                    "events": [
                        {
                            "kind": "Alert",
                            "severityName": "Critical",
                            "isHidden": true,
                            "privacyRules": [{ "id": "pr1", "name": "PII Guard" }, { "id": "pr2", "name": "" }]
                        },
                        high_alert,
                        low_alert
                    ],
                    "statusWorkspaceRules": [
                        { "workspaceType": "MicrosoftTeams", "name": "Status Feed", "channelNames": ["ops"], "createsNewChannel": false }
                    ]
                }
            ],
            "workflows": [{ "id": "w1", "name": "Notify Ops", "trigger": "AlertCreated" }],
            "dependencies": [
                { "monitorName": "", "isCurrentlySuppressing": false },
                { "monitorName": "auth-db", "isCurrentlySuppressing": true, "currentStatusName": "" }
            ],
            "maintenanceWindows": [
                { "title": "", "isOngoing": true }
            ],
            "breaks": []
        });

        let out = describe_for_model(&result);
        assert!(out.contains("nobody as an owner: Alice, someone, whom the on-call page reaches first, so are not emailed as Project Owners too"));
        assert!(
            out.contains("made private by \"PII Guard\", a privacy rule the person may not read")
        );
        assert!(out.contains("is private (the criteria makes it private)"));
        assert!(out.contains("is private (made private by \"Sec Privacy\")"));
        assert!(out.contains(
            "label rules whose labels decide which on-call rules page it: \"Prod Labels\""
        ));
        assert!(out.contains("Alert Owner condition picks owners of it: Alice, Bob"));
        assert!(out.contains("on-call rule an on-call rule the person may not read matches because its Alert Owner condition"));
        assert!(out.contains("pages nobody itself: no on-call rule runs a policy for it - the episode it is grouped into pages (below)"));
        assert!(out.contains("once 3 matching alerts of its group are ongoing"));
        assert!(out.contains("named by the grouping rule"));
        assert!(out.contains("Repeat is turned on with 0 repeats"));
        assert!(out.contains("Repeats 3 times if unacknowledged"));
        assert!(out.contains("Not paged: Dave (quiet hours)"));
        assert!(out.contains(
            "an on-call policy the person may not read (paging is set up, and who is hidden)"
        ));
        assert!(out.contains("alert incident rule \"Escalate Alert\" turns it into an incident once it has stayed open 1 minute"));
        assert!(out.contains(
            "an alert incident rule the person may not read turns it into an incident right away"
        ));
        assert!(out.contains(
            "status change posts to chat channels: MicrosoftTeams rule \"Status Feed\" (#ops)"
        ));
        assert!(out.contains("Workflows triggered: \"Notify Ops\" (AlertCreated)"));
        assert!(out.contains("a monitor the person may not read (suppresses alerts when down)"));
        assert!(out.contains("\"auth-db\" (currently suppressing alerts)"));
        assert!(out.contains(
            "a maintenance window the person may not read (ongoing, currently suppressing alerts)"
        ));
        assert!(out.contains("a workspace notification rule the person may not read"));
        assert!(
            out.contains("a status page the person may not read (through monitor group \"Core\")")
        );
        assert!(out.contains("a grouping rule the person may not read (groups into an episode)"));
        assert!(out.contains("pages nobody: neither the grouping rule nor an episode on-call rule runs a policy for it"));
    }

    /// What an alert that a grouping rule groups is told as: `rule` over a rule that pages the
    /// policy "Operations" for its episodes.
    fn told_of_a_grouped_alert(event: Value, rule: Value) -> String {
        let mut alert = json!({
            "kind": "Alert",
            "title": "Shop is slow",
            "severityName": "Critical",
            "owners": { "source": "Named", "userNames": [], "teamNames": [] },
            "rules": [],
            "policies": [],
            "groupingRule": {
                "id": "g1",
                "name": "Alerts together",
                "kind": "Alert",
                "episodePolicies": [{ "id": "p2", "name": "Operations" }],
                "episode": {
                    "rules": [],
                    "policies": [{
                        "id": "p2",
                        "name": "Operations",
                        "ruleIds": [],
                        "levelCount": 1,
                        "people": [{ "userId": "u1", "name": "Ana Lopez", "channels": ["SMS"], "isReachable": true }],
                        "notPaged": []
                    }]
                }
            }
        });
        for (into, values) in [("", event), ("/groupingRule", rule)] {
            if let Some(into) = alert.pointer_mut(into).and_then(Value::as_object_mut) {
                into.extend(values.as_object().cloned().unwrap_or_default());
            }
        }
        describe_event(&alert, "").join("\n")
    }

    #[test]
    fn an_alert_left_to_its_episode_is_told_by_whom_the_episode_pages() {
        assert_eq!(
            told_of_a_grouped_alert(json!({}), json!({ "notifiesOnEpisodeOnly": true })),
            [
                "  - opens an alert (Critical) titled \"Shop is slow\"; emails nobody, posts nothing in chat and runs none of its own on-call policies, as its grouping rule notifies on the episode instead of each alert (below)",
                "    - matched by grouping rule: \"Alerts together\" (groups into an episode and routes to on-call policies: \"Operations\")",
                "    - the episode it opens:",
                "        - no episode on-call rule matches",
                "        - pages on-call policy \"Operations\" (1 escalation level), named by the grouping rule, whose first level pages: Ana Lopez: by SMS",
            ]
            .join("\n")
        );
        assert_eq!(
            told_of_a_grouped_alert(
                json!({}),
                json!({
                    "notifiesOnEpisodeOnly": true,
                    "episodePolicies": [],
                    "episode": { "rules": [], "policies": [] }
                })
            ),
            [
                "  - opens an alert (Critical) titled \"Shop is slow\"; emails nobody, posts nothing in chat and runs none of its own on-call policies, as its grouping rule notifies on the episode instead of each alert (below)",
                "    - matched by grouping rule: \"Alerts together\" (groups into an episode)",
                "    - the episode it opens:",
                "        - no episode on-call rule matches",
                "        - pages nobody: neither the grouping rule nor an episode on-call rule runs a policy for it",
            ]
            .join("\n")
        );
    }

    #[test]
    fn an_episode_is_told_with_whom_it_emails_and_the_chats_that_post_it() {
        assert_eq!(
            told_of_a_grouped_alert(
                json!({}),
                json!({
                    "episodePolicies": [],
                    "episode": {
                        "rules": [],
                        "policies": [],
                        "owners": {
                            "source": "Named",
                            "userNames": ["Ben Ito"],
                            "teamNames": ["Platform"]
                        },
                        "ownerRules": [
                            { "id": "r1", "name": "Owner of the shop" },
                            { "id": "r2", "name": "" }
                        ],
                        "workspaceRules": [{
                            "id": "w1",
                            "name": "Episodes",
                            "workspaceType": "Slack",
                            "channelNames": ["ops"],
                            "createsNewChannel": false,
                            "eventKind": "AlertEpisode"
                        }]
                    }
                })
            ),
            [
                "  - opens an alert (Critical) titled \"Shop is slow\"; emails its owners",
                "    - no on-call rule matches",
                "    - pages nobody: no on-call rule runs a policy for it",
                "    - matched by grouping rule: \"Alerts together\" (groups into an episode)",
                "    - the episode it opens:",
                "        - emails its owners (Ben Ito, team Platform)",
                "        - episode owner rules that add its owners: \"Owner of the shop\", an owner rule the person may not read",
                "        - no episode on-call rule matches",
                "        - pages nobody: neither the grouping rule nor an episode on-call rule runs a policy for it",
                "        - posts to chat channels: Slack rule \"Episodes\" (#ops)",
            ]
            .join("\n")
        );
    }

    #[test]
    fn alerts_that_wait_for_their_episode_are_told_by_whom_they_page_until_it_opens() {
        let own = json!({ "policies": [{
            "id": "p1",
            "name": "Default",
            "isNamedByCriteria": true,
            "ruleIds": [],
            "levelCount": 1,
            "people": [{ "userId": "u2", "name": "Ben Ito", "channels": ["Email"], "isReachable": true }],
            "notPaged": []
        }] });
        let silent = json!({ "recordsToOpen": 3, "rules": [], "policies": [] });
        let told = told_of_a_grouped_alert(
            own.clone(),
            json!({ "notifiesOnEpisodeOnly": true, "episodePolicies": [], "episode": silent }),
        );
        assert_eq!(
            told,
            [
                "  - opens an alert (Critical) titled \"Shop is slow\"; emails its owners",
                "    - no on-call rule matches",
                "    - pages on-call policy \"Default\" (1 escalation level), named by the criteria, whose first level pages: Ben Ito: by email",
                "    - matched by grouping rule: \"Alerts together\" (groups into an episode)",
                "    - the episode it opens once 3 matching alerts of its group are ongoing (until then, each pages only through its own policies):",
                "        - notifies instead of its alerts: once it is open, no alert in it pages through its own policies, emails its owners or posts in chat",
                "        - no episode on-call rule matches",
                "        - pages nobody: neither the grouping rule nor an episode on-call rule runs a policy for it",
            ]
            .join("\n")
        );
        // A rule that leaves each alert its own notifications says nothing of them.
        let each =
            told_of_a_grouped_alert(own, json!({ "episodePolicies": [], "episode": silent }));
        assert!(!each.contains("notifies instead"), "{each}");
        assert!(each.contains("pages on-call policy \"Default\""), "{each}");
    }

    /// A rule whose episode is private and not the person's to see, with `more` of the episode.
    fn hidden_episode(more: Value) -> Value {
        let mut episode = json!({
            "severityName": "Critical",
            "rules": [],
            "policies": [],
            "isPrivate": true,
            "privacyRules": [{ "id": "r1", "name": "Keep payments private" }, { "id": "r2", "name": "" }],
            "isHidden": true
        });
        if let (Some(episode), Some(more)) = (episode.as_object_mut(), more.as_object()) {
            episode.extend(more.clone());
        }
        json!({ "episodePolicies": [], "episode": episode })
    }

    #[test]
    fn an_episode_the_person_may_not_see_is_told_by_how_bad_it_is_and_what_makes_it_private() {
        assert_eq!(
            told_of_a_grouped_alert(json!({}), hidden_episode(json!({}))),
            [
                "  - opens an alert (Critical) titled \"Shop is slow\"; emails its owners",
                "    - no on-call rule matches",
                "    - pages nobody itself: no on-call rule runs a policy for it - whom the episode it is grouped into pages is not shown to the person (below)",
                "    - matched by grouping rule: \"Alerts together\" (groups into an episode)",
                "    - the episode it opens (Critical) is private and not the person's to see, so who it tells is not shown to them; made private by \"Keep payments private\", an episode privacy rule the person may not read",
            ]
            .join("\n")
        );
        // That its rule waits for more alerts, and notifies on it instead of them, is the rule's.
        let mut waits = hidden_episode(json!({ "recordsToOpen": 3, "privacyRules": [] }));
        waits["notifiesOnEpisodeOnly"] = json!(true);
        let told = told_of_a_grouped_alert(json!({}), waits);
        let of_episode: Vec<&str> = told.lines().skip(4).collect();
        assert_eq!(
            of_episode,
            [
                "    - the episode it opens (Critical) once 3 matching alerts of its group are ongoing (until then, each pages only through its own policies) is private and not the person's to see, so who it tells is not shown to them",
                "        - notifies instead of its alerts: once it is open, no alert in it pages through its own policies, emails its owners or posts in chat",
            ]
        );
    }

    #[test]
    fn nothing_is_said_to_break_only_of_what_the_person_can_see() {
        let last_line = |event: Value| {
            let told = describe_for_model(&json!({
                "monitorName": "api",
                "checkedAt": "2026-12-19T10:00:00.000Z",
                "criteria": [{ "name": "Offline", "events": [event] }],
                "breaks": []
            }));
            told.lines().last().map(str::to_string).unwrap_or_default()
        };
        let grouped = json!({ "kind": "Incident", "groupingRule": hidden_episode(json!({})) });
        for (event, line) in [
            (json!({ "kind": "Alert" }), "Nothing breaks the chain."),
            (
                json!({ "kind": "Incident", "isHidden": true }),
                "Nothing that the person can see breaks the chain.",
            ),
            (
                grouped.clone(),
                "Nothing that the person can see breaks the chain.",
            ),
            (
                json!({ "kind": "Alert", "declares": { "incident": grouped } }),
                "Nothing that the person can see breaks the chain.",
            ),
        ] {
            assert_eq!(last_line(event.clone()), line, "{event}");
        }
    }
}
