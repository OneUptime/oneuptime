"use strict";

/**
 * --json and --quiet of the doctors (#12821): the report's one shape
 * (Scripts/Install/DoctorReport.schema.json, DoctorReport.js), the stable id
 * each finding carries (DoctorFinding.js), and every finding the install
 * scripts make having one. npm run doctor's runs with them are tested in
 * Doctor.test.js, diagnose.sh's in DiagnoseJson.test.js.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  FINDING_LEVELS,
  FINDING_ID_PATTERN,
  finding,
} = require("../../Scripts/Install/DoctorFinding");
const {
  DOCTOR_REPORT_SCHEMA_VERSION,
  DOCTOR_REPORT_SCHEMA_FILE,
  UNIDENTIFIED_ID,
  reportIdOf,
  doctorReportOf,
  quietLinesOf,
} = require("../../Scripts/Install/DoctorReport");
const { linesOf, summaryOf } = require("../../Scripts/Install/Doctor");
const {
  SCHEMA,
  SCHEMA_PATH,
  reportProblemsOf,
  keywordsBeyond,
} = require("./Utils/DoctorReportSchema");

const REPO_ROOT = path.resolve(__dirname, "../..");
const INSTALL_FOLDER = path.join(REPO_ROOT, "Scripts/Install");
const DOCTOR_SCRIPT = path.join(INSTALL_FOLDER, "Doctor.js");
const NOW = new Date("2026-12-04T09:30:00.000Z");

const UNLISTED_CONNECTIONS =
  "Could not be checked: Valkey did not list its connections (CLIENT LIST), so whether a server takes jobs from each queue is not known.";

// A finding the server answered, as Doctor.js's serverFindings makes it.
const EMAIL_NOT_SET_UP = Object.assign(
  finding(
    { id: "setup-email", component: "Email" },
    "fix",
    "Email: Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
    "Set it up at https://oneuptime.example.com/admin/settings/smtp",
  ),
  {
    source: "server",
    sentence:
      "Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
  },
);

// The note for the server's checks that could not run, as serverFindings makes it.
const QUEUE_WORKERS_NOT_RUN = Object.assign(
  finding(
    "server-checks-not-run",
    "note",
    `Queue workers: ${UNLISTED_CONNECTIONS}`,
  ),
  { uncheckedCount: 1, serverCheckedCount: 3 },
);

// The server's answer those two came from, with a check whose own read failed.
const ANSWER = {
  findings: [
    {
      id: "setup-email",
      level: "fix",
      title: "Email",
      sentence:
        "Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
    },
    {
      id: "unchecked-clickhouse-disk",
      level: "warn",
      title: "ClickHouse disk",
      sentence: "Could not be checked: Timeout error.",
    },
  ],
  checked: ["postgres", "clickhouse", "valkey"],
  unchecked: [
    {
      check: "queue-workers",
      title: "Queue workers",
      sentence: UNLISTED_CONNECTIONS,
    },
    {
      check: "clickhouse-disk",
      title: "ClickHouse disk",
      sentence: "Could not be checked: Timeout error.",
    },
  ],
  version: { current: "18.4.0", latest: "18.4.0" },
};

const reportOf = (findings, answer, exitCode) => {
  return doctorReportOf({
    tool: "npm-run-doctor",
    checkedAt: NOW,
    target: {
      kind: "docker-compose",
      folder: "/opt/oneuptime",
      host: "oneuptime.example.com",
    },
    findings: findings,
    answer: answer,
    summary: summaryOf(findings),
    exitCode: exitCode,
  });
};

describe("the schema", () => {
  test("is the file DoctorReport.js names, of its version, and uses only what the tests read", () => {
    expect(DOCTOR_REPORT_SCHEMA_FILE).toBe(SCHEMA_PATH);
    expect(SCHEMA.$schema).toBe("http://json-schema.org/draft-07/schema#");
    expect(SCHEMA.properties.schemaVersion.const).toBe(
      DOCTOR_REPORT_SCHEMA_VERSION,
    );
    expect(keywordsBeyond()).toEqual([]);
  });

  test("its levels and its ids are DoctorFinding.js's", () => {
    expect(SCHEMA.definitions.finding.properties.level.enum).toEqual(
      FINDING_LEVELS,
    );
    expect(SCHEMA.definitions.id.pattern).toBe(FINDING_ID_PATTERN.source);
  });

  test("names the doctors and what each checks", () => {
    expect(SCHEMA.properties.tool.enum).toEqual([
      "npm-run-doctor",
      "diagnose-sh",
      "quickstart-doctor",
      // The CLI's oneuptime doctor --kubernetes (#12819).
      "oneuptime-doctor",
    ]);
    expect(SCHEMA.properties.target.properties.kind.enum).toEqual([
      "docker-compose",
      "docker-compose-quickstart",
      "kubernetes",
    ]);
  });

  test("the check it is read with finds what does not match", () => {
    const report = reportOf([EMAIL_NOT_SET_UP], ANSWER, 1);

    expect(reportProblemsOf(report)).toEqual([]);
    expect(
      reportProblemsOf(Object.assign({}, report, { exitCode: 3 })),
    ).toEqual(["report.exitCode is 3, none of [0,1,2]"]);
    expect(
      reportProblemsOf(Object.assign({}, report, { extra: true })),
    ).toEqual(["report.extra is not in the schema"]);
    expect(
      reportProblemsOf(
        Object.assign({}, report, {
          findings: [Object.assign({}, report.findings[0], { id: "Email" })],
        }),
      ),
    ).toEqual([
      'report.findings[0].id is "Email", not of the form ^[a-z0-9]+(-[a-z0-9]+)*$',
    ]);

    const withoutSummary = Object.assign({}, report);
    delete withoutSummary.summary;

    expect(reportProblemsOf(withoutSummary)).toEqual([
      "report.summary is missing",
    ]);
  });
});

describe("a finding's id (DoctorFinding.js)", () => {
  test("an id first, or an id and what it is about", () => {
    expect(
      finding("disk-low", "fix", "The disk is nearly full.", "Free some.", [
        "df",
      ]),
    ).toEqual({
      id: "disk-low",
      level: "fix",
      message: "The disk is nearly full.",
      fix: "Free some.",
      details: ["df"],
    });
    expect(
      finding(
        { id: "service-restarting", component: "app" },
        "fix",
        "The app service keeps restarting.",
      ),
    ).toEqual({
      id: "service-restarting",
      component: "app",
      level: "fix",
      message: "The app service keeps restarting.",
      fix: null,
      details: [],
    });
  });

  test("the form from before ids still makes a finding, without one", () => {
    const made = finding("warn", "Worth a look.");

    expect(made).toEqual({
      level: "warn",
      message: "Worth a look.",
      fix: null,
      details: [],
    });
    expect(Object.prototype.hasOwnProperty.call(made, "id")).toBe(false);
  });
});

describe("the report (DoctorReport.js)", () => {
  test("each finding with its id and where it came from; the server's keep their own id, and its title is what they are about", () => {
    const findings = [
      finding(
        "disk-low",
        "fix",
        "The disk at /var/lib/docker is nearly full: 900 MB free.",
        "Free some.",
      ),
      EMAIL_NOT_SET_UP,
      finding("services-running", "ok", "Every service is running: app."),
    ];
    const report = reportOf(findings, ANSWER, 1);

    expect(reportProblemsOf(report)).toEqual([]);
    expect(report).toEqual({
      schemaVersion: 1,
      tool: "npm-run-doctor",
      version: "18.4.0",
      checkedAt: "2026-12-04T09:30:00.000Z",
      target: {
        kind: "docker-compose",
        context: null,
        namespace: null,
        release: null,
        folder: "/opt/oneuptime",
        host: "oneuptime.example.com",
      },
      findings: [
        {
          id: "disk-low",
          level: "fix",
          source: "host",
          component: null,
          title: "The disk at /var/lib/docker is nearly full: 900 MB free.",
          fix: "Free some.",
          details: [],
        },
        {
          id: "setup-email",
          level: "fix",
          source: "server",
          component: "Email",
          title:
            "Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
          fix: "Set it up at https://oneuptime.example.com/admin/settings/smtp",
          details: [],
        },
        {
          id: "services-running",
          level: "ok",
          source: "host",
          component: null,
          title: "Every service is running: app.",
          fix: null,
          details: [],
        },
      ],
      skipped: [
        {
          id: "queue-workers",
          source: "server",
          component: "Queue workers",
          title: UNLISTED_CONNECTIONS,
          fix: null,
        },
      ],
      summary: "2 things to fix.",
      exitCode: 1,
    });
  });

  test("the checks that could not run are listed one by one, not as the note that names them; one whose own read failed is a finding of its own", () => {
    const report = reportOf([QUEUE_WORKERS_NOT_RUN], ANSWER, 0);

    expect(report.findings).toEqual([]);
    expect(
      report.skipped.map((entry) => {
        return entry.id;
      }),
    ).toEqual(["queue-workers"]);
    expect(report.summary).toBe(
      "Nothing wrong found in 3 of the server's 4 checks; 1 could not run.",
    );
  });

  test("the doctor's own checks that could not run follow the server's, as the host's (#12819)", () => {
    const report = doctorReportOf({
      tool: "oneuptime-doctor",
      checkedAt: NOW,
      target: {
        kind: "kubernetes",
        namespace: "oneuptime",
        release: "oneuptime",
      },
      findings: [QUEUE_WORKERS_NOT_RUN],
      answer: ANSWER,
      skipped: [
        {
          id: "access-exec-refused",
          component: "access",
          title:
            "Kubernetes does not let you exec into pods in namespace oneuptime.",
          fix: "Ask your cluster's admin.",
        },
      ],
      summary: "Nothing to fix. 1 thing worth a look.",
      exitCode: 2,
    });

    expect(reportProblemsOf(report)).toEqual([]);
    expect(report.skipped).toEqual([
      expect.objectContaining({ id: "queue-workers", source: "server" }),
      {
        id: "access-exec-refused",
        source: "host",
        component: "access",
        title:
          "Kubernetes does not let you exec into pods in namespace oneuptime.",
        fix: "Ask your cluster's admin.",
      },
    ]);
  });

  test("with no answer from the server: no version, and nothing of its checks", () => {
    const report = reportOf([], null, 2);

    expect(reportProblemsOf(report)).toEqual([]);
    expect(report.version).toBeNull();
    expect(report.skipped).toEqual([]);
    expect(report.summary).toBe("Everything looks right.");
  });

  test("an id written another way is made kebab-case, and none is unidentified", () => {
    expect(reportIdOf("setup-email")).toBe("setup-email");
    expect(reportIdOf("Setup_Email ")).toBe("setup-email");
    expect(reportIdOf(undefined)).toBe(UNIDENTIFIED_ID);
    expect(reportIdOf("")).toBe(UNIDENTIFIED_ID);
    expect(reportIdOf("!!")).toBe(UNIDENTIFIED_ID);
  });
});

describe("--quiet (quietLinesOf)", () => {
  test("nothing when nothing is to fix or worth a look, and every check ran", () => {
    expect(
      quietLinesOf(
        [
          finding("services-running", "ok", "Every service is running: app."),
          finding(
            "products-switched-off",
            "note",
            "Products: Monitoring and status pages (5 of 44 on).",
          ),
        ],
        "Everything looks right.",
        linesOf,
      ),
    ).toEqual([]);
  });

  test("what needs attention, worst first, then the checks that could not run, and the summary", () => {
    const findings = [
      QUEUE_WORKERS_NOT_RUN,
      finding("http2-setting-unknown", "warn", "NGINX_HTTP2 is neither."),
      finding("disk-low", "fix", "The disk is nearly full.", "Free some."),
    ];

    expect(quietLinesOf(findings, summaryOf(findings), linesOf)).toEqual([
      "What needs attention on this server:",
      "  ✗ The disk is nearly full.\n      Fix: Free some.",
      "  ! NGINX_HTTP2 is neither.",
      `  • Queue workers: ${UNLISTED_CONNECTIONS}`,
      "",
      "1 thing to fix, and 1 worth a look.",
    ]);
  });
});

/*
 * Every finding the install scripts make passes its id first: never the
 * form from before ids, whose finding --json could only call
 * "unidentified". The runs in Doctor.test.js check the findings made.
 */
describe("every finding of the install scripts has an id", () => {
  const sources = fs
    .readdirSync(INSTALL_FOLDER)
    .filter((name) => {
      return name.endsWith(".js");
    })
    .map((name) => {
      return {
        name: name,
        text: fs.readFileSync(path.join(INSTALL_FOLDER, name), "utf8"),
      };
    });
  const LEVEL_FIRST = new RegExp(
    `\\b(?:finding|reminder)\\(\\s*"(?:${FINDING_LEVELS.join("|")})"`,
    "g",
  );

  test("no finding( or reminder( call starts with a level", () => {
    const without = [];

    for (const source of sources) {
      for (const match of source.text.matchAll(LEVEL_FIRST)) {
        const line = source.text.slice(0, match.index).split("\n").length;

        without.push(`${source.name}:${line}: ${match[0]}`);
      }
    }

    expect(without).toEqual([]);
  });

  test("each id written out is kebab-case, and no level", () => {
    const ids = [];

    for (const source of sources) {
      for (const match of source.text.matchAll(
        /\b(?:finding|reminder)\(\s*(?:"([^"]+)"|\{\s*id:\s*"([^"]+)")/g,
      )) {
        ids.push(match[1] || match[2]);
      }

      for (const match of source.text.matchAll(
        /^\s*id:\s*"([^"]+)",\s*\n(?:\s*component:[^\n]*\n)?\s*level:/gm,
      )) {
        ids.push(match[1]);
      }
    }

    // Doctor.js's, Preflight's, the datastores', backups' and the rest.
    expect(ids.length).toBeGreaterThan(100);
    expect(
      ids.filter((id) => {
        return (
          !FINDING_ID_PATTERN.test(id) ||
          FINDING_LEVELS.indexOf(id) !== -1 ||
          id === UNIDENTIFIED_ID
        );
      }),
    ).toEqual([]);
  });
});

describe("node Scripts/Install/Doctor.js --json, as npm run doctor runs it", () => {
  let folder;

  beforeEach(() => {
    folder = fs.mkdtempSync(path.join(os.tmpdir(), "doctor-report-"));
  });

  afterEach(() => {
    fs.rmSync(folder, { recursive: true, force: true });
  });

  test("in a folder with no config.env: the one JSON document on standard output, and exit 1 as without --json", () => {
    const plain = spawnSync(process.execPath, [DOCTOR_SCRIPT], {
      cwd: folder,
      encoding: "utf8",
    });
    const run = spawnSync(process.execPath, [DOCTOR_SCRIPT, "--json"], {
      cwd: folder,
      encoding: "utf8",
    });
    const report = JSON.parse(run.stdout);

    expect(plain.status).toBe(1);
    expect(run.status).toBe(1);
    expect(run.stderr).toBe("");
    expect(reportProblemsOf(report)).toEqual([]);
    expect(report.exitCode).toBe(1);
    expect(report.target.folder).toBe(fs.realpathSync(folder));
    expect(
      report.findings.map((entry) => {
        return [entry.id, entry.level];
      }),
    ).toEqual([["config-missing", "fix"]]);
  });

  test("--quiet says what is wrong, and only that", () => {
    const run = spawnSync(process.execPath, [DOCTOR_SCRIPT, "--quiet"], {
      cwd: folder,
      encoding: "utf8",
    });

    expect(run.status).toBe(1);
    expect(run.stdout).toBe(
      [
        "What needs attention on this server:",
        "  ✗ config.env is missing, so this folder holds no OneUptime to check.",
        "      Fix: Run npm run doctor in the oneuptime folder that npm start ran in.",
        "",
        "1 thing to fix.",
        "",
      ].join("\n"),
    );
  });
});

describe("the docs show --json and --quiet (#12821)", () => {
  const read = (relative) => {
    return fs.readFileSync(path.join(REPO_ROOT, relative), "utf8");
  };

  test("the Docker Compose guide: the commands, the schema, and that ids stay", () => {
    const guide = read(
      "packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
    );
    const check = guide.slice(
      guide.indexOf("\n## Check your installation\n"),
      guide.indexOf("\n## Watch OneUptime from outside\n"),
    );

    expect(check).toContain("```bash\nnpm run --silent doctor -- --json\n```");
    expect(check).toContain("```bash\nnpm run --silent doctor -- --quiet\n```");
    expect(check).toContain("`Scripts/Install/DoctorReport.schema.json`");
    expect(check).toContain(
      "While `schemaVersion` is `1`, fields and ids may be added, and none is renamed or removed.",
    );
    expect(check).toContain("`diagnose.sh --json`");
  });

  test("the chart's troubleshooting guide: diagnose.sh's, with the same schema", () => {
    const guide = read("HelmChart/Public/oneuptime/docs/troubleshooting.md");

    expect(guide).toContain("\n## For a script: --json and --quiet\n");
    expect(guide).toContain("```console\n./diagnose.sh --json\n```");
    expect(guide).toContain("```console\n./diagnose.sh --quiet\n```");
    expect(guide).toContain("`Scripts/Install/DoctorReport.schema.json`");
    expect(guide).toContain(
      "./diagnose.sh --json              # the run as one JSON document",
    );
  });
});
