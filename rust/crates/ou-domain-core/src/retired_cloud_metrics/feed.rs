//! What a monitor's and an SLO's feed say of a move off a deprecated metric (Node's
//! `MoveMonitorsOffRetiredCloudMetrics.getFeedMarkdown` and
//! `MoveChartsAndSlosOffRetiredCloudMetrics.getSloFeedMarkdown`): first what changed for the
//! person who reads it, then each query moved and why, and each left as it is with what to
//! read instead. Every value is placed as text ([`FeedMarkdown::template`], Node's `mdText`),
//! in Node's words, which are English as the server words a team's own feed items.

use super::moves::{
    CosmosConnectionMode, RetiredCloudMetric, RetiredCloudMetricKept, RetiredCloudMetricKeptReason,
    RetiredCloudMetricMove, RetiredCloudMetricOutcome, PUBSUB_PUBLISH_OPERATIONS_SCALE,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_telemetry::inventory::js::js_number_to_string;

/// `mdText` of literals alone.
fn literal(text: &str) -> MarkdownText {
    FeedMarkdown::template(&[text], &[])
}

/// What to read instead, each as code, joined by "or".
fn replacements(names: &[String]) -> MarkdownText {
    let codes: Vec<MarkdownText> = names.iter().map(|name| FeedMarkdown::code(name)).collect();
    let items: Vec<MarkdownArg<'_>> = codes.iter().map(MarkdownArg::from).collect();
    FeedMarkdown::join(&items, " or ")
}

/// `describeMove`.
fn describe_move(moved: &RetiredCloudMetricMove) -> MarkdownText {
    let from = FeedMarkdown::code(&moved.from);
    let to = FeedMarkdown::code(&moved.to);
    if moved.metric == RetiredCloudMetric::PubSubPublishOperations {
        let scale = js_number_to_string(PUBSUB_PUBLISH_OPERATIONS_SCALE);
        let thresholds = if moved.thresholds.is_empty() {
            literal("")
        } else {
            let numbers: Vec<(String, String)> = moved
                .thresholds
                .iter()
                .map(|threshold| {
                    (
                        js_number_to_string(threshold.from),
                        js_number_to_string(threshold.to),
                    )
                })
                .collect();
            let each: Vec<MarkdownText> = numbers
                .iter()
                .map(|(from, to)| {
                    FeedMarkdown::template(
                        &["", " is now ", ""],
                        &[MarkdownArg::Text(from), MarkdownArg::Text(to)],
                    )
                })
                .collect();
            let items: Vec<MarkdownArg<'_>> = each.iter().map(MarkdownArg::from).collect();
            let joined = FeedMarkdown::join(&items, ", ");
            FeedMarkdown::template(
                &[
                    " Each threshold compared with it is ",
                    " times what it was (",
                    ").",
                ],
                &[MarkdownArg::Text(&scale), MarkdownArg::Markdown(&joined)],
            )
        };
        let formulas = if moved.formulas.is_empty() {
            literal("")
        } else {
            let codes: Vec<MarkdownText> = moved
                .formulas
                .iter()
                .map(|formula| FeedMarkdown::code(&formula.to))
                .collect();
            let items: Vec<MarkdownArg<'_>> = codes.iter().map(MarkdownArg::from).collect();
            let joined = FeedMarkdown::join(&items, ", ");
            FeedMarkdown::template(
                &[" A formula over it reads it divided by ", ": ", "."],
                &[MarkdownArg::Text(&scale), MarkdownArg::Markdown(&joined)],
            )
        };
        return FeedMarkdown::template(
            &[
                "Google deprecates ",
                ", a Pub/Sub topic's publish operations, which OneUptime read as a rate a second. This monitor now reads ",
                ", the messages the topic published, a minute at a time, so it fires when it did.",
                "",
                "",
            ],
            &[
                MarkdownArg::Markdown(&from),
                MarkdownArg::Markdown(&to),
                MarkdownArg::Markdown(&thresholds),
                MarkdownArg::Markdown(&formulas),
            ],
        );
    }
    let mode = if moved.connection_mode == Some(CosmosConnectionMode::Gateway) {
        "gateway mode"
    } else {
        "direct mode"
    };
    let also = match &moved.also_reported {
        Some(other) => {
            let other = FeedMarkdown::code(other);
            FeedMarkdown::template(
                &[
                    " The account reported ",
                    " too: its clients in the other mode are no longer read here, so add a criteria on it if they matter.",
                ],
                &[MarkdownArg::Markdown(&other)],
            )
        }
        None => literal(""),
    };
    FeedMarkdown::template(
        &[
            "Microsoft removes ",
            ", a Cosmos DB account's server-side latency, from Azure Monitor. This monitor now reads ",
            ", the latency of the account's requests in ",
            ", which it reports. Its thresholds are as they were: both are in milliseconds.",
            "",
        ],
        &[
            MarkdownArg::Markdown(&from),
            MarkdownArg::Markdown(&to),
            MarkdownArg::Text(mode),
            MarkdownArg::Markdown(&also),
        ],
    )
}

/// `whyKept`.
const fn why_kept(reason: RetiredCloudMetricKeptReason) -> &'static str {
    match reason {
        RetiredCloudMetricKeptReason::ResponseCode => "it reads publishes by their response code, which what replaces it does not have: it counts the messages published",
        RetiredCloudMetricKeptReason::PointCount => "it counts the metric's points, which a rate a second and a count a minute do not share",
        RetiredCloudMetricKeptReason::ThresholdUnit => "a threshold on it is in a unit of its own, which OneUptime cannot convert from a rate a second to a count a minute",
        RetiredCloudMetricKeptReason::Formula => "a formula over it could not be read to divide it by 60",
        RetiredCloudMetricKeptReason::ConnectionModeUnknown => "the account reported neither latency in the last 30 days, so OneUptime cannot tell whether its clients connect in direct or gateway mode",
    }
}

/// `describeKept`.
fn describe_kept(kept: &RetiredCloudMetricKept) -> MarkdownText {
    let name = FeedMarkdown::code(&kept.metric_name);
    let instead = replacements(&kept.replacements);
    let why = why_kept(kept.reason);
    let literals: [&str; 4] = if kept.reason == RetiredCloudMetricKeptReason::ConnectionModeUnknown
    {
        [
            "",
            " is left as it is: ",
            ". OneUptime keeps reading it for this monitor, and moves the monitor to ",
            " once the account reports one of them.",
        ]
    } else {
        [
                "",
                " is left as it is: ",
                ". OneUptime keeps reading it for this monitor while its cloud publishes it: edit the monitor to read ",
                " instead.",
            ]
    };
    FeedMarkdown::template(
        &literals,
        &[
            MarkdownArg::Markdown(&name),
            MarkdownArg::Text(why),
            MarkdownArg::Markdown(&instead),
        ],
    )
}

/// What a monitor's feed says of a move (`getFeedMarkdown`). A review is asked for either way:
/// a monitor reads another metric now, or nothing new.
pub fn monitor_feed_markdown(outcome: &RetiredCloudMetricOutcome) -> MarkdownText {
    let lines: Vec<MarkdownText> = outcome
        .moved
        .iter()
        .map(describe_move)
        .chain(outcome.kept.iter().map(describe_kept))
        .collect();
    let heading = if outcome.kept.is_empty() {
        literal("📊 **This monitor now reads what replaces a metric its cloud deprecates.**")
    } else {
        literal("⚠️ **This monitor reads a metric its cloud deprecates.**")
    };
    let items: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::from).collect();
    let body = FeedMarkdown::join(&items, "\n\n");
    FeedMarkdown::template(
        &[
            "",
            "\n\n",
            "\n\nReview its criteria: its thresholds were set against the metric it read before.",
        ],
        &[
            MarkdownArg::Markdown(&heading),
            MarkdownArg::Markdown(&body),
        ],
    )
}

/// What an SLO's feed says (`getSloFeedMarkdown`): what changed, or why it stays and what to
/// count instead. None for an outcome of nothing.
pub fn slo_feed_markdown(outcome: &RetiredCloudMetricOutcome) -> Option<MarkdownText> {
    if let Some(moved) = outcome.moved.first() {
        let good_value = match moved.thresholds.first() {
            Some(threshold) => {
                let scale = js_number_to_string(PUBSUB_PUBLISH_OPERATIONS_SCALE);
                let from = js_number_to_string(threshold.from);
                let to = js_number_to_string(threshold.to);
                FeedMarkdown::template(
                    &[
                        " Its good value is ",
                        " times what it was (",
                        " is now ",
                        "): the publish operations were a rate a second, the messages published a count a minute.",
                    ],
                    &[
                        MarkdownArg::Text(&scale),
                        MarkdownArg::Text(&from),
                        MarkdownArg::Text(&to),
                    ],
                )
            }
            None => literal(""),
        };
        let from = FeedMarkdown::code(&moved.from);
        let to = FeedMarkdown::code(&moved.to);
        return Some(FeedMarkdown::template(
            &[
                "📊 **This SLO now counts what replaces a metric its cloud deprecates.**\n\n",
                " is now ",
                ".",
                " Review its settings.",
            ],
            &[
                MarkdownArg::Markdown(&from),
                MarkdownArg::Markdown(&to),
                MarkdownArg::Markdown(&good_value),
            ],
        ));
    }
    let kept = outcome.kept.first()?;
    let name = FeedMarkdown::code(&kept.metric_name);
    let instead = replacements(&kept.replacements);
    let why = if kept.reason == RetiredCloudMetricKeptReason::ResponseCode {
        "its filter names a response code, which what replaces it does not have"
    } else {
        "the account reported neither latency in the last 30 days, so OneUptime cannot tell whether its clients connect in direct or gateway mode"
    };
    Some(FeedMarkdown::template(
        &[
            "⚠️ **This SLO counts a metric its cloud deprecates.**\n\n",
            " is left as it is: ",
            ". Choose ",
            " instead in its settings.",
        ],
        &[
            MarkdownArg::Markdown(&name),
            MarkdownArg::Text(why),
            MarkdownArg::Markdown(&instead),
        ],
    ))
}

#[cfg(test)]
mod tests {
    use super::super::moves::{
        FormulaChange, ThresholdChange, PUBSUB_MESSAGES_PUBLISHED_METRIC,
        PUBSUB_PUBLISH_OPERATIONS_METRIC,
    };
    use super::*;

    fn pub_sub_move(
        thresholds: Vec<ThresholdChange>,
        formulas: Vec<FormulaChange>,
    ) -> RetiredCloudMetricMove {
        RetiredCloudMetricMove {
            metric: RetiredCloudMetric::PubSubPublishOperations,
            metric_variable: Some("a".to_string()),
            from: PUBSUB_PUBLISH_OPERATIONS_METRIC.to_string(),
            to: PUBSUB_MESSAGES_PUBLISHED_METRIC.to_string(),
            thresholds,
            formulas,
            connection_mode: None,
            also_reported: None,
        }
    }

    fn kept(
        metric: RetiredCloudMetric,
        name: &str,
        reason: RetiredCloudMetricKeptReason,
        replacements: &[&str],
    ) -> RetiredCloudMetricKept {
        RetiredCloudMetricKept {
            metric,
            metric_variable: Some("a".to_string()),
            metric_name: name.to_string(),
            reason,
            replacements: replacements.iter().map(ToString::to_string).collect(),
        }
    }

    #[test]
    fn a_pub_sub_monitor_moved_is_told_what_it_reads_now_and_its_thresholds() {
        let outcome = RetiredCloudMetricOutcome {
            moved: vec![pub_sub_move(
                vec![
                    ThresholdChange {
                        from: 5.0,
                        to: 300.0,
                    },
                    ThresholdChange {
                        from: 5.0,
                        to: 300.0,
                    },
                ],
                vec![],
            )],
            kept: vec![],
        };
        assert_eq!(
            monitor_feed_markdown(&outcome).as_str(),
            [
                "📊 **This monitor now reads what replaces a metric its cloud deprecates.**",
                "",
                "Google deprecates `pubsub.googleapis.com/topic/send_message_operation_count`, a Pub/Sub topic's publish operations, which OneUptime read as a rate a second. This monitor now reads `pubsub.googleapis.com/topic/message_sizes_count`, the messages the topic published, a minute at a time, so it fires when it did. Each threshold compared with it is 60 times what it was (5 is now 300, 5 is now 300).",
                "",
                "Review its criteria: its thresholds were set against the metric it read before.",
            ]
            .join("\n")
        );
        let with_formula = RetiredCloudMetricOutcome {
            moved: vec![pub_sub_move(
                vec![],
                vec![FormulaChange {
                    alias: Some("f".to_string()),
                    from: "$a * 100".to_string(),
                    to: "($a / 60) * 100".to_string(),
                }],
            )],
            kept: vec![],
        };
        assert!(monitor_feed_markdown(&with_formula).as_str().contains(
            "so it fires when it did. A formula over it reads it divided by 60: `($a / 60) * 100`."
        ));
    }

    #[test]
    fn a_cosmos_db_monitor_moved_is_told_which_latency_it_reads_and_what_it_no_longer_reads() {
        let outcome = RetiredCloudMetricOutcome {
            moved: vec![RetiredCloudMetricMove {
                metric: RetiredCloudMetric::CosmosServerSideLatency,
                metric_variable: Some("latency".to_string()),
                from: "azure_serversidelatency_average".to_string(),
                to: "azure_serversidelatencydirect_average".to_string(),
                thresholds: vec![],
                formulas: vec![],
                connection_mode: Some(CosmosConnectionMode::Direct),
                also_reported: Some("azure_serversidelatencygateway_average".to_string()),
            }],
            kept: vec![],
        };
        let text = monitor_feed_markdown(&outcome).into_string();
        assert!(text.contains("Microsoft removes `azure_serversidelatency_average`, a Cosmos DB account's server-side latency, from Azure Monitor. This monitor now reads `azure_serversidelatencydirect_average`, the latency of the account's requests in direct mode, which it reports. Its thresholds are as they were: both are in milliseconds. The account reported `azure_serversidelatencygateway_average` too: its clients in the other mode are no longer read here, so add a criteria on it if they matter."), "{text}");
    }

    #[test]
    fn a_monitor_left_as_it_is_is_told_why_and_what_to_read_instead() {
        let outcome = RetiredCloudMetricOutcome {
            moved: vec![],
            kept: vec![kept(
                RetiredCloudMetric::CosmosServerSideLatency,
                "azure_serversidelatency_average",
                RetiredCloudMetricKeptReason::ConnectionModeUnknown,
                &[
                    "azure_serversidelatencydirect_average",
                    "azure_serversidelatencygateway_average",
                ],
            )],
        };
        assert_eq!(
            monitor_feed_markdown(&outcome).as_str(),
            [
                "⚠️ **This monitor reads a metric its cloud deprecates.**",
                "",
                "`azure_serversidelatency_average` is left as it is: the account reported neither latency in the last 30 days, so OneUptime cannot tell whether its clients connect in direct or gateway mode. OneUptime keeps reading it for this monitor, and moves the monitor to `azure_serversidelatencydirect_average` or `azure_serversidelatencygateway_average` once the account reports one of them.",
                "",
                "Review its criteria: its thresholds were set against the metric it read before.",
            ]
            .join("\n")
        );
        let say = |reason| {
            monitor_feed_markdown(&RetiredCloudMetricOutcome {
                moved: vec![],
                kept: vec![kept(
                    RetiredCloudMetric::PubSubPublishOperations,
                    PUBSUB_PUBLISH_OPERATIONS_METRIC,
                    reason,
                    &[PUBSUB_MESSAGES_PUBLISHED_METRIC],
                )],
            })
            .into_string()
        };
        assert!(say(RetiredCloudMetricKeptReason::ResponseCode).contains("it reads publishes by their response code, which what replaces it does not have: it counts the messages published."));
        assert!(say(RetiredCloudMetricKeptReason::PointCount).contains("it counts the metric's points, which a rate a second and a count a minute do not share."));
        assert!(say(RetiredCloudMetricKeptReason::ThresholdUnit)
            .contains("a threshold on it is in a unit of its own"));
        assert!(say(RetiredCloudMetricKeptReason::Formula)
            .contains("a formula over it could not be read to divide it by 60."));
        assert!(say(RetiredCloudMetricKeptReason::ResponseCode).contains("OneUptime keeps reading it for this monitor while its cloud publishes it: edit the monitor to read `pubsub.googleapis.com/topic/message_sizes_count` instead."));
        // It is still read for the monitor: never "no longer read".
        assert!(!say(RetiredCloudMetricKeptReason::PointCount).contains("no longer reads"));
    }

    #[test]
    fn an_slo_s_feed_says_what_changed_or_why_it_stays() {
        let moved = RetiredCloudMetricOutcome {
            moved: vec![pub_sub_move(
                vec![ThresholdChange {
                    from: 2.0,
                    to: 120.0,
                }],
                vec![],
            )],
            kept: vec![],
        };
        assert_eq!(
            slo_feed_markdown(&moved).map(MarkdownText::into_string),
            Some([
                "📊 **This SLO now counts what replaces a metric its cloud deprecates.**",
                "",
                "`pubsub.googleapis.com/topic/send_message_operation_count` is now `pubsub.googleapis.com/topic/message_sizes_count`. Its good value is 60 times what it was (2 is now 120): the publish operations were a rate a second, the messages published a count a minute. Review its settings.",
            ]
            .join("\n"))
        );
        let kept = RetiredCloudMetricOutcome {
            moved: vec![],
            kept: vec![kept(
                RetiredCloudMetric::PubSubPublishOperations,
                PUBSUB_PUBLISH_OPERATIONS_METRIC,
                RetiredCloudMetricKeptReason::ResponseCode,
                &[PUBSUB_MESSAGES_PUBLISHED_METRIC],
            )],
        };
        assert_eq!(
            slo_feed_markdown(&kept).map(MarkdownText::into_string),
            Some([
                "⚠️ **This SLO counts a metric its cloud deprecates.**",
                "",
                "`pubsub.googleapis.com/topic/send_message_operation_count` is left as it is: its filter names a response code, which what replaces it does not have. Choose `pubsub.googleapis.com/topic/message_sizes_count` instead in its settings.",
            ]
            .join("\n"))
        );
        assert_eq!(
            slo_feed_markdown(&RetiredCloudMetricOutcome::default()),
            None
        );
    }
}
