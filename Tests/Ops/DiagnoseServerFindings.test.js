"use strict";

/**
 * HelmChart/Public/diagnose.sh prints what OneUptime says is wrong with
 * itself, on Kubernetes (#6826): the same findings as `npm run doctor` and
 * the Admin Dashboard's OneUptime Health overview, from a POST to
 * /api/admin/health/doctor, asked from inside the app pod with the cluster
 * key the pod holds in the clusterkey header, URI-encoded as the app compares
 * it, following no redirect.
 *
 * The script the pod runs is run here with this machine's node against a
 * real HTTP server standing in for the app, and the shell that reads its
 * lines is sourced with a fake kubectl exec. Nothing reaches a cluster.
 */

const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { spawn, spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "../..");
const DIAGNOSE = path.join(REPO_ROOT, "HelmChart/Public/diagnose.sh");
const SOURCE = fs.readFileSync(DIAGNOSE, "utf8");
const SECRET = "k".repeat(64);

/*
 * The doctors' one renderer of the app's answer (#12819), whose copy the
 * pod script holds: what it says of an answer, in diagnose.sh's words, is
 * what the script prints.
 */
const {
  kubernetesWordsOf,
  serverFindings,
} = require("../../Scripts/Install/ServerFindings");

// The renderer's one finding of an answer that has no findings of the app's, as the HOST line the script prints.
const hostLineOf = (response, answerSeconds) => {
  const [entry] = serverFindings(
    response,
    "",
    kubernetesWordsOf({ doctor: "this script", answerSeconds: answerSeconds }),
  );

  return ["HOST", entry.level, entry.id, "", entry.message, entry.fix].join(
    "|",
  );
};

// The node script diagnose.sh hands the app pod.
const podScript = () => {
  const match = /SERVER_FINDINGS_SCRIPT='([\s\S]*?)'\n/.exec(SOURCE);

  if (!match) {
    throw new Error("SERVER_FINDINGS_SCRIPT not found in diagnose.sh");
  }

  return match[1];
};

// Another script that asks the app with the key: the address check's (#12976).
const addressCheckScript = () => {
  const match = /ADDRESS_CHECK_SCRIPT='([\s\S]*?)'\n/.exec(SOURCE);

  if (!match) {
    throw new Error("ADDRESS_CHECK_SCRIPT not found in diagnose.sh");
  }

  return match[1];
};

const ANSWER = {
  findings: [
    {
      id: "valkey",
      level: "fix",
      title: "Valkey",
      sentence:
        "Valkey does not answer, so nobody can sign in, and open pages no longer update by themselves. Checks, incidents and paging go on without it.",
      fixSentence:
        "Check that Valkey is running, and read its log for the reason.",
    },
    {
      id: "setup-email",
      level: "fix",
      title: "Email",
      sentence: "Not set up yet: OneUptime cannot send | invitations.",
      fixSentence: "Finish it on the Server setup page.",
    },
    {
      id: "update-available",
      level: "warn",
      title: "Version",
      sentence: "This server runs OneUptime 14.0.100.\n14.0.108 is out.",
      fixSentence: null,
    },
  ],
  checked: ["postgres", "clickhouse", "valkey", "queue-workers"],
  version: { current: "14.0.100" },
};

// What the script prints of ANSWER: each finding with OneUptime's id last (#12821).
const ANSWER_LINES = [
  "fix|Valkey|Valkey does not answer, so nobody can sign in, and open pages no longer update by themselves. Checks, incidents and paging go on without it.|Check that Valkey is running, and read its log for the reason.|valkey",
  // A bar or a line break in the words cannot break a line apart.
  "fix|Email|Not set up yet: OneUptime cannot send invitations.|Finish it on the Server setup page.|setup-email",
  "warn|Version|This server runs OneUptime 14.0.100. 14.0.108 is out.||update-available",
  // What the app checked: the queues' workers among them (#12927).
  "CHECKED|postgres,clickhouse,valkey,queue-workers",
  "VERSION|14.0.100",
];

/*
 * Keys with characters URI-encoding changes: + / = @ & %, a Latin-1 letter,
 * which fetch would send as one byte, and letters beyond Latin-1, which it
 * would not send at all.
 */
const KEYS_TO_ENCODE = [
  ["+ / = @ & %", "Ab+c/d=e@f&g%h"],
  ["a Latin-1 letter", "clé-du-cluster"],
  ["letters beyond Latin-1", "clé-du-cluster-ä-ø-漢字-🔑"],
];

const runNode = (script, env, args) => {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, ["-e", script, ...(args || [])], {
      env: Object.assign({ PATH: process.env.PATH }, env),
    });
    let stdout = "";
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.on("close", () => {
      resolve(stdout);
    });
  });
};

describe("the script the app pod runs", () => {
  let server;
  let port;
  // Another server, which nothing should reach.
  let elsewhere;
  let elsewherePort;
  let status = 200;
  // The ONEUPTIME_SECRET of the app pod, which the app compares the key with.
  let appKey = SECRET;
  const seen = [];
  const seenElsewhere = [];

  const recordOf = (req) => {
    return {
      method: req.method,
      url: req.url,
      clusterkey: req.headers.clusterkey,
      contentLength: req.headers["content-length"],
      transferEncoding: req.headers["transfer-encoding"],
    };
  };

  beforeAll(async () => {
    server = http.createServer((req, res) => {
      seen.push(recordOf(req));

      // The app's GET is the Admin Dashboard's: the cluster key opens only the POST.
      if (req.method !== "POST") {
        res.writeHead(401, { "content-type": "application/json" });
        res.end(
          JSON.stringify({
            message: "Unauthorized: Access token is required.",
          }),
        );
        return;
      }

      if (status >= 300 && status < 400) {
        res.writeHead(status, {
          location: `http://127.0.0.1:${elsewherePort}/api/admin/health/doctor`,
        });
        res.end();
        return;
      }

      // As the app compares a key: with its own, URI-encoded (ClusterKeyAuthorization.getClusterKey).
      if (
        status === 200 &&
        req.headers.clusterkey !== encodeURIComponent(appKey)
      ) {
        res.writeHead(400, { "content-type": "application/json" });
        res.end(JSON.stringify({ error: "Invalid cluster key provided" }));
        return;
      }

      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(status === 200 ? ANSWER : { error: "x" }));
    });
    elsewhere = http.createServer((req, res) => {
      seenElsewhere.push(recordOf(req));
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify(ANSWER));
    });
    await new Promise((resolve) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    port = server.address().port;
    await new Promise((resolve) => {
      elsewhere.listen(0, "127.0.0.1", resolve);
    });
    elsewherePort = elsewhere.address().port;
  });

  afterAll(async () => {
    await new Promise((resolve) => {
      server.close(resolve);
    });
    await new Promise((resolve) => {
      elsewhere.close(resolve);
    });
  });

  beforeEach(() => {
    status = 200;
    appKey = SECRET;
    seen.length = 0;
    seenElsewhere.length = 0;
  });

  test("asks the doctor's route on PORT with a POST and the pod's cluster key, and prints one line a finding", async () => {
    const output = await runNode(podScript(), {
      PORT: String(port),
      ONEUPTIME_SECRET: SECRET,
    });

    expect(seen).toEqual([
      {
        method: "POST",
        url: "/api/admin/health/doctor",
        clusterkey: SECRET,
        // An empty body, said so.
        contentLength: "0",
        transferEncoding: undefined,
      },
    ]);
    expect(output.trim().split("\n")).toEqual(ANSWER_LINES);
  });

  /*
   * The chart's findings (#12860): the app reads them from the ConfigMap
   * diagnose.sh has read them from already, so they are said once.
   */
  test("leaves out the app's copy of the chart's findings once diagnose.sh has said them, and only then", async () => {
    const original = ANSWER.findings;
    try {
      ANSWER.findings = [
        ...original,
        {
          id: "chart-configuration-legacy-cache-extra-env",
          level: "fix",
          title: "Helm chart",
          sentence:
            "extraEnv sets REDIS_HOST, which no longer reach the cache.",
          fixSentence: "Rename them to VALKEY_* and run helm upgrade.",
        },
        {
          id: "chart-configuration",
          level: "warn",
          title: "Helm chart",
          sentence: "OneUptime could not read what the Helm chart found.",
          fixSentence: "Run helm upgrade.",
        },
      ];
      const env = { PORT: String(port), ONEUPTIME_SECRET: SECRET };

      const said = (await runNode(podScript(), env, ["1"])).trim().split("\n");
      const unsaid = (await runNode(podScript(), env, ["0"]))
        .trim()
        .split("\n");

      expect(said.join("\n")).not.toContain("REDIS_HOST");
      // That the app could not read them is the app's own to say.
      // Each with the id OneUptime gave it (#12821).
      expect(said).toContain(
        "warn|Helm chart|OneUptime could not read what the Helm chart found.|Run helm upgrade.|chart-configuration",
      );
      expect(unsaid).toContain(
        "fix|Helm chart|extraEnv sets REDIS_HOST, which no longer reach the cache.|Rename them to VALKEY_* and run helm upgrade.|chart-configuration-legacy-cache-extra-env",
      );
    } finally {
      ANSWER.findings = original;
    }
  });

  test.each(KEYS_TO_ENCODE)(
    "a key with %s goes URI-encoded, as the app compares it, and the app's findings are printed",
    async (_characters, key) => {
      appKey = key;

      const output = await runNode(podScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: key,
      });

      expect(
        seen.map((entry) => {
          return entry.clusterkey;
        }),
      ).toEqual([encodeURIComponent(key)]);
      expect(output.trim().split("\n")).toEqual(ANSWER_LINES);
    },
  );

  /*
   * Where a finding is fixed (#12819), as every doctor says it: its page of
   * the Admin Dashboard, at the HOST the pod runs with, else its guide
   * (#12794), the docs section that says how to confirm and fix it, on
   * oneuptime.com. A guide the fix does not end with is a field after its
   * id (#12821). A finding without either, or from an app older than its
   * guides, ends at its id.
   */
  test("a finding's fix says where to make it, its Admin Dashboard page or else its guide, and a guide it does not end with follows its id", async () => {
    const original = ANSWER.findings;
    ANSWER.findings = [
      {
        id: "clickhouse-disk",
        level: "warn",
        title: "ClickHouse disk",
        sentence: "ClickHouse's disk default has 9 GB free of 100 GB.",
        fixSentence: "Give the disk more space.",
        guidePath: "/docs/self-hosted/oneuptime-health#clickhouse-disk",
      },
      // Never a guide that is not one of the docs' own paths.
      {
        id: "valkey",
        level: "fix",
        title: "Valkey",
        sentence: "Valkey does not answer.",
        fixSentence: "Check that Valkey is running.",
        guidePath: "https://elsewhere.example.com/",
      },
      {
        id: "setup-email",
        level: "fix",
        title: "Email",
        sentence: "Not set up yet: OneUptime cannot send invitations.",
        fixSentence: "Finish it on the Server setup page.",
        adminPath: "/admin/settings/email",
        guidePath: "/docs/self-hosted/email",
      },
    ];

    try {
      const output = await runNode(podScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: SECRET,
        HOST: "oneuptime.example.com",
        HTTP_PROTOCOL: "https",
      });

      expect(output.trim().split("\n").slice(0, 3)).toEqual([
        "warn|ClickHouse disk|ClickHouse's disk default has 9 GB free of 100 GB.|Give the disk more space. https://oneuptime.com/docs/self-hosted/oneuptime-health#clickhouse-disk|clickhouse-disk",
        "fix|Valkey|Valkey does not answer.|Check that Valkey is running.|valkey",
        "fix|Email|Not set up yet: OneUptime cannot send invitations.|Set it up at https://oneuptime.example.com/admin/settings/email|setup-email|https://oneuptime.com/docs/self-hosted/email",
      ]);
    } finally {
      ANSWER.findings = original;
    }
  });

  /*
   * #12819: what the app answered other than its findings is said as every
   * doctor says it (ServerFindings.js), in diagnose.sh's words, each with
   * its id: a key it refuses, an app too old to answer (HTTP 404), and an
   * answer that cannot be read.
   */
  test.each([
    [400, "server-key-refused"],
    [401, "server-key-refused"],
    [404, "server-too-old"],
    [500, "server-answer-unreadable"],
  ])(
    "an app that answers HTTP %i is said as every doctor says it, %s",
    async (answered, id) => {
      status = answered;

      const output = await runNode(podScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: "wrong",
      });

      expect(output.trim()).toBe(hostLineOf({ status: answered }));
      expect(output.trim().split("|").slice(0, 3)).toEqual([
        "HOST",
        "warn",
        id,
      ]);
    },
  );

  test("an app too old to answer says to upgrade it with helm upgrade, never that it answered HTTP 404", async () => {
    status = 404;

    const output = await runNode(podScript(), {
      PORT: String(port),
      ONEUPTIME_SECRET: SECRET,
    });

    expect(output.trim()).toBe(
      "HOST|warn|server-too-old||This version of OneUptime cannot tell the doctor how its databases, migrations, queues and setup are.|Upgrade OneUptime to the latest chart with helm upgrade, then run this script again.",
    );
  });

  /*
   * #13114: the app reads its key from the file ONEUPTIME_SECRET_FILE names
   * when it is set, which wins over ONEUPTIME_SECRET (#12881), and only as
   * it starts. The pod script reads the same file: it presents that key,
   * says a file it cannot read, and, for a key in it that the app refuses,
   * says to restart OneUptime's pods rather than that they hold different
   * keys.
   */
  describe("with the key in the file ONEUPTIME_SECRET_FILE names", () => {
    let folder;

    beforeAll(() => {
      folder = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-key-file-"));
    });

    afterAll(() => {
      fs.rmSync(folder, { recursive: true, force: true });
    });

    test("presents the key in the file, not ONEUPTIME_SECRET", async () => {
      const file = path.join(folder, "oneuptime-secret");
      // With the line break a secret store's file ends with.
      fs.writeFileSync(file, `${SECRET}\n`);

      const output = await runNode(podScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: "the-chart-s-own-key",
        ONEUPTIME_SECRET_FILE: file,
      });

      expect(
        seen.map((entry) => {
          return entry.clusterkey;
        }),
      ).toEqual([encodeURIComponent(SECRET)]);
      expect(output.trim().split("\n")).toEqual(ANSWER_LINES);
    });

    test("a file it cannot read is said, and ONEUPTIME_SECRET is not presented in its place", async () => {
      const missing = path.join(folder, "no-such-file");

      const output = await runNode(podScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: SECRET,
        ONEUPTIME_SECRET_FILE: missing,
      });

      expect(seen).toEqual([]);
      expect(output.trim()).toBe(
        hostLineOf({ skipped: true, keyFile: missing, keyFileError: "ENOENT" }),
      );
      expect(output.trim()).toContain(
        `HOST|warn|server-key-file-unreadable||Could not ask OneUptime how it is: ONEUPTIME_SECRET_FILE names ${missing}, which could not be read where OneUptime runs (ENOENT).|`,
      );
    });

    test("a key in it that the app refuses says to restart OneUptime's pods, which read the file only as they start", async () => {
      const file = path.join(folder, "rotated");
      fs.writeFileSync(file, "a-key-rotated-in-the-store\n");

      const output = await runNode(podScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: SECRET,
        ONEUPTIME_SECRET_FILE: file,
      });

      expect(output.trim()).toBe(hostLineOf({ status: 400, keyFile: file }));
      expect(output.trim()).toBe(
        `HOST|warn|server-key-refused||OneUptime did not accept ONEUPTIME_SECRET, read from ${file} (ONEUPTIME_SECRET_FILE) where it runs, so the doctor cannot ask it how it is: OneUptime reads that file only as it starts, and it held another key then.|Restart OneUptime's pods, so that each reads the file again: kubectl -n oneuptime rollout restart deployment. Then run this script again.`,
      );
    });

    test("a value OneUptime ships, in the file, is held back and said with the file", async () => {
      const file = path.join(folder, "shipped");
      fs.writeFileSync(file, "please-change-this-to-random-value\n");

      const output = await runNode(podScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: SECRET,
        ONEUPTIME_SECRET_FILE: file,
      });

      expect(seen).toEqual([]);
      expect(output.trim()).toBe(
        `SKIP|Could not ask OneUptime how it is: ONEUPTIME_SECRET, read from ${file} (ONEUPTIME_SECRET_FILE), is empty or still a value OneUptime ships, and OneUptime refuses that value from every caller.|Put a long random value, such as the output of openssl rand -hex 32, in the secret store that file comes from, and make it readable by the user OneUptime runs as. Then restart OneUptime's pods, which read the file only as they start: kubectl -n oneuptime rollout restart deployment.`,
      );
    });
  });

  test.each([301, 302, 303, 307, 308])(
    "a redirect (HTTP %i) is not followed, so the key reaches no other server",
    async (redirect) => {
      status = redirect;

      const output = await runNode(podScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: SECRET,
      });

      expect(output.trim()).toBe(hostLineOf({ status: redirect }));
      expect(output.trim()).toContain(`(HTTP ${redirect})`);
      expect(seen.length).toBe(1);
      expect(seenElsewhere).toEqual([]);
    },
  );

  test("an app that does not answer says so", async () => {
    // A port nothing listens on any more.
    const closed = http.createServer();

    await new Promise((resolve) => {
      closed.listen(0, "127.0.0.1", resolve);
    });

    const closedPort = closed.address().port;

    await new Promise((resolve) => {
      closed.close(resolve);
    });

    const output = await runNode(podScript(), {
      PORT: String(closedPort),
      ONEUPTIME_SECRET: SECRET,
    });

    // Something to fix, as every doctor says it (#12760, #12819).
    expect(output.trim()).toBe(hostLineOf({ error: "ECONNREFUSED" }));
    expect(output.trim()).toContain(
      "HOST|fix|server-not-answering||OneUptime did not answer its own health check (connection refused)",
    );
  });

  /*
   * #12760: an app that takes the question and does not answer - a
   * datastore that hangs, an app older than its own deadlines - is given up
   * on after 20 seconds, something to fix. Here a module node loads
   * first makes those 20 seconds 50 ms, and notes what the script asked for.
   */
  test("an app that takes the question but does not answer within 20 seconds is said so", async () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-hang-"));
    const preload = path.join(directory, "short-deadline.js");
    const asked = path.join(directory, "asked.txt");
    const sockets = [];
    const hanging = http.createServer(() => {
      // Takes the question, and never answers.
    });

    fs.writeFileSync(
      preload,
      [
        // The script's 20 seconds, in 50 ms; every other timer as it is.
        "const setTimeoutOf = global.setTimeout;",
        "global.setTimeout = (callback, ms, ...rest) => {",
        "  if (ms === 20000) {",
        `    require("fs").appendFileSync(${JSON.stringify(asked)}, ms + "\\n");`,
        "    return setTimeoutOf(callback, 50, ...rest);",
        "  }",
        "  return setTimeoutOf(callback, ms, ...rest);",
        "};",
      ].join("\n"),
    );
    hanging.on("connection", (socket) => {
      sockets.push(socket);
    });
    await new Promise((resolve) => {
      hanging.listen(0, "127.0.0.1", resolve);
    });

    try {
      const output = await runNode(podScript(), {
        PORT: String(hanging.address().port),
        ONEUPTIME_SECRET: SECRET,
        NODE_OPTIONS: `--require "${preload}"`,
      });

      expect(output.trim()).toBe(
        "HOST|fix|server-not-answering||OneUptime did not answer its own health check within 20 seconds, so the doctor could not tell how its databases, migrations, queues and setup are. A datastore may be hanging.|Read the app pod's log: kubectl -n oneuptime logs deploy/oneuptime-app --tail=200. Then run this script again.",
      );
      expect(output.trim()).toBe(hostLineOf({ error: "ETIMEDOUT" }));
      expect(fs.readFileSync(asked, "utf8").trim()).toBe("20000");
    } finally {
      for (const socket of sockets) {
        socket.destroy();
      }

      await new Promise((resolve) => {
        hanging.close(resolve);
      });
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  /*
   * #7588: a key the app refuses from every caller - unset, blank, "secret"
   * or a placeholder config.example.env ships - is never presented: the app
   * would answer HTTP 401, which said nothing of why. The script says why
   * itself, naming the Helm value, and asks nothing.
   */
  const SHIPPED_KEYS = [
    ["no key at all", undefined],
    ["an empty key", ""],
    ["a blank key", "   "],
    ["the old fallback", "secret"],
    ["the old fallback, with a newline", "secret\n"],
    ["config.example.env's placeholder", "please-change-this-to-random-value"],
    [
      "a placeholder with something appended",
      "please-change-this-to-random-value-2",
    ],
    ["a probe's placeholder", "probe-1-please-change-this-to-random-value"],
  ];

  test.each(SHIPPED_KEYS)(
    "%s is never presented: the script says why, with the fix, and asks nothing",
    async (_label, key) => {
      const env = { PORT: String(port) };

      if (key !== undefined) {
        env.ONEUPTIME_SECRET = key;
      }

      const output = await runNode(podScript(), env);
      const lines = output.trim().split("\n");

      expect(seen).toEqual([]);
      expect(lines.length).toBe(1);

      const [kind, sentence, fix] = lines[0].split("|");

      expect(kind).toBe("SKIP");
      expect(sentence).toContain("oneuptimeSecret");
      expect(sentence).toContain("still a value OneUptime ships");
      expect(sentence).not.toContain("401");
      expect(fix).toContain("Set oneuptimeSecret in your Helm values");
      expect(fix).toContain("helm upgrade");
    },
  );

  test.each([
    ["an operator's key", SECRET],
    ["a key that only starts like the old fallback", "secretive-and-long"],
    ["a key that differs in case", "Secret"],
  ])("%s is presented", async (_label, key) => {
    appKey = key;

    const output = await runNode(podScript(), {
      PORT: String(port),
      ONEUPTIME_SECRET: key,
    });

    expect(
      seen.map((entry) => {
        return entry.clusterkey;
      }),
    ).toEqual([encodeURIComponent(key)]);
    expect(output.trim().split("\n")).toEqual(ANSWER_LINES);
  });

  test("the address proof the app answers is passed on, for the address check, and nothing that is not one", async () => {
    const proof = `${"a".repeat(32)}.${"b".repeat(64)}`;
    const original = ANSWER.addressProof;

    try {
      ANSWER.addressProof = proof;

      expect(
        (
          await runNode(podScript(), {
            PORT: String(port),
            ONEUPTIME_SECRET: SECRET,
          })
        )
          .trim()
          .split("\n"),
      ).toEqual([...ANSWER_LINES, `PROOF|${proof}`]);

      ANSWER.addressProof = "../not-a-proof|fix|x|y";

      expect(
        (
          await runNode(podScript(), {
            PORT: String(port),
            ONEUPTIME_SECRET: SECRET,
          })
        )
          .trim()
          .split("\n"),
      ).toEqual(ANSWER_LINES);
    } finally {
      ANSWER.addressProof = original;
    }
  });

  /*
   * #12885: a newer release with nothing to read before taking it is info,
   * and the breaking changes in between follow their finding, one
   * DETAIL line each, as the notes title them.
   */
  test("prints info too, and each line under a finding after it", async () => {
    const original = ANSWER.findings;

    try {
      ANSWER.findings = [
        {
          id: "update-available",
          level: "warn",
          title: "Version",
          sentence: "This server runs OneUptime 18.0.0. 18.4.0 is out.",
          fixSentence: "Back up, then update.",
          details: [
            "18.4.0: Helm: Pods | request\nCPU (#12133)",
            7,
            "  ",
            "18.1.0: SSO: Sign-in changes",
          ],
        },
        {
          id: "update-available",
          level: "info",
          title: "Version",
          sentence: "No release in between lists a breaking change.",
          fixSentence: null,
          details: "not a list",
        },
      ];

      expect(
        (
          await runNode(podScript(), {
            PORT: String(port),
            ONEUPTIME_SECRET: SECRET,
          })
        )
          .trim()
          .split("\n")
          .slice(0, 4),
      ).toEqual([
        // Each with its id after the fix, for --json (#12821).
        "warn|Version|This server runs OneUptime 18.0.0. 18.4.0 is out.|Back up, then update.|update-available",
        "DETAIL|18.4.0: Helm: Pods request CPU (#12133)",
        "DETAIL|18.1.0: SSO: Sign-in changes",
        "info|Version|No release in between lists a breaking change.||update-available",
      ]);
    } finally {
      ANSWER.findings = original;
    }
  });

  /*
   * #12759: the checks that could not run. One whose own read failed is a
   * finding, printed as every other; the rest a line for each reason,
   * naming its checks; then how many could not run, and how many ran.
   */
  test("the checks that could not run: a line for each reason that is no finding of its own, then how many could not run and ran", async () => {
    const original = {
      findings: ANSWER.findings,
      unchecked: ANSWER.unchecked,
    };

    try {
      ANSWER.findings = [
        ...original.findings,
        {
          id: "unchecked-clickhouse-disk",
          level: "warn",
          title: "ClickHouse disk",
          sentence: "Could not be checked: Timeout error.",
          fixSentence: "Read the app's log for the reason, then check again.",
        },
      ];
      ANSWER.unchecked = [
        {
          check: "clickhouse-disk",
          title: "ClickHouse disk",
          sentence: "Could not be checked: Timeout error.",
        },
        {
          check: "migrations",
          title: "Database migrations",
          sentence: "Could not be checked, as PostgreSQL does not answer.",
        },
        {
          check: "version",
          title: "Version",
          sentence: "Could not be checked, as PostgreSQL does not answer.",
        },
        // A bar or a line break cannot break a line apart.
        {
          check: "queue-workers",
          title: "Queue | workers",
          sentence:
            "Could not be checked:\nValkey did not list its connections.",
        },
        null,
      ];

      const lines = (
        await runNode(podScript(), {
          PORT: String(port),
          ONEUPTIME_SECRET: SECRET,
        })
      )
        .trim()
        .split("\n");

      expect(lines).toEqual([
        ...ANSWER_LINES.slice(0, 3),
        "warn|ClickHouse disk|Could not be checked: Timeout error.|Read the app's log for the reason, then check again.|unchecked-clickhouse-disk",
        // Each on its own, for --json (#12821).
        "UNCHECKED_CHECK|migrations|Database migrations|Could not be checked, as PostgreSQL does not answer.",
        "UNCHECKED_CHECK|version|Version|Could not be checked, as PostgreSQL does not answer.",
        "UNCHECKED_CHECK|queue-workers|Queue workers|Could not be checked: Valkey did not list its connections.",
        // With the fix every doctor gives (#12819).
        "UNCHECKED|Database migrations, Version|Could not be checked, as PostgreSQL does not answer.|See Admin > OneUptime Health, and read the app pod's log: kubectl -n oneuptime logs deploy/oneuptime-app --tail=200",
        "UNCHECKED|Queue workers|Could not be checked: Valkey did not list its connections.|See Admin > OneUptime Health, and read the app pod's log: kubectl -n oneuptime logs deploy/oneuptime-app --tail=200",
        // The three that are no finding of their own, of the four that ran.
        "UNCHECKED_COUNT|3|4",
        ...ANSWER_LINES.slice(3),
      ]);
    } finally {
      ANSWER.findings = original.findings;
      ANSWER.unchecked = original.unchecked;
    }
  });

  test("it holds no single quote, which would end the shell string it lives in", () => {
    expect(podScript()).not.toContain("'");
  });

  test("prints switched-off product notes and unknown SERVER_PRODUCTS warnings from answer.products", async () => {
    const original = ANSWER.products;
    try {
      ANSWER.products = {
        source: "env",
        onCount: 4,
        switchableCount: 12,
        presetTitle: "Monitoring & Status Pages",
        switchedOff: [{ title: "Logs" }, { title: "Traces" }],
        unknownNames: ["bogus-product"],
        isTelemetryIngestionStopped: true,
        offByIngestion: [{ title: "Logs" }, { title: "Traces" }],
        shouldSuggestStoppingIngestion: true,
      };

      const lines = (
        await runNode(podScript(), {
          PORT: String(port),
          ONEUPTIME_SECRET: SECRET,
        })
      )
        .trim()
        .split("\n");

      expect(
        lines.some((line) => {
          return (
            line.startsWith("warn|Products|") && line.includes("bogus-product")
          );
        }),
      ).toBe(true);
      expect(
        lines.some((line) => {
          return (
            line.startsWith("PRODUCT_NOTE|") &&
            line.includes("Monitoring & Status Pages (4 of 12 on)")
          );
        }),
      ).toBe(true);
      expect(
        lines.some((line) => {
          return (
            line.startsWith("PRODUCT_NOTE|") &&
            line.includes("DISABLE_TELEMETRY_INGESTION=true")
          );
        }),
      ).toBe(true);
    } finally {
      ANSWER.products = original;
    }
  });

  test("does not warn on unknown SERVER_PRODUCTS once Admin Dashboard products are saved", async () => {
    const original = ANSWER.products;
    try {
      ANSWER.products = {
        source: "saved",
        onCount: 6,
        switchableCount: 12,
        switchedOff: [{ title: "Logs" }],
        unknownNames: ["stale-env-value"],
        isTelemetryIngestionStopped: false,
        offByIngestion: [],
        shouldSuggestStoppingIngestion: false,
      };

      const lines = (
        await runNode(podScript(), {
          PORT: String(port),
          ONEUPTIME_SECRET: SECRET,
        })
      )
        .trim()
        .split("\n");

      expect(
        lines.some((line) => {
          return line.startsWith("warn|Products|");
        }),
      ).toBe(false);
      expect(
        lines.some((line) => {
          return (
            line.startsWith("PRODUCT_NOTE|") &&
            line.includes("set in the Admin Dashboard") &&
            line.includes("Switched off: Logs")
          );
        }),
      ).toBe(true);
    } finally {
      ANSWER.products = original;
    }
  });
});

/*
 * Sources diagnose.sh's functions (DIAGNOSE_SOURCE_ONLY=1), with a fake
 * first_ready_pod and kc_exec, runs check_server_findings and prints the
 * findings it added, then runs any further lines given.
 */
const runCheck = (podName, execOutput, extraLines) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-"));
  const outputFile = path.join(directory, "exec-output.txt");
  fs.writeFileSync(outputFile, execOutput);

  try {
    const script = [
      `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
      "NAMESPACE=oneuptime",
      "RELEASE=oneuptime",
      `first_ready_pod() { printf '%s' "${podName}"; }`,
      `kc_exec() { echo "$@" > "${directory}/exec-args.txt"; cat "${outputFile}"; }`,
      "check_server_findings",
      'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
      ...(extraLines || []),
    ].join("\n");
    const result = spawnSync("bash", ["--norc", "-c", script], {
      cwd: directory,
      encoding: "utf8",
      env: { PATH: process.env.PATH, HOME: directory },
    });
    const args = fs.existsSync(path.join(directory, "exec-args.txt"))
      ? fs.readFileSync(path.join(directory, "exec-args.txt"), "utf8")
      : "";

    return { stdout: result.stdout, status: result.status, args: args };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

const findingsOf = (stdout) => {
  return stdout
    .split("\n")
    .filter((line) => {
      return line.startsWith("FINDING ");
    })
    .map((line) => {
      return line.slice("FINDING ".length);
    });
};

// Why who works the queues could not be checked, where Valkey does not list its connections (#12759).
const UNLISTED_CONNECTIONS =
  "Could not be checked: Valkey did not list its connections (CLIENT LIST), so whether a server takes jobs from each queue is not known. Some managed Valkey and Redis services never list them.";

const hasBash = spawnSync("bash", ["--version"]).status === 0;
const describeWithBash = hasBash ? describe : describe.skip;

describeWithBash("diagnose.sh reads them", () => {
  test("a fix is critical and a warning a warning, each with its fix", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      [
        "fix|Valkey|Valkey does not answer.|Check that Valkey is running.",
        "warn|Version|This server runs OneUptime 14.0.100. 14.0.108 is out.|",
        "VERSION|14.0.100",
      ].join("\n"),
    );

    expect(findingsOf(result.stdout)).toEqual([
      "CRIT|Valkey|Valkey does not answer.|Check that Valkey is running.",
      "WARN|Version|This server runs OneUptime 14.0.100. 14.0.108 is out.|See Admin > OneUptime Health.",
    ]);
    expect(result.stdout).toContain("CRIT  Valkey: Valkey does not answer.");
    expect(result.stdout).toContain("info  OneUptime 14.0.100");
    // Inside the app pod, with the Rust binary first (#14270).
    expect(
      result.args.startsWith(
        "oneuptime-app-abc oneuptime in-container server-findings ",
      ),
    ).toBe(true);
  });

  // #12885: worth knowing, nothing to fix.
  test("info is said after the rest and is never a problem, and each line under a finding follows it", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      [
        "info|Version|This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.|Back up, then update.|update-available|https://oneuptime.com/docs/installation/upgrading",
        "DETAIL|An info line's own detail",
        "warn|Disk|The disk is filling.|Give it more space.|disk",
        "DETAIL|18.4.0: Helm: Pods request CPU (#12133)",
        "VERSION|18.0.0",
      ].join("\n"),
      [
        'for i in "${!FINDINGS[@]}"; do echo "ID ${FINDING_IDS[$i]}|${FINDING_SOURCES[$i]}"; done',
      ],
    );

    /*
     * INFO, which --json makes a note, with OneUptime's id (#12821): it
     * changes no exit code, and --quiet leaves it out.
     */
    expect(findingsOf(result.stdout)).toEqual([
      "INFO|Version|This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.|Back up, then update. Guide: https://oneuptime.com/docs/installation/upgrading",
      "WARN|Disk|The disk is filling.|Give it more space.",
    ]);
    expect(
      result.stdout.split("\n").filter((line) => {
        return line.startsWith("ID ");
      }),
    ).toEqual(["ID update-available|server", "ID disk|server"]);

    const lines = result.stdout.split("\n");
    const warning = lines.indexOf("  WARN  Disk: The disk is filling.");
    const info = lines.indexOf(
      "  info  Version: This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.",
    );

    expect(warning).toBeGreaterThan(-1);
    expect(lines[warning + 1]).toBe(
      "          - 18.4.0: Helm: Pods request CPU (#12133)",
    );
    expect(info).toBeGreaterThan(warning);
    expect(lines[info + 1]).toBe("          - An info line's own detail");
  });

  test("info alone leaves the passing line", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      [
        "info|Version|This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.||update-available",
        "VERSION|18.0.0",
      ].join("\n"),
    );

    // Kept for --json, where it is a note (#12821), and nothing more.
    expect(findingsOf(result.stdout)).toEqual([
      "INFO|Version|This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.|See Admin > OneUptime Health.",
    ]);
    expect(result.stdout).toContain(
      "OK    PostgreSQL, ClickHouse and Valkey answer",
    );
    expect(result.stdout).toContain(
      "info  Version: This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.",
    );
  });

  test("a finding's guide follows its id, and its fix, or the action without one (#12794)", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      [
        "warn|ClickHouse disk|ClickHouse's disk default has 9 GB free of 100 GB.|Give the disk more space.|clickhouse-disk|https://oneuptime.com/docs/self-hosted/oneuptime-health#clickhouse-disk",
        "warn|Version|This server runs OneUptime 14.0.100. 14.0.108 is out.||version|https://oneuptime.com/docs/installation/upgrading",
        "VERSION|14.0.100",
      ].join("\n"),
      ['for i in "${!FINDINGS[@]}"; do echo "ID ${FINDING_IDS[$i]}"; done'],
    );

    // Each keeps its id too, for --json (#12821).
    expect(
      result.stdout.split("\n").filter((line) => {
        return line.startsWith("ID ");
      }),
    ).toEqual(["ID clickhouse-disk", "ID version"]);
    expect(findingsOf(result.stdout)).toEqual([
      "WARN|ClickHouse disk|ClickHouse's disk default has 9 GB free of 100 GB.|Give the disk more space. Guide: https://oneuptime.com/docs/self-hosted/oneuptime-health#clickhouse-disk",
      "WARN|Version|This server runs OneUptime 14.0.100. 14.0.108 is out.|See Admin > OneUptime Health. Guide: https://oneuptime.com/docs/installation/upgrading",
    ]);
  });

  // #12821: --json names each finding by OneUptime's own id.
  test("each finding keeps OneUptime's id, and each check that could not run and the version are kept, for --json", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      [
        "fix|Email|Not set up yet.|Finish it on the Server setup page.|setup-email",
        // The script's own line on SERVER_PRODUCTS, as npm run doctor's.
        "warn|Products|SERVER_PRODUCTS names what OneUptime does not know.|Use valid product keys.|products-unknown-names",
        // A finding OneUptime gave no id.
        "warn|Version|This server runs OneUptime 14.0.100. 14.0.108 is out.|",
        "UNCHECKED_CHECK|queue-workers|Queue workers|Could not be checked.",
        "UNCHECKED|Queue workers|Could not be checked.",
        "UNCHECKED_COUNT|1|23",
        "VERSION|14.0.108",
      ].join("\n"),
      [
        'for i in "${!FINDINGS[@]}"; do echo "ID ${FINDING_IDS[$i]}|${FINDING_SOURCES[$i]}"; done',
        'for u in "${SERVER_UNCHECKED[@]}"; do echo "UNCHECKED $u"; done',
        'echo "SERVER_VERSION $SERVER_VERSION"',
      ],
    );
    const linesOf = (prefix) => {
      return result.stdout.split("\n").filter((line) => {
        return line.startsWith(prefix);
      });
    };

    expect(findingsOf(result.stdout)).toEqual([
      "CRIT|Email|Not set up yet.|Finish it on the Server setup page.",
      "WARN|Products|SERVER_PRODUCTS names what OneUptime does not know.|Use valid product keys.",
      "WARN|Version|This server runs OneUptime 14.0.100. 14.0.108 is out.|See Admin > OneUptime Health.",
      "SKIP|Queue workers|Could not be checked.|See Admin > OneUptime Health, and read the app pod's log: kubectl -n oneuptime logs deploy/oneuptime-app --tail=200",
    ]);
    expect(linesOf("ID ")).toEqual([
      "ID setup-email|server",
      "ID products-unknown-names|host",
      "ID |server",
      "ID server-checks-not-run|host",
    ]);
    expect(linesOf("UNCHECKED ")).toEqual([
      "UNCHECKED queue-workers|Queue workers|Could not be checked.",
    ]);
    expect(linesOf("SERVER_VERSION ")).toEqual(["SERVER_VERSION 14.0.108"]);
  });

  test("nothing wrong is one passing line", () => {
    const result = runCheck("oneuptime-app-abc", "VERSION|14.0.108\n");

    expect(findingsOf(result.stdout)).toEqual([]);
    expect(result.stdout).toContain(
      "OK    PostgreSQL, ClickHouse and Valkey answer",
    );
  });

  /*
   * #12927: with no consumer, a scheduled-job queue shows nothing waiting
   * while nothing runs. The queues are moving only where the app read that
   * a server takes jobs from each, their scheduled jobs on time.
   */
  test("nothing wrong says the queues are moving only where the app read who works them", () => {
    const checked = runCheck(
      "oneuptime-app-abc",
      "CHECKED|postgres,clickhouse,valkey,queue-workers\nVERSION|14.0.108\n",
    );

    expect(findingsOf(checked.stdout)).toEqual([]);
    expect(checked.stdout).toContain(
      "OK    PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up",
    );
    expect(checked.stdout).not.toContain("could not be read");

    // Valkey refused CLIENT LIST, or the app is older than the check.
    for (const lines of [
      "CHECKED|postgres,clickhouse,valkey\nVERSION|14.0.108\n",
      "VERSION|14.0.108\n",
    ]) {
      const unread = runCheck("oneuptime-app-abc", lines);

      expect(findingsOf(unread.stdout)).toEqual([]);
      expect(unread.stdout).not.toContain("the queues are moving");
      expect(unread.stdout).toContain(
        "OK    PostgreSQL, ClickHouse and Valkey answer, migrations are complete and the server is set up",
      );
      expect(unread.stdout).toContain(
        "info  Whether a server takes jobs from the background queues could not be read",
      );
    }
  });

  /*
   * #12759: a check that could not run is never read as a pass. The
   * passing line is said only when every check ran. #13101: it is a check
   * that did not run, as this script's own that could not: SKIP, listed
   * under COULD NOT CHECK, and the run exits 2 unless something is
   * critical.
   */
  test("a check that could not run is a SKIP line and finding naming it, with how many ran, and no passing line", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      [
        `UNCHECKED|Queue workers|${UNLISTED_CONNECTIONS}`,
        "UNCHECKED_COUNT|1|23",
        "CHECKED|postgres,clickhouse,valkey",
        "VERSION|14.0.108",
      ].join("\n"),
    );

    expect(findingsOf(result.stdout)).toEqual([
      `SKIP|Queue workers|${UNLISTED_CONNECTIONS}|See Admin > OneUptime Health, and read the app pod's log: kubectl -n oneuptime logs deploy/oneuptime-app --tail=200`,
    ]);
    expect(result.stdout).toContain(
      `SKIP  Queue workers: ${UNLISTED_CONNECTIONS}`,
    );
    expect(result.stdout).toContain(
      "info  Nothing wrong found in 23 of the server's 24 checks; 1 could not run.",
    );
    expect(result.stdout).not.toContain("OK    PostgreSQL");
  });

  test("checks that could not run beside a finding: each named, and neither a passing line nor how many ran", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      [
        "fix|PostgreSQL|PostgreSQL does not answer, so OneUptime cannot read or save anything.|Check that PostgreSQL is running.",
        "warn|ClickHouse disk|Could not be checked: Timeout error.|Read the app's log for the reason, then check again.",
        "UNCHECKED|Database migrations, Version|Could not be checked, as PostgreSQL does not answer.",
        "UNCHECKED_COUNT|3|21",
        "VERSION|14.0.108",
      ].join("\n"),
    );

    expect(findingsOf(result.stdout)).toEqual([
      "CRIT|PostgreSQL|PostgreSQL does not answer, so OneUptime cannot read or save anything.|Check that PostgreSQL is running.",
      "WARN|ClickHouse disk|Could not be checked: Timeout error.|Read the app's log for the reason, then check again.",
      "SKIP|Database migrations, Version|Could not be checked, as PostgreSQL does not answer.|See Admin > OneUptime Health, and read the app pod's log: kubectl -n oneuptime logs deploy/oneuptime-app --tail=200",
    ]);
    expect(result.stdout).not.toContain("OK    PostgreSQL");
    expect(result.stdout).not.toContain("Nothing wrong found");
  });

  test("every check ran: the passing line", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      [
        "UNCHECKED_COUNT|0|24",
        "CHECKED|postgres,clickhouse,valkey,queue-workers",
        "VERSION|14.0.108",
      ].join("\n"),
    );

    expect(findingsOf(result.stdout)).toEqual([]);
    expect(result.stdout).toContain(
      "OK    PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up",
    );
    expect(result.stdout).not.toContain("could not run");
  });

  test("a queue no server works is critical, naming the queues and the worker deployment", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      [
        "fix|Queue workers|No server takes jobs from these queues: WorkerCritical. On-call paging, escalations and heartbeat checks are not running.|The worker pods work the queues here (worker.enabled), and none of them takes jobs. See why with kubectl get pods -l app=oneuptime-worker and kubectl logs deploy/oneuptime-worker.",
        "CHECKED|postgres,clickhouse,valkey,queue-workers",
        "VERSION|14.0.108",
      ].join("\n"),
    );

    expect(findingsOf(result.stdout)).toEqual([
      "CRIT|Queue workers|No server takes jobs from these queues: WorkerCritical. On-call paging, escalations and heartbeat checks are not running.|The worker pods work the queues here (worker.enabled), and none of them takes jobs. See why with kubectl get pods -l app=oneuptime-worker and kubectl logs deploy/oneuptime-worker.",
    ]);
    expect(result.stdout).toContain(
      "CRIT  Queue workers: No server takes jobs from these queues: WorkerCritical.",
    );
    expect(result.stdout).not.toContain("the queues are moving");
  });

  /*
   * #12819: the doctor's own findings on the app's answer - it did not
   * answer, is too old to, refused the key - are said as the script made
   * them, with the renderer's level and id, and nothing passes.
   */
  test("the doctor's own findings on the answer are said as the script made them, something to fix critical, with their ids", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      [hostLineOf({ error: "ECONNREFUSED" }), hostLineOf({ status: 401 })].join(
        "\n",
      ),
      [
        'for i in "${!FINDINGS[@]}"; do echo "ID ${FINDING_IDS[$i]}|${FINDING_SOURCES[$i]}"; done',
      ],
    );
    const [notAnswering, refused] = [
      { error: "ECONNREFUSED" },
      { status: 401 },
    ].map((response) => {
      return serverFindings(
        response,
        "",
        kubernetesWordsOf({ doctor: "this script" }),
      )[0];
    });

    expect(findingsOf(result.stdout)).toEqual([
      `CRIT|app|${notAnswering.message}|${notAnswering.fix}`,
      `WARN|app|${refused.message}|${refused.fix}`,
    ]);
    expect(
      result.stdout.split("\n").filter((line) => {
        return line.startsWith("ID ");
      }),
    ).toEqual(["ID server-not-answering|host", "ID server-key-refused|host"]);
    expect(result.stdout).toContain(
      "CRIT  OneUptime did not answer its own health check (connection refused)",
    );
    expect(result.stdout).not.toContain("OK    PostgreSQL");
  });

  /*
   * #12760: the pod's script gives up on the app after 20 seconds, and the
   * kubectl exec that runs it is stopped after SERVER_FINDINGS_TIMEOUT
   * (30), in bash alone, as macOS has no timeout(1): diagnose.sh goes on,
   * and says the app did not answer rather than that node could not run.
   */
  const runInShell = (directory, lines) => {
    return spawnSync(
      "bash",
      [
        "--norc",
        "-c",
        [
          `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
          "NAMESPACE=oneuptime",
          "RELEASE=oneuptime",
          ...lines,
        ].join("\n"),
      ],
      {
        cwd: directory,
        encoding: "utf8",
        env: { PATH: process.env.PATH, HOME: directory },
      },
    );
  };

  test("run_within stops a command that takes longer, answering 124 as timeout(1) does, with what it printed", () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-rw-"));

    try {
      const startedAt = Date.now();
      const result = runInShell(directory, [
        "slow() { echo started; sleep 20; echo never; }",
        "fast() { echo done; return 3; }",
        'output=$(run_within 1 slow); echo "slow: $? $output"',
        'output=$(run_within 5 fast); echo "fast: $? $output"',
      ]);

      expect(result.stdout).toContain("slow: 124 started\n");
      expect(result.stdout).toContain("fast: 3 done\n");
      expect(Date.now() - startedAt).toBeLessThan(10000);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("run_within with no sleep to run lets the command run to its end, rather than stopping it at once", () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-rw-"));

    try {
      const result = runInShell(directory, [
        // The command's own sleep by its path; none on the PATH for run_within.
        'pause="$(command -v sleep)"',
        `PATH="${directory}"`,
        'work() { "$pause" 1; echo done; }',
        'output=$(run_within 5 work); echo "work: $? $output"',
      ]);

      expect(result.stdout).toContain("work: 0 done\n");
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("an app pod whose script does not end in time is critical, that it did not answer, as every doctor says it, and nothing passes", () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-slow-"));

    try {
      const startedAt = Date.now();
      const result = runInShell(directory, [
        "SERVER_FINDINGS_TIMEOUT=2",
        `first_ready_pod() { printf '%s' "oneuptime-app-abc"; }`,
        "kc_exec() { sleep 20; echo 'VERSION|14.0.108'; }",
        "check_server_findings",
        'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
      ]);

      expect(Date.now() - startedAt).toBeLessThan(10000);
      // In the renderer's words, which the script stopped could not say (#12819).
      const [stopped] = serverFindings(
        { error: "ETIMEDOUT" },
        "",
        kubernetesWordsOf({ doctor: "this script", answerSeconds: 2 }),
      );

      expect(findingsOf(result.stdout)).toEqual([
        `CRIT|app|${stopped.message}|${stopped.fix}`,
      ]);
      expect(stopped.id).toBe("server-not-answering");
      expect(stopped.level).toBe("fix");
      expect(result.stdout).not.toContain("Could not run node");
      expect(result.stdout).not.toContain("OK    PostgreSQL");
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("the app pod's script is run under SERVER_FINDINGS_TIMEOUT, 30 seconds", () => {
    expect(SOURCE).toContain("\nSERVER_FINDINGS_TIMEOUT=30\n");
    // With whether the chart's findings were said already (#12860), and the namespace and release its fixes name (#12819).
    expect(SOURCE).toContain(
      'output=$(run_within "$SERVER_FINDINGS_TIMEOUT" kc_exec "$pod" node -e "$SERVER_FINDINGS_SCRIPT" "$CHART_FINDINGS_SAID" "$NAMESPACE" "$RELEASE")',
    );
  });

  test("a key the app refuses is one warning in the script's own words, naming the Helm value and the fix, never an HTTP 401 and the log", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      "SKIP|Could not ask OneUptime how it is: oneuptimeSecret (ONEUPTIME_SECRET in the app pod) is empty or still a value OneUptime ships, and OneUptime refuses that value from every caller.|Set oneuptimeSecret in your Helm values to a long random value, then run helm upgrade.\n",
    );

    expect(findingsOf(result.stdout)).toEqual([
      "WARN|app|Could not ask OneUptime how it is: oneuptimeSecret (ONEUPTIME_SECRET in the app pod) is empty or still a value OneUptime ships, and OneUptime refuses that value from every caller.|Set oneuptimeSecret in your Helm values to a long random value, then run helm upgrade.",
    ]);
    expect(result.stdout).toContain(
      "WARN  Could not ask OneUptime how it is: oneuptimeSecret",
    );
    // Nothing passes for checked, and nobody is sent to a log that says nothing.
    expect(result.stdout).not.toContain("OK    PostgreSQL");
    expect(result.stdout).not.toContain("logs deploy/");
    expect(result.stdout).not.toContain("HTTP 401");
  });

  test("the address proof is kept for the address check, and is no finding", () => {
    const proof = `${"a".repeat(32)}.${"b".repeat(64)}`;
    const result = runCheck(
      "oneuptime-app-abc",
      `VERSION|14.0.108\nPROOF|${proof}\n`,
      ['echo "PROOF $SERVER_ADDRESS_PROOF"'],
    );

    expect(findingsOf(result.stdout)).toEqual([]);
    expect(result.stdout).toContain(`PROOF ${proof}`);
    expect(result.stdout).toContain(
      "OK    PostgreSQL, ClickHouse and Valkey answer",
    );
  });

  test("the scripts diagnose.sh hands the pod never name the key's value, and the shell around them never names the key", () => {
    /*
     * Each pod script reads it from the pod's own environment, once: the
     * address check's too (#12976). From the file ONEUPTIME_SECRET_FILE
     * names when it is set, as the app reads it (#13114).
     */
    for (const script of [podScript(), addressCheckScript()]) {
      expect(script.match(/process\.env\.ONEUPTIME_SECRET\b/g).length).toBe(1);
      expect(
        script.match(/process\.env\.ONEUPTIME_SECRET_FILE\b/g).length,
      ).toBe(1);
      expect(script).toContain(
        'const secret = keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || "";',
      );
    }

    // So does the one --bundle hands it for the support bundle (#12797).
    const bundleScript = /SUPPORT_BUNDLE_SCRIPT='([\s\S]*?)'\n/.exec(SOURCE)[1];

    expect(bundleScript.match(/process\.env\.ONEUPTIME_SECRET\b/g).length).toBe(
      1,
    );
    expect(bundleScript).toContain(
      'const key = keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || "";',
    );

    const shell = SOURCE.replace(podScript(), "")
      .replace(addressCheckScript(), "")
      .replace(bundleScript, "")
      .split("\n")
      .filter((line) => {
        return !line.trim().startsWith("#");
      })
      .join("\n");

    expect(shell).not.toMatch(/oneuptime[-_]?secret/i);
  });

  test("no app pod is critical", () => {
    const result = runCheck("", "");

    expect(findingsOf(result.stdout)).toEqual([
      "CRIT|app|No app pod is running|kubectl -n oneuptime describe pod -l app=oneuptime-app, and read its events and logs.",
    ]);
  });

  test("the main run asks it right after pod health, the pods' logs of ENCRYPTION_SECRET (#12874), the upgrade's rollout (#12807) and the chart's findings (#12860)", () => {
    const main = SOURCE.slice(SOURCE.lastIndexOf("\ndiscover\n"));

    expect(main.split("\n").slice(1, 7)).toEqual([
      "discover",
      "check_pod_health",
      "check_encryption_secret_logs",
      "check_rollout",
      "check_chart_findings",
      "check_server_findings",
    ]);
  });

  test("PRODUCT_NOTE lines print as info without failing the OK check", () => {
    const result = runCheck(
      "oneuptime-app-abc",
      [
        "PRODUCT_NOTE|Products: Monitoring & Status Pages (4 of 12 on), set by SERVER_PRODUCTS.",
        "VERSION|14.0.108",
      ].join("\n"),
    );

    expect(findingsOf(result.stdout)).toEqual([]);
    expect(result.stdout).toContain(
      "info  Products: Monitoring & Status Pages (4 of 12 on), set by SERVER_PRODUCTS.",
    );
    expect(result.stdout).toContain(
      "OK    PostgreSQL, ClickHouse and Valkey answer",
    );
  });

  test("check_valkey reports the split Queue Valkey of a Node.js release when VALKEY_QUEUE_HOST is configured on the app pod", () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-vk-"));
    try {
      const script = [
        `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
        "NAMESPACE=oneuptime",
        "RELEASE=oneuptime",
        "first_ready_pod() {",
        '  case "$1" in',
        '    "app=oneuptime-app") printf "%s" "oneuptime-app-0" ;;',
        '    "app=oneuptime-valkey") printf "%s" "oneuptime-valkey-0" ;;',
        '    *) printf "" ;;',
        "  esac",
        "}",
        'secret_value() { printf ""; }',
        "kc_exec() {",
        '  local pod="$1"; shift',
        '  if [ "$pod" = "oneuptime-app-0" ]; then',
        '    case "$*" in',
        '      "printenv VALKEY_QUEUE_HOST") printf "queue-valkey.internal" ;;',
        '      "printenv VALKEY_QUEUE_PORT") printf "6380" ;;',
        '      *) printf "" ;;',
        "    esac",
        "    return 0",
        "  fi",
        '  case "$*" in',
        '    *"--version") return 0 ;;',
        '    *"INFO memory") printf "used_memory_human:100M\\nused_memory:104857600\\nmaxmemory:1073741824\\n" ;;',
        '    *"INFO stats") printf "evicted_keys:0\\n" ;;',
        "  esac",
        "}",
        "APP_POD_RUNTIME=node",
        "check_valkey",
        'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
      ].join("\n");

      const result = spawnSync("bash", ["--norc", "-c", script], {
        cwd: directory,
        encoding: "utf8",
        env: { PATH: process.env.PATH, HOME: directory },
      });

      expect(result.status).toBe(0);
      expect(result.stdout).toContain(
        "Split Queue Valkey configured (VALKEY_QUEUE_HOST=queue-valkey.internal:6380)",
      );
      expect(result.stdout).toContain(
        "Skipping primary-cache bull:* scan because BullMQ uses the dedicated external Queue Valkey (queue-valkey.internal)",
      );
      expect(findingsOf(result.stdout)).toEqual([]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("check_valkey inspects in-cluster valkey-queue pod when split Queue Valkey pod exists", () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-vkq-"));
    try {
      const script = [
        `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
        "NAMESPACE=oneuptime",
        "RELEASE=oneuptime",
        "first_ready_pod() {",
        '  case "$1" in',
        '    "app=oneuptime-app") printf "%s" "oneuptime-app-0" ;;',
        '    "app=oneuptime-valkey") printf "%s" "oneuptime-valkey-0" ;;',
        '    "app=oneuptime-valkey-queue") printf "%s" "oneuptime-valkey-queue-0" ;;',
        '    *) printf "" ;;',
        "  esac",
        "}",
        'secret_value() { printf ""; }',
        "kc_exec() {",
        '  local pod="$1"; shift',
        '  if [ "$pod" = "oneuptime-app-0" ]; then',
        '    case "$*" in',
        '      "printenv VALKEY_QUEUE_HOST") printf "oneuptime-valkey-queue" ;;',
        '      *) printf "" ;;',
        "    esac",
        "    return 0",
        "  fi",
        '  if [ "$pod" = "oneuptime-valkey-queue-0" ]; then',
        '    case "$*" in',
        '      *"--scan"*) printf "bull:telemetry:wait\\n" ;;',
        '      *"LLEN bull:telemetry:wait"*) printf "1500\\n" ;;',
        "    esac",
        "    return 0",
        "  fi",
        '  case "$*" in',
        '    *"--version") return 0 ;;',
        '    *"INFO memory") printf "used_memory_human:100M\\nused_memory:104857600\\nmaxmemory:1073741824\\n" ;;',
        '    *"INFO stats") printf "evicted_keys:0\\n" ;;',
        "  esac",
        "}",
        "APP_POD_RUNTIME=node",
        "check_valkey",
        'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
      ].join("\n");

      const result = spawnSync("bash", ["--norc", "-c", script], {
        cwd: directory,
        encoding: "utf8",
        env: { PATH: process.env.PATH, HOME: directory },
      });

      expect(result.status).toBe(0);
      expect(result.stdout).toContain(
        "BullMQ wait queues on dedicated Queue Valkey (oneuptime-valkey-queue-0)",
      );
      expect(result.stdout).toContain("bull:telemetry:wait -> 1500");
      // The app pod runs the jobs here: never worker.replicaCount (#12931).
      expect(findingsOf(result.stdout)).toEqual([
        "WARN|worker|Queue bull:telemetry:wait has 1500 jobs waiting|The app pods run the background jobs while worker.enabled is false: raise app.replicaCount (app.keda.maxReplicas with KEDA), or turn the worker tier on.",
      ]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  /*
   * Valkey's memory by OneUptime Health's one rule (HealthThresholds,
   * #12768): worth a look from 70% of maxmemory, something to fix from
   * 85%, where OneUptime refuses telemetry. When OneUptime answered its own
   * checks, its valkey-memory finding says it, of every Valkey it uses.
   */
  const valkeyMemoryFindings = (usedPercent, serverAnswered) => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-vkm-"));
    const max = 1073741824;
    const used = Math.ceil((max * usedPercent) / 100);

    try {
      const script = [
        `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
        "NAMESPACE=oneuptime",
        "RELEASE=oneuptime",
        `SERVER_FINDINGS_ANSWERED=${serverAnswered ? "true" : "false"}`,
        "first_ready_pod() {",
        '  case "$1" in',
        '    "app=oneuptime-valkey") printf "%s" "oneuptime-valkey-0" ;;',
        '    *) printf "" ;;',
        "  esac",
        "}",
        'secret_value() { printf ""; }',
        "kc_exec() {",
        '  local pod="$1"; shift',
        '  case "$*" in',
        '    *"--version") return 0 ;;',
        `    *"INFO memory") printf "used_memory_human:${usedPercent}%%\\nused_memory:${used}\\nmaxmemory:${max}\\n" ;;`,
        '    *"INFO stats") printf "evicted_keys:0\\n" ;;',
        "  esac",
        "}",
        "check_valkey",
        'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
      ].join("\n");

      const result = spawnSync("bash", ["--norc", "-c", script], {
        cwd: directory,
        encoding: "utf8",
        env: { PATH: process.env.PATH, HOME: directory },
      });

      expect(result.status).toBe(0);

      return findingsOf(result.stdout);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  };

  test("check_valkey: Valkey's memory is worth a look from 70%, and something to fix from 85% (#12768)", () => {
    expect(valkeyMemoryFindings(69, false)).toEqual([]);
    expect(valkeyMemoryFindings(75, false)).toEqual([
      "WARN|valkey|Valkey memory at 75% of maxmemory|Raise valkey.master.resources.limits.memory and maxmemory in values.yaml.",
    ]);
    expect(valkeyMemoryFindings(86, false)).toEqual([
      "CRIT|valkey|Valkey memory at 86% of maxmemory: from 85%, OneUptime refuses telemetry|Raise valkey.master.resources.limits.memory and maxmemory in values.yaml.",
    ]);
  });

  test("check_valkey leaves Valkey's memory to OneUptime's own checks when they answered (#12768)", () => {
    expect(valkeyMemoryFindings(86, true)).toEqual([]);
  });

  /*
   * Keys Valkey evicted, counted from its start (#12769). diagnose.sh keeps
   * no earlier reading, so it goes by how long Valkey has run (INFO server,
   * uptime_in_seconds; null: not answered): a count on a Valkey up for
   * less than an hour is recent, one on a Valkey up for longer cannot be
   * placed, and OneUptime's own checks, when they answered, say how many
   * in the last 30 minutes.
   */
  const valkeyEvictionRun = (uptimeInSeconds, serverAnswered) => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-vke-"));

    try {
      const script = [
        `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
        "NAMESPACE=oneuptime",
        "RELEASE=oneuptime",
        `SERVER_FINDINGS_ANSWERED=${serverAnswered ? "true" : "false"}`,
        "first_ready_pod() {",
        '  case "$1" in',
        '    "app=oneuptime-valkey") printf "%s" "oneuptime-valkey-0" ;;',
        '    *) printf "" ;;',
        "  esac",
        "}",
        'secret_value() { printf ""; }',
        "kc_exec() {",
        '  local pod="$1"; shift',
        '  case "$*" in',
        '    *"--version") return 0 ;;',
        '    *"INFO memory") printf "used_memory_human:100M\\nused_memory:104857600\\nmaxmemory:1073741824\\n" ;;',
        '    *"INFO stats") printf "evicted_keys:42\\n" ;;',
        uptimeInSeconds === null
          ? '    *"INFO server") return 1 ;;'
          : `    *"INFO server") printf "run_id:abc\\nuptime_in_seconds:${uptimeInSeconds}\\n" ;;`,
        "  esac",
        "}",
        "check_valkey",
        'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
      ].join("\n");

      const result = spawnSync("bash", ["--norc", "-c", script], {
        cwd: directory,
        encoding: "utf8",
        env: { PATH: process.env.PATH, HOME: directory },
      });

      expect(result.status).toBe(0);

      return { stdout: result.stdout, findings: findingsOf(result.stdout) };
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  };

  const EVICTIONS_FIX =
    "Increase Valkey memory immediately (values.yaml: valkey.master.resources.limits.memory), and set maxmemory-policy to 'noeviction': OneUptime keeps its locks and counts in Valkey, and an evicted one is lost.";

  test("check_valkey: keys evicted on a Valkey up for less than an hour are recent (#12769)", () => {
    expect(valkeyEvictionRun(1500, true).findings).toEqual([
      `CRIT|valkey|Valkey has evicted 42 keys since it started 25 minutes ago|${EVICTIONS_FIX}`,
    ]);

    // Its uptime not read: as before.
    expect(valkeyEvictionRun(null, false).findings).toEqual([
      `CRIT|valkey|Valkey has evicted 42 keys|${EVICTIONS_FIX}`,
    ]);
  });

  test("check_valkey: keys evicted on a Valkey up for longer cannot be placed (#12769)", () => {
    // OneUptime's own checks answered: they say the last 30 minutes.
    const answered = valkeyEvictionRun(3 * 86400, true);

    expect(answered.findings).toEqual([]);
    expect(answered.stdout).toContain(
      "Valkey has evicted 42 keys since it started 3 days ago; OneUptime's own checks above say whether any in the last 30 minutes.",
    );

    expect(valkeyEvictionRun(3 * 86400, false).findings).toEqual([
      "WARN|valkey|Valkey has evicted 42 keys since it started 3 days ago, and this cannot tell when|Read evicted_keys again in a few minutes (valkey-cli INFO stats in oneuptime-valkey-0): if it grew, raise Valkey memory (values.yaml: valkey.master.resources.limits.memory) and set maxmemory-policy to 'noeviction'.",
    ]);
  });
});

/*
 * What the chart found wrong with its values as it rendered (#12860): read
 * from the ConfigMap <release>-chart-findings with kubectl alone, before
 * OneUptime's own checks, which then leave out the app's copy. diagnose.sh's
 * functions are sourced with a fake kc (configMapLines, or a failure when
 * null) and the fakes runCheck uses.
 */
const runChartCheck = (configMapLines) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-chart-"));
  const linesFile = path.join(directory, "findings.txt");

  if (configMapLines !== null) {
    fs.writeFileSync(linesFile, configMapLines);
  }

  try {
    const script = [
      `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
      "NAMESPACE=oneuptime",
      "RELEASE=oneuptime",
      `kc() { echo "$@" > "${directory}/kc-args.txt"; [ -f "${linesFile}" ] || return 1; cat "${linesFile}"; }`,
      `first_ready_pod() { printf '%s' "oneuptime-app-abc"; }`,
      `kc_exec() { echo "$@" > "${directory}/exec-args.txt"; echo "VERSION|14.0.108"; }`,
      "check_chart_findings",
      "check_server_findings",
      'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
      'for id in "${FINDING_IDS[@]}"; do echo "FINDING_ID $id"; done',
    ].join("\n");
    const result = spawnSync("bash", ["--norc", "-c", script], {
      cwd: directory,
      encoding: "utf8",
      env: { PATH: process.env.PATH, HOME: directory },
    });
    const read = (name) => {
      const file = path.join(directory, name);

      return fs.existsSync(file) ? fs.readFileSync(file, "utf8").trim() : "";
    };

    return {
      stdout: result.stdout,
      status: result.status,
      kcArgs: read("kc-args.txt"),
      execArgs: read("exec-args.txt"),
      // The id --json names each finding by (#12821).
      ids: result.stdout
        .split("\n")
        .filter((line) => {
          return line.startsWith("FINDING_ID ");
        })
        .map((line) => {
          return line.slice("FINDING_ID ".length);
        }),
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

/*
 * check_valkey with 1500 jobs in one queue (bull:Worker:wait unless one is
 * given), the app pod's environment given, after the lines given (#12931).
 * The app pod runs a Node.js release, which keeps its jobs in Valkey, unless
 * another runtime is given.
 */
const runQueueCheck = (
  appEnv,
  before,
  queueKey = "bull:Worker:wait",
  runtime = "node",
) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-qd-"));

  try {
    const appPod = appEnv === null ? "" : "oneuptime-app-0";
    const printenv = Object.entries(appEnv || {}).map(([name, value]) => {
      // As it is: a value such as "-critical" is no option of printf's.
      return `      "printenv ${name}") printf '%s' "${value}" ;;`;
    });
    const script = [
      `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
      "NAMESPACE=oneuptime",
      "RELEASE=oneuptime",
      `APP_POD_RUNTIME="${runtime}"`,
      ...(before || []),
      "first_ready_pod() {",
      '  case "$1" in',
      `    "app=oneuptime-app") printf "%s" "${appPod}" ;;`,
      '    "app=oneuptime-valkey") printf "%s" "oneuptime-valkey-0" ;;',
      '    *) printf "" ;;',
      "  esac",
      "}",
      'secret_value() { printf ""; }',
      "kc_exec() {",
      '  local pod="$1"; shift',
      '  if [ "$pod" = "oneuptime-app-0" ]; then',
      '    case "$*" in',
      ...printenv,
      '      *) printf "" ;;',
      "    esac",
      "    return 0",
      "  fi",
      '  case "$*" in',
      '    *"--version") return 0 ;;',
      '    *"INFO memory") printf "used_memory_human:100M\\nused_memory:104857600\\nmaxmemory:1073741824\\n" ;;',
      '    *"INFO stats") printf "evicted_keys:0\\n" ;;',
      `    *"--scan"*) printf "${queueKey}\\n" ;;`,
      `    *"LLEN ${queueKey}"*) printf "1500\\n" ;;`,
      "  esac",
      "}",
      "check_valkey",
      'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
    ].join("\n");

    return spawnSync("bash", ["--norc", "-c", script], {
      cwd: directory,
      encoding: "utf8",
      env: { PATH: process.env.PATH, HOME: directory },
    });
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

describeWithBash(
  "diagnose.sh reads what the chart found in your values",
  () => {
    test("each finding of findings.txt, something to fix critical and the rest a warning, each with its fix", () => {
      const result = runChartCheck(
        [
          "fix|inbound-email-webhook-secret-missing|inboundEmail.domain is set, but inboundEmail.webhookSecret is empty or a placeholder, so incoming email is refused.|Set inboundEmail.webhookSecret and run helm upgrade.",
          "warn|image-tag-floating|image.tag is release, which moves to every new OneUptime release.|Set image.tag to a version and run helm upgrade.",
          "warn|no-fix-given|Something worth a look.|",
        ].join("\n"),
      );

      expect(result.status).toBe(0);
      // From the ConfigMap, with kubectl alone.
      expect(result.kcArgs).toBe(
        "get configmap oneuptime-chart-findings -o jsonpath={.data.findings\\.txt}",
      );
      expect(findingsOf(result.stdout)).toEqual([
        "CRIT|Helm chart|inboundEmail.domain is set, but inboundEmail.webhookSecret is empty or a placeholder, so incoming email is refused.|Set inboundEmail.webhookSecret and run helm upgrade.",
        "WARN|Helm chart|image.tag is release, which moves to every new OneUptime release.|Set image.tag to a version and run helm upgrade.",
        "WARN|Helm chart|Something worth a look.|Change it in your Helm values and run helm upgrade.",
      ]);
      // Each with the id OneUptime's own checks give the same finding (#12821).
      expect(result.ids).toEqual([
        "chart-configuration-inbound-email-webhook-secret-missing",
        "chart-configuration-image-tag-floating",
        "chart-configuration-no-fix-given",
      ]);
      expect(result.stdout).toContain(
        "CRIT  inboundEmail.domain is set, but inboundEmail.webhookSecret is empty",
      );
      // OneUptime's own checks then leave out the app's copy.
      expect(result.execArgs.endsWith(" 1 oneuptime oneuptime")).toBe(true);
    });

    test("none is one passing line, and the app's copy is still left out", () => {
      const result = runChartCheck("");

      expect(findingsOf(result.stdout)).toEqual([]);
      expect(result.stdout).toContain(
        "OK    The chart found nothing wrong with your values when it last rendered them",
      );
      expect(result.execArgs.endsWith(" 1 oneuptime oneuptime")).toBe(true);
    });

    test("a ConfigMap it cannot read is said, never taken for nothing wrong, and the app's copy is kept", () => {
      const result = runChartCheck(null);

      expect(findingsOf(result.stdout)).toEqual([]);
      expect(result.stdout).toContain(
        "info  No oneuptime-chart-findings ConfigMap could be read: the chart is from before it (the next helm upgrade adds it), or you may not read ConfigMaps in oneuptime.",
      );
      expect(result.stdout).not.toContain("The chart found nothing wrong");
      expect(result.execArgs.endsWith(" 0 oneuptime oneuptime")).toBe(true);
    });
  },
);

describeWithBash(
  "diagnose.sh's queue depths, beside OneUptime's own checks (#12931)",
  () => {
    const WORKERS_FIX =
      "Let more workers run: raise worker.keda.maxReplicas with KEDA, or worker.replicaCount.";
    const APP_FIX =
      "The app pods run the background jobs while worker.enabled is false: raise app.replicaCount (app.keda.maxReplicas with KEDA), or turn the worker tier on.";

    test("an app pod that leaves the jobs to the worker tier: the workers' values", () => {
      const result = runQueueCheck({ DISABLE_QUEUE_WORKERS: "true" });

      expect(result.status).toBe(0);
      expect(findingsOf(result.stdout)).toEqual([
        `WARN|worker|Queue bull:Worker:wait has 1500 jobs waiting|${WORKERS_FIX}`,
      ]);
    });

    test("an app pod that runs the jobs: the app's values, never worker.replicaCount", () => {
      const result = runQueueCheck({
        DISABLE_QUEUE_WORKERS: "false",
        APP_ROLE: "all",
      });

      expect(findingsOf(result.stdout)).toEqual([
        `WARN|worker|Queue bull:Worker:wait has 1500 jobs waiting|${APP_FIX}`,
      ]);
    });

    // The app and worker pods leave the critical queues to the critical worker pods (#12914).
    const CRITICAL_WORKERS_FIX =
      "Let more critical workers run: raise criticalWorker.keda.maxReplicas with KEDA, or criticalWorker.replicaCount.";

    test("a critical queue the app pods leave to the critical worker pods: the critical workers' values (#12914)", () => {
      for (const [workerQueues, queue] of [
        ["-critical", "WorkerCritical"],
        [" -Critical ", "MonitorIngest"],
        ["Telemetry,-monitoringest", "MonitorIngest"],
      ]) {
        const key = `bull:${queue}:wait`;
        const result = runQueueCheck(
          { DISABLE_QUEUE_WORKERS: "true", WORKER_QUEUES: workerQueues },
          [],
          key,
        );

        expect(result.status).toBe(0);
        expect(findingsOf(result.stdout)).toEqual([
          `WARN|worker|Queue ${key} has 1500 jobs waiting|${CRITICAL_WORKERS_FIX}`,
        ]);
      }
    });

    test("a queue the critical workers do not take, or a pod that leaves none to them: the workers' values (#12914)", () => {
      for (const [workerQueues, queue] of [
        ["-critical", "Worker"],
        ["-critical", "WorkerNotifications"],
        ["", "WorkerCritical"],
        ["critical", "WorkerCritical"],
        ["-MonitorIngest", "WorkerCritical"],
      ]) {
        const key = `bull:${queue}:wait`;

        expect(
          findingsOf(
            runQueueCheck(
              { DISABLE_QUEUE_WORKERS: "true", WORKER_QUEUES: workerQueues },
              [],
              key,
            ).stdout,
          ),
        ).toEqual([
          `WARN|worker|Queue ${key} has 1500 jobs waiting|${WORKERS_FIX}`,
        ]);
      }
    });

    test("no pod to ask: both, with when each applies", () => {
      const result = runQueueCheck(null);

      expect(findingsOf(result.stdout)).toEqual([
        "WARN|worker|Queue bull:Worker:wait has 1500 jobs waiting|Let more workers run: raise worker.keda.maxReplicas with KEDA, or worker.replicaCount. While worker.enabled is false, the app pods run the jobs: raise app.replicaCount, or turn the worker tier on.",
      ]);
    });

    test("once OneUptime answered its own checks, which judge every queue by how long its oldest job waited, the depth is only listed", () => {
      const result = runQueueCheck({ DISABLE_QUEUE_WORKERS: "true" }, [
        'report_server_findings "VERSION|18.4.0"',
      ]);

      expect(result.status).toBe(0);
      expect(result.stdout).toContain("bull:Worker:wait -> 1500");
      expect(result.stdout).toContain(
        "OneUptime's own checks above name each queue the workers are behind on, by how long its oldest job has waited.",
      );
      expect(findingsOf(result.stdout)).toEqual([]);
    });

    test("the Rust server, whose jobs are in PostgreSQL: what a Node.js release left in Valkey is nobody's work (#17287)", () => {
      // Empty: no app pod could be asked which it runs.
      for (const runtime of ["rust", ""]) {
        const result = runQueueCheck(
          {
            DISABLE_QUEUE_WORKERS: "true",
            VALKEY_QUEUE_HOST: "queue-valkey.internal",
          },
          [],
          undefined,
          runtime,
        );

        expect(result.status).toBe(0);
        expect(result.stdout).toContain("memory used: 100M");
        expect(result.stdout).not.toMatch(/bull|queue/i);
        expect(findingsOf(result.stdout)).toEqual([]);
      }
    });

    test("the script's own fixes are the words OneUptime's checks use on Kubernetes", () => {
      const words = fs.readFileSync(
        path.join(
          REPO_ROOT,
          "packages/Common/Types/InstanceCapacity/QueueWait.ts",
        ),
        "utf8",
      );

      expect(words).toContain(
        '"Let more workers run: raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}."',
      );
      expect(words).toContain(
        '"The app pods run the background jobs while {{workerEnabled}} is false: raise {{appReplicaCount}} ({{appKedaMaxReplicas}} with KEDA), or turn the worker tier on."',
      );
      expect(SOURCE).toContain(WORKERS_FIX);
      expect(SOURCE).toContain(APP_FIX);
      // The critical workers' (#12914), and the queues the chart leaves to them.
      expect(words).toContain(
        '"Let more critical workers run: raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}."',
      );
      expect(SOURCE).toContain(CRITICAL_WORKERS_FIX);
      expect(SOURCE).toContain(
        "WorkerCritical|MonitorIngest|TelemetryMonitorEvaluation|RecordCreatedFollowUp)",
      );
    });
  },
);
