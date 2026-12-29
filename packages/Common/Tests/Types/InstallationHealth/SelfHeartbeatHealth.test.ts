import InstallationHealthUtil, {
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import SelfHeartbeatHealthUtil, {
  INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_WORDS,
  InstallationHealthSelfHeartbeat,
} from "../../../Types/InstallationHealth/SelfHeartbeatHealth";
import { slugifyMarkdownHeading } from "../../../Utils/MarkdownSlugify";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE HEARTBEAT SOMEONE OUTSIDE WATCHES, AS ONEUPTIME HEALTH SAYS IT (#12784).
 *
 * A line on the card: when the last heartbeat was sent, to which host, and
 * the HTTP status the URL answered with - never the URL, which holds the
 * monitor's key. And a finding worth a look when the URL did not take it,
 * since whoever watches from outside then hears nothing while all is well.
 * A server that sends none says nothing of it, and its answer is as before.
 */

const AT: string = "2026-12-04T11:59:00.000Z";

function facts(
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [{ name: "WorkerCritical", waiting: 0, workers: 2, overdue: 0 }],
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
}

function heartbeat(
  statusCode: number | null,
  error: string | null = null,
): InstallationHealthSelfHeartbeat {
  return {
    host: "oneuptime.com",
    lastAttempt: { at: AT, statusCode, error },
  };
}

describe("a heartbeat the URL did not take", () => {
  test("is worth a look: the status it answered with, and when", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(facts({ selfHeartbeat: heartbeat(404) }));

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.SelfHeartbeatNotTaken,
      level: InstallationHealthLevel.Warn,
      title: "Heartbeat",
      words: INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS,
      values: { status: "404" },
      times: { time: AT },
      guidePath: INSTALLATION_HEALTH_GUIDES.selfHeartbeat,
    });
  });

  test("that got no answer says so, and never why in words a reader cannot translate", () => {
    const finding: InstallationHealthFinding = InstallationHealthUtil.evaluate(
      facts({ selfHeartbeat: heartbeat(null, "connect ETIMEDOUT") }),
    )[0]!;

    expect(finding.words).toBe(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.SelfHeartbeatNotTaken
      ].words,
    );
    expect(JSON.stringify(finding)).not.toContain("ETIMEDOUT");
  });

  /*
   * A OneUptime project that requires a secret on every request answers 401
   * without one of its secrets (#16330): what to set, not whether the URL is
   * the right one and can be reached, which it is and can.
   */
  test("for want of a secret says so, and what to set on this install", () => {
    const findingOn: (
      statusCode: number,
      installKind?: ServerInstallKind,
    ) => InstallationHealthFinding = (
      statusCode: number,
      installKind?: ServerInstallKind,
    ): InstallationHealthFinding => {
      return InstallationHealthUtil.evaluate(
        facts({
          selfHeartbeat: heartbeat(statusCode),
          ...(installKind ? { installKind } : {}),
        }),
      )[0]!;
    };

    for (const statusCode of [401, 403]) {
      expect(findingOn(statusCode)).toMatchObject({
        id: InstallationHealthFindingId.SelfHeartbeatNotTaken,
        words: INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_WORDS,
        fix: INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX,
        values: { status: String(statusCode) },
        times: { time: AT },
      });
    }

    const settings: Array<[ServerInstallKind, string, string]> = [
      [
        ServerInstallKind.DockerCompose,
        "SELF_HEARTBEAT_SECRET in config.env",
        "npm start",
      ],
      [
        ServerInstallKind.Kubernetes,
        "selfMonitoring.heartbeatSecret in the Helm values",
        "helm upgrade",
      ],
      [
        ServerInstallKind.DockerComposeQuickstart,
        "SELF_HEARTBEAT_SECRET in .env beside compose.quickstart.yml",
        "docker compose -f compose.quickstart.yml up -d",
      ],
    ];

    for (const [installKind, setting, command] of settings) {
      const fix: string | null = findingOn(401, installKind).fix;

      expect(fix).toContain(setting);
      expect(fix).toContain(command);
    }

    // Any other status is the URL's own trouble.
    expect(findingOn(404).fix).toBe(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.SelfHeartbeatNotTaken
      ].fix,
    );
  });

  test("opens the install's own guide", () => {
    const finding: InstallationHealthFinding = InstallationHealthUtil.evaluate(
      facts({
        selfHeartbeat: heartbeat(500),
        queueWorkers: {
          installKind: ServerInstallKind.Kubernetes,
          queuesWorkedHere: ["WorkerCritical"],
          workerDeployment: null,
          hasTelemetryWriters: false,
        },
      }),
    )[0]!;

    expect(finding.guidePath).toBe(
      INSTALLATION_HEALTH_GUIDES.selfHeartbeatOnKubernetes,
    );
  });

  test("is nothing to say once the URL takes them, or while none was sent, or on a server that sends none", () => {
    for (const taken of [200, 201, 204]) {
      expect(
        InstallationHealthUtil.evaluate(
          facts({ selfHeartbeat: heartbeat(taken) }),
        ),
      ).toEqual([]);
    }

    expect(
      InstallationHealthUtil.evaluate(
        facts({ selfHeartbeat: { host: "oneuptime.com", lastAttempt: null } }),
      ),
    ).toEqual([]);
    expect(InstallationHealthUtil.evaluate(facts())).toEqual([]);
  });
});

describe("the card's line", () => {
  test("says when the last was sent, to which host, and what it answered", () => {
    expect(SelfHeartbeatHealthUtil.getLine(heartbeat(200))).toEqual({
      words: INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE.answered,
      values: { host: "oneuptime.com", status: "200" },
      time: AT,
    });
    expect(
      SelfHeartbeatHealthUtil.getLine(heartbeat(null, "connect ECONNREFUSED")),
    ).toEqual({
      words: INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE.notAnswered,
      values: { host: "oneuptime.com" },
      time: AT,
    });
    expect(
      SelfHeartbeatHealthUtil.getLine({
        host: "oneuptime.com",
        lastAttempt: null,
      }),
    ).toEqual({
      words: INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE.none,
      values: { host: "oneuptime.com" },
      time: null,
    });
  });

  test("words name only the values the line gives them", () => {
    expect(
      getTemplatePlaceholders(INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE.answered),
    ).toEqual(["time", "host", "status"]);
    expect(
      getTemplatePlaceholders(
        INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE.notAnswered,
      ),
    ).toEqual(["time", "host"]);
    expect(
      getTemplatePlaceholders(INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE.none),
    ).toEqual(["host"]);
    expect(
      getTemplatePlaceholders(INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS),
    ).toEqual(["status", "time"]);
    expect(
      getTemplatePlaceholders(INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_WORDS),
    ).toEqual(["status", "time"]);
  });
});

describe("the answer", () => {
  function answerOf(
    answerFacts: InstallationHealthFacts,
  ): InstallationHealthAnswer {
    return InstallationHealthUtil.getAnswer({
      facts: answerFacts,
      addressProof: null,
      checkedAt: AT,
    });
  }

  test("carries the heartbeat of a server that sends one, and reads it back", () => {
    const answer: InstallationHealthAnswer = answerOf(
      facts({ selfHeartbeat: heartbeat(200) }),
    );

    expect(answer.selfHeartbeat).toEqual(heartbeat(200));
    expect(
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)))
        ?.selfHeartbeat,
    ).toEqual(heartbeat(200));
  });

  test("of a server that sends none is as before", () => {
    const answer: InstallationHealthAnswer = answerOf(facts());

    expect(Object.keys(answer)).not.toContain("selfHeartbeat");
    expect(
      Object.keys(
        InstallationHealthUtil.parseAnswer(
          JSON.parse(JSON.stringify(answer)),
        ) as InstallationHealthAnswer,
      ),
    ).not.toContain("selfHeartbeat");
  });

  test("is read strictly: a heartbeat with no time, or with neither a status nor why, is none", () => {
    expect(SelfHeartbeatHealthUtil.read(null)).toBe(null);
    expect(SelfHeartbeatHealthUtil.read({ host: "" })).toBe(null);
    expect(
      SelfHeartbeatHealthUtil.read({
        host: "oneuptime.com",
        lastAttempt: { at: "yesterday", statusCode: 200 },
      }),
    ).toEqual({ host: "oneuptime.com", lastAttempt: null });
    expect(
      SelfHeartbeatHealthUtil.read({
        host: "oneuptime.com",
        lastAttempt: { at: AT, statusCode: null, error: "" },
      }),
    ).toEqual({ host: "oneuptime.com", lastAttempt: null });
    expect(
      SelfHeartbeatHealthUtil.read({
        host: "oneuptime.com",
        lastAttempt: { at: AT, statusCode: 99, error: "refused" },
      }),
    ).toEqual({
      host: "oneuptime.com",
      lastAttempt: { at: AT, statusCode: null, error: "refused" },
    });
  });
});

describe("the guides", () => {
  // A Markdown heading: one to six #, then a space.
  const HEADING: RegExp = /^#{1,6} /;

  test.each([
    INSTALLATION_HEALTH_GUIDES.selfHeartbeat,
    INSTALLATION_HEALTH_GUIDES.selfHeartbeatOnKubernetes,
  ])(
    "%s is a heading of the English docs page it names, which every edition serves",
    (guide: string) => {
      const [page, anchor] = guide.replace("/docs/", "").split("#") as [
        string,
        string,
      ];
      const markdown: string = fs.readFileSync(
        path.resolve(
          __dirname,
          "../../../../App/FeatureSet/Docs/Content/en",
          `${page}.md`,
        ),
        "utf8",
      );
      const anchors: Array<string> = markdown
        .split("\n")
        .filter((line: string): boolean => {
          return HEADING.test(line);
        })
        .map((line: string): string => {
          return slugifyMarkdownHeading(line.replace(HEADING, ""));
        });

      expect(anchors).toContain(anchor);
    },
  );
});
