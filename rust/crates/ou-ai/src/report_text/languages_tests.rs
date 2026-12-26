use super::*;

/// The Dashboard's table, and its languages.
const DASHBOARDS_WORDS: &str =
    include_str!("../../../../../packages/Common/Utils/AI/InvestigationReportLanguages.ts");
const DASHBOARDS_LANGUAGES: &str =
    include_str!("../../../../../packages/Common/Types/Dashboard/DashboardLanguage.ts");

/// What a piece of TypeScript says under each key: `Summary: "摘要"`, `Users: ["用户", "使用者"]`.
fn strings_by_key(source: &str) -> Vec<(String, Vec<&str>)> {
    let mut found: Vec<(String, Vec<&str>)> = Vec::new();
    // Every second piece is a string, and what stands before it may name its key.
    for (at, piece) in source.split('"').enumerate() {
        if at % 2 == 1 {
            if let Some((_, strings)) = found.last_mut() {
                strings.push(piece);
            }
        } else if let Some((before, _)) = piece.rsplit_once(':') {
            let key = before.rsplit([' ', '\n']).next().unwrap_or_default();
            found.push((key.to_string(), Vec::new()));
        }
    }
    found
}

#[test]
fn the_words_are_the_ones_the_dashboard_reads() {
    let (_, table) = DASHBOARDS_WORDS
        .split_once("export const INVESTIGATION_REPORT_LANGUAGES")
        .unwrap_or_default();
    let (table, _) = table.split_once("\n  ];").unwrap_or_default();
    let theirs: Vec<_> = table
        .split("code:")
        .filter_map(|language| language.split_once("otherWords:"))
        .map(|(words, others)| (strings_by_key(words), strings_by_key(others)))
        .collect();

    let none: OtherWords = &[];
    let ours: Vec<_> = std::iter::once((&ENGLISH, none))
        .chain(
            LANGUAGES
                .iter()
                .map(|language| (&language.words, language.other_words)),
        )
        .map(|(words, others)| {
            let words = Term::ALL.map(|term| (format!("{term:?}"), vec![words.of(term)]));
            let others: Vec<_> = others
                .iter()
                .map(|(term, words)| (format!("{term:?}"), words.to_vec()))
                .collect();
            (words.to_vec(), others)
        })
        .collect();
    assert_eq!(ours, theirs);
}

#[test]
fn the_languages_are_the_dashboards_in_its_order() {
    let theirs: Vec<String> = DASHBOARDS_LANGUAGES
        .split("code:")
        .map(strings_by_key)
        .filter_map(|language| match language.as_slice() {
            [(first, native), (second, english), ..]
                if first == "nativeName" && second == "englishName" =>
            {
                Some(format!("{}, {}", english[0], native[0]))
            }
            _ => None,
        })
        .collect();
    let ours: Vec<&str> = std::iter::once("English, English")
        .chain(LANGUAGES.iter().map(|language| language.name))
        .collect();
    assert_eq!(ours, theirs);
}

#[test]
fn every_word_is_a_short_label_that_means_one_thing_in_every_language() {
    for language in &LANGUAGES {
        for term in Term::ALL {
            for word in language.words_for(term) {
                let about = format!("{} {term:?} {word:?}", language.name);
                assert_eq!(translated_term(word), Some(term), "{about}");
                assert_eq!(word.trim(), word, "{about}");
                assert!(word.starts_with(char::is_alphabetic), "{about}");
                assert!(word.chars().count() <= 60, "{about}");
                // Nothing a table, emphasis or a colon would split.
                assert!(
                    !word.contains(|c| "|*_`#:：()（）[]\n\r".contains(c)),
                    "{about}"
                );
            }
        }
    }
}

#[test]
fn a_word_is_read_the_ways_a_model_writes_it() {
    for (word, term) in [
        ("摘要", Term::Summary),
        ("Zusammenfassung", Term::Summary),
        ("ZUSAMMENFASSUNG", Term::Summary),
        ("zusammenfassung", Term::Summary),
        ("RÉSUMÉ", Term::Summary),
        // An accent written as a character of its own.
        ("Re\u{301}sume\u{301}", Term::Summary),
        // Russian "ё" written as "е".
        ("Исключенные причины", Term::RuledOut),
        ("Исключённые причины", Term::RuledOut),
        // Persian writes a joiner inside a word; a model may write a space, or nothing.
        ("محتمل\u{200C}ترین علت ریشه\u{200C}ای", Term::RootCause),
        ("محتمل ترین علت ریشه ای", Term::RootCause),
        ("محتملترین علت ریشهای", Term::RootCause),
        // The Arabic and the Persian yeh and kaf are one letter here.
        ("كاربران", Term::Users),
        ("تأثير", Term::Impact),
        // Arabic with or without its vowel marks, a hamza or a stretch.
        ("السبب الجذري الأكثر احتمالًا", Term::RootCause),
        ("السبب الجذري الاكثر احتمالا", Term::RootCause),
        ("الملخّص", Term::Summary),
        ("الملـخص", Term::Summary),
        ("التاثير", Term::Impact),
        // Full-width letters are the plain ones.
        ("ＳＬＯｓ", Term::Slos),
        // Korean spaces its words as a writer likes.
        ("근본원인", Term::RootCause),
        ("가장 가능성 높은 근본원인", Term::RootCause),
        ("サービス", Term::Services),
        ("सेवाएँ", Term::Services),
        ("用户", Term::Users),
        ("使用者", Term::Users),
    ] {
        assert_eq!(translated_term(word), Some(term), "{word:?}");
    }
}

#[test]
fn any_other_text_is_no_word() {
    for text in [
        "结账服务因连接池耗尽而失败",
        "诊断",
        "",
        "   ",
        "\u{200C}",
        &"摘要".repeat(101),
        // English is read by the words of its own.
        "Summary",
        "Most likely root cause",
    ] {
        assert_eq!(translated_term(text), None, "{text:?}");
    }
}
