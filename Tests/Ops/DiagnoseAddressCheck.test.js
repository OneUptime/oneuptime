"use strict";

/**
 * HelmChart/Public/diagnose.sh asks OneUptime what the proxy in front of it
 * lets through (#12976): once the address people open reaches this
 * OneUptime from the app pod, ADDRESS_CHECK_SCRIPT asks the app, with the
 * key the pod holds, to open HOST as a visitor does - a WebSocket for live
 * updates, bodies of 5 and 50 MB, OTLP over gRPC - and prints what did not
 * get through as the app words it, with the fix of the proxy it found:
 * the words `npm run doctor` prints (Scripts/Install/DoctorAddressCheck.js)
 * and Admin > Health > Network & domains shows.
 *
 * The pod's script runs here with this machine's node against a local
 * server standing in for the app; the shell around it is sourced with a
 * fake kubectl exec. Nothing reaches a cluster or the internet.
 */

const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { spawn, spawnSync } = require("child_process");
const {
  answerOf,
  serverFixOf,
  serverGuideOf,
} = require("../../Scripts/Install/Doctor");
const {
  addressCheckFindings,
} = require("../../Scripts/Install/DoctorAddressCheck");

const REPO_ROOT = path.resolve(__dirname, "../..");
const DIAGNOSE = path.join(REPO_ROOT, "HelmChart/Public/diagnose.sh");
const SOURCE = fs.readFileSync(DIAGNOSE, "utf8");
const SECRET = "3b9f1c7e5a2d48f6b0e9c3a7d1f5b8e2";
const ADDRESS = "https://oneuptime.example.com";
const GUIDE_PATH =
  "/docs/self-hosted/oneuptime-health#the-proxy-in-front-of-oneuptime";

// The node script diagnose.sh hands the app pod for the address check.
const addressCheckScript = () => {
  const match = /^ADDRESS_CHECK_SCRIPT='([^']*)'$/m.exec(SOURCE);

  if (!match) {
    throw new Error("ADDRESS_CHECK_SCRIPT not found in diagnose.sh");
  }

  return match[1];
};

const step = (name, outcome, extra) => {
  return Object.assign(
    {
      step: name,
      outcome: outcome,
      reason: null,
      status: null,
      error: null,
      bytes: null,
      value: null,
    },
    extra || {},
  );
};

const THROUGH = [
  step("dns", "ok", { value: "203.0.113.10" }),
  step("reach", "ok", { status: 200 }),
  step("host", "ok", { value: "oneuptime.example.com" }),
  step("forwarded-proto", "ok"),
];

const serverFinding = (id, level, sentence, fixSentence) => {
  return {
    id: id,
    level: level,
    title: "Proxy",
    words: sentence,
    fix: fixSentence,
    values: {},
    adminPath: null,
    guidePath: GUIDE_PATH,
    sentence: sentence,
    fixSentence: fixSentence,
  };
};

// As the app answers it: an Nginx in front that drops the Upgrade header, and refuses 5 MB.
const NGINX_ANSWER = {
  result: {
    checkedAt: "2026-12-06T10:00:00.000Z",
    address: ADDRESS,
    proxy: "nginx",
    server: "nginx/1.24.0",
    proxyHeaders: [],
    forwardedForCount: 2,
    steps: THROUGH.concat([
      step("websocket", "failed", { reason: "upgrade-dropped", status: 400 }),
      step("request-size", "failed", {
        reason: "too-large",
        status: 413,
        bytes: 5000000,
      }),
      step("grpc", "ok", { status: 200 }),
    ]),
  },
  findings: [
    serverFinding(
      "proxy-blocks-websocket",
      "warn",
      "A proxy in front of OneUptime does not pass WebSocket connections on: a WebSocket request for /realtime/ at https://oneuptime.example.com reached OneUptime without its Upgrade header. Live updates fall back to long-polling, which is slower and needs each page's requests to reach the same App server.",
      'In Nginx, add proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection "upgrade"; with proxy_http_version 1.1; where it passes requests on to OneUptime, then reload Nginx.',
    ),
    serverFinding(
      "proxy-limits-request-size",
      "fix",
      "A proxy in front of OneUptime refused a request of 5 MB to https://oneuptime.example.com (HTTP 413). OneUptime takes requests of up to 50 MB, so larger attachments, probes' screenshots and telemetry batches fail.",
      "In Nginx, set client_max_body_size 50M; in the server block that passes requests on to OneUptime, then reload Nginx.",
    ),
  ],
};

/*
 * Runs the pod script with this machine's node against a server that
 * answers the address check as `answer` says: { lines, requests }.
 */
const runAgainst = async (answer, env) => {
  const requests = [];
  const server = http.createServer((req, res) => {
    let body = "";

    req.on("data", (chunk) => {
      body += chunk;
    });
    req.on("end", () => {
      requests.push({
        method: req.method,
        url: req.url,
        headers: req.headers,
        body: body,
      });

      if (answer.status !== undefined && answer.status !== 200) {
        res.writeHead(answer.status, { "content-type": "application/json" });
        res.end(JSON.stringify({ message: "No" }));
        return;
      }

      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify(answer.json));
    });
  });

  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  try {
    const lines = await new Promise((resolve) => {
      const child = spawn(process.execPath, ["-e", addressCheckScript()], {
        env: Object.assign(
          {
            PATH: process.env.PATH,
            PORT: String(server.address().port),
            ONEUPTIME_SECRET: SECRET,
            HOST: "oneuptime.example.com",
            HTTP_PROTOCOL: "https",
          },
          env || {},
        ),
      });
      let stdout = "";

      child.stdout.on("data", (chunk) => {
        stdout += chunk;
      });
      child.on("close", () => {
        resolve(stdout.split("\n").filter(Boolean));
      });
    });

    return { lines: lines, requests: requests };
  } finally {
    await new Promise((resolve) => {
      server.close(resolve);
    });
  }
};

describe("the address check diagnose.sh runs in the app pod (#12976)", () => {
  test("it holds no single quote, which would end the shell string it lives in, and is JavaScript node runs", () => {
    expect(addressCheckScript()).not.toContain("'");
    expect(() => {
      return new Function(addressCheckScript());
    }).not.toThrow();
  });

  test("asks the app in its own pod with one POST that carries the key in the clusterkey header alone, URI-encoded, and no body", async () => {
    const key = "Ab+c/d=e@f&g%h";
    const result = await runAgainst(
      { json: { result: null, findings: [] } },
      { ONEUPTIME_SECRET: key },
    );

    expect(result.requests).toHaveLength(1);
    expect(result.requests[0].method).toBe("POST");
    expect(result.requests[0].url).toBe("/api/admin/health/address-check");
    expect(result.requests[0].headers.clusterkey).toBe(encodeURIComponent(key));
    expect(result.requests[0].body).toBe("");
    expect(result.lines).toEqual([]);
  });

  test("prints each of the app's findings as the app words it, with its id and guide, and what got through", async () => {
    const result = await runAgainst({ json: NGINX_ANSWER });

    expect(result.lines).toEqual([
      `warn|Proxy|${NGINX_ANSWER.findings[0].sentence}|${NGINX_ANSWER.findings[0].fixSentence}|proxy-blocks-websocket|https://oneuptime.com${GUIDE_PATH}`,
      `fix|Proxy|${NGINX_ANSWER.findings[1].sentence}|${NGINX_ANSWER.findings[1].fixSentence}|proxy-limits-request-size|https://oneuptime.com${GUIDE_PATH}`,
      "PASSED|Through https://oneuptime.example.com, OTLP over gRPC is answered.",
    ]);
  });

  test("all of it through: one line, as npm run doctor says it", async () => {
    const result = await runAgainst({
      json: {
        result: Object.assign({}, NGINX_ANSWER.result, {
          steps: THROUGH.concat([
            step("websocket", "ok", { status: 101 }),
            step("request-size", "ok", { bytes: 50000000 }),
            step("grpc", "ok", { status: 200 }),
          ]),
        }),
        findings: [],
      },
    });

    expect(result.lines).toEqual([
      "PASSED|Through https://oneuptime.example.com, WebSocket connections are passed on, requests of 50 MB get through and OTLP over gRPC is answered.",
    ]);
  });

  test("an address the app cannot open from its pod says so, and nothing of the proxy", async () => {
    const result = await runAgainst({
      json: {
        result: Object.assign({}, NGINX_ANSWER.result, {
          steps: [
            step("dns", "ok"),
            step("reach", "not-checked", {
              reason: "unreachable",
              error: "ECONNREFUSED",
            }),
          ],
        }),
        findings: [],
      },
    });

    expect(result.lines).toEqual([
      "UNREACHED|What the proxy in front of OneUptime lets through was not checked: from inside the cluster, https://oneuptime.example.com could not be opened (connection refused).",
    ]);
  });

  test("a release from before the check (404), or a key the app does not take, prints nothing; another answer says it did not finish", async () => {
    expect((await runAgainst({ status: 404 })).lines).toEqual([]);
    expect((await runAgainst({ status: 400 })).lines).toEqual([]);
    expect((await runAgainst({ status: 500 })).lines).toEqual([
      "ERROR|What the proxy in front of OneUptime lets through to https://oneuptime.example.com was not checked: OneUptime did not finish the check (HTTP 500).",
    ]);
  });

  test("a key the app refuses from every caller is never sent", async () => {
    const result = await runAgainst(
      { json: NGINX_ANSWER },
      { ONEUPTIME_SECRET: "please-change-this-to-random-value" },
    );

    expect(result.requests).toEqual([]);
    expect(result.lines).toEqual([]);
  });

  /*
   * #12982: npm run doctor and diagnose.sh report the same failures in the
   * same words, the app's: each prints the sentence and the fix it built.
   */
  test("says each failure in the words npm run doctor says it", async () => {
    const diagnose = await runAgainst({ json: NGINX_ANSWER });
    const doctor = addressCheckFindings(
      { status: 200, json: NGINX_ANSWER },
      ADDRESS,
      { fixOf: serverFixOf, guideOf: serverGuideOf, answerOf: answerOf },
    );

    for (const finding of NGINX_ANSWER.findings) {
      const said = doctor.find((entry) => {
        return entry.id === finding.id;
      });
      const line = diagnose.lines.find((entry) => {
        return entry.split("|")[4] === finding.id;
      });

      expect(said.message).toBe(`Proxy: ${finding.sentence}`);
      expect(said.fix.startsWith(finding.fixSentence)).toBe(true);
      expect(line.split("|").slice(1, 4)).toEqual([
        "Proxy",
        finding.sentence,
        finding.fixSentence,
      ]);
    }
  });
});

/*
 * Sources diagnose.sh's functions (DIAGNOSE_SOURCE_ONLY=1), with a fake
 * first_ready_pod and a kc_exec that prints the external address script's
 * output, or the address check's, by the script it is handed; runs the
 * function named and prints the findings it added.
 */
const hasBash = spawnSync("bash", ["--version"]).status === 0;
const describeWithBash = hasBash ? describe : describe.skip;

// The tools the sourced script runs, linked into a folder of their own.
const TOOLS = [
  "bash",
  "date",
  "tee",
  "sed",
  "grep",
  "head",
  "tail",
  "cut",
  "cat",
  "sleep",
];

const runShell = (data) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-check-"));
  const bin = path.join(directory, "bin");
  fs.mkdirSync(bin);

  for (const tool of TOOLS) {
    const found = spawnSync("bash", ["--norc", "-c", `command -v ${tool}`], {
      encoding: "utf8",
    }).stdout.trim();

    fs.symlinkSync(found, path.join(bin, tool));
  }

  const externalFile = path.join(directory, "external.txt");
  const checkFile = path.join(directory, "check.txt");
  const callsFile = path.join(directory, "calls.txt");

  fs.writeFileSync(externalFile, data.external || "");
  fs.writeFileSync(checkFile, data.check || "");

  try {
    const script = [
      `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
      "NAMESPACE=oneuptime",
      "RELEASE=oneuptime",
      'SERVER_ADDRESS_PROOF=""',
      `SERVER_FINDINGS_ANSWERED=${data.answered === false ? "false" : "true"}`,
      `first_ready_pod() { case "$1" in *-nginx) printf '%s' "${data.nginxPod || ""}" ;; *) printf '%s' "oneuptime-app-abc" ;; esac; }`,
      "kc_exec() {",
      `  case "$4" in address-check|*"/api/admin/health/address-check"*) echo address-check >> "${callsFile}"; cat "${checkFile}" ;; *) echo external >> "${callsFile}"; cat "${externalFile}" ;; esac`,
      "}",
      data.run || "check_external_address",
      'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
      'for s in "${FINDING_SOURCES[@]}"; do echo "SOURCE $s"; done',
    ].join("\n");
    const result = spawnSync(path.join(bin, "bash"), ["-c", script], {
      cwd: directory,
      encoding: "utf8",
      env: { PATH: bin, HOME: directory },
    });

    return {
      stdout: result.stdout,
      stderr: result.stderr,
      calls: fs.existsSync(callsFile)
        ? fs.readFileSync(callsFile, "utf8").trim().split("\n")
        : [],
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

const linesStartingWith = (stdout, mark) => {
  return stdout
    .split("\n")
    .filter((line) => {
      return line.startsWith(mark);
    })
    .map((line) => {
      return line.slice(mark.length);
    });
};

const REACHED = [
  "HOST|oneuptime.example.com|https",
  "ok|Address|oneuptime.example.com resolves to 203.0.113.10 inside the cluster.||host-resolves",
  "ok|Address|From inside the cluster, https://oneuptime.example.com reaches this OneUptime.||address-reaches",
].join("\n");

const CHECKED = [
  `warn|Proxy|A proxy in front of OneUptime does not pass WebSocket connections on.|In Nginx, add proxy_set_header Upgrade $http_upgrade;|proxy-blocks-websocket|https://oneuptime.com${GUIDE_PATH}`,
  "PASSED|Through https://oneuptime.example.com, requests of 50 MB get through and OTLP over gRPC is answered.",
].join("\n");

describeWithBash(
  "diagnose.sh asks for the address check, and says what it found (#12976)",
  () => {
    test("once the address reaches OneUptime from the pod: the app's findings are OneUptime's own, with their fix and guide", () => {
      const result = runShell({ external: REACHED, check: CHECKED });

      expect(result.calls).toEqual(["external", "address-check"]);
      expect(linesStartingWith(result.stdout, "FINDING ")).toEqual([
        `WARN|Proxy|A proxy in front of OneUptime does not pass WebSocket connections on.|In Nginx, add proxy_set_header Upgrade $http_upgrade; Guide: https://oneuptime.com${GUIDE_PATH}`,
      ]);
      expect(linesStartingWith(result.stdout, "SOURCE ")).toEqual(["server"]);
      expect(result.stdout).toContain(
        "OK    Through https://oneuptime.example.com, requests of 50 MB get through and OTLP over gRPC is answered.",
      );
    });

    test("a finding the address check says too is said once, in OneUptime's words", () => {
      const result = runShell({
        external: [
          REACHED,
          "fix|Address|The ingress or load balancer in front of OneUptime changes the host name.|Have it pass on the Host header.|proxy-rewrites-host",
        ].join("\n"),
        check:
          "fix|Proxy|A proxy in front of OneUptime changes the host name: a request to https://oneuptime.example.com reached OneUptime as 10.0.0.5.|In Nginx, add proxy_set_header Host $host;|proxy-rewrites-host",
      });

      expect(linesStartingWith(result.stdout, "FINDING ")).toEqual([
        "CRIT|Proxy|A proxy in front of OneUptime changes the host name: a request to https://oneuptime.example.com reached OneUptime as 10.0.0.5.|In Nginx, add proxy_set_header Host $host;",
      ]);
    });

    test("not asked while OneUptime did not answer its own checks, nor while the address does not reach it", () => {
      expect(
        runShell({ external: REACHED, check: CHECKED, answered: false }).calls,
      ).toEqual(["external"]);
      expect(
        runShell({
          external: [
            "HOST|oneuptime.example.com|https",
            "fix|Address|https://oneuptime.example.com answers (HTTP 404), but not as this OneUptime.|Point it here.|address-not-this-oneuptime",
          ].join("\n"),
          check: CHECKED,
        }).calls,
      ).toEqual(["external"]);
    });

    test("a check that did not finish is worth knowing, never a failure", () => {
      const result = runShell({
        external: REACHED,
        check:
          "ERROR|What the proxy in front of OneUptime lets through to https://oneuptime.example.com was not checked: OneUptime did not finish the check (HTTP 500).",
      });

      expect(linesStartingWith(result.stdout, "FINDING ")).toEqual([
        "INFO|Proxy|What the proxy in front of OneUptime lets through to https://oneuptime.example.com was not checked: OneUptime did not finish the check (HTTP 500).|Run this script again. If it happens again, read the app pod's log: kubectl -n oneuptime logs deploy/oneuptime-app --tail=200",
      ]);
    });

    test("with no gateway pod, the ingress section points at the check of what the Ingress in front lets through, rather than skipping", () => {
      const checked = runShell({
        external: REACHED,
        check: CHECKED,
        run: "check_external_address\ncheck_ingress",
      });

      expect(checked.stdout).toContain(
        "No nginx pod found: an ingress controller or load balancer of your cluster fronts the release. WebSockets, request bodies of 50 MB and OTLP over gRPC through it were checked under",
      );

      const unchecked = runShell({ run: "check_ingress" });

      expect(unchecked.stdout).toContain(
        "No nginx pod found — may be using cluster ingress controller. Skipping.",
      );
    });
  },
);
