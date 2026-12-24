//! The description of an incident or an episode, as visitors of a status page and its
//! subscribers read it.
//!
//! The server adds parts to a description for the people who respond to it: which resource
//! breached, the first commands to run, the series one record stands for, and what a failure of
//! their own cloud reaches. They name hosts, pods and projects, so nothing public shows them. A
//! part is known by the words the server writes it with. What a person wrote stays as they wrote
//! it: above the parts, between them and below them.

/// Over the labels of the resource that breached, each on a line as "- **Pod:** `checkout-7d9f`".
pub(crate) const AFFECTED_RESOURCE_HEADING: &str = "**Affected resource**";

/// Over the first commands to run, each in a block of its own under what it answers.
pub const FIRST_COMMANDS_HEADING: &str = "**Start here**";

/// Over what a failure of the team's OpenStack cloud reaches (`OpenStackBlastRadius.ts`). It is
/// the last part of a description.
pub const OPENSTACK_REACH_HEADING: &str =
    "**In this cloud** (for your team, never shown on a status page):";

/// How the reason begins why one record stands for many series. Under it are their names.
const REASONS_FOR_ONE_RECORD: [&str; 2] = [
    "An evaluation opens at most ",
    "Nothing this monitor watches sent any data ",
];

/// Before the name of the one of many series that the text below is about.
const FIRST_OF_MANY: &str = "The first of them, ";

/// `description` without the parts that the server added for the team.
pub fn description_for_visitors(description: Option<&str>) -> String {
    let text = description.unwrap_or_default();
    let text = match text.find(OPENSTACK_REACH_HEADING) {
        Some(start) => text[..start].trim_end(),
        None => text,
    };
    let lines: Vec<&str> = text.split('\n').collect();
    let mut shown: Vec<&str> = Vec::with_capacity(lines.len());
    let mut is_whole = true;
    let mut at = 0;
    while let Some(line) = lines.get(at) {
        let rest = &lines[at..];
        let Some(part) = list_under_heading(rest).or_else(|| many_series(rest)) else {
            shown.push(line);
            at += 1;
            continue;
        };
        is_whole = false;
        shown.extend(part.not_added);
        at += part.lines;
        let blank = blank_lines(&lines[at..]);
        at += blank;
        // What stands before the part and what follows it stay apart.
        if blank > 0 && shown.last().is_some_and(|line| !is_blank(line)) {
            shown.push("");
        }
    }
    if is_whole {
        return text.to_string();
    }
    shown.join("\n").trim_end().to_string()
}

/// A part of a description that the server added.
struct AddedPart<'a> {
    /// How many lines it has.
    lines: usize,
    /// What a person put into it: words before its heading, a line of their own in its list.
    not_added: Vec<&'a str>,
}

/// The labels of a resource or the first commands, when `lines` begin with their heading and an
/// item as the server writes it is in the list below. The list ends at a blank line.
fn list_under_heading<'a>(lines: &[&'a str]) -> Option<AddedPart<'a>> {
    let (first, list) = lines.split_first()?;
    let before = before_heading(first)?;
    let mut not_added = Vec::new();
    if !is_blank(before) {
        not_added.push(before);
    }
    let mut has_items = false;
    let mut at = 1 + blank_lines(list);
    while let Some(line) = lines.get(at) {
        if is_blank(line) || before_heading(line).is_some() {
            break;
        }
        if let Some(item) = added_item(&lines[at..]) {
            has_items = true;
            at += item;
        } else {
            not_added.push(line);
            at += 1;
        }
    }
    has_items.then_some(AddedPart {
        lines: at,
        not_added,
    })
}

/// What a line has before the heading of a list that it ends with.
fn before_heading(line: &str) -> Option<&str> {
    let line = line.trim_end();
    line.strip_suffix(AFFECTED_RESOURCE_HEADING)
        .or_else(|| line.strip_suffix(FIRST_COMMANDS_HEADING))
}

/// How many lines the item has that `lines` begin with, when it is one of the server's: a label
/// with its value as code, or what a command answers and the command in a block.
fn added_item(lines: &[&str]) -> Option<usize> {
    let item = lines.first()?.trim().strip_prefix("- ")?;
    if item.starts_with("**") && item.contains(":** `") && item.ends_with('`') {
        return Some(1);
    }
    if !item.ends_with(':') {
        return None;
    }
    // The editor of the Dashboard puts a blank line before the block.
    let block = 1 + blank_lines(&lines[1..]);
    if !is_fence(lines.get(block)?) {
        return None;
    }
    let end = lines[block + 1..]
        .iter()
        .take_while(|line| !is_blank(line))
        .position(|line| is_fence(line))?;
    Some(block + end + 2)
}

/// The names of the series that one record stands for, when `lines` begin with how many they are
/// and why they have one record. The line that says which of them the text below is about belongs
/// to them.
fn many_series<'a>(lines: &[&'a str]) -> Option<AddedPart<'a>> {
    let count = lines.first()?.trim().strip_prefix("**")?;
    let count = count.strip_suffix(" series**")?;
    let count = count.strip_suffix(" more").unwrap_or(count);
    if count.is_empty() || !count.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let reason = 1 + blank_lines(&lines[1..]);
    let why = lines.get(reason)?;
    if !REASONS_FOR_ONE_RECORD.iter().any(|it| why.starts_with(it)) {
        return None;
    }
    let names = reason + 1 + blank_lines(&lines[reason + 1..]);
    let is_name = |line: &&&str| line.starts_with("- ");
    let end = names + lines[names..].iter().take_while(is_name).count();
    let first = end + blank_lines(&lines[end..]);
    let is_first = lines
        .get(first)
        .is_some_and(|line| line.starts_with(FIRST_OF_MANY) && line.trim_end().ends_with(':'));
    Some(AddedPart {
        lines: if is_first { first + 1 } else { end },
        not_added: Vec::new(),
    })
}

/// Whether a line is three backquotes or more and nothing else.
fn is_fence(line: &str) -> bool {
    let line = line.trim();
    line.len() >= 3 && line.bytes().all(|byte| byte == b'`')
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// How many blank lines `lines` begin with.
fn blank_lines(lines: &[&str]) -> usize {
    lines.iter().take_while(|line| is_blank(line)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESOURCE: &str =
        "**Affected resource**\n- **Pod:** `checkout-7d9f`\n- **Odd name:** ``a`b``";

    const COMMANDS: &str = "**Start here**\n\
        - Recent logs of the pod:\n  ```\n  kubectl logs checkout-7d9f -n shop\n  ```\n\
        - What happened to it:\n  ```\n  kubectl get events -n shop\n  ```";

    const MANY: &str = "**12 more series**\n\n\
        An evaluation opens at most 50 incidents of this criteria at once.\n\n\
        - Host: web-1 | Port: 80\n- Host: web-2\n- and 10 more";

    const ALL_SILENT: &str = "**2 series**\n\n\
        Nothing this monitor watches sent any data in the window of this check.\n\n\
        - Host: web-1\n- Host: web-2";

    fn shown(description: &str) -> String {
        description_for_visitors(Some(description))
    }

    #[test]
    fn what_the_server_added_is_left_out() {
        let both = format!("{RESOURCE}\n\n{COMMANDS}");
        for added in [RESOURCE, COMMANDS, &both, MANY, ALL_SILENT] {
            assert_eq!(shown(added), "");
            assert_eq!(
                shown(&format!("Checkout is slow.\n\n{added}")),
                "Checkout is slow."
            );
            assert_eq!(
                shown(&format!("Checkout is slow.\n\n{added}\n\nWe are on it.")),
                "Checkout is slow.\n\nWe are on it."
            );
            let reach = format!("{OPENSTACK_REACH_HEADING}\n\n**What this affects:** 3 instances.");
            assert_eq!(
                shown(&format!("Checkout is slow.\n\n{added}\n\n{reach}")),
                "Checkout is slow."
            );
        }
    }

    #[test]
    fn openstack_reach_section_is_stripped_for_status_pages() {
        let full = format!(
            "nova-compute is down.\n\n{OPENSTACK_REACH_HEADING}\n\n**What this affects:** 3 instances in 2 projects."
        );
        assert_eq!(shown(&full), "nova-compute is down.");
        assert_eq!(shown("Operator note only."), "Operator note only.");
        assert_eq!(shown(&format!("{OPENSTACK_REACH_HEADING}\n\nsecret")), "");
        assert_eq!(description_for_visitors(None), "");
    }

    #[test]
    fn what_a_person_wrote_stays_word_for_word() {
        for own in [
            // Under the same headings, but not as the server writes them.
            "**Affected resource**\n- Checkout in Frankfurt\n\n**Start here**\n1. Call the bank:\n",
            "**Start here**\n- Restart it:\n\nThen wait.\n\n```\nsystemctl restart shop\n```",
            "**3 series** of pumps are out.\n\n**4 series**\n\n- A\n- B",
            "- **Impact:** `payments`\n- Try this:\n  ```\n  curl https://shop.example\n  ```  \n",
        ] {
            assert_eq!(shown(own), own);
            let around = format!("{own}\n\n{RESOURCE}\n\n{own}\n\n{COMMANDS}\n\n{own}");
            assert_eq!(
                shown(&around),
                format!("{own}\n\n{own}\n\n{own}").trim_end()
            );
        }
        // In the server's own list, and before its heading.
        assert_eq!(
            shown(&format!(
                "On {RESOURCE}\n- Only for guests\n\nWe are on it."
            )),
            "On \n- Only for guests\n\nWe are on it."
        );
        // The text for the first of many series.
        assert_eq!(
            shown(&format!(
                "{MANY}\n\nThe first of them, Host: web-1:\n\nIt is slow."
            )),
            "It is slow."
        );
        assert_eq!(
            shown("Slow.\r\n\r\n**Affected resource**\r\n- **Pod:** `web-1`\r\n\r\nWe are on it."),
            "Slow.\r\n\r\nWe are on it."
        );
    }

    /// Its editor puts a blank line below such a heading and before the block of a command.
    #[test]
    fn what_the_server_added_is_left_out_of_a_description_saved_in_the_dashboard() {
        let saved = format!("Slow.\n\n{RESOURCE}\n\n{COMMANDS}\n\nWe are on it.")
            .replace("**\n- ", "**\n\n- ")
            .replace(":\n  ```", ":\n\n  ```");
        assert!(saved.contains("resource**\n\n- ") && saved.contains("the pod:\n\n  ```"));
        assert_eq!(shown(&saved), "Slow.\n\nWe are on it.");
    }
}
