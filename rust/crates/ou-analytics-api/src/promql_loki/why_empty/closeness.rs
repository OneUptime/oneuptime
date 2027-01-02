//! How alike two names are, to ask whoever wrote one that is not there which they meant: names
//! that differ by a letter or two, and names made of the same words, such as `http_requests` and
//! `http_server_requests_total`.

/// How much two names have in common at least to be taken for each other, where 1 is all of it.
const CLOSE: f64 = 0.6;

/// The longest name that is compared with others, in bytes: each word of one is compared with each
/// of the other's, and a query may be one name of a million letters.
const LONGEST_NAME: usize = 256;

/// Words that tell how a metric is counted, not of what: two names that share no other word are
/// of different things.
const WORDS_OF_ANY_METRIC: [&str; 9] = [
    "total",
    "count",
    "sum",
    "bucket",
    "seconds",
    "milliseconds",
    "bytes",
    "ratio",
    "percent",
];

/// Those of `items` whose names are close to `wanted`, the closest first, `most` at most. Two that
/// are as close are in the order of their names.
pub(super) fn closest<'i, T>(
    wanted: &str,
    items: &'i [T],
    name_of: impl Fn(&'i T) -> String,
    most: usize,
) -> Vec<&'i T> {
    if wanted.len() > LONGEST_NAME {
        return Vec::new();
    }
    let mut close: Vec<(f64, String, &T)> = items
        .iter()
        .map(|item| {
            let name = name_of(item);
            (closeness(wanted, &name), name, item)
        })
        .filter(|(closeness, _, _)| *closeness >= CLOSE)
        .collect();
    close.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    close
        .into_iter()
        .map(|(_, _, item)| item)
        .take(most)
        .collect()
}

/// How much two names have in common, from nothing to 1.
fn closeness(wanted: &str, name: &str) -> f64 {
    let letters = wanted.chars().count().max(name.chars().count());
    let by_letters = edits(wanted, name, letters / 4)
        .map_or(0.0, |edits| 1.0 - edits as f64 / letters.max(1) as f64);
    by_letters.max(closeness_of_words(wanted, name))
}

/// How many of the words of two names are in both of them: half of it is told from all of them,
/// half from those of the shorter name, which may leave some out.
fn closeness_of_words(wanted: &str, name: &str) -> f64 {
    let (wanted, name) = (words(wanted), words(name));
    let shared: Vec<&str> = wanted
        .iter()
        .copied()
        .filter(|word| name.iter().any(|other| is_same_word(word, other)))
        .collect();
    let is_telling = |word: &&str| !WORDS_OF_ANY_METRIC.contains(word);
    if !shared.iter().any(is_telling) {
        return 0.0;
    }
    let shared = shared.len() as f64;
    let all = (wanted.len() + name.len()) as f64;
    let shorter = wanted.len().min(name.len()) as f64;
    shared / all + shared / (2.0 * shorter)
}

fn words(name: &str) -> Vec<&str> {
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect()
}

/// Whether two words are the same but for a typo or an ending: `request` and `requests`.
fn is_same_word(a: &str, b: &str) -> bool {
    a == b || edits(a, b, a.len().min(b.len()) / 4).is_some()
}

/// How many letters have to be added, left out or replaced to make `b` of `a`, unless they are
/// more than `most`.
fn edits(a: &str, b: &str, most: usize) -> Option<usize> {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > most {
        return None;
    }
    // How many it takes to make the first letters of `b` of none of `a`, then of one more each.
    let mut edits: Vec<usize> = (0..=b.len()).collect();
    for (place, letter) in a.iter().enumerate() {
        let mut without_both = place;
        let mut before = place + 1;
        edits[0] = before;
        for (other, edits) in b.iter().zip(&mut edits[1..]) {
            let replaced = without_both + usize::from(letter != other);
            without_both = *edits;
            before = replaced.min(without_both + 1).min(before + 1);
            *edits = before;
        }
        if edits.iter().all(|edits| *edits > most) {
            return None;
        }
    }
    edits.last().copied().filter(|edits| *edits <= most)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_are_counted_that_two_names_differ_by() {
        for (a, b, most, told) in [
            ("requests", "requests", 0, Some(0)),
            ("request", "requests", 1, Some(1)),
            ("reqeusts", "requests", 2, Some(2)),
            ("kitten", "sitting", 3, Some(3)),
            ("kitten", "sitting", 2, None),
            ("", "abc", 3, Some(3)),
            ("abc", "", 2, None),
            ("größe", "grösse", 2, Some(2)),
        ] {
            assert_eq!(edits(a, b, most), told, "{a} {b}");
            assert_eq!(edits(b, a, most), told, "{b} {a}");
        }
    }

    /// The names of `metrics` that `wanted` is asked about.
    fn suggested(wanted: &str, metrics: &[&str]) -> Vec<String> {
        closest(wanted, metrics, |name| name.to_string(), 3)
            .into_iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn a_name_that_was_mistyped_or_cut_short_is_found() {
        const METRICS: [&str; 14] = [
            "http_requests_total",
            "http_server_requests_total",
            "http_server_request_duration_seconds",
            "http_client_request_duration_seconds",
            "system_cpu_time_seconds_total",
            "system_memory_usage_bytes",
            "k8s_container_memory_usage_bytes",
            "k8s_pod_phase",
            "queue_size",
            "queue_messages_total",
            "errors_total",
            "process_open_fds",
            "up",
            "oneuptime_monitor_response_time",
        ];
        for (wanted, names) in [
            // A letter too few, two in the wrong order, one too many.
            (
                "http_request_total",
                &["http_requests_total", "http_server_requests_total"][..],
            ),
            ("queue_szie", &["queue_size"]),
            ("process_open_fdss", &["process_open_fds"]),
            ("errror_total", &["errors_total"]),
            // Words left out, and others in between or in another order.
            (
                "http_requests",
                &[
                    "http_requests_total",
                    "http_server_requests_total",
                    "http_client_request_duration_seconds",
                ],
            ),
            (
                "http_duration_seconds",
                &[
                    "http_client_request_duration_seconds",
                    "http_server_request_duration_seconds",
                ],
            ),
            (
                "monitor_response_time",
                &["oneuptime_monitor_response_time"],
            ),
            ("cpu", &["system_cpu_time_seconds_total"]),
            // As another exporter calls it.
            (
                "container_memory_usage_bytes",
                &[
                    "k8s_container_memory_usage_bytes",
                    "system_memory_usage_bytes",
                ],
            ),
            ("node_cpu_seconds_total", &["system_cpu_time_seconds_total"]),
            ("kube_pod_status_phase", &["k8s_pod_phase"]),
        ] {
            assert_eq!(suggested(wanted, &METRICS), names, "{wanted}");
        }
    }

    /// A query may be one name of a million letters, and a project has thousands of metrics.
    #[test]
    fn a_name_of_very_many_words_is_compared_with_none() {
        let names: Vec<String> = (0..5_000)
            .map(|place| format!("http_{place}_requests_total"))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(suggested(&"http_requests_".repeat(70_000), &names), [""; 0]);
        // The longest that are.
        let longest = format!("{}s", "x".repeat(LONGEST_NAME - 1));
        let with_typo = format!("y{}", &longest[1..]);
        assert_eq!(suggested(&longest, &[&with_typo]), [with_typo]);
    }

    #[test]
    fn a_name_of_something_else_is_not_suggested() {
        for (wanted, other) in [
            // The words they share tell nothing of what is counted.
            ("payments_total", "errors_total"),
            ("disk_usage_bytes", "sent_bytes"),
            // Short names are often a letter apart.
            ("up", "ups"),
            ("up", "cpu"),
            ("gc", "gpu"),
            // One word of many.
            ("http_errors", "http_requests_total"),
            ("checkout_failures", "checkout_cart_items_added_total"),
            ("", "errors_total"),
            ("___", "errors_total"),
        ] {
            assert_eq!(suggested(wanted, &[other]), [""; 0], "{wanted} {other}");
        }
    }
}
