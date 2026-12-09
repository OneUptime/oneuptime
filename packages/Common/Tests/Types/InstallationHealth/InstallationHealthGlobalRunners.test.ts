import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX,
  INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX_ON,
  INSTALLATION_HEALTH_GLOBAL_RUNNER_SILENT_WITH_OTHERS_WORDS,
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { BUNDLED_GLOBAL_RUNNER_ID } from "../../../Types/Runner/BundledGlobalRunner";
import {
  GlobalRunnerHeartbeat,
  GlobalRunnerHeartbeats,
} from "../../../Types/Runner/GlobalRunnerHeartbeats";
import { RUNNER_ALIVE_WINDOW_IN_MINUTES } from "../../../Types/Runner/RunnerLiveStatus";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { fillTemplate } from "../../../Types/Translator";

/*
 * ONEUPTIME HEALTH NAMES A GLOBAL RUNNER THAT STOPPED HEARTBEATING (#12963).
 *
 * Each global Runner that has not heartbeated for the alive window of the
 * time OneUptime was receiving is a finding of its own: something to fix
 * while no global Runner heartbeats, since runbook steps that use them wait
 * and then fail; worth a look while another one does. The install's own
 * has a fix of its own. One that never heartbeated is no finding, and the
 * check is listed as made only when the global Runners were read.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const minutesAgo: (minutes: number) => string = (minutes: number): string => {
  return new Date(NOW.getTime() - minutes * 60 * 1000).toISOString();
};

const SILENT_BEFORE: string = minutesAgo(RUNNER_ALIVE_WINDOW_IN_MINUTES);

const runner: (
  id: string,
  name: string,
  lastAlive: string | null,
) => GlobalRunnerHeartbeat = (
  id: string,
  name: string,
  lastAlive: string | null,
): GlobalRunnerHeartbeat => {
  return { id: id, name: name, lastAlive: lastAlive, markedOfflineAt: null };
};

// A server with nothing wrong, and these global Runners.
const facts: (
  globalRunners: GlobalRunnerHeartbeats | null | undefined,
) => InstallationHealthFacts = (
  globalRunners: GlobalRunnerHeartbeats | null | undefined,
): InstallationHealthFacts => {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    globalRunners: globalRunners,
  };
};

const findingsOf: (
  runners: Array<GlobalRunnerHeartbeat>,
) => Array<InstallationHealthFinding> = (
  runners: Array<GlobalRunnerHeartbeat>,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.globalRunnerFindings(
    facts({ runners: runners, silentBefore: SILENT_BEFORE }),
  );
};

const BUNDLED_SILENT: GlobalRunnerHeartbeat = runner(
  BUNDLED_GLOBAL_RUNNER_ID,
  "Global Runner",
  minutesAgo(6),
);

describe("a global Runner that stopped heartbeating", () => {
  test("is something to fix while no other global Runner heartbeats", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      BUNDLED_SILENT,
    ]);

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: `${InstallationHealthFindingId.GlobalRunnerSilent}-${BUNDLED_GLOBAL_RUNNER_ID}`,
      level: InstallationHealthLevel.Fix,
      title: "Global Runners",
      words:
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.GlobalRunnerSilent
        ].words,
      values: { runner: "Global Runner" },
      times: { time: minutesAgo(6) },
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.globalRunners,
      guidePath: INSTALLATION_HEALTH_GUIDES.globalRunners,
    });
    expect(
      fillTemplate(findings[0]!.words, {
        runner: "Global Runner",
        time: "11:54",
      }),
    ).toBe(
      "Global Runner has not heartbeated since 11:54: runbook steps that use global Runners wait and then fail.",
    );
  });

  test("the install's own says where it runs and how to run without it; one a master admin added, to start it again", () => {
    expect(findingsOf([BUNDLED_SILENT])[0]!.fix).toBe(
      INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX,
    );
    expect(
      findingsOf([runner("runner-2", "eu-west", minutesAgo(30))])[0]!.fix,
    ).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.GlobalRunnerSilent]
        .fix,
    );
  });

  /*
   * The install's own Runner's fix names this install's steps only (#12793):
   * a Docker Compose admin is never told a Helm value, a Kubernetes admin
   * never config.env; a server that cannot tell names both.
   */
  test("the install's own names this install's steps only", () => {
    const fixOn: (installKind: ServerInstallKind | undefined) => string = (
      installKind: ServerInstallKind | undefined,
    ): string => {
      return InstallationHealthUtil.globalRunnerFindings({
        ...facts({ runners: [BUNDLED_SILENT], silentBefore: SILENT_BEFORE }),
        installKind: installKind,
      })[0]!.fix!;
    };

    // Read as getInstallKindWords reads them: each install's own, where it has them.
    const ownFix: Readonly<Partial<Record<ServerInstallKind, string>>> =
      INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX_ON;

    expect(fixOn(ServerInstallKind.DockerCompose)).toBe(
      ownFix[ServerInstallKind.DockerCompose],
    );
    expect(fixOn(ServerInstallKind.DockerCompose)).toContain(
      "GLOBAL_RUNNER_REPLICAS=0 in config.env",
    );
    expect(fixOn(ServerInstallKind.DockerCompose)).not.toMatch(
      /Helm|helm|kubectl|globalRunner\b/,
    );

    expect(fixOn(ServerInstallKind.Kubernetes)).toBe(
      ownFix[ServerInstallKind.Kubernetes],
    );
    expect(fixOn(ServerInstallKind.Kubernetes)).toContain(
      "globalRunner.enabled to false in your Helm values",
    );
    expect(fixOn(ServerInstallKind.Kubernetes)).not.toMatch(
      /config\.env|npm (run|start)|docker-compose|Docker Compose/,
    );

    for (const installKind of [ServerInstallKind.Unknown, undefined]) {
      expect(fixOn(installKind)).toBe(
        INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX,
      );
    }
  });

  test("is worth a look while another global Runner heartbeats: the steps run there", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      BUNDLED_SILENT,
      runner("runner-2", "eu-west", minutesAgo(1)),
    ]);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_GLOBAL_RUNNER_SILENT_WITH_OTHERS_WORDS,
    );
  });

  test("each silent one is named once, the one silent longest first", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      runner("runner-2", "eu-west", minutesAgo(10)),
      runner("runner-3", "", minutesAgo(90)),
      runner("runner-4", "us-east", minutesAgo(1)),
    ]);

    expect(
      findings.map((finding: InstallationHealthFinding): unknown => {
        return finding.values["runner"];
      }),
    ).toEqual(["runner-3", "eu-west"]);

    // Its last heartbeat, which the Admin Dashboard writes in the reader's zone.
    expect(
      findings.map((finding: InstallationHealthFinding): unknown => {
        return finding.times;
      }),
    ).toEqual([{ time: minutesAgo(90) }, { time: minutesAgo(10) }]);
  });

  test("one that heartbeats, or never did, is no finding", () => {
    expect(
      findingsOf([
        runner("runner-2", "eu-west", minutesAgo(1)),
        runner("runner-3", "new", null),
      ]),
    ).toEqual([]);
  });

  test("nothing is said while they were not read", () => {
    expect(InstallationHealthUtil.globalRunnerFindings(facts(null))).toEqual(
      [],
    );
    expect(
      InstallationHealthUtil.globalRunnerFindings(facts(undefined)),
    ).toEqual([]);
  });

  test("is among the server's findings", () => {
    expect(
      InstallationHealthUtil.evaluate(
        facts({ runners: [BUNDLED_SILENT], silentBefore: SILENT_BEFORE }),
      ).map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toContain(
      `${InstallationHealthFindingId.GlobalRunnerSilent}-${BUNDLED_GLOBAL_RUNNER_ID}`,
    );
  });
});

describe("whether the global Runners were checked", () => {
  const checkedOf: (
    globalRunners: GlobalRunnerHeartbeats | null | undefined,
  ) => Array<string> = (
    globalRunners: GlobalRunnerHeartbeats | null | undefined,
  ): Array<string> => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts(globalRunners),
      addressProof: null,
      checkedAt: NOW.toISOString(),
    });

    return answer.checked;
  };

  test("listed when they were read, even with none to read", () => {
    expect(checkedOf({ runners: [], silentBefore: SILENT_BEFORE })).toContain(
      InstallationHealthCheck.GlobalRunners,
    );
  });

  test("not listed when they could not be read, so a server never looks checked when it was not", () => {
    expect(checkedOf(null)).not.toContain(
      InstallationHealthCheck.GlobalRunners,
    );
    expect(checkedOf(undefined)).not.toContain(
      InstallationHealthCheck.GlobalRunners,
    );
  });
});
