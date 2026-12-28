//! How close two texts are in meaning, without a model (`Common/Utils/AI/MeaningMatch.ts`): the
//! same thing said in other words - "too many connections" and "connection pool exhausted" - is
//! one concept, other words are told by their stems, and a word few records hold says more than
//! one they all do. What the MCP tools `search_incidents` and `search_alerts` find and rank past
//! records by (`Server/Utils/AI/MeaningSearch.ts`), and what groups a service's past failures
//! into the ones that keep happening ([`crate::service_knowledge`]).

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::code_task::present::utf16_len;
use crate::prompt_text;
use regex_automata::meta::Regex;

/// The most of one text that is read.
const MAX_TEXT_LENGTH: usize = 4_000;
/// How close two texts are at least to be a match, and the fewest words they share when they
/// share no concept.
const MIN_SIMILARITY: f64 = 0.2;
const MIN_SHARED_WORDS: usize = 2;
/// The most terms a match is explained with, and the most words a search asks the database for.
const MAX_SHARED_TERMS: usize = 4;
const MAX_SEARCH_WORDS: usize = 8;
/// A concept weighs this much more than a word.
const CONCEPT_WEIGHT: f64 = 2.0;

/// What happened, in the words engineers say it with (`MEANING_CONCEPTS`): an id, the name a
/// reader knows it by, and the pattern of its words.
static CONCEPTS: [(&str, &str, &str); 30] = [
    (
        "out-of-memory",
        "out of memory",
        r"\b(oom|oomkill|oomkilled|oom[ -]killed|out[ -]of[ -]memory|outofmemory|outofmemoryerror|memory limit|memory exhausted|memory exhaustion|memory pressure)\b",
    ),
    (
        "high-cpu",
        "high CPU",
        r"\b(high cpu|cpu (usage|load|spike|spikes|saturation|saturated|throttling|throttled|pressure|utili[sz]ation)|cpu is high|cpu at)\b",
    ),
    (
        "disk-full",
        "disk full",
        r"\b(disk (full|space|usage|pressure)|no space left|out of disk|filesystem (full|usage)|volume (full|usage)|inodes?)\b",
    ),
    (
        "connection-exhaustion",
        "connection pool exhausted",
        r"\b((connection|conn|db|database) pool|too many (connections|clients)|max ?connections|pool (exhausted|exhaustion|timeout|full)|connection limit|connections exhausted|connection slots)\b",
    ),
    (
        "connection-refused",
        "connection refused",
        r"\b(connection refused|econnrefused|refused to connect)\b",
    ),
    (
        "connection-reset",
        "connection reset",
        r"\b(econnreset|connection reset|reset by peer|broken pipe|epipe)\b",
    ),
    (
        "database-lock",
        "database lock or deadlock",
        r"\b(deadlock|deadlocks|deadlocked|(database|db) (lock|locks|locking|deadlock|deadlocks)|lock wait|lock timeout|lock timeouts|lock contention|row lock|table lock|advisory lock|exclusive lock|blocked query|blocked queries|blocking query|blocking queries|lock acquisition|waiting for lock|could not obtain lock|sqlstate 40p01|40p01)\b",
    ),
    (
        "timeout",
        "timeout",
        r"\b(timeout|timeouts|time out|timed out|deadline exceeded|etimedout|504s?)\b",
    ),
    (
        "slow",
        "slow responses",
        r"\b(latency|slow|slowness|slower|slowly|p95|p99|response time|response times|sluggish|lagging)\b",
    ),
    (
        "server-errors",
        "server errors (5xx)",
        r"\b(5\d\ds?|5xxs?|internal server error|server error|server errors|bad gateway|service unavailable)\b",
    ),
    ("not-found", "not found (404)", r"\b(404s?|not found)\b"),
    (
        "rate-limited",
        "rate limiting",
        r"\b(429s?|rate[ -]?limits?|rate[ -]?limited|rate[ -]?limiting|rate[ -]?limiter|too many requests|quota exceeded|quota exhausted|quota limit|api quota|request quota|throttled|throttling|throttlingexception|limitexceeded|token bucket|burst limit|retry after)\b",
    ),
    (
        "crash-loop",
        "crash or restart loop",
        r"\b(crash ?loop|crashloopbackoff|crashloop|crashed|crashes|crashing|crash|restart loop|restarting|keeps restarting|restarted repeatedly|segfault|segmentation fault|panic|panicked|core dumped)\b",
    ),
    (
        "deploy",
        "deploy or release",
        r"\b(deploy|deployed|deploying|deploys|deployment|deployments|release|released|releases|rollout|rollouts|rolled out|new version|upgrade|upgraded|upgrading)\b",
    ),
    (
        "rollback",
        "rollback",
        r"\b(rollback|rollbacks|roll back|rolled back|rolling back|revert|reverted|reverting)\b",
    ),
    (
        "certificate",
        "TLS certificate",
        r"\b(certificate|certificates|cert|certs|cert manager|tls|mtls|ssl|x509|pkix|handshake|ocsp|acme|letsencrypt|ca bundle|truststore|trust store|unknown authority|self signed|notafter)\b",
    ),
    (
        "dns",
        "DNS",
        r"\b(dns|nxdomain|servfail|enotfound|eai again|getaddrinfo|coredns|kube dns|kubedns|nameserver|nameservers|name resolution|could not resolve|unable to resolve|resolve host|no such host|unknown host|host not found|nodename nor servname|ndots)\b",
    ),
    (
        "cache-stampede",
        "cache stampede or miss storm",
        r"\b(cache stampede|thundering herd|dogpile|dogpiling|cache miss storm|cache miss spike|cache misses|cold cache|cache eviction|cache evictions|cache flush|cache flushed|cache invalidation|cache invalidated|cache thrashing|cache avalanche|cache penetration|cache breakdown|low cache hit|hit rate drop|hit ratio drop)\b",
    ),
    (
        "thread-starvation",
        "thread or event-loop starvation",
        r"\b(event ?loop (lag|delay|blocked|blocking|starvation|stalled|stall|saturated)|blocked event ?loop|thread starvation|thread ?pool (exhausted|exhaustion|full|saturated|queue|starvation)|worker ?pool (exhausted|exhaustion|full|starvation)|worker starvation|async starvation|main thread blocked|blocking the main thread|goroutine leak|goroutine explosion|gil contention|uv threadpool|run queue (saturation|saturated|backlog)|event ?loop)\b",
    ),
    (
        "database",
        "database",
        r"\b(database|databases|db|postgres|postgresql|mysql|mariadb|mongo|mongodb|redis|sql|clickhouse|cassandra|dynamodb|elasticsearch|opensearch)\b",
    ),
    (
        "queue-backlog",
        "queue backlog",
        r"\b(queue (depth|backlog|lag|size|growing|full|overflow|saturated|stalled|congestion)|consumer (lag|group lag|stalled|rebalance)|kafka lag|partition lag|offset lag|message backlog|messages queued|unacked messages|unacknowledged messages|backlog|back ?pressure|dead[ -]?letter|dlq|poison (pill|message)|rebalance storm)\b",
    ),
    (
        "auth",
        "authentication or permissions",
        r"\b(authentication|authorization|unauthorized|unauthorised|forbidden|401|403|login failure|login failures|invalid token|invalid credentials|expired token|permission denied|access denied)\b",
    ),
    (
        "network",
        "network",
        r"\b(network|packet loss|no route to host|host unreachable|interface down|link down)\b",
    ),
    (
        "node-down",
        "host or node down",
        r"\b(node (down|not ready|notready|failure|failed|unreachable)|host (down|unreachable)|instance (down|terminated|stopped|unhealthy)|server down|vm (down|stopped))\b",
    ),
    (
        "memory-growth",
        "memory growth or GC",
        r"\b(memory leak|leak|leaks|leaking|heap usage|heap growth|heap size|gc pause|gc pressure|gc overhead|garbage collection)\b",
    ),
    (
        "configuration",
        "configuration",
        r"\b(config|configs|configuration|configmap|misconfigured|misconfiguration|environment variable|environment variables|env var|env vars|feature flag|feature flags)\b",
    ),
    (
        "expiry",
        "expiry",
        r"\b(expired|expiry|expires|expiration|expiring|renewal failed|renew failed|revoked)\b",
    ),
    (
        "dependency",
        "a dependency",
        r"\b(upstream|downstream|dependency|dependencies|third[ -]party|external api|external service)\b",
    ),
    (
        "capacity",
        "scaling or capacity",
        r"\b(autoscale|autoscaler|autoscaling|scaled up|scaled down|scaling|replica|replicas|hpa|capacity)\b",
    ),
    (
        "outage",
        "outage",
        r"\b(outage|is down|went down|offline|not responding|unresponsive)\b",
    ),
];

/// Words that say nothing about what happened, or what every record is.
const STOP_WORDS: [&str; 100] = [
    "a",
    "about",
    "after",
    "all",
    "also",
    "an",
    "and",
    "any",
    "are",
    "as",
    "at",
    "be",
    "because",
    "been",
    "before",
    "but",
    "by",
    "can",
    "could",
    "did",
    "do",
    "does",
    "due",
    "during",
    "each",
    "for",
    "from",
    "had",
    "has",
    "have",
    "here",
    "how",
    "if",
    "in",
    "into",
    "is",
    "it",
    "its",
    "just",
    "may",
    "might",
    "more",
    "most",
    "no",
    "not",
    "of",
    "on",
    "only",
    "or",
    "our",
    "out",
    "over",
    "per",
    "should",
    "so",
    "some",
    "than",
    "that",
    "the",
    "their",
    "them",
    "then",
    "there",
    "these",
    "they",
    "this",
    "those",
    "to",
    "under",
    "up",
    "very",
    "via",
    "was",
    "we",
    "were",
    "what",
    "when",
    "which",
    "while",
    "who",
    "why",
    "will",
    "with",
    "would",
    "you",
    "your",
    "alert",
    "alerts",
    "incident",
    "incidents",
    "monitor",
    "monitors",
    "issue",
    "issues",
    "problem",
    "problems",
    "detected",
    "triggered",
    "fired",
    "firing",
];

/// A word's stem where its suffixes would not take it there.
const IRREGULAR_STEMS: [(&str, &str); 4] = [
    ("failure", "fail"),
    ("failures", "fail"),
    ("unavailable", "unavail"),
    ("availability", "avail"),
];

/// The patterns, compiled once. JavaScript's word boundary knows ASCII words alone.
struct Patterns {
    concepts: Vec<Option<Regex>>,
    /// What only a machine reads, in the order it is taken out: addresses, ids, hashes.
    noise: Vec<Regex>,
    separators: Option<Regex>,
    words: Option<Regex>,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let compile = |pattern: &str| {
            Regex::new(&pattern.replace(r"\b", r"(?-u:\b)").replace(r"\d", "[0-9]")).ok()
        };
        Patterns {
            concepts: CONCEPTS
                .iter()
                .map(|(_, _, pattern)| compile(pattern))
                .collect(),
            noise: [
                r"\b(https?|wss?|ftp)://[^\s]+",
                r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b",
                r"\b\d{1,3}(\.\d{1,3}){3}(:\d+)?\b",
                r"\b[0-9a-f]{12,}\b",
            ]
            .into_iter()
            .filter_map(compile)
            .collect(),
            separators: compile(r"[_./:\\-]+"),
            words: compile(r"[\p{L}\p{N}]+"),
        }
    })
}

/// `text` with every match of `pattern` a space.
fn blank(pattern: &Regex, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for found in pattern.find_iter(text) {
        out.push_str(&text[copied..found.start()]);
        out.push(' ');
        copied = found.end();
    }
    out.push_str(&text[copied..]);
    out
}

/// A term of a text: a concept, or a word's stem.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Term {
    Concept(usize),
    Word(String),
}

impl Term {
    /// Its name as JavaScript orders terms: a concept's id after a `#`.
    fn name(&self) -> String {
        match self {
            Self::Concept(at) => format!("#{}", CONCEPTS[*at].0),
            Self::Word(stem) => stem.clone(),
        }
    }
}

/// What a text says: its terms in the order they were met, each with how often it was said, a
/// concept weighing more, and the word it is known by.
#[derive(Debug, Clone, Default)]
pub struct Terms(Vec<(Term, f64, String)>);

impl Terms {
    fn add(&mut self, term: Term, weight: f64, label: &str) {
        match self.0.iter_mut().find(|(known, ..)| *known == term) {
            Some((_, total, _)) => *total += weight,
            None => self.0.push((term, weight, label.to_owned())),
        }
    }

    fn label(&self, term: &Term) -> Option<&str> {
        self.0
            .iter()
            .find(|(known, ..)| known == term)
            .map(|(_, _, label)| label.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The terms of `text` (`MeaningMatch.read`): the concepts it names, and the words left.
    pub fn read(text: &str) -> Self {
        let patterns = patterns();
        let mut cleaned = prompt_text::field(Some(text), MAX_TEXT_LENGTH, None).to_lowercase();
        for noise in &patterns.noise {
            cleaned = blank(noise, &cleaned);
        }
        if let Some(separators) = &patterns.separators {
            cleaned = blank(separators, &cleaned);
        }
        let mut terms = Self::default();
        for (at, pattern) in patterns.concepts.iter().enumerate() {
            let Some(pattern) = pattern else { continue };
            let said = pattern.find_iter(&cleaned).count();
            if said > 0 {
                terms.add(
                    Term::Concept(at),
                    CONCEPT_WEIGHT * said as f64,
                    CONCEPTS[at].1,
                );
                cleaned = blank(pattern, &cleaned);
            }
        }
        if let Some(words) = &patterns.words {
            for found in words.find_iter(&cleaned) {
                let word = &cleaned[found.range()];
                if is_meaningful(word) {
                    terms.add(Term::Word(stem(word)), 1.0, word);
                }
            }
        }
        terms
    }

    /// The condition that finds, in a database, the records that may say the same
    /// (`getDatabasePattern`): any of the concepts, or a word that starts as one of these. None
    /// when the text says nothing.
    pub fn database_pattern(&self) -> Option<String> {
        let mut concepts: Vec<usize> = Vec::new();
        let mut words: Vec<(&str, f64)> = Vec::new();
        for (term, weight, _) in &self.0 {
            match term {
                Term::Concept(at) => concepts.push(*at),
                Term::Word(stem) => words.push((stem, *weight)),
            }
        }
        concepts.sort_unstable();
        words.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| utf16_len(b.0).cmp(&utf16_len(a.0)))
                .then_with(|| a.0.cmp(b.0))
        });
        let mut starts: Vec<&str> = Vec::new();
        for (stem, _) in words {
            // "quer" starts "query" and "queries" both.
            let start = match is_latin(stem) && stem.len() > 4 && stem.ends_with('y') {
                true => &stem[..stem.len() - 1],
                false => stem,
            };
            if !starts.contains(&start) {
                starts.push(start);
            }
            if starts.len() >= MAX_SEARCH_WORDS {
                break;
            }
        }
        // Postgres writes a word's boundary as `\y`. A stem is letters and digits alone.
        let parts: Vec<String> = concepts
            .into_iter()
            .map(|at| format!("(?:{})", CONCEPTS[at].2.replace(r"\b", r"\y")))
            .chain(starts.into_iter().map(|start| {
                match start
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
                {
                    true => format!(r"\y{start}"),
                    false => start.to_owned(),
                }
            }))
            .collect();
        (!parts.is_empty()).then(|| parts.join("|"))
    }
}

fn is_latin(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_lowercase())
}

/// Whether a word tells two records apart (`isMeaningfulWord`): not one every record holds, nor a
/// number, nor what only a machine reads, such as `7d9f8b6c4`.
fn is_meaningful(word: &str) -> bool {
    if STOP_WORDS.contains(&word) || word.chars().all(char::is_numeric) {
        return false;
    }
    let digits = word.chars().filter(|c| c.is_numeric()).count();
    let length = utf16_len(word);
    if digits > 0 && (digits >= 2 || length > 5) {
        return false;
    }
    // A Latin word of one or two letters says little; a Chinese one may say a lot.
    let is_plain = word
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
    length >= if is_plain { 3 } else { 2 }
}

/// A word's stem (`stem`): "connections", "connected" and "connecting" are "connect".
fn stem(word: &str) -> String {
    if let Some((_, stem)) = IRREGULAR_STEMS.iter().find(|(whole, _)| *whole == word) {
        return (*stem).to_owned();
    }
    // Only Latin words have the suffixes below.
    if !is_latin(word) || word.len() <= 3 {
        return word.to_owned();
    }
    let mut stem = word.to_owned();
    if stem.ends_with("ies") && stem.len() > 4 {
        stem.truncate(stem.len() - 3);
        stem.push('y');
    } else if stem.ends_with('s')
        && !["ss", "us", "is"]
            .iter()
            .any(|ending| stem.ends_with(ending))
    {
        stem.pop();
    }
    if let Some(suffix) = ["ing", "ed"]
        .into_iter()
        .find(|suffix| stem.ends_with(suffix) && stem.len() - suffix.len() >= 3)
    {
        stem.truncate(stem.len() - suffix.len());
        // "stopp" is "stop" and "runn" is "run"; "fall" and "pass" stay.
        let last = stem.bytes().last();
        let doubled = stem.len() >= 4
            && stem.bytes().rev().nth(1) == last
            && last.is_some_and(|last| b"bcdfgkmnprt".contains(&last));
        if doubled {
            stem.pop();
        }
    }
    if let Some(suffix) = ["ion", "ment", "ness", "ly"]
        .into_iter()
        .find(|suffix| stem.ends_with(suffix) && stem.len() - suffix.len() >= 4)
    {
        stem.truncate(stem.len() - suffix.len());
    }
    if stem.ends_with('e') && stem.len() > 4 {
        stem.pop();
    }
    stem
}

/// How close a document is to a question (`MeaningScore`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Score {
    /// From 0, nothing in common, to 1, the same terms in the same proportions.
    pub similarity: f64,
    /// The terms both have, the strongest first, as a reader knows them.
    pub shared_terms: Vec<String>,
    shared_concepts: usize,
    shared_words: usize,
    /// Whether the document says all of the question.
    has_all: bool,
}

impl Score {
    /// Whether the document is a match (`isMatch`): close enough, on a concept or on two words.
    pub fn is_match(&self) -> bool {
        self.similarity >= MIN_SIMILARITY && self.shares_enough()
    }

    /// Whether the document says all that was asked, a concept or two words at least. The more
    /// it says besides, the less close it is, but it is about that all the same.
    pub fn says_it_all(&self) -> bool {
        self.has_all && self.shares_enough()
    }

    fn shares_enough(&self) -> bool {
        self.shared_concepts > 0 || self.shared_words >= MIN_SHARED_WORDS
    }
}

/// How close each of `documents` is to `query` (`rank`): the cosine of their terms, a term few of
/// them hold weighing more.
pub fn rank(query: &Terms, documents: &[Terms]) -> Vec<Score> {
    let mut held_by: HashMap<&Term, usize> = HashMap::new();
    for terms in std::iter::once(query).chain(documents) {
        for (term, ..) in &terms.0 {
            *held_by.entry(term).or_default() += 1;
        }
    }
    let all = documents.len() + 1;
    let vector = |terms: &Terms| -> Vec<f64> {
        terms
            .0
            .iter()
            .map(|(term, weight, _)| {
                let held_by = held_by.get(term).copied().unwrap_or(0);
                // Saying a word ten times does not make it ten times as telling.
                (1.0 + weight.ln()) * (((all + 1) as f64 / (held_by + 1) as f64).ln() + 1.0)
            })
            .collect()
    };
    let norm = |vector: &[f64]| vector.iter().map(|value| value * value).sum::<f64>().sqrt();
    let query_vector = vector(query);
    let query_norm = norm(&query_vector);
    documents
        .iter()
        .map(|document| {
            let document_vector = vector(document);
            let document_norm = norm(&document_vector);
            let mut shared: Vec<(&Term, f64)> = query
                .0
                .iter()
                .zip(&query_vector)
                .filter_map(|((term, ..), weight)| {
                    let at = document.0.iter().position(|(known, ..)| known == term)?;
                    Some((term, weight * document_vector[at]))
                })
                .collect();
            let dot: f64 = shared.iter().map(|(_, contribution)| contribution).sum();
            shared.sort_by(|a, b| {
                b.1.total_cmp(&a.1)
                    .then_with(|| a.0.name().cmp(&b.0.name()))
            });
            let mut shared_terms: Vec<String> = Vec::new();
            for (term, _) in &shared {
                let label = document
                    .label(term)
                    .or_else(|| query.label(term))
                    .unwrap_or_default();
                if !shared_terms.iter().any(|known| known == label) {
                    shared_terms.push(label.to_owned());
                }
                if shared_terms.len() >= MAX_SHARED_TERMS {
                    break;
                }
            }
            let shared_concepts = shared
                .iter()
                .filter(|(term, _)| matches!(term, Term::Concept(_)))
                .count();
            Score {
                similarity: match query_norm > 0.0 && document_norm > 0.0 {
                    true => (dot / (query_norm * document_norm)).min(1.0),
                    false => 0.0,
                },
                shared_terms,
                shared_words: shared.len() - shared_concepts,
                shared_concepts,
                has_all: shared.len() == query.0.len(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare(question: &str, document: &str) -> Score {
        rank(&Terms::read(question), &[Terms::read(document)])
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    #[test]
    fn every_pattern_is_one() {
        let patterns = patterns();
        assert!(patterns.concepts.iter().all(Option::is_some));
        assert_eq!(patterns.noise.len(), 4);
        assert!(patterns.separators.is_some() && patterns.words.is_some());
    }

    #[test]
    fn the_same_thing_in_other_words_is_a_match() {
        let score = compare(
            "too many connections",
            "Root cause: the connection pool was exhausted after the 14:02 release",
        );
        assert!(score.is_match(), "{score:?}");
        assert_eq!(score.shared_terms[0], "connection pool exhausted");
        let score = compare("checkout returns 503", "Checkout: service unavailable");
        assert!(score.is_match(), "{score:?}");
        let score = compare("disk full on db-1", "The marketing site's colours changed");
        assert!(!score.is_match(), "{score:?}");
        // One shared word is no match, nor are the words every record holds.
        assert!(!compare("payments", "payments team offsite").is_match());
        assert!(Terms::read("the incident was an alert").is_empty());
    }

    #[test]
    fn a_record_with_a_long_history_still_says_what_was_asked() {
        let history: Vec<String> = ('a'..='z')
            .flat_map(|first| ['k', 't'].map(|last| format!("note{first}{last}")))
            .collect();
        let document = format!("The connection pool was exhausted. {}", history.join(" "));
        let score = compare("too many connections", &document);
        assert!(!score.is_match() && score.says_it_all(), "{score:?}");
        // Not all that was asked, or a single word.
        let score = compare("too many connections to the printer", &document);
        assert!(!score.says_it_all(), "{score:?}");
        assert!(!compare("payments", "payments team offsite").says_it_all());
    }

    #[test]
    fn words_are_told_by_their_stems() {
        for (words, wanted) in [
            (&["connections", "connected", "connecting"][..], "connect"),
            (&["stopped", "stops", "stopping"], "stop"),
            (&["failure", "failures"], "fail"),
            (&["queries", "query"], "query"),
            (&["status"], "status"),
            (&["db"], "db"),
            (&["\u{5951}\u{7ea6}"], "\u{5951}\u{7ea6}"),
        ] {
            for word in words {
                assert_eq!(stem(word), wanted, "{word}");
            }
        }
    }

    #[test]
    fn what_only_a_machine_reads_is_left_out() {
        let terms = Terms::read(
            "pod checkout-7d9f8b6c4-x2k9p at 10.0.0.12:8080 https://acme.com/a?b=1 550e8400-e29b-41d4-a716-446655440000 deadbeefdeadbeef",
        );
        let names: Vec<String> = terms.0.iter().map(|(term, ..)| term.name()).collect();
        assert_eq!(names, ["pod", "checkout"]);
    }

    #[test]
    fn the_database_is_asked_for_the_concepts_and_the_words() {
        let pattern = Terms::read("payment queries timing out: deadline exceeded");
        assert_eq!(
            pattern.database_pattern().as_deref(),
            Some(
                r"(?:\y(timeout|timeouts|time out|timed out|deadline exceeded|etimedout|504s?)\y)|\ypayment|\yquer|\ytim"
            )
        );
        assert_eq!(Terms::read("the of and").database_pattern(), None);
    }
}
