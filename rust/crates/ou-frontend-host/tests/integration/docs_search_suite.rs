//! The docs' search box (`src/docs/search.rs`), held to Node's tests of the search it ports
//! (`packages/App/Tests/FeatureSet/Docs`: DocsSearch.test.ts, over pages made by hand, and
//! DocsSearchRealDocs.test.ts, over the docs in this repository): each rule of its ranking on its
//! own, then, in every docs language, the questions readers ask, the other words they say, and
//! phrases from the middle of a page.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use ou_frontend_host::docs::ai_index::{DocsAiLanguageIndex, IN_PAGE_TITLE};
use ou_frontend_host::docs::ai_markdown::plain_text_of_docs;
use ou_frontend_host::docs::ai_reader::{tokenize_for_docs, DocsAiReader, GLOSSARY_PAGE};
use ou_frontend_host::docs::search::{
    is_phrase_of_the_docs, is_question, rank, read_query, snippet_of, DocsQueryWord,
};
use ou_frontend_host::docs::search_words::{
    docs_search_synonyms, fold_docs_search_word, is_docs_search_asking_word,
};
use ou_frontend_host::docs::{
    DocsContentStore, DocsEngine, DocsLocaleStrings, DocsNavGroup, DocsNavLink,
    DocsPlaceholderContext, DocsScreenManifest, DocsSearchAnswer, DocsSearchResult,
    SUPPORTED_DOCS_LANGUAGES,
};
use serde_json::{json, Value};
use tower::ServiceExt;

use super::docs_ai_reader_suite::{index_of, made_index, questions, strings, Made, TestResult};

/// What a released server's pages fill in.
static PLACEHOLDERS: LazyLock<DocsPlaceholderContext> = LazyLock::new(|| DocsPlaceholderContext {
    app_version: "18.7.0".to_string(),
    ip_whitelist: String::new(),
    cli_resource_commands: "| Command | Resource |\n| --- | --- |".to_string(),
    azure_stream_kept_metrics: String::new(),
    role_permissions_table: String::new(),
    granular_permissions_table: String::new(),
    scope_exempt_roles_table: String::new(),
    granular_permission_count: "900".to_string(),
    permission_group_count: "40".to_string(),
    role_permission_count: "30".to_string(),
});

fn search(index: &DocsAiLanguageIndex, query: &str) -> DocsSearchAnswer {
    rank(index, query, None, &PLACEHOLDERS)
}

fn urls(answer: &DocsSearchAnswer) -> Vec<&str> {
    let results = answer.results.iter();
    results.map(|result| result.url.as_str()).collect()
}

/// The address of the first result, or nothing.
fn first(index: &DocsAiLanguageIndex, query: &str) -> String {
    let results = search(index, query).results.into_iter();
    results.map(|result| result.url).next().unwrap_or_default()
}

/// The pages a search found, each once, in the order found.
fn pages(index: &DocsAiLanguageIndex, query: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for result in search(index, query).results {
        let page = result.url.split('#').next().unwrap_or_default().to_string();
        if !found.contains(&page) {
            found.push(page);
        }
    }
    found
}

fn sorted(mut words: Vec<String>) -> Vec<String> {
    words.sort();
    words
}

/// The words a search looks for, as typed.
fn typed(index: &DocsAiLanguageIndex, query: &str) -> Vec<String> {
    let words = read_query(index, query).into_iter();
    words.map(|word| word.typed).collect()
}

/// The docs words the first word of a search is found by, each with how much it counts.
fn ways(index: &DocsAiLanguageIndex, query: &str) -> Vec<(String, f64)> {
    let word = read_query(index, query).into_iter().next();
    let ways = word.map(|word| word.alternatives).unwrap_or_default();
    ways.into_iter()
        .map(|way| (way.terms.join(" "), way.weight))
        .collect()
}

fn terms(index: &DocsAiLanguageIndex, query: &str) -> Vec<String> {
    let ways = ways(index, query).into_iter();
    ways.map(|(terms, _)| terms).collect()
}

/// Pages whose every word is known, so that each rule shows on its own.
fn docs() -> DocsAiLanguageIndex {
    let made = [
        Made {
            page: "monitor/website-monitor",
            title: "Website Monitor",
            group: "Monitor",
            summary: "A website monitor checks that a website answers.",
            sections: vec![
                (
                    "SSL certificates",
                    "The monitor reads the certificate and warns before it expires.",
                ),
                (
                    "Criteria",
                    "Criteria decide when the site counts as down and an incident opens.",
                ),
            ],
            ..Made::default()
        },
        Made {
            page: "introduction/quickstart",
            title: "Quickstart",
            group: "Introduction",
            summary: "From a new account to a working setup.",
            is_guide: true,
            sections: vec![(
                "Publish a status page",
                "Create the status page, and add your monitor to it.",
            )],
            ..Made::default()
        },
        Made {
            page: "basics/status-pages",
            title: "Status Pages",
            group: "Status Pages",
            summary: "A status page tells customers what is happening.",
            sections: vec![(
                "Publish a status page",
                "Create the status page, and add your monitor to it.",
            )],
            ..Made::default()
        },
        Made {
            page: "on-call/escalation-rules",
            title: "Escalation Rules",
            group: "On Call",
            summary: "An on-call policy pages people in levels.",
            sections: vec![(
                "Adding an escalation rule",
                "Each escalation rule pages people, then waits for an answer.",
            )],
            ..Made::default()
        },
        Made {
            page: "on-call/index",
            title: "On-Call Overview",
            group: "On Call",
            summary: "On-call is how a person gets onto a problem at any hour.",
            sections: vec![(
                "Set up on-call",
                "Create an on-call policy and an on-call schedule.",
            )],
            ..Made::default()
        },
        Made {
            page: "telemetry/kubernetes-agent",
            title: "Kubernetes Agent",
            group: "Infrastructure Agents",
            summary: "The Kubernetes agent is a Helm chart for your cluster.",
            sections: vec![
                (
                    "Install the agent",
                    "Install the Kubernetes agent with Helm, then watch the installation finish.",
                ),
                (
                    "Kubernetes events",
                    "The Kubernetes agent sends the cluster's events.",
                ),
            ],
            ..Made::default()
        },
        Made {
            page: "runbooks/authoring",
            title: "Authoring a Runbook",
            group: "Runbooks",
            summary: "A runbook is steps your team can run.",
            sections: vec![("kubectl", "Run kubectl commands against a cluster.")],
            ..Made::default()
        },
        Made {
            page: "introduction/your-account",
            title: "Your Account",
            group: "Introduction",
            summary: "Your account is how OneUptime knows you.",
            sections: vec![(
                "Turn on two-factor authentication",
                "Two-factor authentication asks for a code from an app.",
            )],
            ..Made::default()
        },
        Made {
            page: "incidents/index",
            title: "Incidents Overview",
            group: "Incidents",
            summary: "An incident is the record your team works from.",
            sections: vec![(
                "Declare an incident",
                "Declare an incident when something breaks.",
            )],
            ..Made::default()
        },
        Made {
            page: "notifications/notification-settings",
            title: "Notification Settings",
            group: "Notifications",
            summary: "Notification settings decide which updates reach you.",
            sections: vec![
                ("Email notification", "An email notification."),
                ("SMS notification", "An SMS notification."),
                ("Push notification", "A push notification."),
                ("Call notification", "A call notification."),
                ("Slack notification", "A Slack notification."),
            ],
            ..Made::default()
        },
        // Says a phrase's words over and over, but never as the phrase.
        Made {
            page: "monitor/api-monitor",
            title: "API Monitor",
            group: "Monitor",
            summary: "An API monitor calls an endpoint.",
            sections: vec![(
                "Status codes",
                "Site down. Site down. Site down. Counts as counts as counts as.",
            )],
            ..Made::default()
        },
        // Pages that mention Kubernetes in passing: it is a word many pages use.
        Made {
            page: "telemetry/hosts",
            title: "Hosts",
            summary: "Add hosts, Docker machines and Kubernetes nodes.",
            ..Made::default()
        },
        Made {
            page: "monitor/docker-monitor",
            title: "Docker Monitor",
            summary: "Docker and Kubernetes containers.",
            ..Made::default()
        },
        Made {
            page: "telemetry/openshift",
            title: "OpenShift",
            summary: "OpenShift is Kubernetes for the enterprise.",
            ..Made::default()
        },
        Made {
            page: "probe/custom-probe",
            title: "Custom Probes",
            summary: "Probes run on Kubernetes or on a virtual machine.",
            ..Made::default()
        },
        Made {
            page: GLOSSARY_PAGE,
            title: "Glossary",
            group: "Introduction",
            summary: "Every word OneUptime uses.",
            sections: vec![("Service", "An application or microservice you run.")],
            other_names: vec![(
                "Service Catalog (Service)",
                "service",
                "An application or microservice you run.",
            )],
            ..Made::default()
        },
    ];
    made_index(&made, "en")
}

// ============================================================================
// The docs' word for what was typed (DocsSearch.test.ts, "docs search finds the docs' word")
// ============================================================================

#[test]
fn a_mistyped_word_is_the_docs_word_it_is_nearest() {
    let index = docs();
    let answer = search(&index, "escalaton ");
    assert_eq!(
        urls(&answer).first(),
        Some(&"/docs/en/on-call/escalation-rules")
    );
    assert!(answer.words.contains(&"escalation".to_string()));
    // Two wrong letters, in a word long enough to have them; three letters forgive none: "smz" is
    // not "sms".
    assert_eq!(
        first(&index, "esclaton "),
        "/docs/en/on-call/escalation-rules"
    );
    assert_eq!(search(&index, "smz ").results, vec![]);
    // Only a word no page holds is read as one near it: "rule" is the word itself, by its stem.
    assert_eq!(ways(&index, "rule "), vec![("rul".to_string(), 1.0)]);
    assert!(!ways(&index, "escalaton ").is_empty());
}

#[test]
fn the_start_of_a_word_is_the_most_used_word_it_starts() {
    // kubectl is the rarer word, so it weighs more; Kubernetes is on five pages, so it is what
    // "kube" means.
    let index = docs();
    let answer = search(&index, "kube");
    let found = urls(&answer);
    let place = |url: &str| found.iter().position(|address| *address == url);
    assert_eq!(place("/docs/en/telemetry/kubernetes-agent"), Some(0));
    assert!(
        place("/docs/en/runbooks/authoring#kubectl").is_some(),
        "{found:?}"
    );

    // The last word is found by its start only while it is being typed, and for less than itself.
    assert_eq!(terms(&index, "install "), strings(&["install"]));
    let typing: HashMap<String, f64> = ways(&index, "install").into_iter().collect();
    assert_eq!(typing.get("install"), Some(&1.0));
    assert!(typing
        .get("installation")
        .is_some_and(|weight| *weight < 1.0));
}

#[test]
fn a_reader_s_other_word_is_the_docs_word() {
    let index = docs();
    for result in search(&index, "pager").results.iter().take(2) {
        assert!(result.url.contains("on-call"), "{}", result.url);
    }
    assert!(first(&index, "outage").starts_with("/docs/en/incidents/index"));
    assert_eq!(
        first(&index, "2fa"),
        "/docs/en/introduction/your-account#turn-on-two-factor-authentication"
    );
    // A Glossary term's other name opens the term.
    let service = search(&index, "service catalog");
    let result = service.results.first();
    assert_eq!(
        result.map(|result| (
            result.title.as_str(),
            result.url.as_str(),
            result.is_section
        )),
        Some((
            "Service Catalog (Service)",
            "/docs/en/introduction/glossary#service",
            true
        ))
    );
}

#[test]
fn a_hyphenated_word_is_found_whole_or_written_apart() {
    let index = docs();
    let found = ways(&index, "on-call ");
    assert_eq!(terms(&index, "on-call "), strings(&["oncall", "call"]));
    assert_eq!(found.first().map(|(_, weight)| *weight), Some(1.0));
    assert!(found.last().is_some_and(|(_, weight)| *weight < 1.0));
    assert!(first(&index, "oncall ").contains("on-call"));
    assert_eq!(
        first(&index, "two factor "),
        "/docs/en/introduction/your-account#turn-on-two-factor-authentication"
    );
}

// ============================================================================
// Reading what was typed ("reading what was typed", and "in every docs language")
// ============================================================================

#[test]
fn a_word_nothing_is_like_and_a_word_every_question_has_are_set_aside() {
    let index = docs();
    assert_eq!(typed(&index, "website zzqxv "), strings(&["website"]));
    assert_eq!(
        first(&index, "website zzqxv "),
        "/docs/en/monitor/website-monitor"
    );
    assert_eq!(read_query(&index, "how do I "), vec![]);
    let nothing = search(&index, "how do I");
    assert_eq!(nothing.query, "how do I");
    assert!(nothing.results.is_empty() && nothing.words.is_empty());
}

/// German pages as the German docs write them: the reader is "Sie", so "ich" and "meine" are on the
/// page named with them, not on the page a question with them asks about (#7874).
fn german_pages(language: &str) -> DocsAiLanguageIndex {
    let made = [
        Made {
            page: "monitor/website-monitor",
            title: "Website-Überwachung",
            summary: "Überwachen Sie Ihre Website, und eine Warnung kommt, wenn sie ausfällt.",
            ..Made::default()
        },
        Made {
            page: "notifications/on-call-rules",
            title: "Wie ich erreichbar bin",
            summary: "Wie ich erreichbar bin, wenn meine Bereitschaft beginnt.",
            ..Made::default()
        },
    ];
    made_index(&made, language)
}

#[test]
fn the_words_a_question_is_phrased_with_are_not_looked_for_in_its_language() {
    let german = german_pages("de");
    let question = "Wie überwache ich meine Website?";
    assert_eq!(typed(&german, question), strings(&["überwache", "website"]));
    assert_eq!(first(&german, question), "/docs/de/monitor/website-monitor");
    // A page named with them is found by the rest of its name.
    let named = "Wie ich erreichbar bin";
    assert_eq!(typed(&german, named), strings(&["erreichbar"]));
    assert_eq!(
        first(&german, named),
        "/docs/de/notifications/on-call-rules"
    );
    // In English, German's question words are words.
    assert_eq!(
        typed(&german_pages("en"), named),
        strings(&["wie", "ich", "erreichbar", "bin"])
    );

    // Typed with nothing else they are read, by the start of the one being typed too: "ein" while
    // "Einstellungen" is typed.
    assert_eq!(typed(&german, "ein"), strings(&["ein"]));
    assert!(!search(&german, "ein").results.is_empty());
    assert_eq!(typed(&german, "Wie ich "), strings(&["wie", "ich"]));
    assert_eq!(
        first(&german, "Wie ich "),
        "/docs/de/notifications/on-call-rules"
    );
    // "Website" has a space after it: it is not the word being typed.
    assert_eq!(terms(&german, "Website ich"), strings(&["websit"]));
}

#[test]
fn chinese_and_japanese_are_read_in_pairs_of_characters() {
    let made = [
        Made {
            page: "status-pages/index",
            title: "ステータスページ",
            summary: "ステータスページで顧客に知らせます。",
            ..Made::default()
        },
        Made {
            page: "on-call/index",
            title: "オンコール",
            summary: "オンコール担当者を呼び出します。",
            ..Made::default()
        },
    ];
    let japanese = made_index(&made, "ja");
    assert_eq!(
        typed(&japanese, "ステータス"),
        strings(&["ステ", "テー", "ータ", "タス"])
    );
    assert_eq!(
        first(&japanese, "ステータス"),
        "/docs/ja/status-pages/index"
    );
    // Japanese "pager" is オンコール.
    assert_eq!(first(&japanese, "pager"), "/docs/ja/on-call/index");

    let made = [
        Made {
            page: "monitor/website-monitor",
            title: "网站监控",
            summary: "网站监控检查网页是否响应。",
            ..Made::default()
        },
        Made {
            page: "notifications/on-call-rules",
            title: "如何联系我",
            summary: "通知规则决定在什么时候用什么方式联系您。",
            ..Made::default()
        },
    ];
    let chinese = made_index(&made, "zh-CN");
    let question = "如何监控我的网站？";
    // A question's own words are cut out of it; typed with nothing else, they are read.
    assert_eq!(typed(&chinese, question), strings(&["监控", "网站"]));
    assert_eq!(
        first(&chinese, question),
        "/docs/zh-CN/monitor/website-monitor"
    );
    assert_eq!(typed(&chinese, "如何"), strings(&["如何"]));
    assert_eq!(
        first(&chinese, "如何联系我"),
        "/docs/zh-CN/notifications/on-call-rules"
    );
}

#[test]
fn a_word_is_read_in_its_index_s_language() {
    // Norwegian "nettstedet" is the name's "Nettsted".
    let made = [
        Made {
            page: "monitor/website-monitor",
            title: "Nettsted-overvåking",
            summary: "En nettstedsmonitor sjekker at en nettside svarer.",
            ..Made::default()
        },
        Made {
            page: "guides/website-down",
            title: "Få beskjed når nettstedet ditt går ned",
            summary: "Følg guiden for å bli varslet.",
            ..Made::default()
        },
        Made {
            page: "status-pages/index",
            title: "Statussider",
            summary: "Fortell kundene hva som skjer.",
            ..Made::default()
        },
    ];
    let norwegian = made_index(&made, "no");
    let question = "Hvordan overvåker jeg nettstedet mitt? ";
    assert_eq!(
        typed(&norwegian, question),
        strings(&["overvåker", "nettstedet"])
    );
    assert_eq!(
        first(&norwegian, question),
        "/docs/no/monitor/website-monitor"
    );

    // Two typed words are found in the one word they make, in Swedish.
    let made = [
        Made {
            page: "monitor/website-monitor",
            title: "Webbplatsövervakning",
            summary: "En monitor kontrollerar att en webbsida svarar.",
            ..Made::default()
        },
        Made {
            page: "guides/website-down",
            title: "Få veta när din webbplats går ner",
            summary: "Följ guiden.",
            ..Made::default()
        },
        Made {
            page: "monitor/index",
            title: "Övervakning",
            summary: "Monitorer kontrollerar att saker fungerar.",
            ..Made::default()
        },
    ];
    let swedish = made_index(&made, "sv");
    assert_eq!(
        first(&swedish, "övervaka webbplats "),
        "/docs/sv/monitor/website-monitor"
    );
    assert!(terms(&swedish, "övervaka webbplats ").contains(&"webbplatsovervak".to_string()));

    // The page whose name was typed comes before one whose name says it and more: both Russian
    // names hold "профил", read without its ending.
    let made = [
        Made {
            page: "monitor/profiles-monitor",
            title: "Монитор профилей",
            summary: "Монитор профилей следит за профилями и профилем.",
            ..Made::default()
        },
        Made {
            page: "telemetry/profiles",
            title: "Профили",
            summary: "Профили показывают, где тратится время.",
            ..Made::default()
        },
    ];
    let russian = made_index(&made, "ru");
    assert_eq!(terms(&russian, "Профили "), strings(&["профил"]));
    assert_eq!(first(&russian, "Профили "), "/docs/ru/telemetry/profiles");
    assert_eq!(
        first(&russian, "Монитор профилей "),
        "/docs/ru/monitor/profiles-monitor"
    );
}

#[test]
fn a_phrase_a_section_says_is_read_whole_its_question_words_too() {
    let french = made_index(
        &[Made {
            page: "probe/custom-probe",
            title: "Sonde personnalisée",
            summary: "Une sonde dans votre réseau.",
            sections: vec![
                (
                    "Ce sur quoi la sonde écoute",
                    "Elle écoute sur le réseau de l'hôte ou si le conteneur le permet.",
                ),
                ("Le réseau de l'hôte", "Le réseau et l'hôte de la sonde."),
            ],
            ..Made::default()
        }],
        "fr",
    );
    let phrase = "le réseau de l'hôte ou si ";
    assert!(is_phrase_of_the_docs(&french, phrase));
    let words = typed(&french, phrase);
    for word in ["le", "de", "ou", "si"] {
        assert!(words.contains(&word.to_string()), "{word}: {words:?}");
    }
    assert_eq!(
        first(&french, phrase),
        "/docs/fr/probe/custom-probe#ce-sur-quoi-la-sonde-écoute"
    );
    // A question no section says is read without its question words.
    let question = "Comment écoute la sonde ?";
    assert!(!is_phrase_of_the_docs(&french, question));
    assert_eq!(typed(&french, question), strings(&["écoute", "sonde"]));
    // Fewer than three words are no phrase.
    assert!(!is_phrase_of_the_docs(&french, "le réseau"));
}

/// A Dutch verb's first part, written after it ("Hoe zet ik ... aan?"), is read joined to the verb
/// and never alone (#8698): as a word of its own, "aan" made the step "Tweestapsverificatie
/// inschakelen" hold one of the question's three words.
#[test]
fn a_dutch_verb_s_part_written_apart_is_not_looked_for_alone() {
    let made = [
        Made {
            page: "introduction/your-account",
            title: "Uw account",
            summary: "Uw profiel en hoe u veilig inlogt.",
            sections: vec![(
                "Tweestapsverificatie inschakelen",
                "Voeg eerst een tweede stap toe en zet hem daarna aan.",
            )],
            ..Made::default()
        },
        Made {
            page: "permissions/inviting-people",
            title: "Mensen uitnodigen",
            summary: "Nodig een collega uit voor je project.",
            ..Made::default()
        },
    ];
    let dutch = made_index(&made, "nl");
    let question = "Hoe zet ik tweestapsverificatie aan?";
    assert_eq!(
        typed(&dutch, question),
        strings(&["zet", "tweestapsverificatie"])
    );
    let step = "/docs/nl/introduction/your-account#tweestapsverificatie-inschakelen";
    assert!(urls(&search(&dutch, question)).contains(&step));
    // "nodig" is found in "uitnodig" (uitnodigen).
    let invite = "Hoe nodig ik een collega uit? ";
    assert_eq!(typed(&dutch, invite), strings(&["nodig", "collega"]));
    assert!(terms(&dutch, invite).contains(&"uitnodig".to_string()));
    // Typed alone, it is a word.
    assert_eq!(typed(&dutch, "uit"), strings(&["uit"]));
}

// ============================================================================
// The order of the results ("ranking")
// ============================================================================

#[test]
fn every_word_typed_is_in_every_result_or_else_most_of_them_are() {
    let index = docs();
    // Four other pages say Kubernetes; only the agent's page says Helm too.
    let agent = "/docs/en/telemetry/kubernetes-agent";
    let helm = search(&index, "kubernetes helm ");
    assert!(!helm.results.is_empty());
    assert!(
        urls(&helm).iter().all(|url| url.starts_with(agent)),
        "{:?}",
        urls(&helm)
    );
    // Nothing holds both of these: the pages with one of them are offered.
    let either = search(&index, "escalation kubernetes ");
    for page in ["/docs/en/on-call/escalation-rules", agent] {
        assert!(urls(&either).contains(&page), "{page}: {:?}", urls(&either));
    }
    // A page named for the words goes above a page that only says them.
    assert_eq!(
        first(&index, "escalation rules "),
        "/docs/en/on-call/escalation-rules"
    );
}

#[test]
fn a_phrase_opens_the_section_that_says_it_word_for_word() {
    // The API Monitor's Status codes says every one of these words more often, never in this order.
    let index = docs();
    let section = "/docs/en/monitor/website-monitor#criteria";
    assert_eq!(first(&index, "when the site counts as down "), section);
    // As it is being typed, its last word half done.
    assert_eq!(first(&index, "when the site counts as do"), section);
}

#[test]
fn a_guide_goes_first_a_page_offers_three_results_and_a_limit_is_kept() {
    let index = docs();
    let publish = search(&index, "publish a status page ");
    let found = urls(&publish);
    let place = |url: &str| found.iter().position(|address| *address == url);
    let guide = place("/docs/en/introduction/quickstart#publish-a-status-page");
    let reference = place("/docs/en/basics/status-pages#publish-a-status-page");
    assert!(guide.is_some() && reference.is_some() && guide < reference);
    assert!(publish
        .results
        .first()
        .is_some_and(|result| result.is_guide));

    let notifications = search(&index, "notification ");
    let of_one_page = urls(&notifications)
        .iter()
        .filter(|url| url.starts_with("/docs/en/notifications/notification-settings"))
        .count();
    assert_eq!(of_one_page, 3);

    let limited = |query: &str, limit| rank(&index, query, Some(limit), &PLACEHOLDERS);
    assert_eq!(limited("notification monitor", 1).results.len(), 1);
    assert_eq!(limited("notification monitor", 0).results.len(), 1);
    assert!(limited("a", 1000).results.len() <= 30);
    // What was typed is read up to its hundredth character.
    let long = search(&index, &format!("{} monitor", "x".repeat(150)));
    assert_eq!(long.query, "x".repeat(100));
    assert!(long.results.is_empty());
}

// ============================================================================
// Questions, whose verb the page that answers them often never says (#8334, #8698)
// ============================================================================

/// Website Monitor's page says "мониторинг" and "сайт", never "отслеживать" (track), which two other
/// pages say in passing.
fn russian() -> DocsAiLanguageIndex {
    let made = [
        Made {
            page: "monitor/website-monitor",
            title: "Мониторинг веб-сайта",
            summary: "Монитор веб-сайта проверяет, что сайт отвечает.",
            ..Made::default()
        },
        Made {
            page: "introduction/getting-started",
            title: "Начало работы",
            summary: "С чего начать в первый же день.",
            sections: vec![("Первые шаги", "Начните отслеживать сайт и сервер.")],
            ..Made::default()
        },
        Made {
            page: "monitor/create-monitor",
            title: "Создание монитора",
            summary: "Монитор проверяет то, что вам важно.",
            sections: vec![(
                "Что проверить",
                "Монитор помогает отслеживать сайт, сервер или API.",
            )],
            ..Made::default()
        },
        Made {
            page: "telemetry/exceptions",
            title: "Исключения",
            summary: "Исключения в коде видны рядом с логами.",
            ..Made::default()
        },
    ];
    made_index(&made, "ru")
}

/// The on-call schedules are named for "programación" and "guardia", not for "configurar".
fn spanish() -> DocsAiLanguageIndex {
    let made = [
        Made {
            page: "on-call/schedules",
            title: "Programaciones de guardia",
            summary: "Una programación de guardia dice quién está de guardia y cuándo.",
            ..Made::default()
        },
        Made {
            page: "introduction/getting-started",
            title: "Primeros pasos",
            summary: "Configure la guardia: una política, una programación y quién responde.",
            ..Made::default()
        },
        Made {
            page: "incidents/settings",
            title: "Ajustes de incidentes",
            summary: "Configurar la guardia de un incidente según su programación.",
            ..Made::default()
        },
        Made {
            page: "monitor/website-monitor",
            title: "Monitor de sitio web",
            summary: "Un monitor comprueba que un sitio web responde.",
            ..Made::default()
        },
    ];
    made_index(&made, "es")
}

/// "设置" (set up) is on every page but the one named for on-call schedules.
fn chinese() -> DocsAiLanguageIndex {
    let made = [
        Made {
            page: "on-call/schedules",
            title: "值班排班",
            summary: "值班排班决定谁在什么时候值班。",
            ..Made::default()
        },
        Made {
            page: "on-call/index",
            title: "值班概览",
            summary: "设置值班：先设置策略，再设置排班。",
            ..Made::default()
        },
        Made {
            page: "introduction/quickstart",
            title: "快速开始",
            summary: "设置监视器，设置值班，设置排班。",
            ..Made::default()
        },
    ];
    made_index(&made, "zh-CN")
}

#[test]
fn a_question_has_a_question_mark_or_a_word_its_language_asks_with() {
    let (english, russian, spanish, chinese) = (docs(), russian(), spanish(), chinese());
    let german = german_pages("de");
    for (index, question) in [
        // A question mark wherever it stands, and Spanish's opening one.
        (&russian, "Как отслеживать мой сайт?"),
        (&russian, "отслеживать сайт?"),
        (&spanish, "¿configurar guardia"),
        (&chinese, "设置值班排班？"),
        // A word it asks with.
        (&russian, "как отслеживать сайт"),
        (&russian, "отслеживать мой сайт"),
        (&german, "Wie überwache ich meine Website"),
        (&english, "how do I install the agent"),
        // Written without spaces: wherever it stands.
        (&chinese, "如何设置值班排班"),
    ] {
        assert!(is_question(index, question), "{question}");
    }
    for (index, keywords) in [
        // Keywords, articles and prepositions too.
        (&russian, "отслеживать сайт"),
        (&german, "Website überwachen"),
        (&english, "kubernetes helm"),
        (&english, "create a monitor for the site"),
        (&english, "disk i/o latency"),
        (&chinese, "设置值班排班"),
        // Another language's question words are words.
        (&english, "Wie ich erreichbar bin"),
        // The docs' own words, "when" and all.
        (&english, "when the site counts as down "),
    ] {
        assert!(!is_question(index, keywords), "{keywords}");
    }

    // A whole word asks, in the index's language only, its accents typed or not.
    for (word, language) in [
        ("Wie", "de"),
        ("Cómo", "es"),
        ("como", "es"),
        ("comment", "fr"),
        ("ウェブサイトを監視するにはどうすればいいですか", "ja"),
    ] {
        assert!(is_docs_search_asking_word(word, language), "{word}");
    }
    for (word, language) in [
        ("commentaire", "fr"),
        ("监控网站", "zh-CN"),
        ("wie", "en"),
        ("how", "de"),
        ("the", "en"),
        ("que", "es"),
    ] {
        assert!(!is_docs_search_asking_word(word, language), "{word}");
    }
}

#[test]
fn a_question_finds_the_page_named_for_what_it_asks_about() {
    let index = russian();
    let question = "Как отслеживать мой сайт?";
    assert_eq!(typed(&index, question), strings(&["отслеживать", "сайт"]));
    // The pages that hold every word come after it.
    assert_eq!(
        pages(&index, question),
        strings(&[
            "/docs/ru/monitor/website-monitor",
            "/docs/ru/introduction/getting-started",
            "/docs/ru/monitor/create-monitor",
        ])
    );
    // Without its question mark, "как" and "мой" ask it.
    assert_eq!(
        first(&index, "как отслеживать мой сайт "),
        "/docs/ru/monitor/website-monitor"
    );
    assert_eq!(
        first(&spanish(), "¿Cómo configuro una programación de guardia?"),
        "/docs/es/on-call/schedules"
    );
    assert_eq!(
        first(&chinese(), "如何设置值班排班？"),
        "/docs/zh-CN/on-call/schedules"
    );
    // "Исключения" is the name of one word in three: offered to nobody.
    assert!(!pages(&index, "Как отслеживать сайт и исключения?")
        .contains(&"/docs/ru/telemetry/exceptions".to_string()));
    // A question of one word holds it or nothing.
    let one_word = search(&index, "Как отслеживать?").results;
    assert_eq!(one_word, search(&index, "отслеживать").results);
    assert_eq!(
        sorted(pages(&index, "Как отслеживать?")),
        strings(&[
            "/docs/ru/introduction/getting-started",
            "/docs/ru/monitor/create-monitor"
        ])
    );
}

#[test]
fn keywords_still_need_every_word_typed() {
    let both = strings(&[
        "/docs/ru/introduction/getting-started",
        "/docs/ru/monitor/create-monitor",
    ]);
    assert_eq!(sorted(pages(&russian(), "отслеживать сайт ")), both);
    assert!(!pages(&spanish(), "configurar programación guardia ")
        .contains(&"/docs/es/on-call/schedules".to_string()));
    // No page says "班计" and "设置" both: the pages with most of the pairs.
    assert_eq!(
        sorted(pages(&chinese(), "设置值班排班")),
        strings(&[
            "/docs/zh-CN/introduction/quickstart",
            "/docs/zh-CN/on-call/index",
            "/docs/zh-CN/on-call/schedules",
        ])
    );
}

#[test]
fn a_question_lifts_a_page_by_its_name_never_by_what_it_says_in_passing() {
    let made = [
        Made {
            page: "monitor/website-monitor",
            title: "Website Monitor",
            summary: "Checks that a website answers.",
            ..Made::default()
        },
        Made {
            page: "guides/website-down",
            title: "Know When Your Site Is Down",
            summary: "Track the website and get told when it is down.",
            ..Made::default()
        },
        Made {
            page: "telemetry/logs",
            title: "Logs",
            summary: "Logs from the website, the server and the browser.",
            sections: vec![("Browser logs", "Logs from a website's visitors.")],
            ..Made::default()
        },
    ];
    let index = made_index(&made, "en");
    assert_eq!(
        sorted(pages(&index, "How do I track my website?")),
        strings(&[
            "/docs/en/guides/website-down",
            "/docs/en/monitor/website-monitor"
        ])
    );
    assert_eq!(
        pages(&index, "track website "),
        strings(&["/docs/en/guides/website-down"])
    );
}

/// Two-factor authentication is a step of Your Account, "Slå på tofaktorautentisering"; a question
/// asks for it with "slår", which the heading's "slå" is not.
fn norwegian_account_pages() -> Vec<Made<'static>> {
    vec![
        Made {
            page: "introduction/your-account",
            title: "Kontoen din",
            summary: "Profilen din, og hvordan du logger inn trygt.",
            sections: vec![
                (
                    "Slå på tofaktorautentisering",
                    "Legg først til et andre steg, og slå det deretter på.",
                ),
                ("Endre passordet ditt", "Velg et nytt passord for kontoen."),
            ],
            ..Made::default()
        },
        Made {
            page: "mobile-desktop-apps/android-installation",
            title: "Installasjon på Android",
            summary: "Last ned appen og logg inn.",
            sections: vec![(
                "Logg inn i appen",
                "Slår du på tofaktorautentisering, ber appen om en kode.",
            )],
            ..Made::default()
        },
        Made {
            page: "self-hosted/enterprise",
            title: "Enterprise",
            summary: "En administrator som slår den på, kan kreve tofaktorautentisering.",
            ..Made::default()
        },
    ]
}

#[test]
fn a_question_finds_the_section_whose_heading_names_what_it_asks() {
    let index = made_index(&norwegian_account_pages(), "no");
    let step = "/docs/no/introduction/your-account#slå-på-tofaktorautentisering";
    let sign_in = "/docs/no/mobile-desktop-apps/android-installation#logg-inn-i-appen";
    let steps_in = |index: &DocsAiLanguageIndex, query: &str| -> Vec<String> {
        let results = search(index, query).results.into_iter();
        let account = "/docs/no/introduction/your-account#";
        results
            .map(|result| result.url)
            .filter(|url| url.starts_with(account))
            .collect()
    };
    let question = "Hvordan slår jeg på tofaktorautentisering?";
    assert_eq!(steps_in(&index, question), strings(&[step]));
    // Beside the results that hold every word.
    let answer = search(&index, question);
    for url in ["/docs/no/self-hosted/enterprise", sign_in] {
        assert!(urls(&answer).contains(&url), "{url}: {:?}", urls(&answer));
    }
    // Keywords need every word.
    assert!(steps_in(&index, "slår tofaktorautentisering ").is_empty());
    // A heading that holds one word in three is no answer.
    let in_the_app = "Hvordan slår jeg på tofaktorautentisering i appen?";
    assert!(steps_in(&index, in_the_app).is_empty());
    assert_eq!(first(&index, in_the_app), sign_in);

    // Where a page is named for the question, the page answers it.
    let mut made = norwegian_account_pages();
    made.push(Made {
        page: "security/two-factor",
        title: "Tofaktorautentisering",
        summary: "Et andre steg når du logger inn.",
        ..Made::default()
    });
    let with_page = made_index(&made, "no");
    assert!(pages(&with_page, question).contains(&"/docs/no/security/two-factor".to_string()));
    assert!(steps_in(&with_page, question).is_empty());
}

// ============================================================================
// A result ("a result", "snippetOf")
// ============================================================================

#[test]
fn a_result_says_where_it_is_and_opens_the_page_in_the_reader_s_language() -> TestResult {
    let index = docs();
    // The names the page's script and the Dashboard read.
    let section = search(&index, "ssl ");
    assert_eq!(
        section
            .results
            .first()
            .map(serde_json::to_value)
            .transpose()?,
        Some(json!({
            "title": "SSL certificates",
            "where": "Monitor › Website Monitor",
            "url": "/docs/en/monitor/website-monitor#ssl-certificates",
            "snippet": "The monitor reads the certificate and warns before it expires.",
            "isSection": true,
            "isGuide": false,
        }))
    );
    let page = search(&index, "website ");
    assert_eq!(
        page.results.first().map(serde_json::to_value).transpose()?,
        Some(json!({
            "title": "Website Monitor",
            "where": "Monitor",
            "url": "/docs/en/monitor/website-monitor",
            "snippet": "A website monitor checks that a website answers.",
            "isSection": false,
            "isGuide": false,
        }))
    );
    assert_eq!(
        first(&german_pages("de"), "website "),
        "/docs/de/monitor/website-monitor"
    );
    // The words to mark, as they are written there, longest first.
    let marked = search(&index, "certificat ");
    assert!(marked
        .results
        .first()
        .is_some_and(|result| result.snippet.contains("certificate")));
    assert_eq!(marked.words, strings(&["certificates", "certificate"]));
    Ok(())
}

#[test]
fn a_line_is_cut_at_words_around_the_first_word_found() {
    let text = "OneUptime checks your website from many probes around the world. \
                When a check fails, the monitor opens an incident and pages whoever is on call. \
                The incident shows on your status page if you want it there, and closes itself \
                when the check passes again.";
    let line = snippet_of(text, &["incident"], "en");
    assert!(
        line.text.starts_with('…') && line.text.ends_with('…'),
        "{line:?}"
    );
    assert!(line.text.contains("opens an incident"), "{line:?}");
    assert!(line.text.chars().count() <= 170, "{line:?}");
    assert_eq!(line.words, strings(&["incident"]));
    // Near the start, or with nothing found, it is the start.
    for term in ["oneuptim", "zzz"] {
        let line = snippet_of(text, &[term], "en");
        assert!(line.text.starts_with("OneUptime checks"), "{line:?}");
    }
    assert_eq!(snippet_of("Short.", &[], "en").text, "Short.");
    // A pair of Chinese or Japanese characters is marked as itself, and a letter of four bytes is
    // not cut in two.
    let japanese = "ステータスページで知らせます";
    assert_eq!(
        snippet_of(japanese, &["ペー"], "ja").words,
        strings(&["ペー"])
    );
    let emoji = "😀".repeat(400);
    assert!(snippet_of(&emoji, &["x"], "en").text.starts_with('😀'));
}

/// A section's text holds the names a page fills in for its server: a line says what the page says,
/// and leaves out a table a page fills in.
#[test]
fn a_line_says_what_the_page_fills_in() {
    let index = made_index(
        &[Made {
            page: "probe/custom-probe",
            title: "Custom Probes",
            sections: vec![
                (
                    "Run it",
                    "Run oneuptime/probe:{{PROBE_IMAGE_TAG}} on your host.",
                ),
                (
                    "Commands",
                    "Every subcommand: {{CLI_RESOURCE_COMMANDS}} and its flags.",
                ),
                (
                    "Values",
                    "A subject reads {{incidentTitle}} from the incident.",
                ),
            ],
            ..Made::default()
        }],
        "en",
    );
    let line_for = |query: &str| {
        let results = search(&index, query).results.into_iter();
        results
            .filter(|result| result.is_section)
            .map(|result| result.snippet)
            .next()
            .unwrap_or_default()
    };
    assert_eq!(
        line_for("host "),
        "Run oneuptime/probe:18.7.0 on your host."
    );
    assert_eq!(line_for("flags "), "Every subcommand:  and its flags.");
    // The page's own words in double braces stay.
    assert_eq!(
        line_for("subject "),
        "A subject reads {{incidentTitle}} from the incident."
    );
}

/// What a section says, as a line shows it (`plainTextOfDocs`).
#[test]
fn a_section_s_plain_text_is_what_a_reader_sees() {
    let markdown = [
        "Open **Monitors** and see [the list](/docs/monitor/create-monitor).",
        "",
        "```bash",
        "npm run doctor",
        "```",
        "",
        "| Field | Default |",
        "| --- | :---: |",
        "| Interval | 5 minutes |",
        "",
        ":::details Why is the monitor offline?",
        "> [!NOTE]",
        "> The probe could not reach the site.",
        ":::",
        "",
        "- One `item`",
        "1. Two",
        "@tab Docker Compose",
    ];
    assert_eq!(
        plain_text_of_docs(&markdown.join("\n")),
        "Open Monitors and see the list. Field Default Interval 5 minutes Why is the monitor \
         offline? The probe could not reach the site. One item Two Docker Compose"
    );
}

// ============================================================================
// The routes (/docs/search/<lang>.json and /docs/search-index/<lang>.json)
// ============================================================================

fn link(title: &str, url: &str) -> DocsNavLink {
    DocsNavLink {
        title: title.to_string(),
        url: url.to_string(),
        is_guide: false,
    }
}

/// Two pages, one of them the Glossary, and a link off the docs, in English and in German.
fn site() -> DocsEngine {
    let nav = vec![DocsNavGroup {
        section: "Reference".to_string(),
        title: "Introduction".to_string(),
        links: vec![
            link("Website Monitor", "/docs/monitor/website-monitor"),
            link("Glossary", "/docs/introduction/glossary"),
            link("GitHub", "https://github.com/OneUptime/oneuptime"),
        ],
    }];
    let page = |language: &str, page: &str, markdown: &str| {
        (
            (language.to_string(), page.to_string()),
            markdown.to_string(),
        )
    };
    let memory_pages = HashMap::from([
        page(
            "en",
            "monitor/website-monitor",
            "# Website Monitor\n\nChecks a website.\n\n## Run `oneuptime <probe>`\n\nPull \
             oneuptime/probe:{{PROBE_IMAGE_TAG}} first.\n",
        ),
        page(
            "de",
            "monitor/website-monitor",
            "# Website-Überwachung\n\nPrüft eine **Website**.\n\n## Probe starten\n\nZuerst laden.\n",
        ),
        page(
            "en",
            GLOSSARY_PAGE,
            "# Glossary\n\nThe words.\n\n## What you watch\n\n### Service\n\nAn application you \
             run.\n\nAlso called **Service Catalog**. See [Services](/docs/telemetry/services).\n",
        ),
    ]);
    let names = |names: &[(&str, &str)]| -> HashMap<String, String> {
        names
            .iter()
            .map(|(name, said)| (name.to_string(), said.to_string()))
            .collect()
    };
    let locales = HashMap::from([
        (
            "en".to_string(),
            DocsLocaleStrings {
                nav_groups: names(&[("Introduction", "Introduction")]),
                nav_links: names(&[
                    ("Website Monitor", "Website Monitor"),
                    ("Glossary", "Glossary"),
                    ("GitHub", "GitHub"),
                ]),
                ..DocsLocaleStrings::default()
            },
        ),
        (
            "de".to_string(),
            DocsLocaleStrings {
                nav_groups: names(&[("Introduction", "Einführung")]),
                nav_links: names(&[("Website Monitor", "Website-Überwachung")]),
                ..DocsLocaleStrings::default()
            },
        ),
    ]);
    DocsEngine::new(
        "https://oneuptime.test",
        nav,
        DocsContentStore {
            content_root: None,
            static_root: None,
            memory_pages,
        },
        PLACEHOLDERS.clone(),
        DocsScreenManifest::default(),
        locales,
    )
}

/// The status and the JSON `engine` answers `path` with.
async fn answer_of(
    engine: DocsEngine,
    path: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let request = Request::builder().uri(path).body(Body::empty())?;
    let response = Arc::new(engine).into_router().oneshot(request).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&body)?))
}

#[tokio::test]
async fn the_outline_lists_the_nav_in_the_reader_s_language() -> TestResult {
    let (status, english) = answer_of(site(), "/docs/search-index/en.json").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        english,
        json!([
            {
                "t": "Website Monitor",
                "c": "Introduction",
                "u": "/docs/en/monitor/website-monitor",
                "d": "Checks a website.",
                "h": [{ "t": "Run oneuptime <probe>", "a": "run-oneuptime-probe" }],
            },
            // A term's other name opens the term.
            {
                "t": "Glossary",
                "c": "Introduction",
                "u": "/docs/en/introduction/glossary",
                "d": "The words.",
                "h": [
                    { "t": "What you watch", "a": "what-you-watch" },
                    { "t": "Service", "a": "service" },
                    { "t": "Service Catalog (Service)", "a": "service" },
                ],
            },
            {
                "t": "GitHub",
                "c": "Introduction",
                "u": "https://github.com/OneUptime/oneuptime",
                "d": "",
                "h": [],
            },
        ])
    );
    // A page without a translation is the English one.
    let (_, german) = answer_of(site(), "/docs/search-index/de.json").await?;
    assert_eq!(
        german[0],
        json!({
            "t": "Website-Überwachung",
            "c": "Einführung",
            "u": "/docs/de/monitor/website-monitor",
            "d": "Prüft eine Website.",
            "h": [{ "t": "Probe starten", "a": "probe-starten" }],
        })
    );
    assert_eq!(german[1]["u"], "/docs/de/introduction/glossary");
    assert_eq!(german[1]["t"], "Glossary");
    Ok(())
}

#[tokio::test]
async fn the_search_box_reads_the_index_the_rest_of_the_server_reads() -> TestResult {
    let reader = Arc::new(DocsAiReader::with_builder(Arc::new(|_: &str| Ok(docs()))));
    let engine = site().with_reader(Arc::clone(&reader));
    let (status, answer) = answer_of(engine, "/docs/search/en.json?q=pager").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["results"][0]["url"], "/docs/en/on-call/index");
    assert_eq!(answer["results"][0]["where"], "On Call");
    assert_eq!(reader.kept_languages(), strings(&["en"]));

    // Its own docs, without one, filled in as the page is.
    let (_, answer) = answer_of(site(), "/docs/search/en.json?q=pull").await?;
    assert_eq!(
        answer["results"][0]["snippet"],
        "Pull oneuptime/probe:18.7.0 first."
    );
    assert_eq!(
        answer["results"][0]["where"],
        "Introduction › Website Monitor"
    );

    // Docs that could not be read are no empty answer: the box then keeps to the pages' names.
    let broken = DocsAiReader::with_builder(Arc::new(|_: &str| Err("the disk went away".into())));
    let engine = site().with_reader(Arc::new(broken));
    let (status, answer) = answer_of(engine, "/docs/search/en.json?q=pager").await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(answer["error"].is_string() && answer.get("results").is_none());
    Ok(())
}

// ============================================================================
// The docs of this repository, in every docs language (DocsSearchRealDocs.test.ts)
// ============================================================================

/// Searches, each with a place that one of its first results opens, and how many those are.
const OPENED: &[(&str, &str, &str, usize)] = &[
    // A typo, a reader's other word, a half-typed word, a name the docs no longer say.
    ("en", "escalaton", "on-call/escalation-rules", 3),
    (
        "en",
        "2fa",
        "introduction/your-account#turn-on-two-factor-authentication",
        2,
    ),
    ("en", "outage", "incidents/", 3),
    (
        "en",
        "notifcations",
        "notifications/notification-methods",
        3,
    ),
    ("en", "service catalog", "telemetry/services", 2),
    ("en", "require sso for login", "identity/", 3),
    ("en", "Require SSO for Login", "identity/", 3),
    ("en", "require sso to sign in", "identity/", 3),
    // A Windows domain, by the words of those who run it (#14357).
    ("en", "active directory", "telemetry/active-directory", 1),
    ("en", "domain controller", "telemetry/active-directory", 1),
    (
        "en",
        "dcsync",
        "telemetry/active-directory#turn-on-the-security-rules",
        1,
    ),
    (
        "en",
        "How do I monitor my domain controllers?",
        "telemetry/active-directory",
        3,
    ),
    ("de", "Domänencontroller", "telemetry/active-directory", 1),
    (
        "fr",
        "contrôleur de domaine",
        "telemetry/active-directory",
        1,
    ),
    (
        "ja",
        "ドメイン コントローラー",
        "telemetry/active-directory",
        1,
    ),
    ("de", "Eskalatonsregel", "on-call/escalation-rules", 3),
    ("fr", "escalad", "on-call/escalation-rules", 1),
    ("fr", "panne", "incidents/", 20),
    ("ja", "エスカレーション", "on-call/escalation-rules", 1),
    // The button's name opens the step that names it (#7876).
    (
        "de",
        "API-Schlüssel erstellen",
        "api-reference/api-reference#einen-api-schlüssel-erstellen",
        1,
    ),
    // A question's own words are not looked for (#7874).
    (
        "de",
        "Wie überwache ich meine Website?",
        "monitor/website-monitor",
        3,
    ),
    (
        "de",
        "Wie erstelle ich eine Bereitschaftsrichtlinie?",
        "on-call/policies",
        2,
    ),
    (
        "de",
        "Wie plane ich eine Wartung?",
        "scheduled-maintenance/creating-events",
        2,
    ),
    (
        "de",
        "Wie ich erreichbar bin",
        "notifications/on-call-rules",
        3,
    ),
    (
        "de",
        "Wie erstelle ich einen API-Schlüssel?",
        "api-reference/api-reference",
        1,
    ),
    // How to monitor a website, in every docs language (#7875).
    (
        "en",
        "How do I monitor my website?",
        "monitor/website-monitor",
        5,
    ),
    (
        "de",
        "Wie überwache ich meine Website?",
        "monitor/website-monitor",
        5,
    ),
    (
        "fr",
        "Comment surveiller mon site web ?",
        "monitor/website-monitor",
        5,
    ),
    (
        "es",
        "¿Cómo puedo monitorear mi sitio web?",
        "monitor/website-monitor",
        5,
    ),
    (
        "it",
        "Come posso monitorare il mio sito web?",
        "monitor/website-monitor",
        5,
    ),
    (
        "pt",
        "Como faço para monitorar meu site?",
        "monitor/website-monitor",
        5,
    ),
    (
        "nl",
        "Hoe monitor ik mijn website?",
        "monitor/website-monitor",
        5,
    ),
    (
        "da",
        "Hvordan overvåger jeg mit websted?",
        "monitor/website-monitor",
        5,
    ),
    (
        "no",
        "Hvordan overvåker jeg nettstedet mitt?",
        "monitor/website-monitor",
        5,
    ),
    (
        "sv",
        "Hur övervakar jag min webbplats?",
        "monitor/website-monitor",
        5,
    ),
    (
        "ru",
        "Как мне мониторить мой веб-сайт?",
        "monitor/website-monitor",
        5,
    ),
    (
        "ja",
        "ウェブサイトを監視するにはどうすればいいですか？",
        "monitor/website-monitor",
        5,
    ),
    (
        "ko",
        "내 웹사이트를 어떻게 모니터링하나요?",
        "monitor/website-monitor",
        5,
    ),
    ("zh-CN", "如何监控我的网站？", "monitor/website-monitor", 5),
    ("zh-TW", "如何監控我的網站？", "monitor/website-monitor", 5),
    (
        "hi",
        "मैं अपनी वेबसाइट को मॉनिटर कैसे करूँ?",
        "monitor/website-monitor",
        5,
    ),
    (
        "fa",
        "چطور وب‌سایتم را پایش کنم؟",
        "monitor/website-monitor",
        5,
    ),
    (
        "ru",
        "Как отслеживать мой сайт?",
        "monitor/website-monitor",
        3,
    ),
    // The page never says the question's verb (#8334).
    (
        "da",
        "Hvordan opsætter jeg en vagtplan?",
        "on-call/schedules",
        5,
    ),
    (
        "es",
        "¿Cómo configuro una programación de guardia?",
        "on-call/schedules",
        5,
    ),
    ("zh-CN", "如何设置值班排班？", "on-call/schedules", 5),
    (
        "nl",
        "Hoe stel ik een bereikbaarheidsrooster in?",
        "on-call/schedules",
        5,
    ),
    (
        "de",
        "Wie richte ich einen Bereitschaftsplan ein?",
        "on-call/schedules",
        5,
    ),
    (
        "ru",
        "Как настроить расписание дежурств?",
        "on-call/schedules",
        5,
    ),
    // Asked with the word the docs said before the schedule had one name, or another tool's.
    (
        "de",
        "Wie richte ich einen Dienstplan ein?",
        "on-call/schedules",
        5,
    ),
    (
        "nl",
        "Hoe stel ik een bereikbaarheidsschema in?",
        "on-call/schedules",
        5,
    ),
    (
        "pt",
        "Como configuro um agendamento de plantão?",
        "on-call/schedules",
        5,
    ),
    (
        "ko",
        "온콜 일정을 어떻게 설정하나요?",
        "on-call/schedules",
        5,
    ),
    ("zh-CN", "如何设置值班计划？", "on-call/schedules", 5),
    ("zh-TW", "如何設定待命排程？", "on-call/schedules", 5),
    ("zh-TW", "如何設定值班表？", "on-call/schedules", 5),
    // A step of a page named for something else answers it (#8698, #8774).
    (
        "nl",
        "Hoe zet ik tweestapsverificatie aan?",
        "introduction/your-account#",
        3,
    ),
    (
        "da",
        "Hvordan slår jeg totrinsgodkendelse til?",
        "introduction/your-account#",
        3,
    ),
    (
        "no",
        "Hvordan slår jeg på tofaktorautentisering?",
        "introduction/your-account#",
        3,
    ),
    (
        "sv",
        "Hur aktiverar jag tvåfaktorsautentisering?",
        "introduction/your-account#",
        3,
    ),
    (
        "ja",
        "二要素認証を有効にするにはどうすればいいですか？",
        "introduction/your-account#",
        3,
    ),
    // Its other names, which the docs write otherwise ("2 要素認証").
    ("ja", "二要素認証", "introduction/your-account#", 3),
    ("ja", "2段階認証", "introduction/your-account#", 1),
    ("ja", "2fa", "introduction/your-account#", 1),
    (
        "da",
        "Hvordan slår jeg tofaktorgodkendelse til?",
        "introduction/your-account#",
        1,
    ),
    (
        "nl",
        "Hoe zet ik tweefactorauthenticatie aan?",
        "introduction/your-account#",
        1,
    ),
    (
        "pt",
        "Como ativo a autenticação de dois fatores?",
        "introduction/your-account#",
        1,
    ),
    (
        "it",
        "Come attivo l'autenticazione a due fattori?",
        "introduction/your-account#",
        1,
    ),
    (
        "fr",
        "Comment activer l'authentification à deux facteurs ?",
        "introduction/your-account#",
        1,
    ),
    (
        "ru",
        "Как включить двухфакторную аутентификацию?",
        "introduction/your-account#",
        1,
    ),
    (
        "sv",
        "Hur slår jag på tvåfaktorsautentisering?",
        "introduction/your-account#",
        1,
    ),
    (
        "hi",
        "दो-कारक प्रमाणीकरण कैसे चालू करें?",
        "introduction/your-account#",
        1,
    ),
    (
        "hi",
        "टू-फ़ैक्टर ऑथेंटिकेशन कैसे चालू करें?",
        "introduction/your-account#",
        1,
    ),
    (
        "ko",
        "이중 인증은 어떻게 켜나요?",
        "introduction/your-account#",
        1,
    ),
    (
        "zh-CN",
        "如何开启双重身份验证？",
        "introduction/your-account#",
        1,
    ),
    (
        "zh-TW",
        "如何開啟雙因素驗證？",
        "introduction/your-account#",
        1,
    ),
    // A German verb in "-ieren" meets the noun a page is named with (#8775).
    (
        "de",
        "Wie eskaliere ich, wenn niemand antwortet?",
        "on-call/escalation-rules",
        1,
    ),
    (
        "de",
        "Wie konfiguriere ich die Eskalation?",
        "on-call/escalation-rules",
        1,
    ),
    (
        "de",
        "Wie aktiviere ich die Zwei-Faktor-Authentifizierung?",
        "introduction/your-account",
        1,
    ),
    // A Russian question meets the page named for it in another case.
    (
        "ru",
        "Как настроить уведомления?",
        "notifications/notification-settings",
        1,
    ),
];

/// Searches whose first three results all say a word: "pager" is on-call in every language.
const ALL_SAY: &[(&str, &str, &str)] = &[
    ("en", "pager", "on-call"),
    ("en", "kube", "kubernetes"),
    ("de", "pager", "bereitschaft"),
    ("fr", "pager", "astreinte"),
    ("ja", "pager", "オンコール"),
];

/// Keywords, which every result holds every word of (#8334).
const KEYWORDS: &[(&str, &str)] = &[
    ("en", "kubernetes helm"),
    ("en", "website ssl"),
    ("en", "escalation rules"),
    ("de", "API-Schlüssel erstellen"),
    ("fr", "politique astreinte"),
    ("ru", "отслеживать сайт"),
    ("ru", "настроить мониторинг сайта"),
    ("ru", "настроить сайт"),
    ("da", "opsætte vagtplan"),
    ("es", "configurar programación guardia"),
    ("zh-CN", "设置值班排班"),
    ("ja", "ステータスページ 作成"),
];

/// The questions of Ask AI's tests that the box shows no page for in its first ten. The maintenance
/// pages say 排定 (schedule), never 安排 (arrange). This list only shrinks: one the box finds fails
/// its test until it is deleted here.
const NOT_IN_THE_FIRST_TEN: &[(&str, &str)] = &[("zh-TW", "如何安排維護？")];

/// The languages in which phrases from the middle of a section are looked for.
const PHRASES_IN: &[&str] = &["en", "de", "fr", "ja"];

/// Whether `url` opens `place` of the docs in `language`: a page, at its top or at a section, a
/// section of it ("page#"), or any page of a category ("category/").
fn opens(url: &str, language: &str, place: &str) -> bool {
    url.strip_prefix(&format!("/docs/{language}/{place}"))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('#') || place.ends_with(['#', '/']))
}

/// Whether a result holds every one of `words`, each in one of the ways it may be found: on the
/// page, or in the section or its page's name.
fn holds_every_word(
    index: &DocsAiLanguageIndex,
    result: &DocsSearchResult,
    words: &[DocsQueryWord],
) -> bool {
    let (address, anchor) = match result.url.split_once('#') {
        Some((address, anchor)) => (address, Some(anchor)),
        None => (result.url.as_str(), None),
    };
    let Some(page) = index
        .pages
        .iter()
        .find(|page| address == format!("/docs/{}/{}", index.language, page.page))
    else {
        return false;
    };
    let holds_all = |holds: &dyn Fn(&str) -> bool| {
        words.iter().all(|word| {
            let mut ways = word.alternatives.iter();
            ways.any(|way| way.terms.iter().all(|term| holds(term)))
        })
    };
    let on_the_page = |term: &str| index.page_entry(&index.run_of(term), page.number).is_some();
    let Some(anchor) = anchor else {
        return holds_all(&on_the_page);
    };
    // A Glossary term and its other names share an anchor.
    let mut sections = page.sections.iter();
    sections.any(|section| {
        section.anchor == anchor
            && holds_all(&|term: &str| {
                index
                    .section_entry(&index.run_of(term), section.number)
                    .is_some()
                    || (!section.is_other_name
                        && index.page_holds(term, page.number, IN_PAGE_TITLE))
            })
    })
}

/// The words of `language`'s own list that lead to no word its docs use.
fn dead_synonyms(index: &DocsAiLanguageIndex, language: &str) -> Vec<String> {
    let english = docs_search_synonyms("en");
    let mut dead = Vec::new();
    for (word, synonyms) in docs_search_synonyms(language) {
        if language != "en" && english.get(word) == Some(synonyms) {
            continue;
        }
        for synonym in synonyms {
            let is_used = if synonym.is_word_start {
                let start = fold_docs_search_word(&synonym.words);
                index.vocabulary.has(&start)
                    || !index.vocabulary.starting_with(&start, 1).is_empty()
            } else {
                let words = tokenize_for_docs(&synonym.words, language);
                words.iter().all(|word| index.vocabulary.has(word))
            };
            if !is_used {
                dead.push(format!("no page says {} for {word}", synonym.words));
            }
        }
    }
    dead
}

/// FNV-1a of a section's address: which sections are tried does not change with the other pages.
fn hash_of_address(address: &str) -> u32 {
    address.encode_utf16().fold(0x811c_9dc5, |hash: u32, unit| {
        (hash ^ u32::from(unit)).wrapping_mul(0x0100_0193)
    })
}

/// One section in 41 gives the six words in its middle: nine in ten of these phrases open that very
/// section among the first five results. (A phrase that eleven pages say word for word cannot tell
/// them apart.)
fn check_phrases(index: &DocsAiLanguageIndex) {
    let mut tried = 0;
    let mut missed: Vec<String> = Vec::new();
    for page in &index.pages {
        for section in &page.sections {
            let address = format!("{}#{}", page.page, section.anchor);
            if !hash_of_address(&address).is_multiple_of(41) || section.is_other_name {
                continue;
            }
            let text = page.text_of(section);
            if text.encode_utf16().count() < 300 {
                continue;
            }
            let words: Vec<&str> = text.split(' ').collect();
            let middle = words.len() / 2;
            let phrase = words[middle..words.len().min(middle + 6)].join(" ");
            tried += 1;
            let answer = rank(index, &format!("{phrase} "), Some(5), &PLACEHOLDERS);
            let url = format!("/docs/{}/{address}", index.language);
            if !urls(&answer).contains(&url.as_str()) {
                missed.push(format!("{address}: {phrase}"));
            }
        }
    }
    assert!(tried > 50, "{}: {tried} sections tried", index.language);
    assert!(
        missed.len() * 10 <= tried,
        "{}: {} of {tried} not found: {missed:#?}",
        index.language,
        missed.len()
    );
}

/// Holds the search box over this checkout's docs in `language` to all of the above.
fn check(language: &str) -> TestResult {
    let index = index_of(language)?;
    let mut missed: Vec<String> = Vec::new();

    // Ask AI's questions: a page that answers each is among the first ten.
    let questions = questions()?;
    for entry in questions
        .asked_in_a_language()
        .filter(|entry| entry.language.as_deref() == Some(language))
    {
        let answer = search(&index, &entry.question);
        let found = urls(&answer);
        let is_shown = found.iter().take(10).any(|url| {
            let mut answering = entry.answering().into_iter();
            answering.any(|page| opens(url, language, page))
        });
        let is_excepted = NOT_IN_THE_FIRST_TEN.contains(&(language, entry.question.as_str()));
        if is_shown == is_excepted {
            missed.push(format!("{} found {found:?}", entry.question));
        }
    }
    for (_, query, place, within) in OPENED.iter().filter(|(asked, ..)| *asked == language) {
        let answer = search(&index, query);
        let found: Vec<&str> = urls(&answer).into_iter().take(*within).collect();
        if !found.iter().any(|url| opens(url, language, place)) {
            missed.push(format!("{query} did not open {place}: {found:?}"));
        }
    }
    for (_, query, said) in ALL_SAY.iter().filter(|(asked, ..)| *asked == language) {
        let answer = search(&index, query);
        assert!(!answer.results.is_empty(), "{query}");
        for result in answer.results.iter().take(3) {
            let shown = format!("{} {}", result.title, result.url).to_lowercase();
            if !shown.contains(said) {
                missed.push(format!("{query} found {shown}, without {said}"));
            }
        }
    }
    for (_, keywords) in KEYWORDS.iter().filter(|(asked, _)| *asked == language) {
        let query = format!("{keywords} ");
        assert!(!is_question(&index, &query), "{keywords}");
        let words = read_query(&index, &query);
        let answer = rank(&index, &query, Some(30), &PLACEHOLDERS);
        assert!(!answer.results.is_empty(), "{keywords}");
        for result in &answer.results {
            if !holds_every_word(&index, result, &words) {
                missed.push(format!("{keywords} is not all in {}", result.url));
            }
        }
    }
    missed.extend(dead_synonyms(&index, language));

    // What the browser is sent is small: twenty results stay under 16 KB.
    let website = index
        .pages
        .iter()
        .find(|page| page.page == "monitor/website-monitor")
        .ok_or("no Website Monitor")?;
    let heading = website.sections.first().ok_or("no section")?;
    for query in ["monitor", &website.title, &heading.title] {
        let answer = rank(&index, query, Some(20), &PLACEHOLDERS);
        let size = serde_json::to_string(&answer)?.len();
        if answer.results.is_empty() || size >= 16 * 1024 {
            missed.push(format!(
                "{query}: {} results, {size} bytes",
                answer.results.len()
            ));
        }
    }
    assert_eq!(missed, Vec::<String>::new(), "{language}");

    if PHRASES_IN.contains(&language) {
        check_phrases(&index);
    }
    Ok(())
}

/// A test of each docs language: each builds that language's index of the docs once.
macro_rules! in_each_language {
    ($($name:ident: $language:literal,)*) => {
        mod the_search_box_answers_in {
            $(
                #[test]
                fn $name() -> super::TestResult {
                    super::check($language)
                }
            )*
        }

        const ANSWERS_IN: &[&str] = &[$($language),*];
    };
}

in_each_language! {
    english: "en",
    german: "de",
    french: "fr",
    spanish: "es",
    italian: "it",
    portuguese: "pt",
    dutch: "nl",
    danish: "da",
    norwegian: "no",
    swedish: "sv",
    russian: "ru",
    japanese: "ja",
    korean: "ko",
    simplified_chinese: "zh-CN",
    traditional_chinese: "zh-TW",
    hindi: "hi",
    persian: "fa",
}

#[test]
fn every_docs_language_is_searched() {
    let languages: Vec<&str> = SUPPORTED_DOCS_LANGUAGES
        .iter()
        .map(|language| language.code)
        .collect();
    assert_eq!(ANSWERS_IN, languages);
    for language in OPENED.iter().map(|(language, ..)| language) {
        assert!(languages.contains(language), "{language}");
    }
}
