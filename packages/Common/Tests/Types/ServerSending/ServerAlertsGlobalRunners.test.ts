import ServerAlertsUtil, {
  SERVER_ALERT_MIN_INTERVAL_MS,
  ServerAlertChannel,
  ServerAlertClusterSignals,
  ServerAlertCondition,
  ServerAlertMessage,
  ServerAlertPlan,
  ServerAlertSettings,
  ServerAlertState,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { GlobalRunnersOutage } from "../../../Types/Runner/GlobalRunnerHeartbeats";
import { describe, expect, test } from "@jest/globals";

/*
 * MASTER ADMINS ARE TOLD WHEN A GLOBAL RUNNER STOPS HEARTBEATING (#12963).
 *
 * A global Runner has no owners, and a runbook step that uses global
 * Runners waits, then fails, while none heartbeats. Outage Notifications
 * tell the master admins from the marks Workers Runner:UpdateLiveStatus
 * keeps: failing while one is marked offline, working once none is - by
 * the rules of every subject: only a change, the first look told once of
 * one offline already and only noting the rest (#12787), at most once an
 * hour but for the all-clear, on the next look (#13065), through push, SMS
 * and the Admin Notification Email.
 * Nothing is said of them while they were not read.
 */

const MINUTE: number = 60 * 1000;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

function answer(): ServerSendingStatusAnswer {
  return {
    channels: [
      ServerSendingChannel.Email,
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
      ServerSendingChannel.Push,
    ].map((channel: ServerSendingChannel): ServerChannelStatus => {
      return {
        channel: channel,
        state: ServerSendingState.Working,
      } as ServerChannelStatus;
    }),
    globalProbes: { total: 1, reporting: 1 },
  };
}

const EVERYWHERE: ServerAlertSettings = {
  smsNumber: "+15550100",
  isPushOn: true,
  adminNotificationEmail: "ops@example.test",
};

const RUNNING: GlobalRunnersOutage = {
  isFailing: false,
  offline: [],
  total: 1,
};

const OFFLINE: GlobalRunnersOutage = {
  isFailing: true,
  offline: [
    {
      id: "00000000-0000-0000-0000-000000000002",
      name: "Global Runner",
      lastAlive: new Date(NOW.getTime() - 7 * MINUTE).toISOString(),
      markedOfflineAt: new Date(NOW.getTime() - 2 * MINUTE).toISOString(),
    },
  ],
  total: 1,
};

function told(
  condition: ServerAlertCondition,
  toldMinutesAgo: number | null = null,
): ServerAlertState[ServerAlertSubject] {
  return {
    told: condition,
    toldAt:
      toldMinutesAgo === null
        ? null
        : new Date(NOW.getTime() - toldMinutesAgo * MINUTE).toISOString(),
    triedAt: null,
  };
}

function planOf(data: {
  state: ServerAlertState;
  globalRunners: GlobalRunnersOutage | null | undefined;
  now?: Date;
}): ServerAlertPlan {
  const clusterSignals: ServerAlertClusterSignals = {
    globalRunners: data.globalRunners,
  };

  return ServerAlertsUtil.plan({
    answer: answer(),
    state: data.state,
    settings: EVERYWHERE,
    now: data.now || NOW,
    clusterSignals: clusterSignals,
  });
}

function aboutGlobalRunners(plan: ServerAlertPlan): Array<ServerAlertMessage> {
  return plan.messages.filter((message: ServerAlertMessage): boolean => {
    return message.subject === ServerAlertSubject.GlobalRunners;
  });
}

describe("whether the global Runners work, as Outage Notifications tell it", () => {
  test("failing while one is marked offline, working once none is", () => {
    expect(
      ServerAlertsUtil.getCondition(
        ServerAlertSubject.GlobalRunners,
        answer(),
        null,
        null,
        { globalRunners: OFFLINE },
      ),
    ).toBe(ServerAlertCondition.Failing);
    expect(
      ServerAlertsUtil.getCondition(
        ServerAlertSubject.GlobalRunners,
        answer(),
        null,
        null,
        { globalRunners: RUNNING },
      ),
    ).toBe(ServerAlertCondition.Working);
  });

  test("nothing to say while they were not read, or none ever heartbeated", () => {
    for (const clusterSignals of [
      null,
      {},
      { globalRunners: null },
    ] as Array<ServerAlertClusterSignals | null>) {
      expect(
        ServerAlertsUtil.getCondition(
          ServerAlertSubject.GlobalRunners,
          answer(),
          null,
          null,
          clusterSignals,
        ),
      ).toBeNull();
    }
  });

  test("the first look only notes them running", () => {
    const plan: ServerAlertPlan = planOf({ state: {}, globalRunners: RUNNING });

    expect(aboutGlobalRunners(plan)).toEqual([]);
    expect(plan.state[ServerAlertSubject.GlobalRunners]?.told).toBe(
      ServerAlertCondition.Working,
    );
  });

  /*
   * One offline already at the first look - a new server, or the first run
   * after the upgrade that brought them - is told once, as any subject
   * failing then is (#12787).
   */
  test("one offline at the first look is told once", () => {
    const plan: ServerAlertPlan = planOf({ state: {}, globalRunners: OFFLINE });

    expect(aboutGlobalRunners(plan)).toEqual([
      {
        subject: ServerAlertSubject.GlobalRunners,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);
    expect(plan.state[ServerAlertSubject.GlobalRunners]?.told).toBe(
      ServerAlertCondition.Working,
    );
  });

  test("one going offline is told through push, SMS and the Admin Notification Email", () => {
    const plan: ServerAlertPlan = planOf({
      state: {
        [ServerAlertSubject.GlobalRunners]: told(ServerAlertCondition.Working),
      },
      globalRunners: OFFLINE,
    });

    expect(aboutGlobalRunners(plan)).toEqual([
      {
        subject: ServerAlertSubject.GlobalRunners,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);
  });

  test("staying offline is not told again", () => {
    expect(
      aboutGlobalRunners(
        planOf({
          state: {
            [ServerAlertSubject.GlobalRunners]: told(
              ServerAlertCondition.Failing,
              5,
            ),
          },
          globalRunners: OFFLINE,
        }),
      ),
    ).toEqual([]);
  });

  test("back is told on the next look, however soon after the message that it stopped (#13065)", () => {
    for (const toldMinutesAgo of [
      5,
      SERVER_ALERT_MIN_INTERVAL_MS / MINUTE + 1,
    ]) {
      expect(
        aboutGlobalRunners(
          planOf({
            state: {
              [ServerAlertSubject.GlobalRunners]: told(
                ServerAlertCondition.Failing,
                toldMinutesAgo,
              ),
            },
            globalRunners: RUNNING,
          }),
        ).map((message: ServerAlertMessage): ServerAlertCondition => {
          return message.condition;
        }),
      ).toEqual([ServerAlertCondition.Working]);
    }
  });

  test("offline again within the hour of the message that it is back waits; once the hour is over, it is told", () => {
    expect(
      aboutGlobalRunners(
        planOf({
          state: {
            [ServerAlertSubject.GlobalRunners]: told(
              ServerAlertCondition.Working,
              10,
            ),
          },
          globalRunners: OFFLINE,
        }),
      ),
    ).toEqual([]);

    expect(
      aboutGlobalRunners(
        planOf({
          state: {
            [ServerAlertSubject.GlobalRunners]: told(
              ServerAlertCondition.Working,
              SERVER_ALERT_MIN_INTERVAL_MS / MINUTE + 1,
            ),
          },
          globalRunners: OFFLINE,
        }),
      ).map((message: ServerAlertMessage): ServerAlertCondition => {
        return message.condition;
      }),
    ).toEqual([ServerAlertCondition.Failing]);
  });

  test("while they cannot be read, what was told stands", () => {
    const plan: ServerAlertPlan = planOf({
      state: {
        [ServerAlertSubject.GlobalRunners]: told(
          ServerAlertCondition.Failing,
          90,
        ),
      },
      globalRunners: null,
    });

    expect(aboutGlobalRunners(plan)).toEqual([]);
    expect(plan.state[ServerAlertSubject.GlobalRunners]?.told).toBe(
      ServerAlertCondition.Failing,
    );
  });

  test("its words name the Runner, the server, and what happens to the steps", () => {
    const failing: { title: string; body: string } = ServerAlertsUtil.getText({
      message: {
        subject: ServerAlertSubject.GlobalRunners,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.SMS],
      },
      serverName: "oneuptime.acme.io",
      probes: null,
      clusterSignals: { globalRunners: OFFLINE },
    });

    expect(failing).toEqual({
      title: "Global Runner of oneuptime.acme.io is offline",
      body: "Global Runner of oneuptime.acme.io is offline: runbook steps that use global Runners wait and then fail. See OneUptime Health in the Admin Dashboard.",
    });

    const working: { title: string; body: string } = ServerAlertsUtil.getText({
      message: {
        subject: ServerAlertSubject.GlobalRunners,
        condition: ServerAlertCondition.Working,
        channels: [ServerAlertChannel.SMS],
      },
      serverName: "oneuptime.acme.io",
      probes: null,
      clusterSignals: { globalRunners: RUNNING },
    });

    expect(working.title).toBe(
      "Global Runners of oneuptime.acme.io heartbeat again",
    );
  });
});
