import MeaningMatch, {
  DEFAULT_SEMANTIC_SCORE_WEIGHT,
  EmbeddingSimilarityProvider,
  MAX_SEARCH_WORDS,
  MAX_SHARED_TERMS,
  MAX_TEXT_LENGTH,
  MEANING_CONCEPTS,
  MIN_MEANING_SIMILARITY,
  MIN_SEMANTIC_ONLY_SIMILARITY,
  MeaningConcept,
  MeaningScore,
  MeaningSearchTerms,
  MeaningTerms,
  SimilarityScorer,
} from "../../../Utils/AI/MeaningMatch";
import { describe, expect, test } from "@jest/globals";

/*
 * Contract under test - recall by meaning (issue #6798), the matcher
 * OneUptime AI's memory uses to recall a past incident or alert that says
 * the same thing happened in other words:
 *
 *  - the phrasings of one outage are one concept: "503", "5xx" and
 *    "service unavailable"; "OOMKilled" and "memory limit";
 *  - what is left are stemmed words, with the stop words, numbers, ids,
 *    hashes, addresses and links that tell records apart by nothing taken
 *    out;
 *  - records that read alike score high, records about something else
 *    score nothing, and a match says which terms made it, strongest first;
 *  - one shared word is a coincidence, not a match;
 *  - the same inputs always give the same answer, and a screenshot's
 *    megabytes are never read.
 */

function terms(text: string): Array<string> {
  return Array.from(MeaningMatch.read(text).weights.keys()).sort();
}

describe("reading a text", () => {
  test("phrasings of one outage read as one concept", () => {
    for (const [first, second] of [
      ["Checkout returns 503", "checkout: service unavailable"],
      ["5xx on payments", "Internal Server Error on payments"],
      ["pod checkout-1 OOMKilled", "checkout exceeded its memory limit"],
      ["too many connections to postgres", "connection pool exhausted"],
      ["request timed out", "context deadline exceeded"],
      ["certificate expired", "TLS handshake failed: x509"],
      ["consumer lag on orders", "orders queue backlog"],
      // A status code said in the plural is still the status code.
      ["Checkout 503s", "checkout: service unavailable"],
      ["a burst of 429s", "rate limited by the provider"],
    ]) {
      const a: MeaningTerms = MeaningMatch.read(first);
      const b: MeaningTerms = MeaningMatch.read(second);
      const shared: Array<string> = Array.from(a.weights.keys()).filter(
        (term: string): boolean => {
          return term.startsWith("#") && b.weights.has(term);
        },
      );

      expect({ first, second, shared: shared.length > 0 }).toEqual({
        first,
        second,
        shared: true,
      });
    }
  });

  test("a concept names itself as a reader would, and is not also its words", () => {
    const read: MeaningTerms = MeaningMatch.read("too many connections");

    expect(Array.from(read.weights.keys())).toEqual(["#connection-exhaustion"]);
    expect(read.labels.get("#connection-exhaustion")).toBe(
      "connection pool exhausted",
    );
  });

  test("stop words, numbers, ids, hashes, addresses and links are left out", () => {
    expect(
      terms(
        "The alert on 10.0.0.12:8080 for pod checkout-7d9f8b6c4-x2k9p (0193c0de-ffff-4aaa-8bbb-000000000001) see https://example.com/runbook?id=42 commit 3f9a2b1c4d5e6f7a8b9c",
      ),
    ).toEqual(["checkout", "commit", "pod", "see"]);
  });

  test("words are cut to a stem, so their forms match", () => {
    expect(MeaningMatch.stem("connections")).toBe(
      MeaningMatch.stem("connected"),
    );
    expect(MeaningMatch.stem("connecting")).toBe(MeaningMatch.stem("connect"));
    expect(MeaningMatch.stem("deployments")).toBe("deploy");
    expect(MeaningMatch.stem("databases")).toBe(MeaningMatch.stem("database"));
    expect(MeaningMatch.stem("services")).toBe(MeaningMatch.stem("service"));
    expect(MeaningMatch.stem("failing")).toBe("fail");
    expect(MeaningMatch.stem("failed")).toBe("fail");
    expect(MeaningMatch.stem("failure")).toBe("fail");
    expect(MeaningMatch.stem("stopped")).toBe("stop");
    expect(MeaningMatch.stem("running")).toBe("run");
    expect(MeaningMatch.stem("dependencies")).toBe("dependency");
    // What has no suffix to take stays as it is.
    expect(MeaningMatch.stem("status")).toBe("status");
    expect(MeaningMatch.stem("api")).toBe("api");
  });

  test("words in other scripts are kept, whole", () => {
    expect(terms("データベース 接続 エラー")).toEqual([
      "エラー",
      "データベース",
      "接続",
    ]);
    expect(terms("ошибка подключения")).toEqual(["ошибка", "подключения"]);
  });

  test("an empty text, or one that says nothing, has no terms", () => {
    expect(MeaningMatch.read("").weights.size).toBe(0);
    expect(MeaningMatch.read(undefined).weights.size).toBe(0);
    expect(MeaningMatch.read(null).weights.size).toBe(0);
    expect(MeaningMatch.read("the alert is on 42").weights.size).toBe(0);
  });

  test("an embedded screenshot is left out, and a long text is read only so far", () => {
    const screenshot: string = `![shot](data:image/png;base64,${"iVBORw0KGgo".repeat(200_000)})`;
    const read: MeaningTerms = MeaningMatch.read(
      `${screenshot} the database ran out of connections`,
    );

    expect(read.weights.has("#database")).toBe(true);
    expect(
      Array.from(read.weights.keys()).some((term: string): boolean => {
        return term.toLowerCase().includes("ivbor");
      }),
    ).toBe(false);

    const beyond: MeaningTerms = MeaningMatch.read(
      `${"filler ".repeat(MAX_TEXT_LENGTH)} kubernetes`,
    );

    expect(beyond.weights.has("kubernet")).toBe(false);
  });

  test("every concept has its own id, a reader's label and a pattern read without the global flag", () => {
    const ids: Set<string> = new Set<string>();

    for (const concept of MEANING_CONCEPTS as Array<MeaningConcept>) {
      expect(concept.id).toMatch(/^[a-z-]+$/);
      expect(ids.has(concept.id)).toBe(false);
      ids.add(concept.id);
      expect(concept.label.length).toBeGreaterThan(2);
      expect(concept.pattern.flags).not.toContain("g");
    }
  });
});

describe("comparing texts", () => {
  test("the same failure in other words matches, and says why", () => {
    const score: MeaningScore = MeaningMatch.compare(
      "Checkout API returning 503 errors",
      "Checkout 5xx. Root cause: the database connection pool ran out after a deploy",
    );

    expect(MeaningMatch.isMatch(score)).toBe(true);
    expect(score.sharedTerms[0]).toBe("server errors (5xx)");
    expect(score.sharedTerms).toContain("checkout");
  });

  test("a record about something else scores nothing", () => {
    const score: MeaningScore = MeaningMatch.compare(
      "Checkout API returning 503 errors",
      "Disk full on db-4. Root cause: logs filled the volume",
    );

    expect(score.similarity).toBe(0);
    expect(score.sharedTerms).toEqual([]);
    expect(MeaningMatch.isMatch(score)).toBe(false);
  });

  test("one shared word is a coincidence, not a match", () => {
    const score: MeaningScore = MeaningMatch.compare(
      "Checkout fails",
      "Checkout pods crash-looping. Root cause: a bad config map",
    );

    expect(score.sharedWordCount).toBe(1);
    expect(score.sharedConceptCount).toBe(0);
    expect(MeaningMatch.isMatch(score)).toBe(false);
  });

  test("two shared words make a match once they are close enough", () => {
    const score: MeaningScore = MeaningMatch.compare(
      "payments gateway refused card authorisations",
      "payments gateway refused authorisations for card holders",
    );

    expect(score.sharedWordCount).toBeGreaterThanOrEqual(2);
    expect(score.similarity).toBeGreaterThanOrEqual(MIN_MEANING_SIMILARITY);
    expect(MeaningMatch.isMatch(score)).toBe(true);
  });

  test("identical texts are the closest there is", () => {
    const score: MeaningScore = MeaningMatch.compare(
      "Login latency is high",
      "Login latency is high",
    );

    expect(score.similarity).toBeCloseTo(1, 5);
  });

  test("a term every record has says less than a rare one", () => {
    const ranked: Array<MeaningScore> = MeaningMatch.rank({
      query: MeaningMatch.read("checkout database timeout"),
      documents: [
        MeaningMatch.read("checkout payments"),
        MeaningMatch.read("checkout orders"),
        MeaningMatch.read("checkout database timeout on orders"),
      ],
    });

    expect(ranked[2]!.similarity).toBeGreaterThan(ranked[0]!.similarity);
    expect(ranked[2]!.similarity).toBeGreaterThan(ranked[1]!.similarity);
    // "checkout" is in every record: it leads no match.
    expect(ranked[2]!.sharedTerms[0]).not.toBe("checkout");
  });

  test("a match names at most a few terms, each once", () => {
    const score: MeaningScore = MeaningMatch.compare(
      "checkout payments orders inventory shipping database timeout latency 503",
      "checkout payments orders inventory shipping database timeout latency 503",
    );

    expect(score.sharedTerms.length).toBe(MAX_SHARED_TERMS);
    expect(new Set(score.sharedTerms).size).toBe(score.sharedTerms.length);
  });

  test("ranks every document in the order given, and the same inputs give the same answer", () => {
    const documents: Array<string> = [
      "Disk full on db-4",
      "Checkout 503s after the deploy",
      "Out of memory on worker",
    ];
    const first: Array<MeaningScore> = MeaningMatch.rank({
      query: MeaningMatch.read("checkout service unavailable after release"),
      documents: documents.map((text: string): MeaningTerms => {
        return MeaningMatch.read(text);
      }),
    });
    const second: Array<MeaningScore> = MeaningMatch.rank({
      query: MeaningMatch.read("checkout service unavailable after release"),
      documents: documents.map((text: string): MeaningTerms => {
        return MeaningMatch.read(text);
      }),
    });

    expect(first).toHaveLength(3);
    expect(first).toEqual(second);
    expect(first[1]!.similarity).toBeGreaterThan(first[0]!.similarity);
    expect(first[1]!.similarity).toBeGreaterThan(first[2]!.similarity);
  });

  test("an empty query or document matches nothing", () => {
    expect(MeaningMatch.compare("", "Disk full").similarity).toBe(0);
    expect(MeaningMatch.compare("Disk full", "").similarity).toBe(0);
    expect(
      MeaningMatch.rank({ query: MeaningMatch.read("x"), documents: [] }),
    ).toEqual([]);
  });
});

/*
 * What a search for records like a text looks for (#7673): the concepts it
 * names and the starts of its other words, which a database query turns
 * into its candidates (Server/Utils/AI/MeaningSearch).
 */
describe("the terms a search looks for", () => {
  function conceptIds(text: string): Array<string> {
    return MeaningMatch.getSearchTerms(text).concepts.map(
      (concept: MeaningConcept): string => {
        return concept.id;
      },
    );
  }

  test("a phrasing of an outage is searched by its concept, not its words", () => {
    const search: MeaningSearchTerms = MeaningMatch.getSearchTerms(
      "too many connections",
    );

    expect(conceptIds("too many connections")).toEqual([
      "connection-exhaustion",
    ]);
    // "many" and "connections" were the concept's, not words of their own.
    expect(search.wordStarts).toEqual([]);
  });

  test("the concepts come in the order MEANING_CONCEPTS lists them, each once", () => {
    expect(
      conceptIds("503 503 timed out on postgres; service unavailable again"),
    ).toEqual(["timeout", "server-errors", "database"]);
  });

  test("the other words are searched by the start every form of them shares", () => {
    const search: MeaningSearchTerms = MeaningMatch.getSearchTerms(
      "billing queries failing",
    );

    // "queries" is stemmed to "query", which shares "quer" with every form.
    expect(search.wordStarts).toContain("quer");
    expect(search.wordStarts).toContain("fail");

    for (const form of ["query", "queries", "queried"]) {
      expect(form.startsWith("quer")).toBe(true);
    }

    expect(
      MeaningMatch.getSearchTerms("connections connected connecting")
        .wordStarts,
    ).toEqual(["connect"]);
  });

  test("the words said most come first, the longest first among equals, at most MAX_SEARCH_WORDS", () => {
    const search: MeaningSearchTerms = MeaningMatch.getSearchTerms(
      "invoice invoice invoice payroll export ledger reconciliation quarterly batch scheduler worker account settlement",
    );

    expect(search.wordStarts[0]).toBe("invoic");
    expect(search.wordStarts.length).toBe(MAX_SEARCH_WORDS);
    // Among the words said once, the longer ones tell records apart better.
    expect(search.wordStarts).toContain("reconciliat");
    expect(search.wordStarts).not.toContain("batch");
  });

  test("words in other scripts are searched whole", () => {
    expect(MeaningMatch.getSearchTerms("数据库连接池耗尽").wordStarts).toEqual([
      "数据库连接池耗尽",
    ]);
  });

  test("a text that says nothing about what happened searches for nothing", () => {
    for (const text of ["", "the and of", "1234 5678", null, undefined]) {
      expect(MeaningMatch.getSearchTerms(text)).toEqual({
        concepts: [],
        wordStarts: [],
      });
    }
  });

  test("the same text always searches for the same terms", () => {
    const text: string = "Checkout 503s after the deploy of payments-api";

    expect(MeaningMatch.getSearchTerms(text)).toEqual(
      MeaningMatch.getSearchTerms(text),
    );
  });
});

describe("expanded SRE concept coverage (#13193)", () => {
  test.each([
    [
      "database-lock",
      "SQLSTATE 40P01 deadlock detected on orders table",
      "Lock wait timeout exceeded due to row lock contention",
    ],
    [
      "database-lock",
      "PostgreSQL blocking queries holding exclusive lock",
      "Migration could not obtain lock on accounts table",
    ],
    [
      "certificate",
      "cert-manager renewal failed on ingress-nginx",
      "x509 certificate expired: unknown authority in trust store",
    ],
    [
      "certificate",
      "mTLS handshake failed: PKIX path validation error",
      "Self-signed SSL cert rejected by client CA bundle",
    ],
    [
      "dns",
      "getaddrinfo ENOTFOUND payments.internal",
      "CoreDNS returning SERVFAIL and EAI_AGAIN on kube-dns lookups",
    ],
    [
      "dns",
      "NXDOMAIN from upstream nameserver",
      "nodename nor servname provided: host not found",
    ],
    [
      "cache-stampede",
      "Cache stampede hit the primary database after cache flush",
      "Thundering herd and cold cache miss storm following eviction",
    ],
    [
      "cache-stampede",
      "Dogpiling after cache invalidation caused hit rate drop",
      "Low cache hit ratio and cache thrashing on product catalog",
    ],
    [
      "thread-starvation",
      "Node.js event loop lag spiked over 5000ms (blocked event loop)",
      "Worker pool exhausted due to thread starvation and UV_THREADPOOL saturation",
    ],
    [
      "thread-starvation",
      "Goroutine leak caused run queue backlog",
      "Blocking the main thread triggered async starvation",
    ],
    [
      "rate-limited",
      "Stripe API returning 429s with Retry-After header",
      "AWS ThrottlingException: token bucket burst limit exceeded",
    ],
    [
      "queue-backlog",
      "Kafka lag spiking on orders partition lag",
      "Consumer group lag and unacked messages piling into DLQ",
    ],
    [
      "queue-backlog",
      "Poison pill caused consumer rebalance storm and backpressure",
      "Queue overflow with message backlog growing rapidly",
    ],
  ])(
    "concept %s matches paraphrases: %s <-> %s",
    (conceptId: string, first: string, second: string) => {
      const a: MeaningTerms = MeaningMatch.read(first);
      const b: MeaningTerms = MeaningMatch.read(second);
      const key: string = `#${conceptId}`;

      expect(a.weights.has(key)).toBe(true);
      expect(b.weights.has(key)).toBe(true);

      const score: MeaningScore = MeaningMatch.compare(first, second);
      expect(MeaningMatch.isMatch(score)).toBe(true);
      expect(score.sharedConceptCount).toBeGreaterThanOrEqual(1);
    },
  );

  test("CPU throttling maps to high-cpu rather than rate-limited", () => {
    const read: MeaningTerms = MeaningMatch.read(
      "Container experiencing severe CPU throttling under load",
    );

    expect(read.weights.has("#high-cpu")).toBe(true);
    expect(read.weights.has("#rate-limited")).toBe(false);
  });

  test("database lock timeout captures database-lock rather than losing lock to timeout", () => {
    const read: MeaningTerms = MeaningMatch.read(
      "Orders service hit lock timeout on postgres",
    );

    expect(read.weights.has("#database-lock")).toBe(true);
    expect(read.weights.has("#database")).toBe(true);
  });
});

describe("pluggable embedding & similarity scorer (#13193)", () => {
  test("cosineSimilarity handles valid, orthogonal, negative, zero, mismatched, and non-finite vectors", () => {
    expect(MeaningMatch.cosineSimilarity([1, 0, 0], [1, 0, 0])).toBeCloseTo(
      1,
      5,
    );
    expect(MeaningMatch.cosineSimilarity([1, 0], [0, 1])).toBe(0);
    // Opposite vectors clamp to 0.
    expect(MeaningMatch.cosineSimilarity([1, 0], [-1, 0])).toBe(0);
    expect(MeaningMatch.cosineSimilarity([3, 4], [6, 8])).toBeCloseTo(1, 5);
    expect(MeaningMatch.cosineSimilarity([], [])).toBe(0);
    expect(MeaningMatch.cosineSimilarity([1, 2], [1])).toBe(0);
    expect(MeaningMatch.cosineSimilarity([0, 0], [1, 1])).toBe(0);
    expect(MeaningMatch.cosineSimilarity([Number.NaN, 1], [1, 1])).toBe(0);
    expect(
      MeaningMatch.cosineSimilarity([Number.POSITIVE_INFINITY, 1], [1, 1]),
    ).toBe(0);
  });

  test("rankWithScorer returns deterministic TF-IDF baseline when no scorer is provided", async () => {
    const query: string = "Checkout returning 503 errors";
    const docs: Array<string> = [
      "Checkout service unavailable after deploy",
      "Disk full on analytics node",
    ];

    const expected: Array<MeaningScore> = MeaningMatch.rank({
      query: MeaningMatch.read(query),
      documents: docs.map((doc: string): MeaningTerms => {
        return MeaningMatch.read(doc);
      }),
    });
    const actual: Array<MeaningScore> = await MeaningMatch.rankWithScorer({
      query,
      documents: docs,
    });

    expect(actual).toEqual(expected);
    expect(actual[0]!.semanticSimilarity).toBeUndefined();
    expect(actual[0]!.lexicalSimilarity).toBeUndefined();
  });

  test("blends custom SimilarityScorer scores and promotes strong semantic paraphrases", async () => {
    const scorer: SimilarityScorer = {
      score: async (): Promise<Array<number>> => {
        return [0.92, 0.15];
      },
    };

    // Zero lexical overlap between query and doc[0], strong semantic score.
    const scores: Array<MeaningScore> = await MeaningMatch.rankWithScorer({
      query: "shoppers unable to complete basket",
      documents: [
        "cart finalization failing at stripe webhook",
        "nightly backup archive pruned",
      ],
      scorer,
      options: { semanticWeight: DEFAULT_SEMANTIC_SCORE_WEIGHT },
    });

    expect(scores).toHaveLength(2);
    expect(scores[0]!.lexicalSimilarity).toBe(0);
    expect(scores[0]!.semanticSimilarity).toBeCloseTo(0.92, 5);
    expect(scores[0]!.similarity).toBeCloseTo(0.46, 5);
    expect(MeaningMatch.isMatch(scores[0]!)).toBe(true);

    // Weak semantic score with zero lexical overlap does not match.
    expect(scores[1]!.semanticSimilarity).toBeCloseTo(0.15, 5);
    expect(MeaningMatch.isMatch(scores[1]!)).toBe(false);

    // Custom minSemanticOnlySimilarity threshold is respected.
    expect(
      MeaningMatch.isMatch(scores[0]!, { minSemanticOnlySimilarity: 0.95 }),
    ).toBe(false);
    expect(MIN_SEMANTIC_ONLY_SIMILARITY).toBe(0.75);
  });

  test("supports EmbeddingSimilarityProvider directly and strips embedded screenshots before embedding", async () => {
    const receivedInputs: Array<string> = [];
    const provider: EmbeddingSimilarityProvider = {
      embed: async (
        texts: ReadonlyArray<string>,
      ): Promise<Array<ReadonlyArray<number>>> => {
        receivedInputs.push(...texts);
        // Query vector [1, 0]; doc0 close [0.95, 0.31]; doc1 orthogonal [0, 1].
        return [
          [1, 0],
          [0.95, 0.31],
          [0, 1],
        ];
      },
    };

    const screenshot: string = `data:image/png;base64,${"iVBORw0KGgo".repeat(10_000)}`;
    const scores: Array<MeaningScore> = await MeaningMatch.rankWithScorer({
      query: `![shot](${screenshot}) basket finalization broken`,
      documents: ["payment capture failing", "certificate renewed cleanly"],
      scorer: provider,
      options: { semanticWeight: 0.6 },
    });

    expect(receivedInputs).toHaveLength(3);
    expect(receivedInputs[0]).not.toContain("iVBORw0KGgo");
    expect(receivedInputs[0]).toContain("[image omitted: PNG");
    expect(scores[0]!.semanticSimilarity).toBeGreaterThan(0.9);
    expect(MeaningMatch.isMatch(scores[0]!)).toBe(true);
    expect(scores[1]!.semanticSimilarity).toBe(0);
    expect(MeaningMatch.isMatch(scores[1]!)).toBe(false);
  });

  test("falls back deterministically when scorer throws, returns wrong length, or yields non-finite values", async () => {
    const query: string = "Checkout returning 503 errors";
    const docs: Array<string> = [
      "Checkout service unavailable",
      "Disk full on db-1",
    ];
    const baseline: Array<MeaningScore> = MeaningMatch.rank({
      query: MeaningMatch.read(query),
      documents: docs.map((doc: string): MeaningTerms => {
        return MeaningMatch.read(doc);
      }),
    });

    const throwingScorer: SimilarityScorer = {
      score: async (): Promise<Array<number>> => {
        throw new Error("embedding service timeout");
      },
    };
    expect(
      await MeaningMatch.rankWithScorer({
        query,
        documents: docs,
        scorer: throwingScorer,
      }),
    ).toEqual(baseline);

    const badProvider: EmbeddingSimilarityProvider = {
      embed: async (): Promise<Array<ReadonlyArray<number>>> => {
        // Wrong number of vectors (should be 3).
        return [[1, 0]];
      },
    };
    expect(
      await MeaningMatch.rankWithScorer({
        query,
        documents: docs,
        scorer: badProvider,
      }),
    ).toEqual(baseline);

    const partialNaNScorer: SimilarityScorer = {
      score: async (): Promise<Array<number>> => {
        return [Number.NaN, 1.8];
      },
    };
    const partial: Array<MeaningScore> = await MeaningMatch.rankWithScorer({
      query,
      documents: docs,
      scorer: partialNaNScorer,
    });
    // Doc 0 fell back to baseline; Doc 1 clamped 1.8 -> 1.0.
    expect(partial[0]).toEqual(baseline[0]);
    expect(partial[1]!.semanticSimilarity).toBe(1);
    expect(partial[1]!.similarity).toBeCloseTo(
      0.5 * baseline[1]!.similarity + 0.5,
      5,
    );

    expect(
      await MeaningMatch.rankWithScorer({
        query,
        documents: [],
        scorer: throwingScorer,
      }),
    ).toEqual([]);
  });
});
