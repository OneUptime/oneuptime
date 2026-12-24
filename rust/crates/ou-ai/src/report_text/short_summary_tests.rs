use super::*;
use crate::report_text::languages::LANGUAGES;

const SUMMARY: &str =
    "The checkout API is returning 500s because its database connection pool is exhausted.";

const CHINESE_SUMMARY: &str =
    "结账服务因 payments-db 连接池耗尽而失败，很可能是 2026.09.14-2 版本把连接池上限改成了 10。";

#[test]
fn a_summary_loses_its_markdown_and_nothing_else() {
    for (written, plain) in [
        (SUMMARY, SUMMARY),
        (
            "## Summary\n- **The checkout API** fails because of a `pool` exhaustion in [service-a](https://example.com/a).",
            "The checkout API fails because of a pool exhaustion in service-a.",
        ),
        (
            "> _Latency_ tripled after the 14:02 deploy of the payments service.",
            "Latency tripled after the 14:02 deploy of the payments service.",
        ),
        (
            "The pool is exhausted.\n\n   Requests   queue\tand then time out.",
            "The pool is exhausted. Requests queue and then time out.",
        ),
        (
            "~~Latency~~ __throughput__ collapsed on the _checkout_ path at 14:02.",
            "Latency throughput collapsed on the checkout path at 14:02.",
        ),
        // Marks stand on marks.
        ("> ## The pool is exhausted and checkout fails.", "The pool is exhausted and checkout fails."),
        ("- - The checkout API fails, the pool is exhausted.", "The checkout API fails, the pool is exhausted."),
        ("### 1. The pool is exhausted and checkout fails.", "The pool is exhausted and checkout fails."),
        ("1) - The pool is exhausted and checkout fails.", "The pool is exhausted and checkout fails."),
        // What a person searches for, and "about".
        (
            "p99 for http_request_duration_seconds tripled on order_service.",
            "p99 for http_request_duration_seconds tripled on order_service.",
        ),
        (
            "Метрика время_ответа_checkout выросла втрое после релиза.",
            "Метрика время_ответа_checkout выросла втрое после релиза.",
        ),
        (
            "Latency rose to ~2s for ~40% of checkout requests.",
            "Latency rose to ~2s for ~40% of checkout requests.",
        ),
        // Brackets that open no link, a bare number and a date stay.
        ("The query [a] (b) of orders[0] times out.", "The query [a] (b) of orders[0] times out."),
        ("#6954 had the same cause: the pool was exhausted.", "#6954 had the same cause: the pool was exhausted."),
        (
            "14. Dezember: Der Checkout fällt wegen eines vollen Pools aus.",
            "14. Dezember: Der Checkout fällt wegen eines vollen Pools aus.",
        ),
        ("Checkout is on fire 🔥 — the pool is exhausted.", "Checkout is on fire 🔥 — the pool is exhausted."),
    ] {
        assert_eq!(flatten_summary(written).as_deref(), Some(plain), "{written}");
    }
}

#[test]
fn the_items_of_a_list_are_read_as_one_text() {
    assert_eq!(
        flatten_summary("1. The pool is exhausted.\n2. Checkout fails.\n3. Nothing else changed.")
            .as_deref(),
        Some("The pool is exhausted. Checkout fails. Nothing else changed.")
    );
}

#[test]
fn the_word_summary_in_front_is_left_out_in_every_language() {
    let mut words = vec!["Summary", "TL;DR", "tl;dr", "TLDR"];
    words.extend(
        LANGUAGES
            .iter()
            .flat_map(|language| language.words_for(Term::Summary)),
    );
    assert!(words.len() > 25, "{words:?}");
    for word in words {
        for text in [SUMMARY, CHINESE_SUMMARY] {
            for written in [
                format!("{word}: {text}"),
                format!("{word}：{text}"),
                format!("{word} — {text}"),
                format!("{word} - {text}"),
                format!("**{word}:** {text}"),
                format!("**{word}：** {text}"),
                format!("**{word}**：{text}"),
                format!("{word}:\n\n{text}"),
                format!("## {word}\n{text}"),
                format!("**{word}**\n{text}"),
                format!("**{word}：**\n{text}"),
                format!("> {word}\n\n{text}"),
                format!("### **{word}** ###\n- {text}"),
                format!("\n\nTL;DR: {word}: {text}"),
                format!("## Summary\n{word}：\nTL;DR： {text}"),
            ] {
                assert_eq!(
                    flatten_summary(&written).as_deref(),
                    Some(text),
                    "{written}"
                );
            }
        }
    }
    // The same words within a sentence are its own.
    for sentence in [
        "Summary reports from the checkout service stopped arriving at 14:02.",
        "The deploy summary: nothing changed in the checkout service.",
        "摘要显示结账服务因连接池耗尽而失败，需要回滚。",
        "Zusammenfassung der Lage: der Checkout fällt seit 14:02 aus.",
        "Сводка ошибок: checkout-api отвечает 500 с 14:02.",
        "概要としては、決済サービスが接続プールの枯渇で失敗しています。",
    ] {
        assert_eq!(flatten_summary(sentence).as_deref(), Some(sentence));
    }
}

#[test]
fn a_text_too_short_to_say_anything_is_no_summary() {
    for text in [
        "",
        "   \n\t  ",
        "N/A",
        "Unknown.",
        "No root cause",
        "Summary:",
        "未知。",
        "不明です。",
        "알 수 없음.",
        "Неизвестно.",
        "نامشخص است.",
        // Long, but not once it is cut.
        &format!("{}... {}", "a".repeat(18), "b".repeat(400)),
        &format!("Broken. {}{}", ". ".repeat(12), "c".repeat(400)),
    ] {
        assert_eq!(flatten_summary(text), None, "{text}");
    }
    // A finding of eleven characters, each as wide as two letters.
    for text in [
        "支付数据库连接池耗尽。",
        "決済DBの接続プールが枯渇。",
        "결제 DB 연결 풀 고갈.",
    ] {
        assert_eq!(flatten_summary(text).as_deref(), Some(text));
    }
}

#[test]
fn a_long_summary_is_cut_at_the_end_of_a_word() {
    let words: Vec<String> = (0..80).map(|at| format!("word{at}")).collect();
    let clause = "结账服务因连接池耗尽，";
    for (text, end) in [
        (words.join(" "), None),
        ("word ".repeat(200), Some("word")),
        ("x".repeat(1_000), Some("x")),
        // A clause ends without its comma.
        (clause.repeat(40), Some("耗尽")),
        // Wherever the last space is.
        (
            format!("checkout-api 调用的 payments-db 服务{}", clause.repeat(40)),
            None,
        ),
        // Korean parts its words by spaces.
        (
            "결제 서비스의 연결 풀이 고갈되었습니다. ".repeat(20),
            Some("풀이"),
        ),
        (format!("**{}**", "pool exhaustion ".repeat(60)), None),
        (format!("摘要：{}", "连接池耗尽。".repeat(200)), None),
        ("𠀀".repeat(400), Some("𠀀")),
        (format!("{}🔥{}", "a".repeat(318), "b".repeat(60)), None),
    ] {
        let summary = flatten_summary(&text).unwrap_or_default();
        let length = summary.chars().count();
        assert!(
            (MIN_SUMMARY_LENGTH..=MAX_SUMMARY_CHARS).contains(&length),
            "{length}: {summary}"
        );
        let cut = summary.strip_suffix('\u{2026}').unwrap_or_default();
        assert!(!cut.is_empty(), "{summary}");
        assert!(end.is_none_or(|end| cut.ends_with(end)), "{summary}");
        assert!(
            !cut.ends_with(|c: char| c.is_whitespace() || ".,，。".contains(c)),
            "{summary}"
        );
        assert!(length > 300, "{length}: {summary}");
    }
    let whole = "a".repeat(MAX_SUMMARY_CHARS);
    assert_eq!(flatten_summary(&whole), Some(whole.clone()));
}

#[test]
fn a_long_text_is_read_in_time_in_line_with_its_length() {
    let started = std::time::Instant::now();
    for unit in [
        "[",
        "[a](",
        "[a]",
        "_",
        "_a ",
        "a_",
        "__a",
        "> ",
        "- ",
        "1. ",
        "# ",
        "Summary: ",
        "摘要\n",
    ] {
        let _ = flatten_summary(&unit.repeat(200_000 / unit.len()));
    }
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}
