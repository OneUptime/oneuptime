"use strict";

/**
 * HelmChart/Public/diagnose.sh prints its own OneUptime release at the top of
 * the report, beside the server's release, in --json (toolVersion) and in
 * --bundle's versions.txt, and notes when a stamped copy is older or newer
 * than the OneUptime it checked (#13126). A copy taken straight from the
 * repository says it is "unreleased" and emits no mismatch note.
 *
 * Each case runs the whole script against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js), and when BusyBox or the old bash images
 * are available, under them too.
 */

const fs = require("fs");
const { spawnSync } = require("child_process");

const {
  DIAGNOSE,
  healthyCluster,
  runDiagnose,
} = require("./Utils/FakeKubectl");
const { reportProblemsOf } = require("./Utils/DoctorReportSchema");

const SOURCE = fs.readFileSync(DIAGNOSE, "utf8");
const IMAGES = [
  "public.ecr.aws/docker/library/bash:3.2",
  "public.ecr.aws/docker/library/bash:4.2",
];
const RUN_IMAGES = process.env.RUN_DIAGNOSE_OLD_BASH_TESTS === "1";

const withServerVersion = (cluster, version) => {
  const rule = cluster.exec.find((entry) => {
    return entry.command === "admin/health/doctor";
  });

  rule.stdout = version ? `VERSION|${version}\n` : "\n";
  return cluster;
};

const reportOf = (result) => {
  const report = JSON.parse(result.stdout);

  expect(reportProblemsOf(report)).toEqual([]);
  return report;
};

const filesOf = (archive) => {
  return Object.fromEntries(
    archive.entries
      .filter((entry) => {
        return entry.type === "file";
      })
      .map((entry) => {
        const slashIndex = entry.path.indexOf("/");
        const relativePath =
          slashIndex > 0 ? entry.path.slice(slashIndex + 1) : entry.path;

        return [relativePath, entry.text];
      }),
  );
};

describe("diagnose.sh release version (#13126)", () => {
  test("checked-in repository copy leaves SCRIPT_RELEASE empty so it reports unreleased", () => {
    expect(SOURCE).toMatch(/^SCRIPT_RELEASE=""$/m);
  });

  test("unstamped repository copy prints unreleased in Discovery, beside the server's release, in --json and in --bundle, with no mismatch note", () => {
    const textRun = runDiagnose(healthyCluster(), []);

    expect(textRun.status).toBe(0);
    expect(textRun.report).toContain("diagnose.sh  : unreleased\n");
    expect(textRun.report).toContain(
      "  info  OneUptime 18.4.0 (diagnose.sh: unreleased)\n",
    );
    expect(textRun.findings).toEqual([]);
    expect(textRun.report).toContain("No issues detected by automated checks.");

    const jsonRun = runDiagnose(healthyCluster(), ["--json"]);
    const report = reportOf(jsonRun);

    expect(jsonRun.status).toBe(0);
    expect(report.toolVersion).toBe("unreleased");
    expect(report.version).toBe("18.4.0");
    expect(report.findings).toEqual([]);

    const bundleRun = runDiagnose(healthyCluster(), ["--bundle"]);
    const files = filesOf(bundleRun.archives[0]);

    expect(bundleRun.status).toBe(0);
    expect(files["versions.txt"]).toContain(
      "diagnose.sh (unreleased), run with bash ",
    );
  });

  test.each([
    ["exact match", "18.4.0", "18.4.0"],
    ["leading v on server", "18.4.0", "v18.4.0"],
    ["build metadata ignored by semver", "18.4.0+build.7", "18.4.0"],
  ])(
    "stamped copy matching the server's release (%s) prints both and adds no mismatch finding",
    (_label, scriptRelease, serverVersion) => {
      const cluster = withServerVersion(healthyCluster(), serverVersion);
      const textRun = runDiagnose(cluster, [], { scriptRelease });

      expect(textRun.status).toBe(0);
      expect(textRun.report).toContain(`diagnose.sh  : ${scriptRelease}\n`);
      expect(textRun.report).toContain(
        `  info  OneUptime ${serverVersion} (diagnose.sh: ${scriptRelease})\n`,
      );
      expect(textRun.findings).toEqual([]);
      expect(textRun.report).toContain(
        "No issues detected by automated checks.",
      );

      const jsonRun = runDiagnose(
        withServerVersion(healthyCluster(), serverVersion),
        ["--json"],
        { scriptRelease },
      );
      const report = reportOf(jsonRun);

      expect(jsonRun.status).toBe(0);
      expect(report.toolVersion).toBe(scriptRelease);
      expect(report.version).toBe(serverVersion);
      expect(report.findings).toEqual([]);
    },
  );

  test.each([
    ["minor newer", "18.5.0", "18.4.0"],
    ["numeric minor (10 > 4)", "18.10.0", "18.4.0"],
    ["major newer", "19.0.0", "18.4.0"],
    ["release newer than prerelease", "18.4.0", "18.4.0-rc.1"],
    ["prerelease numeric (rc.10 > rc.2)", "18.4.0-rc.10", "18.4.0-rc.2"],
  ])(
    "stamped copy newer than the server (%s) notes the mismatch in text and --json without failing exit code or --quiet",
    (_label, scriptRelease, serverVersion) => {
      const expectedMessage = `This copy of diagnose.sh is from OneUptime ${scriptRelease}, which is newer than the OneUptime it checked (${serverVersion}), so it may look for checks, settings and finding ids that release does not have.`;
      const expectedAction =
        "Download this OneUptime's own copy from its /install/diagnose (or note both releases when sharing this report).";

      const textRun = runDiagnose(
        withServerVersion(healthyCluster(), serverVersion),
        [],
        { scriptRelease },
      );

      expect(textRun.status).toBe(0);
      expect(textRun.report).toContain(`diagnose.sh  : ${scriptRelease}\n`);
      expect(textRun.report).toContain(
        `  info  OneUptime ${serverVersion} (diagnose.sh: ${scriptRelease})\n`,
      );
      expect(textRun.report).toContain(`  info  ${expectedMessage}\n`);
      expect(textRun.findings).toEqual([
        {
          severity: "INFO",
          component: "diagnose.sh",
          message: expectedMessage,
          action: expectedAction,
        },
      ]);

      const jsonRun = runDiagnose(
        withServerVersion(healthyCluster(), serverVersion),
        ["--json"],
        { scriptRelease },
      );
      const report = reportOf(jsonRun);

      expect(jsonRun.status).toBe(0);
      expect(report.toolVersion).toBe(scriptRelease);
      expect(report.version).toBe(serverVersion);
      expect(report.exitCode).toBe(0);
      expect(report.findings).toEqual([
        {
          id: "diagnose-script-release-mismatch",
          level: "note",
          source: "host",
          component: "diagnose.sh",
          title: expectedMessage,
          fix: expectedAction,
          details: [],
        },
      ]);

      // An info note does not wake --quiet when the cluster itself is healthy.
      const quietRun = runDiagnose(
        withServerVersion(healthyCluster(), serverVersion),
        ["--quiet"],
        { scriptRelease },
      );

      expect(quietRun.status).toBe(0);
      expect(quietRun.stdout).toBe("");
    },
  );

  test.each([
    ["minor older", "18.3.0", "18.4.0"],
    ["patch older", "18.4.0", "18.4.1"],
    ["prerelease older than release", "18.4.0-rc.1", "18.4.0"],
    ["prerelease numeric (rc.2 < rc.10)", "18.4.0-rc.2", "18.4.0-rc.10"],
  ])(
    "stamped copy older than the server (%s) notes the mismatch in text and --json",
    (_label, scriptRelease, serverVersion) => {
      const expectedMessage = `This copy of diagnose.sh is from OneUptime ${scriptRelease}, which is older than the OneUptime it checked (${serverVersion}), so it may miss checks and fixes that release added.`;
      const expectedAction =
        "Download this OneUptime's own copy from its /install/diagnose (or note both releases when sharing this report).";

      const textRun = runDiagnose(
        withServerVersion(healthyCluster(), serverVersion),
        [],
        { scriptRelease },
      );

      expect(textRun.status).toBe(0);
      expect(textRun.report).toContain(`diagnose.sh  : ${scriptRelease}\n`);
      expect(textRun.report).toContain(
        `  info  OneUptime ${serverVersion} (diagnose.sh: ${scriptRelease})\n`,
      );
      expect(textRun.findings).toEqual([
        {
          severity: "INFO",
          component: "diagnose.sh",
          message: expectedMessage,
          action: expectedAction,
        },
      ]);

      const jsonRun = runDiagnose(
        withServerVersion(healthyCluster(), serverVersion),
        ["--json"],
        { scriptRelease },
      );
      const report = reportOf(jsonRun);

      expect(jsonRun.status).toBe(0);
      expect(report.toolVersion).toBe(scriptRelease);
      expect(report.version).toBe(serverVersion);
      expect(report.findings).toEqual([
        {
          id: "diagnose-script-release-mismatch",
          level: "note",
          source: "host",
          component: "diagnose.sh",
          title: expectedMessage,
          fix: expectedAction,
          details: [],
        },
      ]);
    },
  );

  test("stamped copy still reports its release in --bundle versions.txt and when the server version is unknown or unreachable", () => {
    const unknownRun = runDiagnose(
      withServerVersion(healthyCluster(), "unknown"),
      ["--json"],
      { scriptRelease: "18.5.0" },
    );
    const unknownReport = reportOf(unknownRun);

    expect(unknownRun.status).toBe(0);
    expect(unknownReport.toolVersion).toBe("18.5.0");
    expect(unknownReport.version).toBe("unknown");
    expect(unknownReport.findings).toEqual([]);

    const noKubectlRun = runDiagnose(healthyCluster(), ["--json"], {
      kubectl: false,
      scriptRelease: "18.5.0",
    });
    const noKubectlReport = reportOf(noKubectlRun);

    expect(noKubectlRun.status).toBe(2);
    expect(noKubectlReport.toolVersion).toBe("18.5.0");
    expect(noKubectlReport.version).toBeNull();
    expect(noKubectlReport.findings).toEqual([]);

    const bundleRun = runDiagnose(healthyCluster(), ["--bundle"], {
      scriptRelease: "18.5.0",
    });
    const files = filesOf(bundleRun.archives[0]);

    expect(bundleRun.status).toBe(0);
    expect(files["versions.txt"]).toContain(
      "diagnose.sh (18.5.0), run with bash ",
    );
  });

  const busybox = spawnSync("bash", ["--norc", "-c", "command -v busybox"], {
    encoding: "utf8",
  }).stdout.trim();

  (busybox ? test : test.skip)(
    "BusyBox awk compares releases and emits the same JSON as host tools",
    () => {
      const host = runDiagnose(healthyCluster(), ["--json"], {
        scriptRelease: "18.5.0",
      });
      const bb = runDiagnose(healthyCluster(), ["--json"], {
        scriptRelease: "18.5.0",
        userland: "busybox",
      });
      const hostReport = reportOf(host);
      const bbReport = reportOf(bb);

      expect(bb.status).toBe(0);
      expect(bbReport.toolVersion).toBe("18.5.0");
      expect(bbReport.findings).toEqual(hostReport.findings);
      expect(
        bbReport.findings.map((entry) => {
          return entry.id;
        }),
      ).toEqual(["diagnose-script-release-mismatch"]);
    },
  );
});

(RUN_IMAGES ? describe.each(IMAGES) : describe.skip.each(IMAGES))(
  "diagnose.sh release mismatch in %s",
  (image) => {
    test("compares releases and prints the same JSON report", () => {
      const result = runDiagnose(healthyCluster(), ["--json"], {
        scriptRelease: "18.5.0",
        image: image,
      });
      const timeless = (report) => {
        return Object.assign({}, report, { checkedAt: null });
      };

      expect(result.error).toBeUndefined();
      expect(result.status).toBe(0);
      expect(timeless(reportOf(result))).toEqual(
        timeless(reportOf(result.here)),
      );
      expect(reportOf(result).toolVersion).toBe("18.5.0");
      expect(reportOf(result).findings.map((entry) => entry.id)).toEqual([
        "diagnose-script-release-mismatch",
      ]);
    });
  },
);
