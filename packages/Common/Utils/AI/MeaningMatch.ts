import PromptText from "./PromptText";

/*
 * RECALL BY MEANING (issue #6798).
 *
 * OneUptime AI's memory used to recall a past incident only when it shared
 * a monitor or a label with the one being investigated. The same failure
 * seldom arrives that way: "Checkout returns 503s" on the checkout monitor
 * and "payments: too many connections to Postgres" on another are the same
 * exhausted connection pool, and shared nothing the old match could see.
 *
 * This matches records by what their words say happened. A text is read
 * into terms:
 *
 *   - concepts: the ways an outage is described, each a set of phrasings
 *     ("OOMKilled", "out of memory", "memory limit" are one concept; so are
 *     "503", "5xx" and "service unavailable"). Two records that name the
 *     same concept in different words share it, and a concept weighs more
 *     than a plain word;
 *   - words: what is left, lower case, with the stop words, numbers, ids,
 *     hashes, addresses and links taken out, and cut to a stem
 *     ("connections", "connected" and "connecting" are one word).
 *
 * Records are compared by the cosine of their weighted terms (TF-IDF over
 * the records being compared), so a term every record has says little and
 * a rare one says a lot. A comparison also says which terms the two share,
 * strongest first, so whoever reads the match - OneUptime AI, and the
 * people who read its report - can see why it was made.
 *
 * Why not embeddings and a vector store: every install would need a
 * Postgres extension, and the project's AI provider an embeddings API
 * that not every provider has. This runs anywhere, on the data OneUptime
 * already owns, and the same inputs always give the same answer.
 *
 * Pure: no Node or browser APIs. A text is held to MAX_TEXT_LENGTH after its
 * embedded files are left out (PromptText), so no pattern here ever reads
 * a screenshot's megabytes.
 */

// The most of one text that is read, after its embedded files are left out.
export const MAX_TEXT_LENGTH: number = 4_000;

/*
 * How much a match must have in common: a similarity of at least this, and a
 * concept or at least MIN_SHARED_WORDS words in common.
 */
export const MIN_MEANING_SIMILARITY: number = 0.2;
export const MIN_SHARED_WORDS: number = 2;

// The most shared terms a comparison names.
export const MAX_SHARED_TERMS: number = 4;

/*
 * The most words of a text a search for records like it looks for, besides
 * its concepts (getSearchTerms): a long text - a whole error message - is
 * searched by what it says most, not by every word in it.
 */
export const MAX_SEARCH_WORDS: number = 8;

/*
 * Default blend weight for an optional pluggable SimilarityScorer /
 * EmbeddingSimilarityProvider: 50% semantic similarity + 50% deterministic
 * TF-IDF + concept similarity.
 */
export const DEFAULT_SEMANTIC_SCORE_WEIGHT: number = 0.5;

/*
 * Minimum semantic similarity from a pluggable scorer that qualifies a pair
 * as a match even when lexical terms do not overlap (e.g. paraphrases).
 */
export const MIN_SEMANTIC_ONLY_SIMILARITY: number = 0.75;

// A concept weighs this much more than a word.
const CONCEPT_WEIGHT: number = 2;

// What a concept term starts with, so it can never collide with a word.
const CONCEPT_PREFIX: string = "#";

// The shapes of a word the stemmer and the word filter tell apart.
const LATIN_WORD: RegExp = /^[a-z]+$/;
const LATIN_LETTERS_AND_DIGITS: RegExp = /^[a-z0-9]+$/;
const ONLY_DIGITS: RegExp = /^\p{N}+$/u;
const ANY_DIGIT: RegExp = /\p{N}/gu;
// The consonants a suffix doubles: "stopped" -> "stop", "running" -> "run".
const DOUBLED_CONSONANT: RegExp = /[bcdfgkmnprt]/;

export interface MeaningConcept {
  id: string;
  // How a reader names it, in a "why this matched" line.
  label: string;
  pattern: RegExp;
}

/*
 * The ways an outage is described, each one concept. Read from lower-case
 * text, word-bounded, with no nested quantifiers.
 */
export const MEANING_CONCEPTS: ReadonlyArray<MeaningConcept> = [
  {
    id: "out-of-memory",
    label: "out of memory",
    pattern:
      /\b(oom|oomkill|oomkilled|oom[ -]killed|out[ -]of[ -]memory|outofmemory|outofmemoryerror|memory limit|memory exhausted|memory exhaustion|memory pressure)\b/,
  },
  {
    id: "high-cpu",
    label: "high CPU",
    pattern:
      /\b(high cpu|cpu (usage|load|spike|spikes|saturation|saturated|throttling|throttled|pressure|utili[sz]ation)|cpu is high|cpu at)\b/,
  },
  {
    id: "disk-full",
    label: "disk full",
    pattern:
      /\b(disk (full|space|usage|pressure)|no space left|out of disk|filesystem (full|usage)|volume (full|usage)|inodes?)\b/,
  },
  {
    id: "connection-exhaustion",
    label: "connection pool exhausted",
    pattern:
      /\b((connection|conn|db|database) pool|too many (connections|clients)|max ?connections|pool (exhausted|exhaustion|timeout|full)|connection limit|connections exhausted|connection slots)\b/,
  },
  {
    id: "connection-refused",
    label: "connection refused",
    pattern: /\b(connection refused|econnrefused|refused to connect)\b/,
  },
  {
    id: "connection-reset",
    label: "connection reset",
    pattern:
      /\b(econnreset|connection reset|reset by peer|broken pipe|epipe)\b/,
  },
  {
    id: "database-lock",
    label: "database lock or deadlock",
    pattern:
      /\b(deadlock|deadlocks|deadlocked|(database|db) (lock|locks|locking|deadlock|deadlocks)|lock wait|lock timeout|lock timeouts|lock contention|row lock|table lock|advisory lock|exclusive lock|blocked query|blocked queries|blocking query|blocking queries|lock acquisition|waiting for lock|could not obtain lock|sqlstate 40p01|40p01)\b/,
  },
  {
    id: "timeout",
    label: "timeout",
    pattern:
      /\b(timeout|timeouts|time out|timed out|deadline exceeded|etimedout|504s?)\b/,
  },
  {
    id: "slow",
    label: "slow responses",
    pattern:
      /\b(latency|slow|slowness|slower|slowly|p95|p99|response time|response times|sluggish|lagging)\b/,
  },
  {
    id: "server-errors",
    label: "server errors (5xx)",
    pattern:
      /\b(5\d\ds?|5xxs?|internal server error|server error|server errors|bad gateway|service unavailable)\b/,
  },
  {
    id: "not-found",
    label: "not found (404)",
    pattern: /\b(404s?|not found)\b/,
  },
  {
    id: "rate-limited",
    label: "rate limiting",
    pattern:
      /\b(429s?|rate[ -]?limits?|rate[ -]?limited|rate[ -]?limiting|rate[ -]?limiter|too many requests|quota exceeded|quota exhausted|quota limit|api quota|request quota|throttled|throttling|throttlingexception|limitexceeded|token bucket|burst limit|retry after)\b/,
  },
  {
    id: "crash-loop",
    label: "crash or restart loop",
    pattern:
      /\b(crash ?loop|crashloopbackoff|crashloop|crashed|crashes|crashing|crash|restart loop|restarting|keeps restarting|restarted repeatedly|segfault|segmentation fault|panic|panicked|core dumped)\b/,
  },
  {
    id: "deploy",
    label: "deploy or release",
    pattern:
      /\b(deploy|deployed|deploying|deploys|deployment|deployments|release|released|releases|rollout|rollouts|rolled out|new version|upgrade|upgraded|upgrading)\b/,
  },
  {
    id: "rollback",
    label: "rollback",
    pattern:
      /\b(rollback|rollbacks|roll back|rolled back|rolling back|revert|reverted|reverting)\b/,
  },
  {
    id: "certificate",
    label: "TLS certificate",
    pattern:
      /\b(certificate|certificates|cert|certs|cert manager|tls|mtls|ssl|x509|pkix|handshake|ocsp|acme|letsencrypt|ca bundle|truststore|trust store|unknown authority|self signed|notafter)\b/,
  },
  {
    id: "dns",
    label: "DNS",
    pattern:
      /\b(dns|nxdomain|servfail|enotfound|eai again|getaddrinfo|coredns|kube dns|kubedns|nameserver|nameservers|name resolution|could not resolve|unable to resolve|resolve host|no such host|unknown host|host not found|nodename nor servname|ndots)\b/,
  },
  {
    id: "cache-stampede",
    label: "cache stampede or miss storm",
    pattern:
      /\b(cache stampede|thundering herd|dogpile|dogpiling|cache miss storm|cache miss spike|cache misses|cold cache|cache eviction|cache evictions|cache flush|cache flushed|cache invalidation|cache invalidated|cache thrashing|cache avalanche|cache penetration|cache breakdown|low cache hit|hit rate drop|hit ratio drop)\b/,
  },
  {
    id: "thread-starvation",
    label: "thread or event-loop starvation",
    pattern:
      /\b(event ?loop (lag|delay|blocked|blocking|starvation|stalled|stall|saturated)|blocked event ?loop|thread starvation|thread ?pool (exhausted|exhaustion|full|saturated|queue|starvation)|worker ?pool (exhausted|exhaustion|full|starvation)|worker starvation|async starvation|main thread blocked|blocking the main thread|goroutine leak|goroutine explosion|gil contention|uv threadpool|run queue (saturation|saturated|backlog)|event ?loop)\b/,
  },
  {
    id: "database",
    label: "database",
    pattern:
      /\b(database|databases|db|postgres|postgresql|mysql|mariadb|mongo|mongodb|redis|sql|clickhouse|cassandra|dynamodb|elasticsearch|opensearch)\b/,
  },
  {
    id: "queue-backlog",
    label: "queue backlog",
    pattern:
      /\b(queue (depth|backlog|lag|size|growing|full|overflow|saturated|stalled|congestion)|consumer (lag|group lag|stalled|rebalance)|kafka lag|partition lag|offset lag|message backlog|messages queued|unacked messages|unacknowledged messages|backlog|back ?pressure|dead[ -]?letter|dlq|poison (pill|message)|rebalance storm)\b/,
  },
  {
    id: "auth",
    label: "authentication or permissions",
    pattern:
      /\b(authentication|authorization|unauthorized|unauthorised|forbidden|401|403|login failure|login failures|invalid token|invalid credentials|expired token|permission denied|access denied)\b/,
  },
  {
    id: "network",
    label: "network",
    pattern:
      /\b(network|packet loss|no route to host|host unreachable|interface down|link down)\b/,
  },
  {
    id: "node-down",
    label: "host or node down",
    pattern:
      /\b(node (down|not ready|notready|failure|failed|unreachable)|host (down|unreachable)|instance (down|terminated|stopped|unhealthy)|server down|vm (down|stopped))\b/,
  },
  {
    id: "memory-growth",
    label: "memory growth or GC",
    pattern:
      /\b(memory leak|leak|leaks|leaking|heap usage|heap growth|heap size|gc pause|gc pressure|gc overhead|garbage collection)\b/,
  },
  {
    id: "configuration",
    label: "configuration",
    pattern:
      /\b(config|configs|configuration|configmap|misconfigured|misconfiguration|environment variable|environment variables|env var|env vars|feature flag|feature flags)\b/,
  },
  {
    id: "expiry",
    label: "expiry",
    pattern:
      /\b(expired|expiry|expires|expiration|expiring|renewal failed|renew failed|revoked)\b/,
  },
  {
    id: "dependency",
    label: "a dependency",
    pattern:
      /\b(upstream|downstream|dependency|dependencies|third[ -]party|external api|external service)\b/,
  },
  {
    id: "capacity",
    label: "scaling or capacity",
    pattern:
      /\b(autoscale|autoscaler|autoscaling|scaled up|scaled down|scaling|replica|replicas|hpa|capacity)\b/,
  },
  {
    id: "outage",
    label: "outage",
    pattern:
      /\b(outage|is down|went down|offline|not responding|unresponsive)\b/,
  },
];

// Words that say nothing about what happened.
const STOP_WORDS: ReadonlySet<string> = new Set<string>([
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
  // Every record is one of these: they tell two records apart by nothing.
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
]);

// A word's stem, where its suffixes would not take it there.
const IRREGULAR_STEMS: ReadonlyMap<string, string> = new Map<string, string>([
  ["failure", "fail"],
  ["failures", "fail"],
  ["unavailable", "unavail"],
  ["availability", "avail"],
]);

export interface MeaningTerms {
  // Each term and its weight: how often it was said, a concept weighing more.
  weights: Map<string, number>;
  // Each term as a reader recognises it: a concept's label, a word as said.
  labels: Map<string, string>;
}

/*
 * What a search for records like a text looks for (#7673): the records that
 * name one of its concepts, in any of the concept's phrasings, or say a word
 * that starts like one of its words. They are only candidates: a search
 * ranks them by meaning (rank) and keeps the matches (isMatch).
 */
export interface MeaningSearchTerms {
  // The concepts the text names, in the order MEANING_CONCEPTS lists them.
  concepts: Array<MeaningConcept>;
  /*
   * The start every form of each of its other words shares, the words said
   * most first: "connect" for "connections", "memor" for "memory" and
   * "memories". At most MAX_SEARCH_WORDS.
   */
  wordStarts: Array<string>;
}

/*
 * Optional pluggable embedding provider: maps a batch of texts to dense
 * numeric vectors. Implementations live outside MeaningMatch so deterministic
 * TF-IDF + concept matching remains the zero-dependency default.
 */
export interface EmbeddingSimilarityProvider {
  embed(texts: ReadonlyArray<string>): Promise<Array<ReadonlyArray<number>>>;
}

/*
 * Optional pluggable similarity scorer: scores each candidate document in
 * [0, 1] against `query`, in the same order. Can wrap an
 * EmbeddingSimilarityProvider or any custom semantic similarity model.
 */
export interface SimilarityScorer {
  score(data: {
    query: string;
    documents: ReadonlyArray<string>;
  }): Promise<Array<number>>;
}

export interface MeaningBlendOptions {
  // Weight in [0, 1] for the pluggable scorer; lexical gets (1 - weight).
  semanticWeight?: number | undefined;
  // Minimum semantic similarity alone to qualify a match when lexical terms differ.
  minSemanticOnlySimilarity?: number | undefined;
}

export interface MeaningScore {
  // 0 (nothing in common) to 1 (the same terms, in the same proportions).
  similarity: number;
  // The terms both texts have, strongest first, as a reader recognises them.
  sharedTerms: Array<string>;
  sharedConceptCount: number;
  sharedWordCount: number;
  // Present only when blended with a pluggable SimilarityScorer.
  lexicalSimilarity?: number | undefined;
  semanticSimilarity?: number | undefined;
}

export default class MeaningMatch {
  /*
   * A text's terms. Empty for empty text, and for text with nothing in it
   * that says what happened.
   */
  public static read(text: string | null | undefined): MeaningTerms {
    const terms: MeaningTerms = {
      weights: new Map<string, number>(),
      labels: new Map<string, string>(),
    };

    if (!text) {
      return terms;
    }

    let cleaned: string = MeaningMatch.clean(text);

    for (const concept of MEANING_CONCEPTS) {
      const global: RegExp = new RegExp(concept.pattern.source, "g");
      const matches: RegExpMatchArray | null = cleaned.match(global);

      if (!matches || matches.length === 0) {
        continue;
      }

      const term: string = `${CONCEPT_PREFIX}${concept.id}`;
      MeaningMatch.add(terms, term, CONCEPT_WEIGHT * matches.length);
      terms.labels.set(term, concept.label);

      /*
       * What a concept said is the concept's, not words of its own: "too
       * many connections" is the exhausted pool, not also "many".
       */
      cleaned = cleaned.replace(global, " ");
    }

    for (const word of cleaned.split(/[^\p{L}\p{N}]+/u)) {
      if (!MeaningMatch.isMeaningfulWord(word)) {
        continue;
      }

      const stem: string = MeaningMatch.stem(word);

      MeaningMatch.add(terms, stem, 1);

      if (!terms.labels.has(stem)) {
        terms.labels.set(stem, word);
      }
    }

    return terms;
  }

  /*
   * How close each of `documents` is to `query`, in the order given. The
   * weight of a term is how often a text says it, scaled by how rare it is
   * across the query and the documents: compared together, so a term every
   * one of them has says little.
   */
  public static rank(data: {
    query: MeaningTerms;
    documents: Array<MeaningTerms>;
  }): Array<MeaningScore> {
    const all: Array<MeaningTerms> = [data.query, ...data.documents];
    const documentFrequency: Map<string, number> = new Map<string, number>();

    for (const terms of all) {
      for (const term of terms.weights.keys()) {
        documentFrequency.set(term, (documentFrequency.get(term) || 0) + 1);
      }
    }

    const inverse: (term: string) => number = (term: string): number => {
      return (
        Math.log((all.length + 1) / ((documentFrequency.get(term) || 0) + 1)) +
        1
      );
    };

    const queryVector: Map<string, number> = MeaningMatch.vector(
      data.query,
      inverse,
    );
    const queryNorm: number = MeaningMatch.norm(queryVector);

    return data.documents.map((document: MeaningTerms): MeaningScore => {
      const documentVector: Map<string, number> = MeaningMatch.vector(
        document,
        inverse,
      );
      const documentNorm: number = MeaningMatch.norm(documentVector);

      const shared: Array<{ term: string; contribution: number }> = [];
      let dot: number = 0;

      for (const [term, weight] of queryVector) {
        const other: number | undefined = documentVector.get(term);

        if (other === undefined) {
          continue;
        }

        dot += weight * other;
        shared.push({ term, contribution: weight * other });
      }

      const similarity: number =
        queryNorm > 0 && documentNorm > 0
          ? Math.min(1, dot / (queryNorm * documentNorm))
          : 0;

      shared.sort(
        (
          a: { term: string; contribution: number },
          b: { term: string; contribution: number },
        ): number => {
          return b.contribution - a.contribution || (a.term < b.term ? -1 : 1);
        },
      );

      const sharedTerms: Array<string> = [];

      for (const { term } of shared) {
        const label: string =
          document.labels.get(term) || data.query.labels.get(term) || term;

        if (!sharedTerms.includes(label)) {
          sharedTerms.push(label);
        }

        if (sharedTerms.length >= MAX_SHARED_TERMS) {
          break;
        }
      }

      const sharedConceptCount: number = shared.filter(
        (item: { term: string }): boolean => {
          return item.term.startsWith(CONCEPT_PREFIX);
        },
      ).length;

      return {
        similarity,
        sharedTerms,
        sharedConceptCount,
        sharedWordCount: shared.length - sharedConceptCount,
      };
    });
  }

  /*
   * Whether a comparison is a match worth naming: close enough, and sharing
   * a concept or more than one word - one shared word ("checkout") is a
   * coincidence, not a recurrence. When a pluggable semantic scorer was
   * blended in, a high semantic similarity also qualifies as a match.
   */
  public static isMatch(
    score: MeaningScore,
    options?: { minSemanticOnlySimilarity?: number | undefined },
  ): boolean {
    if (
      score.similarity >= MIN_MEANING_SIMILARITY &&
      (score.sharedConceptCount > 0 ||
        score.sharedWordCount >= MIN_SHARED_WORDS)
    ) {
      return true;
    }

    const semanticFloor: number =
      typeof options?.minSemanticOnlySimilarity === "number" &&
      Number.isFinite(options.minSemanticOnlySimilarity)
        ? Math.max(0, Math.min(1, options.minSemanticOnlySimilarity))
        : MIN_SEMANTIC_ONLY_SIMILARITY;

    return (
      typeof score.semanticSimilarity === "number" &&
      Number.isFinite(score.semanticSimilarity) &&
      score.semanticSimilarity >= semanticFloor &&
      score.similarity >= MIN_MEANING_SIMILARITY
    );
  }

  /*
   * Cosine similarity between two dense embedding vectors, clamped to [0, 1].
   * Returns 0 for empty, mismatched, zero-norm, or non-finite vectors.
   */
  public static cosineSimilarity(
    a: ReadonlyArray<number>,
    b: ReadonlyArray<number>,
  ): number {
    if (a.length === 0 || a.length !== b.length) {
      return 0;
    }

    let dot: number = 0;
    let normA: number = 0;
    let normB: number = 0;

    for (let index: number = 0; index < a.length; index++) {
      const va: number = a[index]!;
      const vb: number = b[index]!;

      if (!Number.isFinite(va) || !Number.isFinite(vb)) {
        return 0;
      }

      dot += va * vb;
      normA += va * va;
      normB += vb * vb;
    }

    if (normA <= 0 || normB <= 0) {
      return 0;
    }

    const cosine: number = dot / (Math.sqrt(normA) * Math.sqrt(normB));

    return Math.max(0, Math.min(1, cosine));
  }

  /*
   * Adapts an EmbeddingSimilarityProvider into a SimilarityScorer. Embedded
   * data URLs are stripped and inputs are capped to MAX_TEXT_LENGTH before
   * reaching the embedding provider.
   */
  public static createEmbeddingScorer(
    provider: EmbeddingSimilarityProvider,
  ): SimilarityScorer {
    return {
      score: async (data: {
        query: string;
        documents: ReadonlyArray<string>;
      }): Promise<Array<number>> => {
        if (data.documents.length === 0) {
          return [];
        }

        const inputs: Array<string> = [
          PromptText.field(data.query, { maxLength: MAX_TEXT_LENGTH }),
          ...data.documents.map((doc: string): string => {
            return PromptText.field(doc, { maxLength: MAX_TEXT_LENGTH });
          }),
        ];
        const embeddings: Array<ReadonlyArray<number>> =
          await provider.embed(inputs);

        if (embeddings.length !== inputs.length) {
          throw new Error(
            `Embedding provider returned ${embeddings.length} vectors for ${inputs.length} inputs`,
          );
        }

        const queryVector: ReadonlyArray<number> = embeddings[0]!;

        return embeddings
          .slice(1)
          .map((docVector: ReadonlyArray<number>): number => {
            return MeaningMatch.cosineSimilarity(queryVector, docVector);
          });
      },
    };
  }

  /*
   * Ranks `documents` against `query`, optionally blending an external
   * SimilarityScorer or EmbeddingSimilarityProvider with the deterministic
   * TF-IDF + concept baseline. Never throws: if no scorer is given, or if
   * the scorer fails or returns malformed scores, falls back cleanly to the
   * deterministic baseline scores.
   */
  public static async rankWithScorer(data: {
    query: string | null | undefined;
    documents: ReadonlyArray<string | null | undefined>;
    scorer?: SimilarityScorer | EmbeddingSimilarityProvider | null | undefined;
    options?: MeaningBlendOptions | undefined;
  }): Promise<Array<MeaningScore>> {
    if (data.documents.length === 0) {
      return [];
    }

    const queryText: string = data.query || "";
    const documentTexts: Array<string> = data.documents.map(
      (doc: string | null | undefined): string => {
        return doc || "";
      },
    );

    const baseline: Array<MeaningScore> = MeaningMatch.rank({
      query: MeaningMatch.read(queryText),
      documents: documentTexts.map((doc: string): MeaningTerms => {
        return MeaningMatch.read(doc);
      }),
    });

    if (!data.scorer || !queryText.trim()) {
      return baseline;
    }

    const resolvedScorer: SimilarityScorer =
      "embed" in data.scorer
        ? MeaningMatch.createEmbeddingScorer(data.scorer)
        : data.scorer;

    const rawWeight: number =
      typeof data.options?.semanticWeight === "number" &&
      Number.isFinite(data.options.semanticWeight)
        ? data.options.semanticWeight
        : DEFAULT_SEMANTIC_SCORE_WEIGHT;
    const semanticWeight: number = Math.max(0, Math.min(1, rawWeight));

    try {
      const semanticScores: Array<number> = await resolvedScorer.score({
        query: PromptText.field(queryText, { maxLength: MAX_TEXT_LENGTH }),
        documents: documentTexts.map((doc: string): string => {
          return PromptText.field(doc, { maxLength: MAX_TEXT_LENGTH });
        }),
      });

      if (
        !Array.isArray(semanticScores) ||
        semanticScores.length !== baseline.length
      ) {
        return baseline;
      }

      return baseline.map(
        (lexical: MeaningScore, index: number): MeaningScore => {
          const rawSemantic: number | undefined = semanticScores[index];

          if (
            typeof rawSemantic !== "number" ||
            !Number.isFinite(rawSemantic)
          ) {
            return lexical;
          }

          const semantic: number = Math.max(0, Math.min(1, rawSemantic));
          const blended: number = Math.max(
            0,
            Math.min(
              1,
              (1 - semanticWeight) * lexical.similarity +
                semanticWeight * semantic,
            ),
          );

          return {
            ...lexical,
            similarity: blended,
            lexicalSimilarity: lexical.similarity,
            semanticSimilarity: semantic,
          };
        },
      );
    } catch {
      // Deterministic fallback whenever the optional pluggable scorer fails.
      return baseline;
    }
  }

  /*
   * One comparison: how close `document` is to `query`, with the two of
   * them as the whole collection.
   */
  public static compare(
    query: string | null | undefined,
    document: string | null | undefined,
  ): MeaningScore {
    return MeaningMatch.rank({
      query: MeaningMatch.read(query),
      documents: [MeaningMatch.read(document)],
    })[0]!;
  }

  /*
   * What a search for records like `text` looks for (#7673): the concepts
   * it names, and the starts of its other words - the words said most
   * first, the longest first among those said as often, as a longer word
   * tells records apart better. Empty for text with nothing in it that says
   * what happened.
   */
  public static getSearchTerms(
    text: string | null | undefined,
  ): MeaningSearchTerms {
    const terms: MeaningTerms = MeaningMatch.read(text);

    const concepts: Array<MeaningConcept> = MEANING_CONCEPTS.filter(
      (concept: MeaningConcept): boolean => {
        return terms.weights.has(`${CONCEPT_PREFIX}${concept.id}`);
      },
    );

    const words: Array<[string, number]> = Array.from(terms.weights.entries())
      .filter(([term]: [string, number]): boolean => {
        return !term.startsWith(CONCEPT_PREFIX);
      })
      .sort((a: [string, number], b: [string, number]): number => {
        return (
          b[1] - a[1] || b[0].length - a[0].length || (a[0] < b[0] ? -1 : 1)
        );
      });

    const wordStarts: Array<string> = [];

    for (const [stem] of words) {
      const start: string = MeaningMatch.wordStart(stem);

      if (!wordStarts.includes(start)) {
        wordStarts.push(start);
      }

      if (wordStarts.length >= MAX_SEARCH_WORDS) {
        break;
      }
    }

    return { concepts, wordStarts };
  }

  // A word's stem: "connections", "connected", "connecting" -> "connect".
  public static stem(word: string): string {
    const irregular: string | undefined = IRREGULAR_STEMS.get(word);

    if (irregular) {
      return irregular;
    }

    // Only Latin words have the suffixes below.
    if (!LATIN_WORD.test(word) || word.length <= 3) {
      return word;
    }

    let stem: string = word;

    if (stem.endsWith("ies") && stem.length > 4) {
      stem = `${stem.slice(0, -3)}y`;
    } else if (
      stem.endsWith("s") &&
      !stem.endsWith("ss") &&
      !stem.endsWith("us") &&
      !stem.endsWith("is")
    ) {
      stem = stem.slice(0, -1);
    }

    for (const suffix of ["ing", "ed"]) {
      if (stem.endsWith(suffix) && stem.length - suffix.length >= 3) {
        stem = MeaningMatch.undouble(stem.slice(0, -suffix.length));
        break;
      }
    }

    for (const suffix of ["ion", "ment", "ness", "ly"]) {
      if (stem.endsWith(suffix) && stem.length - suffix.length >= 4) {
        stem = stem.slice(0, -suffix.length);
        break;
      }
    }

    if (stem.endsWith("e") && stem.length > 4) {
      stem = stem.slice(0, -1);
    }

    return stem;
  }

  /*
   * The text a pattern reads: embedded files left out and held to a length,
   * lower case, with links, ids, addresses and hashes taken out.
   */
  private static clean(text: string): string {
    return PromptText.field(text, { maxLength: MAX_TEXT_LENGTH })
      .toLowerCase()
      .replace(/\b(https?|wss?|ftp):\/\/\S+/g, " ")
      .replace(
        /\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/g,
        " ",
      )
      .replace(/\b\d{1,3}(\.\d{1,3}){3}(:\d+)?\b/g, " ")
      .replace(/\b[0-9a-f]{12,}\b/g, " ")
      .replace(/[_./:\\-]+/g, " ");
  }

  private static isMeaningfulWord(word: string): boolean {
    if (!word || STOP_WORDS.has(word)) {
      return false;
    }

    // A number, or what only a machine reads: "7d9f8b6c4", "x2k9p".
    if (ONLY_DIGITS.test(word)) {
      return false;
    }

    const digits: number = (word.match(ANY_DIGIT) || []).length;

    if (digits > 0 && (digits >= 2 || word.length > 5)) {
      return false;
    }

    // A Latin word of one or two letters says little; a CJK one may say a lot.
    if (LATIN_LETTERS_AND_DIGITS.test(word)) {
      return word.length >= 3;
    }

    return word.length >= 2;
  }

  /*
   * The start every form of a stemmed word shares: a stem the stemmer left
   * ending in "y" ("dependency", also the stem of "dependencies"; "memory")
   * loses it, so a search finds "dependencies" and "memories" as well.
   */
  private static wordStart(stem: string): string {
    if (LATIN_WORD.test(stem) && stem.length > 4 && stem.endsWith("y")) {
      return stem.slice(0, -1);
    }

    return stem;
  }

  // "stopp" -> "stop", "runn" -> "run"; "fall", "pass" and "buzz" stay.
  private static undouble(stem: string): string {
    const last: string = stem.charAt(stem.length - 1);

    if (
      stem.length >= 4 &&
      last === stem.charAt(stem.length - 2) &&
      DOUBLED_CONSONANT.test(last)
    ) {
      return stem.slice(0, -1);
    }

    return stem;
  }

  private static add(terms: MeaningTerms, term: string, weight: number): void {
    terms.weights.set(term, (terms.weights.get(term) || 0) + weight);
  }

  private static vector(
    terms: MeaningTerms,
    inverse: (term: string) => number,
  ): Map<string, number> {
    const vector: Map<string, number> = new Map<string, number>();

    for (const [term, weight] of terms.weights) {
      // Saying a word ten times does not make it ten times as telling.
      vector.set(term, (1 + Math.log(weight)) * inverse(term));
    }

    return vector;
  }

  private static norm(vector: Map<string, number>): number {
    let sum: number = 0;

    for (const value of vector.values()) {
      sum += value * value;
    }

    return Math.sqrt(sum);
  }
}
