"use strict";

/**
 * The container agents (DockerAgent, PodmanAgent, DockerSwarmAgent) and the
 * Kubernetes agent's DaemonSet ship a baked-in OpenTelemetry Collector config.
 * Container runtimes record no severity on a log line, only the stream it was
 * written to, so the config has to derive one. It does that with one chain of
 * stanza operators, duplicated in all four configs:
 *
 *   severity-router                 the FIRST route that holds:
 *     parse-klog-severity           klog/glog's letter: I W E F
 *     add-exception-severity        an exception's header: ERROR
 *     add-warning-severity          a Python or Node warning category: WARN
 *     parse-numeric-severity        pino/bunyan's "level":30
 *     ...                           each anchored on where its format keeps it
 *   default, each read once and its finding checked:
 *     parse-severity-from-body      a level word in the line's preamble
 *     parse-severity-field          ...or as the value of a level field
 *     parse-slog-severity           slog's levels between its names
 *   with nothing read:
 *     add-fallback-severity         on stdout: INFO
 *     remove-unread-severity        on stderr: no severity
 *   severity-parser                 the text -> the OTel severity number
 *   remove-severity-attr            drop the scratch attribute
 *   severity-unspecified            the end
 *
 * HOW IT GOT HERE.
 *
 * First the severity was the stream alone: stderr -> ERROR, stdout -> INFO.
 * Then a level keyword was read off the body, and the stream kept as the
 * fallback; that read was first an unanchored scan, which escalated prose
 * ("Recovered from panic" -> Fatal) and inverted logfmt ("level=error" ->
 * Information), and was made field-aware: a keyword counts only in the line's
 * PREAMBLE or as the value of a level FIELD (see parse-severity-from-body in
 * the configs).
 *
 * Issue #10972: the field-aware read still missed common formats, and every
 * line it missed on stderr was stored as Error. A time ending in "Z" (hclog,
 * zap's console encoder, Spring Boot 3, MySQL, Traefik, Rust's tracing) ended
 * the preamble, so "2026-11-23T18:58:14.670Z [INFO]" read nothing; hclog's
 * JSON key is "@level"; klog's level is a letter glued to the date;
 * PostgreSQL's informational level is "LOG", after its time zone. Programs
 * write all their logs to stderr more often than not (klog, zap's production
 * config, logrus, hclog, Python's logging, PostgreSQL), so their INFO and
 * WARN lines were Errors, and `filters.logs.minSeverity: ERROR` kept them.
 *
 * So the chain now reads those formats, and an unread line on stderr is no
 * longer claimed as ERROR: stderr is where programs write their diagnostics,
 * all of them, and a line there that names no level says nothing about its
 * level. It is stored with no severity (Unspecified), which the minSeverity
 * filter keeps, as the API-mode tailer keeps every line it cannot read. An
 * unread line on stdout is still INFO: stdout is a program's ordinary output.
 * The errors that name no level still read as ERROR, by their shape: a
 * traceback, an uncaught exception, a panic (add-exception-severity).
 *
 * WHAT IS TESTED HERE.
 *
 * Nothing compiles this chain, and `otelcol validate` only proves each
 * operator is well-formed. So:
 *
 *   1. structure  — every operator, in order, and an operator graph in which
 *                   nothing is unreachable, every branch converges, and no
 *                   reader that searches the whole line runs twice;
 *   2. escaping   — each route's regex and its parser's regex are the same
 *                   pattern after their two different layers of quoting;
 *   3. coverage   — every text a parser can capture, and every level an `add`
 *                   writes, resolves to a real OTel severity number;
 *   4. ingest     — every number the chain emits is a real LogSeverity;
 *   5. behaviour  — the corpus (Utils/LogSeverityCorpus.js: real lines, many
 *                   captured from the programs themselves) reads as a human
 *                   reads it, through each config's own operators, and prose
 *                   that merely mentions a level word is not read;
 *   6. regression — the chain as it shipped in 17.0.0 really did misread the
 *                   corpus the way it says, and the unanchored scan's
 *                   mistakes stay fixed;
 *   7. cost       — every reader is linear on pathological input in
 *                   JavaScript's backtracking engine, which the API-mode
 *                   tailer runs these patterns through;
 *   8. lockstep   — the four configs carry one identical chain.
 *
 * Tests/Ops/agent-log-severity-behaviour.sh runs the same corpus through the
 * real collector, with each config as it ships.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");

const {
  AGENTS,
  KUBERNETES_CONFIGMAP_PATH,
  KUBERNETES_SOURCE,
  REPO_ROOT,
  readChainConfigs,
} = require("./Utils/AgentLogSeverityConfigs.js");
const behaviour = require("./Utils/LogSeverityBehaviour.js");
const { CASES, PROSE } = require("./Utils/LogSeverityCorpus.js");
const {
  READ_CHECK_EXPR,
  STDOUT_ROUTE_EXPR,
  USER_LEVEL_ROUTE_EXPR,
  chainReaders,
  classify,
  compileRe2AsJs,
  extractMatchesPattern,
  indexOperatorsById,
  isBodyRoute,
  matchesEveryLine,
  oneUptimeLogSeverity,
  outputTargets,
  resolveSeverityNumber,
  severityKeywordsFromRegex,
  timeLayoutAsJs,
  unescapeGoStringLiteral,
} = require("./Utils/StanzaSeverity.js");

/**
 * The router's routes, in the order they must be tried. Order is meaning
 * here: stanza takes the FIRST route whose expression holds, so a reader that
 * knows exactly where a format keeps its level (klog's letter, an
 * exception's header, pino's top-level number, the formats of issue #11226
 * that keep it in a place of their own) goes before the general read, which
 * would otherwise find a level field further along the same line. Each is
 * anchored at the start of the line, so its route fails at once on a line of
 * any other format.
 */
const ROUTE_OUTPUTS = [
  "parse-klog-severity",
  "add-exception-severity",
  "add-warning-severity",
  "parse-numeric-severity",
  "parse-mongodb-severity",
  "parse-cnpg-severity",
  "parse-clef-severity",
  "add-clef-information",
  "parse-redis-severity",
  "parse-nest-severity",
  "parse-logrus-severity",
  "parse-mysql-severity",
  "parse-jul-severity",
  "parse-sidekiq-severity",
  "parse-php-severity",
  "parse-gitea-severity",
];

/**
 * The readers a line none of the routes takes goes on to, in turn, each with
 * the check after it and where that sends a line it read nothing off: the
 * general read's preamble, then its level field, then slog's levels between
 * their names, so a line the general read reads keeps that level. Each
 * searches the whole line, so each runs once (issue #12463): its pattern
 * matches every line, and the check hands the line to the severity parser
 * when it lifted a level.
 */
const WHOLE_LINE_READERS = {
  "parse-severity-from-body": {
    check: "severity-preamble-read",
    next: "parse-severity-field",
  },
  "parse-severity-field": {
    check: "severity-field-read",
    next: "parse-slog-severity",
  },
  "parse-slog-severity": {
    check: "severity-slog-read",
    next: "remove-unread-severity",
  },
};

/** Every reader, in the order a line is offered to them; the stdout fallback last. */
const READERS = [
  ...ROUTE_OUTPUTS,
  ...Object.keys(WHOLE_LINE_READERS),
  "add-fallback-severity",
];

/** The level each `add` operator writes. */
const ADDED_LEVELS = {
  "add-exception-severity": "ERROR",
  "add-warning-severity": "WARN",
  "add-clef-information": "INFO",
  "add-fallback-severity": "INFO",
};

/** The readers that lift a text with a regex_parser. */
const REGEX_READERS = READERS.filter((id) => {
  return !Object.prototype.hasOwnProperty.call(ADDED_LEVELS, id);
});

/** The readers the router routes to, each behind a test of its own pattern. */
const ROUTED_REGEX_READERS = ROUTE_OUTPUTS.filter((id) => {
  return REGEX_READERS.includes(id);
});

/** The chain, in the order the operators must appear in the list. */
const SEVERITY_CHAIN_IDS = [
  "severity-router",
  ...ROUTE_OUTPUTS,
  ...Object.entries(WHOLE_LINE_READERS).flatMap(([id, { check }]) => {
    return [id, check];
  }),
  "add-fallback-severity",
  "remove-unread-severity",
  "severity-parser",
  "remove-severity-attr",
  "severity-unspecified",
];

/** The type each of those operators must be. */
const OPERATOR_TYPES = {
  "severity-router": "router",
  ...Object.fromEntries(
    READERS.map((id) => {
      return [id, REGEX_READERS.includes(id) ? "regex_parser" : "add"];
    }),
  ),
  ...Object.fromEntries(
    Object.values(WHOLE_LINE_READERS).map(({ check }) => {
      return [check, "router"];
    }),
  ),
  "remove-unread-severity": "remove",
  "severity-parser": "severity_parser",
  "remove-severity-attr": "remove",
  "severity-unspecified": "noop",
};

/** The scratch attribute the chain writes and must clean up again. */
const SCRATCH_ATTRIBUTE = "attributes.severity_text";

/**
 * The chain's operators, in chain order, or a hard error naming what is
 * missing. Loud on purpose: every test below reaches into these, and "cannot
 * read property 'regex' of undefined" is a bad way to be told the chain is
 * gone.
 */
function severityChain(source, operators) {
  const byId = indexOperatorsById(operators);
  const missing = SEVERITY_CHAIN_IDS.filter((id) => {
    return !byId.has(id);
  });

  if (missing.length > 0) {
    throw new Error(
      `${source}: severity chain is missing ${missing.join(", ")}`,
    );
  }

  return SEVERITY_CHAIN_IDS.map((id) => {
    return byId.get(id);
  });
}

/**
 * Every config the chain ships in: an agent's whole operator list, or the
 * Kubernetes agent's chain on its own.
 */
const CONFIGS = readChainConfigs();

/** The pattern a regex_parser of the chain uses. */
function parserPattern(operators, id) {
  return indexOperatorsById(operators).get(id).regex;
}

/** The RE2 pattern of the route that leads to `output`. */
function routePattern(operators, output) {
  const router = indexOperatorsById(operators).get("severity-router");
  const route = router.routes.find((candidate) => {
    return candidate.output === output;
  });

  return extractMatchesPattern(route.expr);
}

/*
 * THE CHAIN AS IT SHIPPED IN 17.0.0 (and up to issue #10972), kept so the
 * suite can show what it did to the corpus: one route, the field-aware read,
 * and a stream fallback of stderr -> ERROR, stdout -> INFO.
 */
const CHAIN_AS_SHIPPED_IN_17_0_0 = {
  pattern: String.raw`(?i)(?:^(?:[^A-Za-z"\n]|[A-Za-z][A-Za-z0-9_]*[ \t]*[.:=,/>|)}\]-])*?|(?:^|[\s,{\[])"?(?:log[._]?level|severity_?text|severity|levelname|level|lvl)"?[ \t]*[:=][ \t]*"?)(?P<severity_text>TRACE|DEBUG|INFO|NOTICE|WARNING|WARN|EMERGENCY|EMERG|ALERT|CRITICAL|CRIT|ERROR|ERR|FATAL|PANIC)(?:$|[\s\]:=,)"}|>])`,
  severityParser: {
    mapping: {
      warn: ["warning"],
      error: ["err", "crit", "critical"],
      fatal: ["panic", "alert", "emerg", "emergency"],
      info: ["notice"],
    },
  },
};

function severityAsShippedIn17(body, stream) {
  const match = compileRe2AsJs(CHAIN_AS_SHIPPED_IN_17_0_0.pattern).exec(body);
  const text = match
    ? match.groups.severity_text
    : stream === "stderr"
      ? "ERROR"
      : "INFO";

  return oneUptimeLogSeverity(
    resolveSeverityNumber(text, CHAIN_AS_SHIPPED_IN_17_0_0.severityParser),
  );
}

/**
 * Pathological bodies for the backtracking engine, each as a function of a
 * repetition count. Shapes that could blow up any of the readers: long runs
 * of letters and digits, of separators, of colour codes, of timestamps, of
 * JSON pairs, of what looks like a package path or a file and line.
 */
const PATHOLOGICAL = {
  letters: (n) => "a".repeat(n),
  alnum: (n) => "a1".repeat(n),
  wordDot: (n) => "ab. ".repeat(n),
  wordDash: (n) => "a -".repeat(n),
  equals: (n) => "x=".repeat(n),
  levelEquals: (n) => `${"level=".repeat(n)}error`,
  brackets: (n) => `${"[".repeat(n)}ERROR`,
  bracketsThenNothing: (n) => `${"[".repeat(n)}x`,
  tabs: (n) => `${"\t ".repeat(n)}ERROR`,
  zuluThenBracket: (n) => "0Z]".repeat(n),
  zuluThenDash: (n) => "0Z -".repeat(n),
  zoneThenDash: (n) => "UTC -".repeat(n),
  colourColon: (n) => "\u001b[0m:".repeat(n),
  colours: (n) => `${"\u001b[0m".repeat(n)}x`,
  coloursAroundBracket: (n) =>
    `${"\u001b[0m".repeat(n)}[${"\u001b[0m".repeat(n)}x`,
  openEscapes: (n) => `${"\u001b[".repeat(n)}x`,
  timestamps: (n) => "2026-11-23T18:58:14.670Z,".repeat(n),
  timestampsWithZone: (n) => `${"2026-11-23T18:58:14.670Z UTC ".repeat(n)}x`,
  ctimes: (n) => `${"Thu Nov 26 04:02:18 2026 ".repeat(n)}x`,
  jsonStringLevels: (n) => `{${'"level":"x",'.repeat(n)}}`,
  jsonNumbers: (n) => `{${'"level":3'.repeat(n)}}`,
  jsonPairs: (n) => `{${'"a":"b",'.repeat(n)}"level":7}`,
  tracebacks: (n) => "Traceback ".repeat(n),
  packages: (n) => `${"java.".repeat(n)}x`,
  packagesThenException: (n) => `${"a.".repeat(n)}Exception`,
  fileLines: (n) => `${"/x:1: ".repeat(n)}x`,
  klogSpaces: (n) => `I1126 04:01:25.858478 ${" ".repeat(n)}1 x`,
  nodePids: (n) => "(node:1) ".repeat(n),
  camelWarning: (n) => `${"A".repeat(n)}Warning`,
  warningFileThenNothing: (n) => `/app/x.py:1: ${"A".repeat(n)}`,
  digitsColon: (n) => `${"1:".repeat(n)}x`,
  quotes: (n) => `${'" '.repeat(n)}x`,
  celeryProcess: (n) => `INFO/${"A".repeat(n)}`,
  // The readers of issue #11226.
  mongoDate: (n) => `{"t":{"$date":"${"x".repeat(n)}`,
  cnpgPairs: (n) =>
    `{"level":"info","ts":"x","logger":"postgres","msg":"record",${'"a":"b",'.repeat(n)}`,
  clefRenders: (n) => `{"@t":"x","@mt":"y","@r":[${'"a",'.repeat(n)}`,
  clefEscapes: (n) => `{"@t":"x","@mt":"${'\\"'.repeat(n)}`,
  redisPrefix: (n) => `${"1:M ".repeat(n)}x`,
  nestSpaces: (n) => `[Nest] 1  - 1${" ".repeat(n)}x`,
  nestDigits: (n) => `[Nest] 1  - ${"1 ".repeat(n)}x`,
  nestColours: (n) => `[Nest] 1  - 1 ${"\u001b[0m".repeat(n)}x`,
  logrusBracket: (n) => `\u001b[31mERRO\u001b[0m[${"a".repeat(n)}`,
  mysqlPrefix: (n) => `${"2026-11-27T20:39:32.776965Z 0 ".repeat(n)}x`,
  julLevels: (n) => `${"FINE".repeat(n)}: x`,
  sidekiqPairs: (n) => `pid=1 tid=a${" k=v".repeat(n)} x`,
  sidekiqEquals: (n) => `pid=1 tid=a k=${"=".repeat(n)}`,
  phpSpaces: (n) => `PHP Warning:${" ".repeat(n)}`,
  giteaToken: (n) => `2026/11/27 20:44:55 ${"a".repeat(n)}`,
  giteaParens: (n) => `2026/11/27 20:44:55 ${"()".repeat(n)}x`,
  slogLevels: (n) => " level=ERROR+".repeat(n),
  slogQuotes: (n) => `{${'"level":"INFO+'.repeat(n)}`,
  kitchenTimes: (n) => `${"8:50PM ".repeat(n)}x`,
};

describe.each([...CONFIGS.keys()])("%s: the severity chain", (source) => {
  const operators = CONFIGS.get(source);
  const byId = indexOperatorsById(operators);
  const router = byId.get("severity-router");
  const severityParser = byId.get("severity-parser");
  // Looked up in the tests rather than here, so that a config missing part
  // of the chain fails those tests and still runs the corpus.
  const chain = () => {
    return severityChain(source, operators);
  };

  test("carries every operator of the chain, in order, with the right types", () => {
    chain();

    const positions = SEVERITY_CHAIN_IDS.map((id) => {
      return operators.findIndex((operator) => {
        return operator.id === id;
      });
    });

    expect(positions).toEqual(
      [...positions].sort((a, b) => {
        return a - b;
      }),
    );

    for (const operator of chain()) {
      expect([operator.id, operator.type]).toEqual([
        operator.id,
        OPERATOR_TYPES[operator.id],
      ]);
    }
  });

  test("every operator output names an operator that exists", () => {
    for (const operator of operators) {
      for (const target of outputTargets(operator)) {
        expect(byId.has(target)).toBe(true);
      }
    }
  });

  /*
   * A stanza router has no implicit fall-through: an entry that matches no
   * route and has no `default` is dropped. The defaults are what keep every
   * line the routes do not take: on through the whole-line readers, each
   * checked, and at the end of them to INFO on stdout and to no severity at
   * all on stderr.
   */
  test("tries the readers in order, and sends what none of them reads on stderr to no severity", () => {
    expect(
      router.routes.map((route) => {
        return route.output;
      }),
    ).toEqual(["severity-parser", ...ROUTE_OUTPUTS]);
    expect(router.default).toBe("parse-severity-from-body");

    for (const [id, { check, next }] of Object.entries(WHOLE_LINE_READERS)) {
      expect([id, byId.get(id).output]).toEqual([id, check]);
      expect([
        check,
        byId.get(check).routes[0],
        byId.get(check).default,
      ]).toEqual([
        check,
        { output: "severity-parser", expr: READ_CHECK_EXPR },
        next,
      ]);
    }

    expect(byId.get("severity-preamble-read").routes).toHaveLength(1);
    expect(byId.get("severity-field-read").routes).toHaveLength(1);
    expect(byId.get("severity-slog-read").routes).toEqual([
      { output: "severity-parser", expr: READ_CHECK_EXPR },
      { output: "add-fallback-severity", expr: STDOUT_ROUTE_EXPR },
    ]);
    expect(byId.get("remove-unread-severity")).toEqual({
      type: "remove",
      id: "remove-unread-severity",
      field: SCRATCH_ATTRIBUTE,
      output: "severity-unspecified",
    });
    expect(
      chainReaders(operators).map((operator) => {
        return operator.id;
      }),
    ).toEqual(READERS);
  });

  /*
   * Issue #12463. The general read and slog's read search the whole line.
   * Behind routes, each ran twice on every line it read, once in its route's
   * test and once to lift the level, and the general read's pattern is big
   * enough that RE2 runs it in its slowest engine. Each now runs once: no
   * route tests its pattern, it is a regex_parser whose pattern matches
   * every line (its level group empty where it found none), and a check of
   * what it wrote comes after it. A route that tests the line is the router's
   * route to a reader of its own pattern, anchored at the start of the line,
   * so it fails at once on a line of any other format.
   */
  test("runs each reader that searches the whole line once: no route tests it, and its pattern matches every line", () => {
    const bodyRoutes = chain()
      .filter((operator) => {
        return operator.type === "router";
      })
      .flatMap((operator) => {
        return operator.routes
          .filter((route) => {
            return isBodyRoute(route.expr);
          })
          .map((route) => {
            return [
              operator.id,
              route.output,
              extractMatchesPattern(route.expr),
            ];
          });
      });

    expect(
      bodyRoutes.map(([routerId, output]) => {
        return [routerId, output];
      }),
    ).toEqual(
      ROUTE_OUTPUTS.map((id) => {
        return ["severity-router", id];
      }),
    );

    for (const [, output, pattern] of bodyRoutes) {
      expect([output, pattern.startsWith("^")]).toEqual([output, true]);
    }

    for (const id of Object.keys(WHOLE_LINE_READERS)) {
      const pattern = parserPattern(operators, id);

      expect([id, matchesEveryLine(pattern)]).toEqual([id, true]);

      for (const body of ["", "\n", "no level here", "level=nothing"]) {
        expect([id, body, compileRe2AsJs(pattern).test(body)]).toEqual([
          id,
          body,
          true,
        ]);
      }

      expect(byId.get(id).parse_from).toBe("body");
      expect(byId.get(id).parse_to).toBeUndefined();
    }
  });

  /*
   * Issue #11225: your own operators (logs.extraOperators, the container
   * agents' ONEUPTIME_LOG_OPERATOR_n) run before the router, and a level one
   * of them writes to attributes.severity_text is read before every reader
   * of the chain, by the one severity parser, so it means what the same word
   * means everywhere else.
   */
  test("reads a level your own operators wrote before any reader of its own", () => {
    const firstRoute = router.routes[0];

    expect(firstRoute).toEqual({
      output: "severity-parser",
      expr: USER_LEVEL_ROUTE_EXPR,
    });
    expect(
      classify(operators, "[ERROR] upstream said so", "stdout", {
        severity_text: "WARN",
      }),
    ).toEqual({
      reader: "severity-parser",
      text: "WARN",
      number: 13,
      severity: "Warning",
    });
    // Any word the agent reads, a reader token too, at the table's number.
    expect(
      classify(operators, "payment failed", "stderr", {
        severity_text: "crit",
      }).number,
    ).toBe(18);
    expect(
      classify(operators, "payment failed", "stderr", {
        severity_text: "E",
      }).severity,
    ).toBe("Error");
    // A word it does not read names no level: the parser leaves none.
    expect(
      classify(operators, "[ERROR] x", "stdout", { severity_text: "SEV1" }),
    ).toEqual({
      reader: "severity-parser",
      text: "SEV1",
      number: 0,
      severity: "Unspecified",
    });
    // Without one, the chain reads the line as before.
    expect(classify(operators, "[ERROR] x", "stdout").reader).toBe(
      "parse-severity-from-body",
    );
  });

  test("only an unread line on stdout falls back to the stream, and to INFO", () => {
    const fallbackRoute = byId
      .get("severity-slog-read")
      .routes.find((route) => {
        return route.output === "add-fallback-severity";
      });

    expect(fallbackRoute.expr).toBe(STDOUT_ROUTE_EXPR);
    expect(byId.get("add-fallback-severity").value).toBe("INFO");
  });

  /*
   * THE HONEST FALLBACK (issue #10972). The old fallback was
   * EXPR(stderr ? "ERROR" : "INFO"), so every stderr line nothing read was
   * claimed as an Error. Nothing in the chain may compute a level from the
   * stream again: the stream decides only between INFO (stdout) and no
   * severity at all (stderr).
   */
  test("no operator claims a level from the stream: an unread stderr line is not an Error", () => {
    for (const operator of chain()) {
      expect(JSON.stringify(operator)).not.toMatch(/EXPR\(/);
    }

    expect(byId.get("severity-unspecified").output).toBeUndefined();
    expect(
      classify(operators, "connecting to the database at db:5432", "stderr"),
    ).toEqual({
      reader: "severity-unspecified",
      text: null,
      number: 0,
      severity: "Unspecified",
    });
    expect(
      classify(operators, "connecting to the database at db:5432", "stdout")
        .severity,
    ).toBe("Information");
  });

  /*
   * Every reader hands its text to the severity parser, which flows on to the
   * cleanup, which flows on to the noop an unread stderr line ends at. If the
   * cleanup were reachable from only some branches, those records would ship
   * a stray `severity_text` attribute. An unread line carries the empty text
   * the whole-line readers wrote: on stdout the fallback writes INFO over it,
   * and on stderr remove-unread-severity removes it before the noop. Only a
   * line those readers have read reaches that remove, so the field is always
   * there: a remove of a field that is not would log a "field does not exist"
   * error for every unread stderr line.
   */
  test("every reader converges on the severity parser, then the cleanup, then the end", () => {
    for (const output of [...ROUTE_OUTPUTS, "add-fallback-severity"]) {
      expect([output, byId.get(output).output]).toEqual([
        output,
        "severity-parser",
      ]);
    }

    for (const { check } of Object.values(WHOLE_LINE_READERS)) {
      expect([check, byId.get(check).routes[0].output]).toEqual([
        check,
        "severity-parser",
      ]);
    }

    expect(byId.get("remove-unread-severity").field).toBe(SCRATCH_ATTRIBUTE);
    expect(byId.get("remove-unread-severity").output).toBe(
      "severity-unspecified",
    );

    for (const id of ["severity-parser", "remove-severity-attr"]) {
      expect(byId.get(id).output).toBeUndefined();
    }

    const at = (id) => {
      return operators.findIndex((operator) => {
        return operator.id === id;
      });
    };

    expect(at("remove-severity-attr")).toBe(at("severity-parser") + 1);
    expect(at("severity-unspecified")).toBe(at("remove-severity-attr") + 1);
    expect(at("severity-unspecified")).toBe(operators.length - 1);
    expect(byId.get("remove-severity-attr").field).toBe(SCRATCH_ATTRIBUTE);
    expect(severityParser.parse_from).toBe(SCRATCH_ATTRIBUTE);

    for (const id of Object.keys(ADDED_LEVELS)) {
      expect(byId.get(id).field).toBe(SCRATCH_ATTRIBUTE);
    }
  });

  test("each add operator writes its fixed level", () => {
    for (const [id, level] of Object.entries(ADDED_LEVELS)) {
      expect([id, byId.get(id).value]).toEqual([id, level]);
    }
  });

  /*
   * Whether an operator comes before the router. The Kubernetes agent's chain
   * is lifted out of its template on its own, so for it the operators before
   * the chain are read off the template's text: the same operators, in the
   * same order, as YAML lines.
   */
  const comesBeforeRouter = (operatorMatches, templatePattern) => {
    if (source !== KUBERNETES_SOURCE) {
      const index = operators.findIndex(operatorMatches);

      return index >= 0 && index < operators.indexOf(router);
    }

    const text = fs.readFileSync(KUBERNETES_CONFIGMAP_PATH, "utf8");
    const match = templatePattern.exec(text);

    return Boolean(match) && match.index < text.indexOf("id: severity-router");
  };

  /*
   * The stdout route reads attributes["log.iostream"]. That attribute is not
   * set by the receiver — an earlier `move` puts it there from the runtime's
   * own stream field. Reordered above that move, the route would see no
   * stream at all and send every unread line to INFO.
   */
  test("log.iostream is populated before the router reads it", () => {
    expect(
      comesBeforeRouter((operator) => {
        return (
          operator.type === "move" &&
          operator.from === "attributes.stream" &&
          operator.to === 'attributes["log.iostream"]'
        );
      }, /- type: move\s+id: move-stream\s+from: attributes\.stream\s+to: attributes\["log\.iostream"\]/),
    ).toBe(true);
  });

  /*
   * `body matches …` errors at runtime if body is not a string, and the router
   * then falls through to its default. An earlier `move … to: body` is what
   * guarantees body is the log text and not the parsed envelope.
   */
  test("body holds the log text by the time the router matches on it", () => {
    expect(
      comesBeforeRouter((operator) => {
        return operator.type === "move" && operator.to === "body";
      }, /- type: move\s+from: attributes\.log\s+to: body/),
    ).toBe(true);
  });

  /*
   * THE ESCAPING TEST.
   *
   * A route's pattern is a regex inside an expr-lang string literal inside a
   * YAML scalar, so it is written with doubled backslashes and escaped quotes;
   * its parser's pattern is a bare YAML scalar written with single backslashes.
   * They are different bytes on disk that must become the same RE2 pattern, and
   * nothing in the collector notices when they stop agreeing — the router
   * would admit lines the parser cannot parse (leaving them Unspecified, with
   * an error logged for each) or reject lines that carry a level.
   */
  test.each(ROUTED_REGEX_READERS)(
    "the route to %s uses its parser's pattern",
    (id) => {
      expect(routePattern(operators, id)).toBe(
        parserPattern(operators, id).replace("(?P<severity_text>", "("),
      );
      expect(byId.get(id).parse_from).toBe("body");
      // parse_to is left at its default (`attributes`), which MERGES the
      // capture into the attribute map rather than replacing it, so
      // log.iostream and log.file.path survive the parser.
      expect(byId.get(id).parse_to).toBeUndefined();
    },
  );

  /*
   * Collector 0.96.0, which a --reuse-values upgrade keeps, still expands a
   * bare $NAME in any string of its config as an environment variable
   * (0.165.0 expands only ${...}). MongoDB's reader once matched `\$date`:
   * on 0.96.0 that reached RE2 as a lone backslash and an empty variable, and
   * every MongoDB line went unread there, and only there. A literal dollar is
   * written [$], which no collector expands.
   */
  test("no pattern holds a $ that collector 0.96.0 expands as a variable", () => {
    const strings = chain()
      .flatMap((operator) => {
        return [
          operator.regex,
          ...(operator.routes || []).map((route) => {
            return route.expr;
          }),
        ];
      })
      .filter(Boolean);

    expect(strings.length).toBeGreaterThan(30);
    expect(
      strings.filter((text) => {
        return /\$[A-Za-z_{]/.test(text);
      }),
    ).toEqual([]);
  });

  test("every route's pattern compiles", () => {
    const routers = chain().filter((operator) => {
      return operator.type === "router";
    });

    expect(routers).toHaveLength(4);

    for (const route of routers.flatMap((operator) => {
      return operator.routes;
    })) {
      if (isBodyRoute(route.expr)) {
        expect(() => {
          return compileRe2AsJs(extractMatchesPattern(route.expr));
        }).not.toThrow();
      }
    }
  });

  /*
   * THE COVERAGE TEST.
   *
   * stanza's built-in `default` preset knows trace/debug/info/warn/warning/
   * error/err/fatal and nothing else. A text a parser captures but the
   * mapping cannot resolve does not error and does not drop the record:
   * severity_parser leaves it Unspecified. So every text every parser can
   * capture — the body reader's keywords, klog's letters, pino's numbers —
   * and every level an `add` writes must resolve.
   */
  test("every text the chain can produce resolves to a real severity number", () => {
    const texts = [
      ...REGEX_READERS.flatMap((id) => {
        return severityKeywordsFromRegex(parserPattern(operators, id));
      }),
      ...Object.values(ADDED_LEVELS),
    ];

    expect(texts.length).toBeGreaterThan(100);

    const unresolved = texts.filter((text) => {
      return resolveSeverityNumber(text, severityParser) === 0;
    });

    expect(unresolved).toEqual([]);
  });

  /*
   * One layer further down: OneUptime's ingest discards the severityText a
   * client sends and re-derives it from severityNumber
   * (OtelLogsIngestService.getSeverityText). A number outside the six ranges
   * lands on "Unspecified" and the Logs page cannot filter it.
   */
  test("every number the chain can emit survives OneUptime ingest as a real level", () => {
    const texts = REGEX_READERS.flatMap((id) => {
      return severityKeywordsFromRegex(parserPattern(operators, id));
    });

    for (const text of [...texts, ...Object.values(ADDED_LEVELS)]) {
      expect([
        text,
        oneUptimeLogSeverity(resolveSeverityNumber(text, severityParser)),
      ]).not.toEqual([text, "Unspecified"]);
    }
  });

  test("maps the level vocabularies each format writes onto the level it means", () => {
    const expected = {
      // klog / glog
      I: "Information",
      W: "Warning",
      E: "Error",
      F: "Fatal",
      // pino / bunyan
      10: "Trace",
      20: "Debug",
      30: "Information",
      40: "Warning",
      50: "Error",
      60: "Fatal",
      // PostgreSQL's informational level, and MySQL / MariaDB's
      LOG: "Information",
      Note: "Information",
      // .NET's console prefixes
      trce: "Trace",
      dbug: "Debug",
      fail: "Error",
      crit: "Error",
      // zerolog's and Serilog's three letters
      TRC: "Trace",
      DBG: "Debug",
      VRB: "Debug",
      INF: "Information",
      WRN: "Warning",
      FTL: "Fatal",
      PNC: "Fatal",
      // java.util.logging, .NET's full name, log15, zap's DPanic
      SEVERE: "Error",
      Information: "Information",
      eror: "Error",
      DPANIC: "Error",
      // PSR-3 / syslog, as the one table reads them (issue #11228): an
      // alert is an error that asks for action, an emergency a crash; an
      // application logger's critical is its top level, and a panic a crash.
      notice: "Information",
      alert: "Error",
      emerg: "Fatal",
      emergency: "Fatal",
      critical: "Fatal",
      panic: "Fatal",
      PNC: "Fatal",
      ERROR: "Error",
      WARN: "Warning",
      INFO: "Information",
      // Issue #11226's formats: MongoDB's letters, Redis's symbols in
      // their order, Gitea's letters, logrus's four letters, NestJS's and
      // Serilog's Verbose, java.util.logging's lower levels, MySQL's System,
      // PHP's error types, Go's log/slog between its names.
      D1: "Debug",
      D5: "Debug",
      ".": "Debug",
      "-": "Debug",
      "*": "Information",
      "#": "Warning",
      T: "Trace",
      D: "Debug",
      TRAC: "Trace",
      DEBU: "Debug",
      ERRO: "Error",
      FATA: "Fatal",
      PANI: "Fatal",
      Verbose: "Debug",
      FINEST: "Trace",
      FINER: "Debug",
      FINE: "Debug",
      CONFIG: "Debug",
      System: "Information",
      "Fatal error": "Fatal",
      "Parse error": "Fatal",
      "Recoverable fatal error": "Error",
      Deprecated: "Warning",
      "DEBUG-4": "Trace",
      "DEBUG+2": "Debug",
      "INFO+2": "Information",
      "WARN+1": "Warning",
      "ERROR+1": "Error",
      "ERROR+4": "Fatal",
      "ERROR+7": "Fatal",
    };

    for (const [text, severity] of Object.entries(expected)) {
      expect([
        text,
        oneUptimeLogSeverity(resolveSeverityNumber(text, severityParser)),
      ]).toEqual([text, severity]);
    }
  });

  /*
   * Monolog implements all eight PSR-3 levels and the body reader was written
   * for Monolog, so a keyword list that carries only six of them is a hole
   * with a name.
   */
  test("the body reader's keywords cover all eight PSR-3 levels", () => {
    const keywords = severityKeywordsFromRegex(
      parserPattern(operators, "parse-severity-from-body"),
    ).map((keyword) => {
      return keyword.toLowerCase();
    });

    for (const level of [
      "debug",
      "info",
      "notice",
      "warning",
      "error",
      "critical",
      "alert",
      "emergency",
    ]) {
      expect(keywords).toContain(level);
    }
  });

  /*
   * The general read is one read in two halves (issue #12463), its preamble
   * and its level field, and a word is a level in either place or in
   * neither: the two lift the same words, in the same order, the longer
   * before the shorter, and end them the same way.
   */
  test("the general read's two halves read the same words, ended the same way", () => {
    const preamble = parserPattern(operators, "parse-severity-from-body");
    const field = parserPattern(operators, "parse-severity-field");
    const words = (pattern) => {
      return pattern.slice(pattern.indexOf("(?P<severity_text>"));
    };

    expect(severityKeywordsFromRegex(field)).toEqual(
      severityKeywordsFromRegex(preamble),
    );
    expect(words(field)).toBe(words(preamble));
  });

  test("matching is case-insensitive, as stanza lower-cases before lookup", () => {
    for (const text of ["ERROR", "error", "Error", "eRRoR"]) {
      expect(resolveSeverityNumber(text, severityParser)).toBe(17);
    }
  });

  /*
   * THE CORPUS. Each line goes through this config's own operators, as
   * stanza runs them, and must be read by the reader the corpus names and
   * stored as the level a human reads off it.
   */
  describe("reads the level a human reads off the line", () => {
    test.each(
      CASES.map((entry) => {
        return [entry.name, entry];
      }),
    )("%s", (name, entry) => {
      const result = classify(operators, entry.body, entry.stream);

      expect({ reader: result.reader, severity: result.severity }).toEqual({
        reader: entry.reader,
        severity: entry.severity,
      });
    });

    /*
     * Prose that mentions a level word but has none. Read as a level it would
     * escalate on stdout and claim a level it does not have on stderr; it
     * must reach the stream's answer instead: INFO on stdout, nothing on
     * stderr.
     */
    test.each(PROSE)("prose is not a level: %s", (body) => {
      expect(classify(operators, body, "stdout")).toMatchObject({
        reader: "add-fallback-severity",
        severity: "Information",
      });
      expect(classify(operators, body, "stderr")).toMatchObject({
        reader: "severity-unspecified",
        severity: "Unspecified",
      });
    });
  });

  describe("how the body reader decides", () => {
    // Its preamble, then its level field, as the chain reads them: each
    // matches every line, and lifts no word where its group takes no part.
    const halves = ["parse-severity-from-body", "parse-severity-field"].map(
      (id) => {
        return compileRe2AsJs(parserPattern(operators, id));
      },
    );
    const read = (body) => {
      for (const regex of halves) {
        const text = regex.exec(body).groups.severity_text;

        if (text) {
          return text;
        }
      }

      return null;
    };

    /*
     * The alternation lists WARN before WARNING-like prefixes only where the
     * longer word comes first, and both RE2 and JS take the first alternative
     * that lets the whole pattern succeed, so "[WARNING]" captures WARNING
     * rather than a truncated WARN, and "INFORMATION" is not cut to INFO.
     */
    test("a longer keyword is not truncated to a shorter one", () => {
      expect(read("[WARNING] x")).toBe("WARNING");
      expect(read("[ERROR] x")).toBe("ERROR");
      expect(read("[CRITICAL] x")).toBe("CRITICAL");
      expect(read('{"LogLevel":"Information"}')).toBe("Information");
      expect(read("[EMERGENCY] x")).toBe("EMERGENCY");
    });

    /*
     * The preamble is read first, and only at the start of the body, so a
     * level it finds beats a level field anywhere later in the line.
     */
    test("an anchored preamble level beats a level field later in the line", () => {
      expect(read("[ERROR] could not apply level=debug")).toBe("ERROR");
      expect(read("[2026-08-31 07:25:04] app.INFO: error, retrying")).toBe(
        "INFO",
      );
      // And past a time ending in Z, which used to end the preamble and let
      // the level field win.
      expect(read("2026-11-23T18:58:14.670Z [INFO] set level=error")).toBe(
        "INFO",
      );
      expect(
        read("2026-11-26 04:02:18 UTC [27] LOG:  statement: SET level=error"),
      ).toBe("LOG");
    });

    test("the level field beats a level word quoted inside the message", () => {
      expect(read('{"msg":"error, retrying","level":"info"}')).toBe("info");
      expect(
        read('{"error":"conn refused","level":"info","msg":"retry"}'),
      ).toBe("info");
      expect(read('{"@message":"error","@level":"info"}')).toBe("info");
    });

    /*
     * Prose is not a preamble. A bare word followed by a space ends it, which
     * is the mechanism the whole escalation class rests on.
     */
    test("a bare word followed by a space ends the preamble", () => {
      expect(read("Connection error, retrying in 5s")).toBeNull();
      expect(read("Recovered from panic, continuing")).toBeNull();
      expect(read("Error, connection refused")).toBe("Error");
      expect(read("myapp - INFO - ready")).toBe("INFO");
    });

    /*
     * A time is read once, at the start of the line (after a bracket or a
     * colour code), with its letters: the T and Z of RFC 3339, a zone's
     * abbreviation, ctime's day and month. Anywhere else those letters are
     * words like any other, so prose after a time is still prose.
     */
    test("reads past a time at the start of the line, and only there", () => {
      expect(read("2026-11-23T18:58:14.670Z [INFO]  core: updated")).toBe(
        "INFO",
      );
      expect(read("2026-11-23T18:58:14.670Z\twarn\tx")).toBe("warn");
      expect(read("2026-11-23T18:58:14.670+01:00 INFO x")).toBe("INFO");
      expect(read("[2026-11-26T04:02:18Z INFO  my_service] x")).toBe("INFO");
      expect(read("2026-11-26 04:02:18.906 GMT [27] LOG:  x")).toBe("LOG");
      expect(read("[Thu Nov 26 04:02:18.123456 2026] [core:error] x")).toBe(
        "error",
      );
      expect(read("2026-11-23T18:58:14.670Z connection error")).toBeNull();
      expect(read("seen at 2026-11-23T18:58:14.670Z [INFO] x")).toBeNull();
      // A zone is a zone only by name, and only in its own case.
      expect(read("2026-11-26 04:02:18 NO ERROR was found")).toBeNull();
      expect(read("2026-11-26 04:02:18 utc [27] LOG:  x")).toBeNull();
    });

    test("reads a level between colour codes", () => {
      expect(read("\u001b[32mINFO\u001b[0m starting")).toBe("INFO");
      expect(read("\u001b[1;31mERROR\u001b[0m: x")).toBe("ERROR");
      expect(
        read(
          "\u001b[2m2026-11-26T04:02:18.123456Z\u001b[0m \u001b[33m WARN\u001b[0m x",
        ),
      ).toBe("WARN");
    });

    test("reads PostgreSQL's LOG only in capitals", () => {
      expect(read("LOG:  checkpoint complete")).toBe("LOG");
      expect(read("log: exiting because of error")).toBeNull();
      expect(read("Log rotated")).toBeNull();
    });

    test("reads a level that is the last thing on the line, newline or not", () => {
      for (const body of [
        "2026-08-31 07:25:04 ERROR",
        "2026-08-31 07:25:04 ERROR\n",
        "level=error",
        "level=error\n",
        "[WARN]",
        "[WARN]\n",
      ]) {
        expect(read(body)).not.toBeNull();
      }
    });

    /*
     * The recombine operator glues a stack trace into one record, so the body
     * is multi-line. The preamble branch is anchored with `^` and no pattern
     * is in multiline mode, so only the FIRST line can supply a preamble level.
     */
    test("only the first line of a recombined body can carry a preamble level", () => {
      expect(read("[INFO] request finished\n    ERROR in frame\n")).toBe(
        "INFO",
      );
      expect(
        read("Server started\n    at Foo.bar\n    ERROR here\n"),
      ).toBeNull();
    });
  });

  /*
   * OneUptime's own lines (#12829). LOG_FORMAT=text puts the time and the
   * level first; LOG_FORMAT=json has a "level" field. console.warn and
   * console.error write to stderr, so a warning OneUptime demoted from an
   * error comes on stderr too: each is read at the level it was logged at,
   * never as the Error the stream alone once made it.
   */
  describe("OneUptime's own lines, in either LOG_FORMAT", () => {
    const severityOf = (body, stream) => {
      return classify(operators, body, stream).severity;
    };

    test("a text line, by the level after its time", () => {
      expect(
        severityOf(
          "2026-12-04T03:12:09.120Z INFO [ref 1a2b3c4d] Listing monitors: error rate 0\n",
          "stdout",
        ),
      ).toBe("Information");
      expect(
        severityOf(
          "2026-12-04T03:12:09.120Z WARN Monitor ping failed: their endpoint is down\n",
          "stderr",
        ),
      ).toBe("Warning");
      expect(
        severityOf(
          "2026-12-04T03:12:09.120Z ERROR [ref 1a2b3c4d] Queue job failed: connection refused\n",
          "stderr",
        ),
      ).toBe("Error");
    });

    test("a JSON line, by its level field", () => {
      const line = (level, message) => {
        return `${JSON.stringify({
          time: "2026-12-04T03:12:09.120Z",
          level: level,
          service: "api",
          message: message,
          "error.class": "user-error",
        })}\n`;
      };

      expect(
        severityOf(line("WARN", "Monitor ping failed: error 503"), "stderr"),
      ).toBe("Warning");
      expect(severityOf(line("ERROR", "Queue job failed"), "stderr")).toBe(
        "Error",
      );
      expect(severityOf(line("INFO", "Server started"), "stdout")).toBe(
        "Information",
      );
    });
  });

  /*
   * THE REGRESSION BLOCK FOR THE UNANCHORED SCAN. Every line below is one
   * the unanchored keyword scan got wrong, in the direction it got it wrong,
   * kept asserting the fixed behaviour so a widening of the patterns cannot
   * undo it. On stderr those lines now have no severity, rather than the
   * old stream guess of Error.
   */
  describe("regression: what the unanchored keyword scan got wrong", () => {
    const severityOf = (body, stream) => {
      return classify(operators, body, stream).severity;
    };

    test("does not escalate benign stdout prose", () => {
      expect(
        severityOf('{"status":"ok","error":null,"took_ms":12}\n', "stdout"),
      ).toBe("Information");
      expect(
        severityOf(
          '{"error":"conn refused","level":"info","msg":"retry"}\n',
          "stdout",
        ),
      ).toBe("Information");
      expect(severityOf("Recovered from panic, continuing\n", "stdout")).toBe(
        "Information",
      );
      expect(severityOf("Connection error, retrying in 5s\n", "stdout")).toBe(
        "Information",
      );
    });

    test("does not invert a real error into Information", () => {
      expect(
        severityOf(
          'level=error msg="upstream returned info, aborting" component=proxy\n',
          "stderr",
        ),
      ).toBe("Error");
    });

    // Read at all, and since issue #11228 as the one table reads them:
    // EMERGENCY is a crash, ALERT an error that asks for action (ERROR3).
    test("reads the two most severe PSR-3 levels", () => {
      expect(
        severityOf(
          "[2026-08-31 07:25:04] app.EMERGENCY: site down\n",
          "stdout",
        ),
      ).toBe("Fatal");
      expect(
        severityOf("[2026-08-31 07:25:04] app.ALERT: replica lag\n", "stdout"),
      ).toBe("Error");
      expect(
        classify(
          operators,
          "[2026-08-31 07:25:04] app.ALERT: replica lag\n",
          "stdout",
        ).number,
      ).toBe(19);
      expect(
        severityOf("2026/08/31 [emerg] 1#1: bind() failed\n", "stdout"),
      ).toBe("Fatal");
    });

    test("Docker and Podman agree on a body that ends on its level", () => {
      const docker = "Import finished, level=error\n";
      const podman = "Import finished, level=error";

      expect(severityOf(docker, "stdout")).toBe(severityOf(podman, "stdout"));
      expect(severityOf(docker, "stdout")).toBe("Error");
    });

    test.each([
      "Server listening on port 8080",
      "Listening and serving HTTP on :8080",
      "Ready to accept connections tcp",
      "Database connection established",
      "Migrated 12 of 12 migrations",
      "Cache warmed in 84ms",
      "GET /healthz 200 1.2ms",
      "POST /api/v1/errors 201 8.4ms",
      '{"status":"ok","error":null,"took_ms":12}',
      '{"ok":true,"errors":[],"warnings":[]}',
      '{"event":"request.finished","status":200}',
      "Recovered from panic, continuing",
      "Connection error, retrying in 5s",
      "An error occurred while doing the thing",
      "No errors found",
      "there were 3 errors",
      "failed to fetch: 3 errors occurred",
      "the error rate is low",
      "Deprecation warning in module foo",
      "log level is set to WARN",
      "Import finished with status: ERROR",
      "informational message",
      "loaded config from /etc/app/warning.yaml",
      "service.warning.example.com resolved",
      "curl -sS http://x/ --level=info",
      "    at com.example.Foo.bar(Foo.java:42)",
      "npm notice New minor version of npm available!",
      "Compiled successfully in 1240ms",
      "Shutting down gracefully",
    ])("level-free stdout stays Information: %s", (body) => {
      expect(classify(operators, body, "stdout")).toMatchObject({
        reader: "add-fallback-severity",
        severity: "Information",
      });
    });
  });

  /*
   * The patterns run on every log line the agent ships, and the Kubernetes
   * API-mode tailer runs the same source through JavaScript's BACKTRACKING
   * engine rather than RE2. A pattern that is linear in RE2 can still be
   * exponential there (two alternatives of a repetition that can split the
   * same text two ways), or quadratic (two repetitions next to each other
   * that can share it). At this size a linear reader takes a few
   * milliseconds and a quadratic one seconds.
   */
  test.each(Object.keys(PATHOLOGICAL))(
    "every reader is linear on pathological input: %s",
    (shape) => {
      const body = PATHOLOGICAL[shape](30000);
      // The routes' patterns, and the whole-line readers', which no route
      // tests.
      const patterns = [
        ...router.routes
          .filter((route) => {
            return isBodyRoute(route.expr);
          })
          .map((route) => {
            return [route.output, extractMatchesPattern(route.expr)];
          }),
        ...Object.keys(WHOLE_LINE_READERS).map((id) => {
          return [id, parserPattern(operators, id)];
        }),
      ];

      expect(patterns).toHaveLength(
        ROUTE_OUTPUTS.length + Object.keys(WHOLE_LINE_READERS).length,
      );

      for (const [reader, pattern] of patterns) {
        const regex = compileRe2AsJs(pattern);
        const started = process.hrtime.bigint();

        regex.exec(body);

        const elapsedMs = Number(process.hrtime.bigint() - started) / 1e6;

        expect([reader, elapsedMs < 1000]).toEqual([reader, true]);
      }
    },
  );
});

describe("issue #10972: what the chain as shipped in 17.0.0 did", () => {
  /*
   * Each case's `before` is what OneUptime stored it as with the chain as it
   * shipped in 17.0.0. Checking it against that chain is what makes every
   * case whose `before` differs from its `severity` a real regression test:
   * it is proven to have been misread, and is asserted above to be read
   * right now.
   */
  test.each(
    CASES.map((entry) => {
      return [entry.name, entry];
    }),
  )("as shipped: %s", (name, entry) => {
    expect(severityAsShippedIn17(entry.body, entry.stream)).toBe(entry.before);
  });

  test("stored the issue's five lines as Error", () => {
    const issueLines = CASES.filter((entry) => {
      return entry.name.startsWith("#10972 ");
    });

    expect(issueLines).toHaveLength(5);

    for (const entry of issueLines) {
      expect(severityAsShippedIn17(entry.body, entry.stream)).toBe("Error");
    }

    expect(
      issueLines.map((entry) => {
        return entry.severity;
      }),
    ).toEqual([
      "Information",
      "Information",
      "Warning",
      "Information",
      "Information",
    ]);
  });

  test("misread most of the corpus, and in both directions", () => {
    const misread = CASES.filter((entry) => {
      return entry.before !== entry.severity;
    });
    const raisedToError = misread.filter((entry) => {
      return entry.before === "Error";
    });
    const hiddenAsInformation = misread.filter((entry) => {
      return (
        entry.before === "Information" &&
        ["Warning", "Error", "Fatal"].includes(entry.severity)
      );
    });

    expect(misread.length).toBeGreaterThan(60);
    // Lines that say INFO, WARN, DEBUG or nothing, stored as Error...
    expect(raisedToError.length).toBeGreaterThan(40);
    // ...and lines that say WARN or ERROR, stored as Information.
    expect(hiddenAsInformation.length).toBeGreaterThan(15);
  });
});

describe("issue #14348: Docker Compose stderr corpus never escalates benign logs into Error", () => {
  const composeCases = CASES.filter((entry) => {
    return entry.name.startsWith("#14348 ");
  });

  test("pins the Docker Compose benign stderr corpus across all four agent configs", () => {
    expect(composeCases).toHaveLength(12);
    for (const [source, operators] of CONFIGS.entries()) {
      for (const entry of composeCases) {
        const result = classify(operators, entry.body, entry.stream);

        expect([source, entry.name, result.severity]).not.toEqual([
          source,
          entry.name,
          "Error",
        ]);
        expect([source, entry.name, result.severity]).not.toEqual([
          source,
          entry.name,
          "Fatal",
        ]);
        expect([source, entry.name, result.reader, result.severity]).toEqual([
          source,
          entry.name,
          entry.reader,
          entry.severity,
        ]);
      }
    }
  });
});

describe("the severity chain is identical everywhere it ships", () => {
  /*
   * Three agent images and a Helm ConfigMap carry this chain. They were written
   * as copies of one another, and a fix applied to one of them and not the rest
   * is the obvious way for them to rot. Comparing the parsed operators (not the
   * text) means comments and indentation are free to differ per file while the
   * behaviour cannot.
   */
  test.each([...CONFIGS.keys()].slice(1))(
    "%s matches DockerAgent",
    (source) => {
      expect(severityChain(source, CONFIGS.get(source))).toEqual(
        severityChain("DockerAgent", CONFIGS.get("DockerAgent")),
      );
    },
  );
});

describe("the helpers this suite reads the chain with", () => {
  /*
   * The escaping test above is only worth anything if this helper is right, so
   * it gets its own cases — including the one that actually appears in the
   * config, where a doubled backslash and an escaped quote sit inside the same
   * character class.
   */
  test("collapses doubled backslashes and escaped quotes", () => {
    expect(unescapeGoStringLiteral('[\\\\s.\\\\[(\\")]')).toBe('[\\s.\\[(")]');
    expect(unescapeGoStringLiteral("\\\\d+")).toBe("\\d+");
    expect(unescapeGoStringLiteral('say \\"hi\\"')).toBe('say "hi"');
    expect(unescapeGoStringLiteral("\\\\x1b\\\\x27")).toBe("\\x1b\\x27");
  });

  /*
   * The failure this catches: writing a route's pattern with the parser's
   * single-backslash escaping. `\s` is not a Go escape, so expr-lang rejects it
   * and the collector refuses to start — but a lenient unescaper would quietly
   * hand back `\s` and make the two patterns compare EQUAL, reporting agreement
   * on a config that cannot boot.
   */
  test("rejects an escape Go has no meaning for, as expr-lang does", () => {
    expect(() => {
      return unescapeGoStringLiteral('[\\s.\\[(")]');
    }).toThrow(/invalid char escape/);
  });

  test("rejects an expr that is not a plain `body matches` test", () => {
    expect(() => {
      return extractMatchesPattern('attributes.foo == "bar"');
    }).toThrow(/body matches/);
  });

  test("lists what a severity_text group can capture, nested groups and classes included", () => {
    expect(
      severityKeywordsFromRegex("(?i)x(?P<severity_text>INFO|(?-i:LOG)|WARN)y"),
    ).toEqual(["INFO", "LOG", "WARN"]);
    expect(severityKeywordsFromRegex("^(?P<severity_text>[IWEF])\\d")).toEqual([
      "I",
      "W",
      "E",
      "F",
    ]);
    expect(
      severityKeywordsFromRegex('"level":(?P<severity_text>[1-6]0)[,}]'),
    ).toEqual(["10", "20", "30", "40", "50", "60"]);
    expect(() => {
      return severityKeywordsFromRegex("(?P<severity_text>IN+FO)");
    }).toThrow(/cannot list/);
  });

  test("refuses a chain whose parser cannot parse what its route admits", () => {
    const drifted = [
      {
        type: "router",
        id: "severity-router",
        routes: [{ output: "parse", expr: 'body matches "^x"' }],
        default: "end",
      },
      {
        type: "regex_parser",
        id: "parse",
        regex: "^(?P<severity_text>y)",
        output: "severity-parser",
      },
      { type: "severity_parser", id: "severity-parser" },
      { type: "noop", id: "end" },
    ];

    expect(() => {
      return classify(drifted, "x", "stdout");
    }).toThrow(/cannot parse a body its route admitted/);
  });

  /*
   * As stanza runs a whole-line reader (issue #12463): its regex_parser
   * writes its group even when the group took no part, as "", and the check
   * after it reads that as nothing found.
   */
  test("walks a whole-line reader and its check as stanza runs them", () => {
    const whole = [
      {
        type: "router",
        id: "severity-router",
        routes: [],
        default: "whole",
      },
      {
        type: "regex_parser",
        id: "whole",
        regex: String.raw`^(?:[\s\S]*?lvl=(?P<severity_text>[a-z]+))?`,
        parse_from: "body",
        output: "check",
      },
      {
        type: "router",
        id: "check",
        routes: [
          { output: "severity-parser", expr: READ_CHECK_EXPR },
          { output: "fallback", expr: STDOUT_ROUTE_EXPR },
        ],
        default: "cleanup",
      },
      {
        type: "add",
        id: "fallback",
        field: "attributes.severity_text",
        value: "INFO",
        output: "severity-parser",
      },
      {
        type: "remove",
        id: "cleanup",
        field: "attributes.severity_text",
        output: "end",
      },
      { type: "severity_parser", id: "severity-parser" },
      { type: "noop", id: "end" },
    ];

    expect(classify(whole, "x lvl=error", "stderr")).toEqual({
      reader: "whole",
      text: "error",
      number: 17,
      severity: "Error",
    });
    expect(classify(whole, "x", "stdout")).toMatchObject({
      reader: "fallback",
      text: "INFO",
    });
    expect(classify(whole, "x", "stderr")).toEqual({
      reader: "end",
      text: null,
      number: 0,
      severity: "Unspecified",
    });
    expect(
      chainReaders(whole).map((operator) => {
        return operator.id;
      }),
    ).toEqual(["whole", "fallback"]);

    // The collector logs an error for a remove of a field that is not there.
    const removedTwice = whole.map((operator) => {
      return operator.id === "fallback"
        ? { ...operator, type: "remove", value: undefined, output: "cleanup" }
        : operator;
    });

    expect(() => {
      return classify(removedTwice, "x", "stdout");
    }).toThrow(/which the record does not have/);
  });

  test("tells a pattern that matches every line from one that does not", () => {
    expect(matchesEveryLine("^(?:x)?")).toBe(true);
    expect(
      matchesEveryLine(String.raw`(?i)^(?:[\s\S]*?(?:a|b)(?P<x>c))?`),
    ).toBe(true);
    expect(matchesEveryLine("^(?:x)")).toBe(false);
    expect(matchesEveryLine("^(?:x)?y")).toBe(false);
    expect(matchesEveryLine("^(?:x)|(?:y)?")).toBe(false);
    expect(matchesEveryLine("(?:x)?")).toBe(false);
  });
});

/*
 * agent-log-severity-behaviour.sh runs the corpus through the real collector.
 * What it proves is only worth as much as its inputs: the records must land
 * where each config reads its runtime's logs, in the line format it parses,
 * and the filter run must expect what the chart's filter keeps.
 */
describe("agent-log-severity-behaviour.sh", () => {
  const SCRIPT = "Tests/Ops/agent-log-severity-behaviour.sh";
  const WORKFLOW = ".github/workflows/test.ops.yaml";
  const readRepoFile = (file) => {
    return fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
  };

  /** A filelog include/exclude glob as a regex over a whole path. */
  const globToRegExp = (glob) => {
    const source = glob
      .split("**")
      .map((part) => {
        return part
          .split("*")
          .map((piece) => {
            return piece.replace(/[.+?^${}()|[\]\\]/g, "\\$&");
          })
          .join("[^/]*");
      })
      .join(".*");

    return new RegExp(`^${source}$`);
  };

  /** Every file a layout writes, as the collector sees it under `mount`. */
  const writtenFiles = (layout, mount) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "log-severity-"));

    try {
      behaviour.fixtures(layout, path.join(dir, "logs"));

      const cases = JSON.parse(
        fs.readFileSync(path.join(dir, "cases.json"), "utf8"),
      );
      const files = [];
      const walk = (at) => {
        for (const name of fs.readdirSync(at)) {
          const full = path.join(at, name);

          if (fs.statSync(full).isDirectory()) {
            walk(full);
          } else {
            files.push({
              path: `${mount}/${path.relative(path.join(dir, "logs"), full)}`,
              lines: fs.readFileSync(full, "utf8").split("\n").filter(Boolean),
            });
          }
        }
      };

      walk(path.join(dir, "logs"));

      return { cases, files };
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  };

  test("runs the chart on the collector it pins and on 0.96.0, on a node with Docker, with and without minSeverity=ERROR, and the three agents", () => {
    const script = readRepoFile(SCRIPT);
    const render = script.substring(
      script.indexOf("helm template behaviour"),
      script.indexOf('>"${dir}/rendered.yaml"'),
    );

    expect(render).toContain("--set logs.enabled=true");
    expect(render).toContain("--set logs.mode=daemonset");
    expect(script).toContain("\nkubernetes_case kubernetes-pinned\n");
    expect(script).toContain(
      "\nkubernetes_case kubernetes-0.96.0 --set image.tag=0.96.0\n",
    );
    expect(script).toContain(
      "\nkubernetes_case kubernetes-docker-runtime --docker-runtime\n",
    );
    expect(script).toContain(
      "\nkubernetes_case kubernetes-min-error --min-severity ERROR --set filters.logs.minSeverity=ERROR\n",
    );
    expect(script).toContain(
      "\nkubernetes_case kubernetes-0.96.0-min-error --min-severity ERROR --set filters.logs.minSeverity=ERROR --set image.tag=0.96.0\n",
    );

    for (const agent of AGENTS) {
      expect(script).toMatch(new RegExp(`\\nagent_case ${agent} `));
    }
  });

  /*
   * logs.extraOperators (issue #11225): the documented example's operators
   * on the chart, on 0.96.0 too and with minSeverity, and on each container
   * agent through its variables, with the in-house lines they read beside
   * the whole corpus.
   */
  test("runs the documented logs.extraOperators example through the chart and through the three agents' variables", () => {
    const script = readRepoFile(SCRIPT);

    expect(script).toContain(
      "\nkubernetes_case kubernetes-extra-operators --extra-operators\n",
    );
    expect(script).toContain(
      "\nkubernetes_case kubernetes-0.96.0-extra-operators --extra-operators --set image.tag=0.96.0\n",
    );
    expect(script).toContain(
      "\nkubernetes_case kubernetes-extra-operators-min-error --min-severity ERROR --extra-operators --set filters.logs.minSeverity=ERROR\n",
    );
    for (const agent of AGENTS) {
      expect(script).toMatch(
        new RegExp(
          `\\nagent_case ${agent} [a-z]+ [^\\n]+ --extra-operators\\n`,
        ),
      );
    }
    // The chart gets the example as --set-json, and an agent as variables.
    expect(script).toContain(
      'operators=(--set-json "logs.extraOperators=$(node "${HELPER}" operators json)")',
    );
    expect(script).toContain('COLLECTOR_ENV+=(-e "${variable}")');
    expect(script).toContain('done < <(node "${HELPER}" operators env)');
    expect(script).toContain('${COLLECTOR_ENV[@]+"${COLLECTOR_ENV[@]}"}');
  });

  test("adds the in-house lines to the corpus only for a run with the example", () => {
    const {
      EXTRA_OPERATOR_CASES,
    } = require("./Utils/ExtraLogOperatorExamples.js");
    const without = behaviour.allRecords();
    const withExample = behaviour.allRecords(true);

    expect(withExample.slice(0, without.length)).toEqual(without);
    expect(withExample.slice(without.length)).toEqual(
      EXTRA_OPERATOR_CASES.map((entry) => {
        return { ...entry, name: `logs.extraOperators: ${entry.name}` };
      }),
    );

    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "log-severity-"));

    try {
      behaviour.fixtures("docker", path.join(dir, "logs"), true);

      expect(
        JSON.parse(fs.readFileSync(path.join(dir, "cases.json"), "utf8")),
      ).toHaveLength(withExample.length + behaviour.LONG_LINES.length);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("hands an agent the example one operator a variable, as JSON its slot reads as one operator", () => {
    const {
      DOCUMENTED_EXAMPLE,
    } = require("./Utils/ExtraLogOperatorExamples.js");
    const result = require("child_process").spawnSync(
      process.execPath,
      [
        path.join(REPO_ROOT, "Tests/Ops/Utils/LogSeverityBehaviour.js"),
        "operators",
        "env",
      ],
      { encoding: "utf8" },
    );
    const lines = result.stdout.split("\n").filter(Boolean);

    expect(result.status).toBe(0);
    expect(lines).toEqual(
      DOCUMENTED_EXAMPLE.map((operator, index) => {
        return `ONEUPTIME_LOG_OPERATOR_${index + 1}=${JSON.stringify(operator)}`;
      }),
    );
    for (const line of lines) {
      // JSON is YAML: the slot's ${env:...} expands to one map.
      expect(yaml.load(line.slice(line.indexOf("=") + 1))).toEqual(
        DOCUMENTED_EXAMPLE[lines.indexOf(line)],
      );
    }
  });

  test("writes every case, every line of prose on both streams and every long line, as its own container", () => {
    expect(behaviour.allRecords()).toHaveLength(
      CASES.length + 2 * PROSE.length,
    );

    const records = [...behaviour.allRecords(), ...behaviour.LONG_LINES];

    for (const layout of ["pods", "pods-docker", "docker", "podman"]) {
      const { cases, files } = writtenFiles(layout, "/logs");

      expect(cases).toHaveLength(records.length);
      expect(files).toHaveLength(records.length);
      expect(
        new Set(
          cases.map((entry) => {
            return entry.id;
          }),
        ).size,
      ).toBe(records.length);
    }
  });

  test("puts a node's pod logs where the chart reads them, as containerd writes them", () => {
    const template = fs.readFileSync(KUBERNETES_CONFIGMAP_PATH, "utf8");
    const filePathRegex = compileRe2AsJs(
      /id: extract-metadata-from-filepath\s+regex: '([^']+)'/.exec(template)[1],
    );
    const containerdRegex = compileRe2AsJs(
      /id: parser-containerd\s+regex: '([^']+)'/.exec(template)[1],
    );
    const { cases, files } = writtenFiles("pods", "/var/log/pods");

    for (const file of files) {
      expect(globToRegExp("/var/log/pods/*/*/*.log").test(file.path)).toBe(
        true,
      );

      const podName = filePathRegex.exec(file.path).groups.pod_name;

      expect(
        cases.some((entry) => {
          return entry.id === podName;
        }),
      ).toBe(true);

      for (const line of file.lines) {
        expect(containerdRegex.test(line)).toBe(true);
      }
    }
  });

  test.each([
    ["DockerAgent", "docker", "/var/lib/docker/containers"],
    ["DockerSwarmAgent", "docker", "/var/lib/docker/containers"],
    ["PodmanAgent", "podman", "/var/lib/containers/storage/overlay-containers"],
  ])(
    "puts %s's logs where it reads them, in its runtime's format",
    (agent, layout, mount) => {
      const config = yaml.load(
        readRepoFile(`agents/${agent}/otel-collector-config.yaml`),
      );
      const receiver = config.receivers.filelog;
      const operators = indexOperatorsById(receiver.operators);
      const idRegex = compileRe2AsJs(
        operators.get("extract-container-id").regex,
      );
      const { cases, files } = writtenFiles(layout, mount);

      for (const file of files) {
        expect(
          receiver.include.some((glob) => {
            return globToRegExp(glob).test(file.path);
          }),
        ).toBe(true);
        // The script runs the collector as host "severity-behaviour", which
        // is the ${env:HOSTNAME} the agents exclude their own log by.
        expect(
          receiver.exclude.some((glob) => {
            return globToRegExp(
              glob.replace("${env:HOSTNAME}", "severity-behaviour"),
            ).test(file.path);
          }),
        ).toBe(false);

        const id = idRegex.exec(file.path).groups.container_id;

        expect(
          cases.some((entry) => {
            return entry.id === id;
          }),
        ).toBe(true);

        const parser = operators.get(`parser-${layout}`);
        const readTime = timeLayoutAsJs(parser.timestamp.layout);

        for (const line of file.lines) {
          let time;

          if (layout === "docker") {
            expect(Object.keys(JSON.parse(line)).sort()).toEqual([
              "log",
              "stream",
              "time",
            ]);
            time = JSON.parse(line).time;
          } else {
            const read = compileRe2AsJs(parser.regex).exec(line);

            expect(read).not.toBeNull();
            time = read.groups.time;
          }

          // Written in another form, the line leaves without its time.
          expect(time).toMatch(readTime);
        }
      }
    },
  );

  test("expects the filter run to keep exactly what the chart's filter keeps", () => {
    // The chart drops `severity_number != UNSPECIFIED and severity_number <
    // SEVERITY_NUMBER_<min>`: an unread line, which has no number, is kept.
    expect(behaviour.keptBy("ERROR", "Unspecified")).toBe(true);
    expect(behaviour.keptBy("ERROR", "Error")).toBe(true);
    expect(behaviour.keptBy("ERROR", "Fatal")).toBe(true);
    expect(behaviour.keptBy("ERROR", "Warning")).toBe(false);
    expect(behaviour.keptBy("ERROR", "Information")).toBe(false);
    expect(behaviour.keptBy("WARN", "Warning")).toBe(true);
    expect(behaviour.keptBy("", "Trace")).toBe(true);

    const helpers = readRepoFile(
      "HelmChart/Public/kubernetes-agent/templates/_helpers.tpl",
    );

    expect(helpers).toContain(
      "severity_number != SEVERITY_NUMBER_UNSPECIFIED and severity_number < SEVERITY_NUMBER_%s",
    );
  });

  test("reads only the finished lines of the exporter's file, which it writes in pieces", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "log-severity-"));
    const file = path.join(dir, "logs.json");
    const line = JSON.stringify({
      resourceLogs: [
        {
          resource: {
            attributes: [
              { key: "k8s.pod.name", value: { stringValue: "case-0" } },
            ],
          },
          scopeLogs: [{ logRecords: [{ severityNumber: 9 }] }],
        },
      ],
    });

    try {
      // A finished line, and one the collector is still writing.
      fs.writeFileSync(file, `${line}\n${line.slice(0, 40)}`);
      expect(behaviour.exported(file).get("case-0")).toHaveLength(1);

      // A finished line that is not JSON is a broken export, not a race.
      fs.writeFileSync(file, `${line}\n${line.slice(0, 40)}\n`);
      expect(() => {
        return behaviour.exported(file);
      }).toThrow();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("writes Podman's times as its hosts do, with their offset from UTC, and each at the moment the check asks for", () => {
    const { cases, files } = writtenFiles("podman", "/logs");
    const offsets = new Set();

    for (const file of files) {
      const id = file.path.split("/")[2];
      const entry = cases.find((candidate) => {
        return candidate.id === id;
      });
      const times = [
        ...entry.times,
        ...(entry.beside ? entry.beside.times : []),
      ].sort();

      expect(times).toHaveLength(file.lines.length);

      file.lines.forEach((line, n) => {
        const [, second, nanos, offset] =
          /^(\S{19})\.(\d{9})([+-]\d{2}:\d{2}) /.exec(line);

        offsets.add(offset);
        expect(times[n]).toBe(
          `${Date.parse(`${second}${offset}`) / 1000}${nanos}`,
        );
      });
    }

    // A host in UTC, and hosts on both sides of it.
    expect([...offsets].sort()).toEqual(["+00:00", "+05:45", "-03:30"]);
  });

  /*
   * Issue #11228: a record at the right level can still carry a number
   * ingest gives the same word elsewhere. The collector's severityText is
   * the word the chain lifted, so its number must be the one table's.
   *
   * Issue #20462: and a record whose time its operator could not read is
   * filed under the moment the agent read the line, with an error in the
   * agent's log.
   */
  test("fails a record whose number is not the one table's for the word it carries, one without its line's time, and an operator's error", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "log-severity-"));
    const casesFile = path.join(dir, "cases.json");
    const exportedFile = path.join(dir, "logs.json");
    const collectorLog = path.join(dir, "collector.log");
    const written = "1795665738000001000";
    const exportOf = (record) => {
      return `${JSON.stringify({
        resourceLogs: [
          {
            resource: {
              attributes: [
                { key: "k8s.pod.name", value: { stringValue: "case-0" } },
              ],
            },
            scopeLogs: [{ logRecords: [record] }],
          },
        ],
      })}\n`;
    };
    const quietly = (run) => {
      const log = console.log;

      console.log = () => {};

      try {
        return run();
      } finally {
        console.log = log;
      }
    };

    try {
      fs.writeFileSync(
        casesFile,
        JSON.stringify([
          {
            id: "case-0",
            name: "nginx [crit]",
            severity: "Error",
            times: [written],
          },
        ]),
      );
      fs.writeFileSync(collectorLog, "");

      const isAsItShouldBe = (record) => {
        fs.writeFileSync(exportedFile, exportOf(record));

        return quietly(() => {
          return behaviour.check(casesFile, exportedFile, collectorLog, "");
        });
      };
      const right = {
        timeUnixNano: written,
        severityText: "crit",
        severityNumber: 18,
      };

      expect(isAsItShouldBe(right)).toBe(true);
      // syslog's crit is ERROR2 (18): an Error at 17 is the wrong number.
      expect(isAsItShouldBe({ ...right, severityNumber: 17 })).toBe(false);
      // No time, and another line's.
      expect(isAsItShouldBe({ ...right, timeUnixNano: undefined })).toBe(false);
      expect(
        isAsItShouldBe({ ...right, timeUnixNano: "1795665738000002000" }),
      ).toBe(false);

      fs.writeFileSync(
        collectorLog,
        '2026-11-26T04:02:19.000Z\terror\thelper/transformer.go:160\tFailed to process entry\t{"operator_id": "parser-podman"}\n',
      );
      expect(isAsItShouldBe(right)).toBe(false);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("reads OneUptime's level off an exported record by its number, as ingest does", () => {
    expect(behaviour.severityOf({})).toBe("Unspecified");
    expect(behaviour.severityOf({ severityNumber: 9 })).toBe("Information");
    expect(behaviour.severityOf({ severityNumber: 17 })).toBe("Error");
    expect(behaviour.severityOf({ severityNumber: 21 })).toBe("Fatal");
    expect(behaviour.severityOf({ severityNumber: 25 })).toBe("Unspecified");
  });

  /*
   * Issue #12463: what the chain costs, measured, when asked with
   * --throughput: the corpus many times over through the chart's node
   * collector at the DaemonSet's CPU limit, as the chain renders and with
   * every line sent past its readers. The checks above run without it, and
   * CI runs those.
   */
  test("measures the chain at the DaemonSet's CPU limit only when asked, with its readers and past them", () => {
    const script = readRepoFile(SCRIPT);
    const asked = script.indexOf('if [ "${1:-}" = "--throughput" ]; then');

    expect(asked).toBeGreaterThan(-1);
    expect(asked).toBeLessThan(
      script.indexOf("\nkubernetes_case kubernetes-pinned\n"),
    );
    expect(script).toContain(
      'docker run -d --name "${name}" --cpus "$(cat "${dir}/cpus")"',
    );
    expect(script).toContain("for config in chain no-chain; do");

    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "log-severity-"));
    const operators = CONFIGS.get(KUBERNETES_SOURCE);
    const rendered = [
      {
        kind: "ConfigMap",
        metadata: { name: "agent-daemonset" },
        data: {
          "otel-collector-config.yaml": yaml.dump({
            receivers: {
              filelog: { include: ["/var/log/pods/*/*/*.log"], operators },
            },
            processors: { batch: {} },
            exporters: {
              otlphttp: { endpoint: "https://oneuptime.example.com" },
            },
            service: {
              pipelines: {
                logs: {
                  receivers: ["filelog"],
                  processors: ["batch"],
                  exporters: ["otlphttp"],
                },
              },
            },
          }),
        },
      },
      {
        kind: "DaemonSet",
        metadata: { name: "agent" },
        spec: {
          template: {
            spec: {
              volumes: [
                { name: "config", configMap: { name: "agent-daemonset" } },
              ],
              containers: [
                {
                  image: "otel/opentelemetry-collector-contrib:0.165.0",
                  resources: { limits: { cpu: "200m", memory: "1Gi" } },
                },
              ],
            },
          },
        },
      },
    ];

    try {
      fs.writeFileSync(
        path.join(dir, "rendered.yaml"),
        rendered
          .map((doc) => {
            return yaml.dump(doc);
          })
          .join("---\n"),
      );
      behaviour.throughputConfig(path.join(dir, "rendered.yaml"), dir);

      const read = (file) => {
        return fs.readFileSync(path.join(dir, file), "utf8");
      };
      const withChain = yaml.load(read("chain.yaml"));
      const pastIt = yaml.load(read("no-chain.yaml"));

      expect(read("cpus")).toBe("0.2");
      expect(read("image")).toBe(
        "otel/opentelemetry-collector-contrib:0.165.0",
      );
      expect(withChain.receivers.filelog.operators).toEqual(operators);
      expect(withChain.receivers.filelog.start_at).toBe("beginning");
      expect(withChain.service.pipelines.logs).toEqual({
        receivers: ["filelog"],
        exporters: ["debug"],
      });
      expect(withChain.exporters.debug.verbosity).toBe("basic");
      // Past the readers: the router sends every line to the fallback, and
      // the rest of the receiver is as it ships.
      expect(
        pastIt.receivers.filelog.operators.find((operator) => {
          return operator.id === "severity-router";
        }).routes,
      ).toEqual([{ output: "add-fallback-severity", expr: "true" }]);
      expect(
        pastIt.receivers.filelog.operators.filter((operator) => {
          return operator.id !== "severity-router";
        }),
      ).toEqual(
        operators.filter((operator) => {
          return operator.id !== "severity-router";
        }),
      );

      // The corpus, over a few pod log files where the chart reads them.
      const records = behaviour.throughputFixtures(path.join(dir, "logs"), 2);
      const files = fs.readdirSync(path.join(dir, "logs"));

      expect(records).toBe(2 * behaviour.allRecords().length);
      expect(files).toHaveLength(behaviour.THROUGHPUT_FILES);
      for (const pod of files) {
        expect(pod).toMatch(/^throughput_load-\d+_[0-9a-f-]{36}$/);
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }

    expect(behaviour.dockerCpus("200m")).toBe(0.2);
    expect(behaviour.dockerCpus("1")).toBe(1);
    expect(() => {
      return behaviour.dockerCpus(undefined);
    }).toThrow(/not a quantity/);
  });

  test("rates a run off the debug exporter's batches, from its first to its last", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "log-severity-"));
    const log = path.join(dir, "collector.log");
    const batch = (at, records) => {
      return `${at}\tinfo\tLogs\t{"otelcol.component.id": "debug", "resource logs": 1, "log records": ${records}}`;
    };

    try {
      fs.writeFileSync(
        log,
        [
          "2026-12-03T20:00:00.000Z\tinfo\tservice@v0.165.0/service.go:1\tStarting",
          batch("2026-12-03T20:00:01.000Z", 100),
          batch("2026-12-03T20:00:02.000Z", 500),
          batch("2026-12-03T20:00:03.000Z", 400),
        ].join("\n"),
      );

      expect(behaviour.throughputRate("chain", log, "40000")).toEqual({
        config: "chain",
        records: 1000,
        perSecond: 450,
        cpuMicrosPerRecord: 40,
      });
      expect(behaviour.throughputRate("chain", log, "")).toMatchObject({
        cpuMicrosPerRecord: null,
      });

      fs.writeFileSync(
        path.join(dir, "runs.jsonl"),
        [
          { config: "chain", perSecond: 3000, cpuMicrosPerRecord: 40 },
          { config: "chain", perSecond: 3400, cpuMicrosPerRecord: 36 },
          { config: "chain", perSecond: 3200, cpuMicrosPerRecord: 38 },
          { config: "no-chain", perSecond: 6000, cpuMicrosPerRecord: 21 },
          { config: "no-chain", perSecond: 6200, cpuMicrosPerRecord: 20 },
          { config: "no-chain", perSecond: 5800, cpuMicrosPerRecord: 22 },
        ]
          .map((run) => {
            return JSON.stringify(run);
          })
          .join("\n"),
      );
      expect(behaviour.throughputSummary(path.join(dir, "runs.jsonl"))).toEqual(
        {
          chain: { perSecond: 3200, cpuMicrosPerRecord: 38 },
          noChain: { perSecond: 6000, cpuMicrosPerRecord: 21 },
          readersCpuMicrosPerRecord: 17,
        },
      );
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("in the Ops Config Test workflow, after the event severity test", () => {
    const workflow = yaml.load(readRepoFile(WORKFLOW));
    const runs = workflow.jobs.test.steps
      .map((step) => {
        return step.run;
      })
      .filter(Boolean);
    const events = runs.indexOf(
      "bash Tests/Ops/agent-event-severity-behaviour.sh",
    );

    expect(events).toBeGreaterThan(-1);
    expect(runs.indexOf(`bash ${SCRIPT}`)).toBe(events + 1);
  });

  test("and the README says what it checks", () => {
    const readme = readRepoFile("Tests/Ops/README.md");

    expect(readme).toContain("### `agent-log-severity-behaviour.sh`");
    expect(readme).toContain("### `ContainerAgentLogSeverity.test.js`");
  });
});
