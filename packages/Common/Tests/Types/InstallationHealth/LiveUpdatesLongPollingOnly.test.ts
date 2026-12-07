import { describe, expect, test } from "@jest/globals";
import AddressCheckUtil, {
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckResult,
  AddressCheckStep,
} from "../../../Types/InstallationHealth/AddressCheck";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  LIVE_UPDATES_GUIDE_ON_KUBERNETES,
  ONEUPTIME_HEALTH_GUIDES,
} from "../../../Types/InstallationHealth/InstallationHealthGuides";
import {
  PROXY_FIXES,
  ProxyFixKind,
} from "../../../Types/InstallationHealth/ProxyFixes";
import {
  REALTIME_TRANSPORTS_WINDOW_HOURS,
  RealtimeTransportCounts,
} from "../../../Types/Realtime/RealtimeTransports";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * A DAY OF LIVE UPDATES WITHOUT A WEBSOCKET (#12976).
 *
 * Pages fall back to long-polling without a word when a proxy in front of
 * OneUptime blocks WebSockets. OneUptime Health says so once every App
 * server has counted a whole day of connections and none of them had a
 * WebSocket - "A proxy in front of OneUptime blocks WebSockets" - with the
 * fix for the proxy the last address check named. One connection that
 * opens on WebSocket, or upgrades to it, clears it.
 */

const countsOf: (
  overrides: Partial<RealtimeTransportCounts>,
) => RealtimeTransportCounts = (
  overrides: Partial<RealtimeTransportCounts>,
): RealtimeTransportCounts => {
  return {
    windowHours: REALTIME_TRANSPORTS_WINDOW_HOURS,
    websocket: 0,
    polling: 0,
    upgraded: 0,
    countingSince: "2026-12-05T08:00:00.000Z",
    countedHours: 26,
    ...overrides,
  };
};

// A server with nothing else to say.
const factsWith: (
  overrides: Partial<InstallationHealthFacts>,
) => InstallationHealthFacts = (
  overrides: Partial<InstallationHealthFacts>,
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
    ...overrides,
  };
};

const longPollingFindings: (
  overrides: Partial<InstallationHealthFacts>,
) => Array<InstallationHealthFinding> = (
  overrides: Partial<InstallationHealthFacts>,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.evaluate(factsWith(overrides)).filter(
    (finding: InstallationHealthFinding): boolean => {
      return (
        finding.id === InstallationHealthFindingId.LiveUpdatesLongPollingOnly
      );
    },
  );
};

const checkOf: (proxy: AddressCheckProxy | null) => AddressCheckResult = (
  proxy: AddressCheckProxy | null,
): AddressCheckResult => {
  return {
    checkedAt: "2026-12-06T09:00:00.000Z",
    address: "https://oneuptime.example.com",
    proxy: proxy,
    server: "nginx/1.24.0",
    proxyHeaders: [],
    forwardedForCount: 2,
    steps: [
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.WebSocket,
        outcome: AddressCheckOutcome.Failed,
        status: 400,
      }),
    ],
  };
};

describe("live updates that never had a WebSocket in a day", () => {
  test("a whole day of connections, all long-polling, is a warning that a proxy blocks WebSockets", () => {
    const findings: Array<InstallationHealthFinding> = longPollingFindings({
      realtimeTransports: countsOf({ polling: 120 }),
    });

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.LiveUpdatesLongPollingOnly,
      level: InstallationHealthLevel.Warn,
      title: "Live updates",
      fix: PROXY_FIXES[ProxyFixKind.WebSocket].any,
      values: {
        path: "/realtime/",
        connections: "120 live updates connections",
      },
    });
    expect(findings[0]!.sentence).toBe(
      "A proxy in front of OneUptime blocks WebSockets: none of the 120 live updates connections opened in the last day had a WebSocket, so pages use long-polling, which is slower and needs each page's requests to reach the same App server.",
    );
    expect(InstallationHealthUtil.needsAttention(findings[0]!)).toBe(true);
  });

  test("its fix is the one of the proxy the last address check named: Nginx's two lines", () => {
    const findings: Array<InstallationHealthFinding> = longPollingFindings({
      realtimeTransports: countsOf({ polling: 120 }),
      addressCheck: checkOf(AddressCheckProxy.Nginx),
    });

    expect(findings[0]!.fix).toBe(
      'In Nginx, add proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection "upgrade"; with proxy_http_version 1.1; where it passes requests on to OneUptime, then reload Nginx.',
    );
  });

  test("one connection that upgraded to WebSocket, or opened on one, clears it", () => {
    expect(
      longPollingFindings({
        realtimeTransports: countsOf({ polling: 120, upgraded: 1 }),
      }),
    ).toEqual([]);
    expect(
      longPollingFindings({
        realtimeTransports: countsOf({ polling: 120, websocket: 1 }),
      }),
    ).toEqual([]);
  });

  test("not before the App servers have counted for a day, nor for a page or two, nor when Valkey could not be read", () => {
    expect(
      longPollingFindings({
        realtimeTransports: countsOf({ polling: 120, countedHours: 23 }),
      }),
    ).toEqual([]);
    expect(
      longPollingFindings({ realtimeTransports: countsOf({ polling: 2 }) }),
    ).toEqual([]);
    expect(longPollingFindings({ realtimeTransports: null })).toEqual([]);
    expect(longPollingFindings({})).toEqual([]);
  });

  test("its guide: the live updates section, and each install's own", () => {
    expect(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.LiveUpdatesLongPollingOnly
      ].guide,
    ).toBe(ONEUPTIME_HEALTH_GUIDES.liveUpdates);
    expect(
      InstallationHealthUtil.getGuide(
        InstallationHealthFindingId.LiveUpdatesLongPollingOnly,
        ServerInstallKind.DockerCompose,
      ),
    ).toBe(INSTALLATION_HEALTH_GUIDES.proxy);
    expect(
      InstallationHealthUtil.getGuide(
        InstallationHealthFindingId.LiveUpdatesLongPollingOnly,
        ServerInstallKind.Kubernetes,
      ),
    ).toBe(LIVE_UPDATES_GUIDE_ON_KUBERNETES);
  });
});
