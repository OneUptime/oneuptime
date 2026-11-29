"use strict";

/**
 * The Ops rigs' shell checks refuse an empty needle (#11526).
 *
 * `grep -qF -- ""` and `grep -qE -- ""` succeed on any text, the empty text
 * included, so a check that looks for a needle passed an empty one whatever
 * the log held: a needle read from a variable that came out empty (a
 * container's name, a value a lookup did not find) checked nothing. #11403
 * made the Helm harness's assert_present and assert_absent refuse one; these
 * are the same checks in the rigs that need a cloud, Docker or a stand-in
 * stack, which CI runs apart from this suite, or not at all.
 *
 * So each check is taken out of its script as written and run on its own,
 * with the rig around it (its pass and fail, its compose, its logs) stood in
 * for: an empty needle has to fail, and a needle the text holds, or lacks,
 * has to be scored as before. Scripts/GHA/Tests/assertions_test.sh does the
 * same for the release scripts' shared assertions, and
 * HelmChart/Tests/suites/assertions-can-fail.sh for the Helm harness's.
 *
 * The proxmox checks also read the log whole before they search it: through
 * a pipe, grep -q stops at its first match, compose dies of SIGPIPE writing
 * the rest, and under pipefail a match early in a log past a pipe's 64 KiB
 * read as none - a token secret in pve-api-failover's log among them.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const OPS_DIR = __dirname;

/*
 * The source of each named function in a script, as written: from its
 * `name() {` line to the `}` that closes it at the start of a line.
 */
function functionsOf(script, names) {
  const lines = fs.readFileSync(path.join(OPS_DIR, script), "utf8").split("\n");

  return names
    .map((name) => {
      const start = lines.findIndex((line) => {
        return line.startsWith(`${name}() {`);
      });

      if (start === -1) {
        throw new Error(`${script} defines no ${name}()`);
      }

      const end = lines.findIndex((line, index) => {
        return index > start && line === "}";
      });

      return lines.slice(start, end + 1).join("\n");
    })
    .join("\n\n");
}

/*
 * Runs <body> in a bash that has the rig's stand-ins (<prelude>) and the
 * script's own functions, as the script runs: `set -euo pipefail` unless
 * <options> says otherwise.
 */
function run(script, names, prelude, body, options = "set -euo pipefail") {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-needles-"));

  try {
    const result = spawnSync(
      "bash",
      [
        "--norc",
        "-c",
        [options, prelude, functionsOf(script, names), body].join("\n"),
        "check",
        work,
      ],
      { encoding: "utf8", env: { PATH: process.env.PATH } },
    );

    return {
      status: result.status,
      out: `${result.stdout}${result.stderr}`.trim(),
    };
  } finally {
    fs.rmSync(work, { recursive: true, force: true });
  }
}

// A fail that ends the run, as the behaviour rigs' does.
const FAIL_EXITS = 'fail() { echo "FAIL: $1"; exit 1; }';

describe("the OpenStack install rig's says and never_says", () => {
  const SCRIPT = "openstack-e2e/agent-install.sh";
  const NAMES = ["says", "never_says"];
  const PRELUDE = [
    'pass() { echo "PASS $1"; }',
    'fail() { echo "FAIL $1"; }',
    // The rig itself is run with -uo pipefail, and goes on after a failure.
    'LOG="$1/doctor.log"',
    'printf "%s\\n" "Everything is ready." "Container oneuptime-openstack-agent is healthy" >"$LOG"',
  ].join("\n");
  const check = (body) => {
    return run(SCRIPT, NAMES, PRELUDE, body, "set -uo pipefail").out;
  };

  test("an empty text fails says, beside the texts it is given", () => {
    expect(check('says "$LOG" "Everything is ready." ""')).toBe(
      [
        "PASS doctor.log says: Everything is ready.",
        "FAIL doctor.log: the text to look for is empty, which any text holds",
      ].join("\n"),
    );
  });

  test("an empty text fails never_says, which it would otherwise fail as said", () => {
    expect(check('never_says "$LOG" ""')).toBe(
      "FAIL doctor.log: the text to look for is empty, which any text holds",
    );
  });

  test("so does being given no text at all, which checked nothing", () => {
    expect(check('says "$LOG"; never_says "$LOG"')).toBe(
      [
        "FAIL says doctor.log: no text to look for",
        "FAIL never_says doctor.log: no text to look for",
      ].join("\n"),
    );
  });

  test("a container's name that came out empty fails, where it passed", () => {
    expect(check('AGENT_CONTAINER=""\nsays "$LOG" "$AGENT_CONTAINER"')).toBe(
      "FAIL doctor.log: the text to look for is empty, which any text holds",
    );
  });

  test("a text the log holds, or lacks, is scored as before", () => {
    expect(
      check(
        [
          'says "$LOG" "is healthy" "Nothing was installed"',
          'never_says "$LOG" "REJECTED the token" "Everything is ready."',
        ].join("\n"),
      ),
    ).toBe(
      [
        "PASS doctor.log says: is healthy",
        "FAIL doctor.log does not say: Nothing was installed",
        "PASS doctor.log does not say: REJECTED the token",
        "FAIL doctor.log says what it must not: Everything is ready.",
      ].join("\n"),
    );
  });
});

describe("the Proxmox failover rig's failover_says and failover_matches", () => {
  const SCRIPT = "proxmox-agent-failover-behaviour.sh";
  const NAMES = ["failover_log", "failover_says", "failover_matches"];
  const PRELUDE = [
    FAIL_EXITS,
    // pve-api-failover's log as compose would print it; FAKE_LOG_PAD makes
    // it long enough that a pipe would fill.
    "compose() {",
    '  printf "%s\\n" "Reading the cluster from pve1." "Reading the cluster from pve2: pve1 did not answer."',
    '  if [ -n "${FAKE_LOG_PAD:-}" ]; then head -c 300000 /dev/zero | tr "\\0" "x"; echo; fi',
    "}",
  ].join("\n");
  const check = (body) => {
    return run(SCRIPT, NAMES, PRELUDE, body);
  };

  test("an empty text ends the run, as a failure", () => {
    expect(check('failover_says ""; echo "went on"')).toEqual({
      status: 1,
      out: "FAIL: failover_says: the text to look for is empty, which any log holds",
    });
  });

  test("an empty pattern ends the run too", () => {
    expect(check('failover_matches ""; echo "went on"')).toEqual({
      status: 1,
      out: "FAIL: failover_matches: the pattern to look for is empty, which any log matches",
    });
  });

  test("a text or pattern the log holds is found, and one it lacks is not", () => {
    expect(
      check(
        [
          'failover_says "Reading the cluster from pve1." && echo "said pve1"',
          'failover_says "Reading the cluster from pve3." || echo "never said pve3"',
          'failover_matches "^Reading the cluster from pve2: pve1 [a-z ]+\\.$" && echo "moved to pve2"',
          'failover_matches "^Reading the cluster from pve3" || echo "never moved to pve3"',
        ].join("\n"),
      ),
    ).toEqual({
      status: 0,
      out: [
        "said pve1",
        "never said pve3",
        "moved to pve2",
        "never moved to pve3",
      ].join("\n"),
    });
  });

  test("a match early in a log past a pipe's 64 KiB is still found", () => {
    expect(
      check(
        'export FAKE_LOG_PAD=1\nfailover_says "Reading the cluster from pve1." && echo "found"',
      ),
    ).toEqual({ status: 0, out: "found" });
  });
});

describe("the collector validation's validate_refused and schema_refuses", () => {
  const SCRIPT = "validate-collector-configs.sh";
  const NAMES = ["validate_refused", "schema_refuses"];
  const PRELUDE = [
    "failures=0",
    "ENV_ARGS=()",
    "STUB_MOUNTS=()",
    "VALIDATE_IMAGE=collector",
    "REPO_ROOT=/repo",
    'CONFIG="$1/config.yaml"',
    ': >"$CONFIG"',
    // The collector refuses every config, and Helm every value, as these
    // checks need them to.
    "docker() { echo \"Error: operator with id 'move' already exists in pipeline\"; return 1; }",
    "helm() { echo \"Error: values don't meet the specifications of the schema(s) in the following chart(s): kubernetes-agent: - at '/logs/extraOperators': got string, want array\" >&2; return 1; }",
  ].join("\n");
  const check = (body) => {
    return run(SCRIPT, NAMES, PRELUDE, `${body}\necho "failures: $failures"`)
      .out;
  };

  test("an empty text the collector must say is a failure, not a refusal taken", () => {
    expect(
      check('validate_refused "an operator named move" "$CONFIG" ""'),
    ).toBe(
      [
        "==> an operator named move",
        "    FAILED: an operator named move: the text the collector must say is empty, which any text holds",
        "failures: 1",
      ].join("\n"),
    );
  });

  test("an empty pattern the schema's message must match is a failure", () => {
    expect(
      check('schema_refuses "a value that is not a list" \'"inhouse"\' ""'),
    ).toBe(
      [
        "==> logs.extraOperators: the schema refuses a value that is not a list",
        "    FAILED: the pattern the schema's message must match is empty, which any message matches",
        "failures: 1",
      ].join("\n"),
    );
  });

  test("a refusal that says what it must, or does not, is scored as before", () => {
    const out = check(
      [
        'validate_refused "an operator named move" "$CONFIG" "operator with id \'move\' already exists in pipeline"',
        'validate_refused "an operator named move1" "$CONFIG" "operator with id \'move1\' already exists"',
        'schema_refuses "a value that is not a list" \'"inhouse"\' "logs[./]extraOperators(\'|:).*array"',
        'schema_refuses "an item that is not a map" \'["x"]\' "logs[./]extraOperators[./]0(\'|:).*object"',
      ].join("\n"),
    );

    expect(out).toContain(
      "    ok, refused: operator with id 'move' already exists in pipeline",
    );
    expect(out).toContain(
      "    FAILED: an operator named move1: the collector refused it, but did not say: operator with id 'move1' already exists",
    );
    expect(out).toContain(
      "==> logs.extraOperators: the schema refuses a value that is not a list\n    ok",
    );
    expect(out).toContain(
      "    FAILED: the schema's message does not match logs[./]extraOperators[./]0('|:).*object:",
    );
    expect(out).toMatch(/failures: 2$/);
  });
});

describe("the NetApp rig's log_has, prom_has and prom_lacks", () => {
  const SCRIPT = "storage-array-agent-netapp-behaviour.sh";
  const NAMES = ["log_has", "prom_has", "prom_lacks"];
  const PRELUDE = [
    FAIL_EXITS,
    "compose() { echo 'msg=\"Autosupport is disabled\"'; }",
    'OUT="$1"',
    "printf '%s\\n' 'netapp_ems_events{message=\"monitor.fan.failed\"} 1' >\"$OUT/ontap.prom\"",
  ].join("\n");
  const check = (body) => {
    return run(SCRIPT, NAMES, PRELUDE, body);
  };

  test.each([
    [
      'log_has netapp-harvest ""',
      "FAIL: log_has netapp-harvest: the text to look for is empty, which any log holds",
    ],
    [
      'prom_has ontap.prom ""',
      "FAIL: prom_has ontap.prom: the pattern to look for is empty, which every line matches",
    ],
    [
      'prom_lacks ontap.prom ""',
      "FAIL: prom_lacks ontap.prom: the pattern to look for is empty, which every line matches",
    ],
  ])("%s ends the run, as a failure", (body, said) => {
    expect(check(`${body}; echo "went on"`)).toEqual({ status: 1, out: said });
  });

  test("a text or pattern a log or scrape holds, or lacks, is scored as before", () => {
    expect(
      check(
        [
          "log_has netapp-harvest 'msg=\"Autosupport is disabled\"' && echo 'logged it'",
          "log_has netapp-harvest 'AUTH MISMATCH' || echo 'never logged it'",
          "prom_has ontap.prom '^netapp_ems_events\\{.*message=\"monitor.fan.failed\".*\\} 1$'",
          "prom_lacks ontap.prom 'disk.outOfService'",
          "echo 'scrapes as expected'",
          "prom_lacks ontap.prom '^netapp_ems_events'",
        ].join("\n"),
      ),
    ).toEqual({
      status: 1,
      out: [
        "logged it",
        "never logged it",
        "scrapes as expected",
        "FAIL: ontap.prom has a line matching ^netapp_ems_events",
      ].join("\n"),
    });
  });
});

describe("the XCP-ng rig's fake_says and collector_says", () => {
  const SCRIPT = "xcp-ng-agent-scrape-behaviour.sh";
  const NAMES = ["fake_says", "collector_says"];
  const PRELUDE = [
    FAIL_EXITS,
    'fake_log() { echo "LISTENING 443"; }',
    'collector_log() { echo "server returned HTTP status 401 Unauthorized"; }',
  ].join("\n");
  const check = (body) => {
    return run(SCRIPT, NAMES, PRELUDE, body);
  };

  test.each([
    [
      'fake_says ""',
      "FAIL: fake_says: the text to look for is empty, which any log holds",
    ],
    [
      'collector_says ""',
      "FAIL: collector_says: the text to look for is empty, which any log holds",
    ],
  ])("%s ends the run, as a failure", (body, said) => {
    expect(check(`${body}; echo "went on"`)).toEqual({ status: 1, out: said });
  });

  test("a text a log holds, or lacks, is scored as before", () => {
    expect(
      check(
        [
          'fake_says "LISTENING 443" && echo "listening"',
          'fake_says "REQUEST GET /openmetrics/metrics" || echo "asked nothing"',
          'collector_says "HTTP status 401" && echo "refused"',
          'collector_says "x509" || echo "no certificate error"',
        ].join("\n"),
      ),
    ).toEqual({
      status: 0,
      out: [
        "listening",
        "asked nothing",
        "refused",
        "no certificate error",
      ].join("\n"),
    });
  });
});
