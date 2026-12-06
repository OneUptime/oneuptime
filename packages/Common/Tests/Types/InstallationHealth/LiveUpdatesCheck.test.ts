import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  LIVE_UPDATES_GUIDE_ON_KUBERNETES,
  ONEUPTIME_HEALTH_GUIDES,
} from "../../../Types/InstallationHealth/InstallationHealthGuides";
import LiveUpdatesCheckUtil, {
  LiveUpdatesCheckOutcome,
  LiveUpdatesCheckResult,
} from "../../../Types/InstallationHealth/LiveUpdatesCheck";
import RealtimeConnectionErrorsUtil, {
  RealtimeConnectionErrorCounts,
} from "../../../Types/Realtime/RealtimeConnectionErrors";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";

/*
 * WHAT NEEDS ATTENTION SAYS ABOUT LIVE UPDATES (#12776).
 *
 * From the admin's browser: a WebSocket a proxy does not forward, a
 * connection something closes before a minute is out, or no connection at
 * all - each a warning that links the proxy guide. A connection that opens
 * and stays open is nothing to say. From the App servers: more than a
 * hundred refused connections in the last hour, with the reason behind
 * most of them when one is.
 */

const ADDRESS: string = "https://oneuptime.example.com/realtime/socket";

// A Markdown heading's line: "#### Configure the proxy".
const HEADING_LINE: RegExp = /^#+ /;

const resultOf: (
  outcome: LiveUpdatesCheckOutcome,
  closedAfterMs?: number | null,
) => LiveUpdatesCheckResult = (
  outcome: LiveUpdatesCheckOutcome,
  closedAfterMs: number | null = null,
): LiveUpdatesCheckResult => {
  return {
    outcome: outcome,
    address: ADDRESS,
    firstMessageInMs: 80,
    closedAfterMs: closedAfterMs,
    reason: closedAfterMs === null ? null : "transport close",
  };
};

const onlyFinding: (
  result: LiveUpdatesCheckResult,
) => InstallationHealthFinding = (
  result: LiveUpdatesCheckResult,
): InstallationHealthFinding => {
  const findings: Array<InstallationHealthFinding> =
    LiveUpdatesCheckUtil.getFindings(result);

  expect(findings).toHaveLength(1);

  return findings[0]!;
};

// A server with nothing else to say.
const factsWith: (
  counts: RealtimeConnectionErrorCounts | null | undefined,
) => InstallationHealthFacts = (
  counts: RealtimeConnectionErrorCounts | null | undefined,
): InstallationHealthFacts => {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "1.0.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    realtimeConnectionErrors: counts,
  };
};

describe("live updates, tested from the admin's browser", () => {
  test("a WebSocket that opened and stayed open is nothing to say, and nor is a test that ended without a result", () => {
    expect(
      LiveUpdatesCheckUtil.getFindings(
        resultOf(LiveUpdatesCheckOutcome.Working),
      ),
    ).toEqual([]);
    expect(LiveUpdatesCheckUtil.getFindings(null)).toEqual([]);
  });

  test("a WebSocket a proxy does not forward: a warning that says long-polling is in use meanwhile, and links the proxy guide", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      resultOf(LiveUpdatesCheckOutcome.WebSocketBlocked),
    );

    expect(finding.id).toBe("live-updates-websocket-blocked");
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.title).toBe("Live updates");
    expect(finding.sentence).toBe(
      "Live updates cannot use WebSocket from this browser: a proxy in front of OneUptime does not forward the Upgrade header for /realtime/. Pages use long-polling meanwhile, which is slower and needs each page's requests to reach the same App server.",
    );
    expect(finding.fixSentence).toBe(
      "Have the proxy forward the Upgrade and Connection headers for /realtime/, as the proxy guide shows.",
    );
    // A page that cannot tell how the server was installed: the section on both.
    expect(finding.guidePath).toBe(ONEUPTIME_HEALTH_GUIDES.liveUpdates);
    expect(finding.adminPath).toBeNull();
  });

  /*
   * The proxy guide of this install (#12794): the Docker Compose page's
   * on Docker Compose, where people run their own reverse proxy, and the
   * Kubernetes page's on Kubernetes, where it is the ingress controller.
   * Before, every install linked Docker Compose's.
   */
  test.each([
    [ServerInstallKind.DockerCompose, INSTALLATION_HEALTH_GUIDES.proxy],
    [ServerInstallKind.Kubernetes, LIVE_UPDATES_GUIDE_ON_KUBERNETES],
    [ServerInstallKind.Unknown, ONEUPTIME_HEALTH_GUIDES.liveUpdates],
  ])(
    "on %s, each finding links the guide to that install's proxy",
    (installKind: ServerInstallKind, guide: string) => {
      for (const outcome of [
        LiveUpdatesCheckOutcome.WebSocketBlocked,
        LiveUpdatesCheckOutcome.CutOff,
        LiveUpdatesCheckOutcome.Unreachable,
      ]) {
        const findings: Array<InstallationHealthFinding> =
          LiveUpdatesCheckUtil.getFindings(
            resultOf(outcome, 30_000),
            installKind,
          );

        expect(findings).toHaveLength(1);
        expect(findings[0]!.guidePath).toBe(guide);
      }
    },
  );

  test("a connection closed before the minute was out: says after how long, in the reader's plural", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      resultOf(LiveUpdatesCheckOutcome.CutOff, 60_200),
    );

    expect(finding.id).toBe(InstallationHealthFindingId.LiveUpdatesCutOff);
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "A live updates connection from this browser to /realtime/ was closed after 60 seconds: something between this browser and OneUptime, such as a proxy, closes connections that stay open, so pages stop updating until they reconnect.",
    );
    expect(finding.fixSentence).toBe(
      "Have the proxy keep WebSocket connections to /realtime/ open for longer than a minute, as the proxy guide shows.",
    );
    expect(finding.plurals?.["duration"]).toEqual({
      count: 60,
      one: "{{count}} second",
      other: "{{count}} seconds",
    });

    // Closed at once is still a second: never "0 seconds".
    expect(
      onlyFinding(resultOf(LiveUpdatesCheckOutcome.CutOff, 300)).values[
        "duration"
      ],
    ).toBe("1 second");
  });

  test("no connection at all: names the address it tried", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      resultOf(LiveUpdatesCheckOutcome.Unreachable),
    );

    expect(finding.id).toBe(InstallationHealthFindingId.LiveUpdatesUnreachable);
    expect(finding.sentence).toBe(
      `This browser could not open a live updates connection to ${ADDRESS}, over WebSocket or long-polling, so pages do not update on their own.`,
    );
    expect(finding.fixSentence).toBe(
      `Check that the proxy in front of OneUptime passes requests for ${ADDRESS} on to OneUptime, as the proxy guide shows.`,
    );
  });

  test("the proxy guide is a heading of the docs this server serves, and shows the Upgrade and Connection headers", () => {
    const [page, anchor] = INSTALLATION_HEALTH_GUIDES.proxy
      .replace("/docs/", "")
      .split("#");
    const markdown: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Docs/Content/en",
        `${page}.md`,
      ),
      "utf8",
    );
    const lines: Array<string> = markdown.split("\n");
    const at: number = lines.findIndex((line: string): boolean => {
      return (
        HEADING_LINE.test(line) &&
        line
          .replace(HEADING_LINE, "")
          .trim()
          .toLowerCase()
          .replace(/[^a-z0-9 -]/g, "")
          .replace(/ /g, "-") === anchor
      );
    });

    expect(at).toBeGreaterThan(-1);

    const section: string = lines
      .slice(at + 1)
      .join("\n")
      .split(/\n#{1,4} /)[0]!;

    expect(section).toContain("Upgrade");
    expect(section).toContain("Connection");
  });
});

describe("live updates connections the App servers refused", () => {
  const counted: (
    counts: Partial<Record<string, number>>,
  ) => RealtimeConnectionErrorCounts = (
    counts: Partial<Record<string, number>>,
  ): RealtimeConnectionErrorCounts => {
    return RealtimeConnectionErrorsUtil.add([counts]);
  };

  test("a hundred in the last hour is nothing to say; a hundred and one is a warning", () => {
    expect(
      InstallationHealthUtil.evaluate(factsWith(counted({ other: 100 }))),
    ).toEqual([]);

    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(factsWith(counted({ other: 101 })));

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe("realtime-connection-errors");
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.sentence).toBe(
      "101 live updates connections to /realtime/ failed in the last hour, so some pages do not update on their own.",
    );
    expect(findings[0]!.fixSentence).toBe(
      "Check the proxy in front of OneUptime against the proxy guide: it forwards the Upgrade and Connection headers for /realtime/, and keeps each page's long-polling requests on one App server.",
    );
    // A server that cannot tell how it was installed: the section on both.
    expect(findings[0]!.guidePath).toBe(ONEUPTIME_HEALTH_GUIDES.liveUpdates);
    expect(findings[0]!.plurals?.["connections"]?.count).toBe(101);
  });

  test.each([
    [ServerInstallKind.DockerCompose, INSTALLATION_HEALTH_GUIDES.proxy],
    [ServerInstallKind.Kubernetes, LIVE_UPDATES_GUIDE_ON_KUBERNETES],
  ])(
    "on %s, they link the guide to that install's proxy (#12794)",
    (installKind: ServerInstallKind, guide: string) => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.realtimeConnectionFindings({
          ...factsWith(counted({ other: 101 })),
          installKind: installKind,
        });

      expect(findings).toHaveLength(1);
      expect(findings[0]!.guidePath).toBe(guide);
    },
  );

  test("most of them WebSockets without their Upgrade header: a proxy does not forward them", () => {
    const finding: InstallationHealthFinding =
      InstallationHealthUtil.realtimeConnectionFindings(
        factsWith(
          counted({ "upgrade-not-forwarded": 150, "unknown-session": 20 }),
        ),
      )[0]!;

    expect(finding.sentence).toBe(
      "170 live updates connections to /realtime/ failed in the last hour, most of them WebSocket requests that reached OneUptime without their Upgrade header: a proxy in front of OneUptime does not forward WebSocket connections, so browsers fall back to long-polling.",
    );
    expect(finding.fixSentence).toBe(
      "Have the proxy forward the Upgrade and Connection headers for /realtime/, as the proxy guide shows.",
    );
  });

  test("most of them long-polling at another App server: sticky sessions", () => {
    const finding: InstallationHealthFinding =
      InstallationHealthUtil.realtimeConnectionFindings(
        factsWith(counted({ "unknown-session": 400, "bad-request": 3 })),
      )[0]!;

    expect(finding.words).toBe(
      INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS.unknownSession.words,
    );
    expect(finding.fixSentence).toBe(
      "Turn on sticky sessions for /realtime/ on the load balancer, or let WebSocket connections through it, so pages do not need long-polling.",
    );
  });

  test("no one reason behind most of them: the words that name none", () => {
    const finding: InstallationHealthFinding =
      InstallationHealthUtil.realtimeConnectionFindings(
        factsWith(
          counted({
            "upgrade-not-forwarded": 60,
            "unknown-session": 50,
            "bad-request": 10,
          }),
        ),
      )[0]!;

    expect(finding.words).toBe(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.RealtimeConnectionErrors
      ].words,
    );
  });

  test("counts Valkey could not give, or a reader that did not ask, are nothing to say", () => {
    expect(InstallationHealthUtil.evaluate(factsWith(null))).toEqual([]);
    expect(InstallationHealthUtil.evaluate(factsWith(undefined))).toEqual([]);
  });

  test("the answer says they were looked at, and reads back", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: factsWith(counted({ "upgrade-not-forwarded": 500 })),
      addressProof: null,
      checkedAt: "2026-12-04T10:00:00.000Z",
    });

    expect(answer.checked).toContain(
      InstallationHealthCheck.RealtimeConnections,
    );
    expect(
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual(answer);
  });

  test("each reason's fix uses no value its words do not", () => {
    for (const words of Object.values(
      INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS,
    )) {
      for (const placeholder of getTemplatePlaceholders(words.fix)) {
        expect(getTemplatePlaceholders(words.words)).toContain(placeholder);
      }

      expect(words.words.endsWith(".")).toBe(true);
      expect(words.fix.endsWith(".")).toBe(true);
    }
  });
});
