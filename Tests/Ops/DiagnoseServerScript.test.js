"use strict";

/**
 * diagnose.sh says what OneUptime answered of itself as npm run doctor and
 * `oneuptime doctor --kubernetes` do, with their one renderer of it,
 * Scripts/Install/ServerFindings.js (#12819). The script it runs in the app
 * pod, with `kubectl exec ... node -e`, holds a copy of that file and the
 * modules it needs, which Scripts/Install/DiagnoseServerScript.js writes:
 * this fails while the copy is not the one it writes now, so a change to
 * them is a change to diagnose.sh too (node
 * Scripts/Install/DiagnoseServerScript.js --write).
 *
 * The copy is run here as the app pod runs it, with `node -e`, beside the
 * modules themselves, over the same answers.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const {
  BEGIN,
  DIAGNOSE_FILE,
  END,
  MODULES,
  OTLP_GRPC_BEGIN,
  OTLP_GRPC_END,
  OTLP_GRPC_MODULE,
  diagnoseWith,
  diagnoseWithOtlpGrpc,
  otlpGrpcScript,
  rendererScript,
} = require("../../Scripts/Install/DiagnoseServerScript");
const OtlpGrpcCheck = require("../../Scripts/Install/OtlpGrpcCheck");
const ServerFindings = require("../../Scripts/Install/ServerFindings");
const {
  isNpmInstallStep,
  stepCommand,
  stepWorkingDirectory,
} = require("./Utils/WorkflowStep");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SOURCE = fs.readFileSync(DIAGNOSE_FILE, "utf8");

// The node script diagnose.sh hands the app pod.
const podScript = () => {
  return /SERVER_FINDINGS_SCRIPT='([\s\S]*?)'\n/.exec(SOURCE)[1];
};

// The node script diagnose.sh runs for the OTLP over gRPC port check (#13104).
const otlpPodScript = () => {
  return /OTLP_GRPC_CHECK_SCRIPT='([\s\S]*?)'\n/.exec(SOURCE)[1];
};

// What the server answers, and how it fails to: each as serverFindings takes it.
const RESPONSES = [
  [
    "findings, with their pages, guides and lines",
    {
      status: 200,
      json: {
        findings: [
          {
            id: "setup-email",
            level: "fix",
            title: "Email",
            sentence: "Not set up yet: OneUptime can't send invitations.",
            fixSentence: "Finish it on the Server setup page.",
            adminPath: "/admin/settings/email",
            guidePath: "/docs/self-hosted/email",
          },
          {
            id: "update-available",
            level: "info",
            title: "Version",
            sentence: "18.4.0 is out.",
            details: ["18.4.0: Helm: Pods request CPU (#12133)"],
          },
        ],
        unchecked: [
          {
            check: "queue-workers",
            title: "Queue workers",
            sentence: "Could not be checked.",
          },
        ],
        checked: ["postgres"],
        version: { current: "18.3.0", isUpdateAvailable: true },
      },
    },
  ],
  [
    "nothing wrong",
    {
      status: 200,
      json: { findings: [], checked: ["queue-workers"], version: {} },
    },
  ],
  ["an app too old to answer", { status: 404 }],
  ["a key the app refuses", { status: 401 }],
  ["an answer that cannot be read", { status: 502 }],
  ["no answer in time", { error: "ETIMEDOUT" }],
  ["no answer", { error: "ECONNREFUSED" }],
  ["a key the app refuses from every caller", { skipped: true }],
];

const PRODUCTS = {
  source: "env",
  onCount: 4,
  switchableCount: 12,
  switchedOff: [{ title: "Logs" }, { title: "Traces" }],
  unknownNames: ["bogus"],
  isTelemetryIngestionStopped: true,
  offByIngestion: [{ title: "Logs" }],
  shouldSuggestStoppingIngestion: true,
};

const WORDS = {
  namespace: "prod",
  release: "one",
  doctor: "this script",
};

// Runs the copy with node -e, as the app pod runs it, and prints what code says.
const runCopy = (code) => {
  const result = spawnSync(
    process.execPath,
    ["-e", `${rendererScript()}\n${code}`],
    {
      cwd: path.dirname(DIAGNOSE_FILE),
      encoding: "utf8",
      env: { PATH: process.env.PATH },
    },
  );

  expect(result.stderr).toBe("");
  expect(result.status).toBe(0);

  return JSON.parse(result.stdout);
};

describe("diagnose.sh's copy of the doctors' renderer (#12819)", () => {
  test("is the one DiagnoseServerScript.js writes now from ServerFindings.js and the modules it needs", () => {
    expect(diagnoseWith(SOURCE, rendererScript())).toBe(SOURCE);
    expect(podScript()).toContain(rendererScript());
    expect(MODULES[MODULES.length - 1]).toBe("ServerFindings");
  });

  test("its check says so, with how to write it, and exits 0 only while it is", () => {
    const checked = spawnSync(
      process.execPath,
      [path.join(__dirname, "../../Scripts/Install/DiagnoseServerScript.js")],
      { encoding: "utf8" },
    );

    expect(checked.status).toBe(0);
    expect(checked.stdout).toContain("holds the renderer as written now");
    expect(diagnoseWith(SOURCE, `${BEGIN}\n/* another */\n${END}`)).not.toBe(
      SOURCE,
    );
    expect(() => {
      return diagnoseWith("no markers", rendererScript());
    }).toThrow(/has no/);
  });

  test("holds no single quote, which would end the shell string, and none of the modules' comments", () => {
    const copy = rendererScript();

    expect(copy).not.toContain("'");
    // Apostrophes in their strings are still apostrophes to JavaScript.
    expect(copy).toContain("\\x27");
    expect(copy).not.toMatch(/\/\/ /);
    expect(copy.match(/\/\*/g)).toEqual(["/*", "/*"]);
  });

  test("names none of what only the request that presents the key may (ClusterKeyGuard)", () => {
    const copy = rendererScript();

    expect(copy).not.toMatch(/clusterkey/i);
    expect(copy).not.toMatch(/encodeURIComponent/);
    expect(copy).not.toMatch(/\bfetch\b/);
    expect(copy).not.toMatch(/process\.env/);
  });

  test.each(RESPONSES)(
    "run with node -e, as the app pod runs it, says of %s what ServerFindings.js says",
    (_label, response) => {
      const said = runCopy(
        [
          'const renderer = doctorModules["./ServerFindings"];',
          `const words = renderer.kubernetesWordsOf(${JSON.stringify(WORDS)});`,
          `console.log(JSON.stringify(renderer.serverFindings(${JSON.stringify(response)}, "https://oneuptime.example.com", words)));`,
        ].join("\n"),
      );

      expect(said).toEqual(
        ServerFindings.serverFindings(
          response,
          "https://oneuptime.example.com",
          ServerFindings.kubernetesWordsOf(WORDS),
        ),
      );
      expect(said.length).toBeGreaterThan(0);
    },
  );

  test("run with node -e, says of the products what ServerFindings.js says", () => {
    const said = runCopy(
      [
        'const renderer = doctorModules["./ServerFindings"];',
        `const words = renderer.kubernetesWordsOf(${JSON.stringify(WORDS)});`,
        `console.log(JSON.stringify(renderer.productsFindings(${JSON.stringify(PRODUCTS)}, "", words)));`,
      ].join("\n"),
    );

    expect(said).toEqual(
      ServerFindings.productsFindings(
        PRODUCTS,
        "",
        ServerFindings.kubernetesWordsOf(WORDS),
      ),
    );
    expect(
      said.map((entry) => {
        return entry.id;
      }),
    ).toEqual([
      "products-switched-off",
      "products-unknown-names",
      "telemetry-ingestion-stopped",
      "telemetry-ingestion-unneeded",
    ]);
  });
});

describe("diagnose.sh's copy of OtlpGrpcCheck.js (#13104)", () => {
  const runOtlpCopy = (code) => {
    const result = spawnSync(
      process.execPath,
      ["-e", `${otlpGrpcScript()}\n${code}`],
      {
        cwd: path.dirname(DIAGNOSE_FILE),
        encoding: "utf8",
        env: { PATH: process.env.PATH },
      },
    );

    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);

    return JSON.parse(result.stdout);
  };

  test("is the one DiagnoseServerScript.js writes now from OtlpGrpcCheck.js", () => {
    expect(OTLP_GRPC_MODULE).toBe("OtlpGrpcCheck");
    expect(diagnoseWithOtlpGrpc(SOURCE, otlpGrpcScript())).toBe(SOURCE);
    expect(otlpPodScript()).toContain(otlpGrpcScript());
    expect(
      diagnoseWithOtlpGrpc(
        SOURCE,
        `${OTLP_GRPC_BEGIN}\n/* another */\n${OTLP_GRPC_END}`,
      ),
    ).not.toBe(SOURCE);
    expect(() => {
      return diagnoseWithOtlpGrpc("no markers", otlpGrpcScript());
    }).toThrow(/has no/);
  });

  test("holds no single quote, no module comments, and no ClusterKeyGuard words", () => {
    const copy = otlpGrpcScript();

    expect(copy).not.toContain("'");
    expect(copy).toContain("\\x27");
    expect(copy).not.toMatch(/\/\/ /);
    expect(copy.match(/\/\*/g)).toEqual(["/*", "/*"]);
    expect(copy).not.toMatch(/clusterkey/i);
    expect(copy).not.toMatch(/encodeURIComponent/);
    expect(copy).not.toMatch(/\bfetch\b/);
    expect(copy).not.toMatch(/process\.env/);
  });

  test("run with node -e, says of each OTLP gRPC outcome what OtlpGrpcCheck.js says", () => {
    const given = {
      service: "oneuptime-nginx",
      address: "oneuptime-nginx",
      port: 4317,
      namespace: "oneuptime",
      release: "oneuptime",
      kubectl: "kubectl",
      proxyProtocol: true,
      http2Off: false,
    };
    const answers = [
      { httpStatus: 200, grpcStatus: "16" },
      { httpStatus: 502, grpcStatus: null },
      { httpStatus: 404, grpcStatus: null },
      { error: "ECONNREFUSED" },
    ];

    for (const answer of answers) {
      const said = runOtlpCopy(
        `console.log(JSON.stringify(otlpGrpcModule.kubernetesOtlpGrpcFindings(${JSON.stringify(given)}, ${JSON.stringify(answer)})));`,
      );

      expect(said).toEqual(
        OtlpGrpcCheck.kubernetesOtlpGrpcFindings(given, answer),
      );
    }

    const fromHereGiven = Object.assign({}, given, { address: "203.0.113.7" });
    const fromHereSaid = runOtlpCopy(
      `console.log(JSON.stringify(otlpGrpcModule.kubernetesOtlpGrpcFromHereFindings(${JSON.stringify(fromHereGiven)}, ${JSON.stringify({ error: "ETIMEDOUT" })})));`,
    );

    expect(fromHereSaid).toEqual(
      OtlpGrpcCheck.kubernetesOtlpGrpcFromHereFindings(fromHereGiven, {
        error: "ETIMEDOUT",
      }),
    );
  });
});

/*
 * DiagnoseServerScript.js reads the modules with the repository's
 * typescript, not Tests/Ops's. Ops Config Test, which runs this suite on
 * every pull request, did not install the repository's dependencies: there
 * every test above failed on "Cannot find module 'typescript'", while they
 * passed in any checkout with the root's npm install done.
 */
describe("Ops Config Test, which runs this suite on every pull request", () => {
  test("installs the repository's dependencies, typescript among them, before its jest step", () => {
    const steps = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github", "workflows", "test.ops.yaml"),
        "utf8",
      ),
    ).jobs.test.steps;
    const jest = steps.findIndex((step) => {
      return stepCommand(step) === "cd Tests/Ops && npm run test";
    });
    const install = steps.findIndex((step) => {
      return isNpmInstallStep(step) && stepWorkingDirectory(step) === "";
    });
    const root = JSON.parse(
      fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
    );

    expect(jest).toBeGreaterThan(-1);
    expect(install).toBeGreaterThan(-1);
    expect(install).toBeLessThan(jest);
    expect(
      Object.keys({ ...root.dependencies, ...root.devDependencies }),
    ).toContain("typescript");
  });
});
