import ServerAlertsUtil, {
  SERVER_ALERT_MIN_INTERVAL_MS,
  ServerAlertBackgroundWorkSignal,
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertMessage,
  ServerAlertPlan,
  ServerAlertSettings,
  ServerAlertState,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";
import { InstallationHealthQueue } from "../../../Types/InstallationHealth/QueueWorkersHealth";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { describe, expect, test } from "@jest/globals";

/*
 * TELLING MASTER ADMINS WHEN BACKGROUND WORK STOPS (#12784).
 *
 * When no server takes jobs from the queues of paging, notifications and
 * the scheduled jobs - or their scheduled jobs are more than five minutes
 * late - on-call paging and every alert stop with them. Master admins are
 * told, by the same rules as everything else they are told of: only a
 * change, at most once an hour but for the all-clear, on the next look
 * (#13065), the first look only noting where it stands. A queue whose workers Valkey would not count is never said to
 * have none; with nothing read, nothing is said.
 */

const NOW: Date = new Date("2026-12-04T10:00:00.000Z");

function queue(
  name: string,
  workers: number | null,
  overdue: number | null = 0,
): InstallationHealthQueue {
  return { name, waiting: 0, workers, overdue };
}

const WORKED: Array<InstallationHealthQueue> = [
  queue("WorkerCritical", 2),
  queue("WorkerNotifications", 2),
  queue("Worker", 2),
];

const STOPPED: Array<InstallationHealthQueue> = [
  queue("Worker", 0, 3),
  queue("WorkerCritical", 0, 12),
  queue("WorkerNotifications", 0, 1),
];

function answer(): ServerSendingStatusAnswer {
  return {
    channels: [
      ServerSendingChannel.Email,
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
      ServerSendingChannel.Push,
    ].map((channel: ServerSendingChannel): ServerChannelStatus => {
      return {
        channel,
        state: ServerSendingState.Working,
      } as ServerChannelStatus;
    }),
    globalProbes: null,
  };
}

const EVERYWHERE: ServerAlertSettings = {
  smsNumber: "+15550100",
  isPushOn: true,
  adminNotificationEmail: "ops@example.test",
};

function told(
  condition: ServerAlertCondition,
  toldMinutesAgo: number | null = null,
): ServerAlertState {
  return {
    [ServerAlertSubject.BackgroundWork]: {
      told: condition,
      toldAt:
        toldMinutesAgo === null
          ? null
          : new Date(NOW.getTime() - toldMinutesAgo * 60 * 1000).toISOString(),
      triedAt: null,
    },
  };
}

function planFor(
  state: ServerAlertState,
  backgroundWork: ServerAlertBackgroundWorkSignal | null,
): ServerAlertPlan {
  return ServerAlertsUtil.plan({
    answer: answer(),
    state,
    settings: EVERYWHERE,
    now: NOW,
    clusterSignals: { backgroundWork },
  });
}

describe("background work, as master admins are told of it", () => {
  test("is stopped when no server takes jobs from a queue, the ones a stop hurts most first", () => {
    expect(ServerAlertsUtil.evaluateBackgroundWork(STOPPED)).toEqual({
      isFailing: true,
      withoutWorkers: ["WorkerCritical", "WorkerNotifications", "Worker"],
      overdue: null,
    });
  });

  test("is late when a queue's scheduled jobs are, though a server is connected to it", () => {
    expect(
      ServerAlertsUtil.evaluateBackgroundWork([
        queue("WorkerCritical", 1, 4),
        queue("WorkerNotifications", 1),
        queue("Worker", 1),
      ]),
    ).toEqual({
      isFailing: true,
      withoutWorkers: [],
      overdue: { name: "WorkerCritical", count: 4 },
    });
  });

  test("works while a server takes every queue's jobs, on time", () => {
    expect(ServerAlertsUtil.evaluateBackgroundWork(WORKED)).toEqual({
      isFailing: false,
      withoutWorkers: [],
      overdue: null,
    });
  });

  test("where Valkey would not count the workers, is judged by the scheduled jobs alone, and never said to have none", () => {
    expect(
      ServerAlertsUtil.evaluateBackgroundWork([
        queue("WorkerCritical", null, 0),
        queue("Worker", null, 0),
      ]),
    ).toMatchObject({ isFailing: false });
    expect(
      ServerAlertsUtil.evaluateBackgroundWork([
        queue("WorkerCritical", null, 6),
        queue("Worker", null, 0),
      ]),
    ).toMatchObject({
      isFailing: true,
      withoutWorkers: [],
      overdue: { name: "WorkerCritical", count: 6 },
    });
  });

  test("says nothing when nothing was read", () => {
    expect(ServerAlertsUtil.evaluateBackgroundWork(null)).toBe(null);
    expect(ServerAlertsUtil.evaluateBackgroundWork([])).toBe(null);
    expect(
      ServerAlertsUtil.evaluateBackgroundWork([
        queue("WorkerCritical", null, null),
        queue("Worker", null, null),
      ]),
    ).toBe(null);
  });

  test("work stopped at the first look is told once (#12787)", () => {
    const plan: ServerAlertPlan = planFor(
      {},
      ServerAlertsUtil.evaluateBackgroundWork(STOPPED),
    );

    expect(
      plan.messages.map((message: ServerAlertMessage): ServerAlertSubject => {
        return message.subject;
      }),
    ).toContain(ServerAlertSubject.BackgroundWork);
    expect(plan.hasStateChanged).toBe(true);
    expect(plan.state[ServerAlertSubject.BackgroundWork]?.told).toBe(
      ServerAlertCondition.Working,
    );
  });

  test("stopping is told once, by push, SMS and the Admin Notification Email", () => {
    const stopped: ServerAlertBackgroundWorkSignal | null =
      ServerAlertsUtil.evaluateBackgroundWork(STOPPED);
    const plan: ServerAlertPlan = planFor(
      told(ServerAlertCondition.Working),
      stopped,
    );

    expect(plan.messages).toEqual([
      {
        subject: ServerAlertSubject.BackgroundWork,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);

    // Told, it is not told again while it holds.
    const state: ServerAlertState = ServerAlertsUtil.afterSending({
      state: plan.state,
      message: plan.messages[0]!,
      sentThrough: [ServerAlertChannel.Email],
      now: NOW,
    });

    expect(planFor(state, stopped).messages).toEqual([]);
  });

  test("working again is told once more, on the next look after the message that it stopped (#13065)", () => {
    const working: ServerAlertBackgroundWorkSignal | null =
      ServerAlertsUtil.evaluateBackgroundWork(WORKED);
    const withinTheHour: number = SERVER_ALERT_MIN_INTERVAL_MS / 60000 - 10;

    for (const toldMinutesAgo of [5, withinTheHour, 61]) {
      expect(
        planFor(told(ServerAlertCondition.Failing, toldMinutesAgo), working)
          .messages,
      ).toEqual([
        expect.objectContaining({
          subject: ServerAlertSubject.BackgroundWork,
          condition: ServerAlertCondition.Working,
        }),
      ]);
    }
  });

  test("stopped again within the hour of the message that it works waits for the hour", () => {
    const stopped: ServerAlertBackgroundWorkSignal | null =
      ServerAlertsUtil.evaluateBackgroundWork(STOPPED);

    expect(
      planFor(told(ServerAlertCondition.Working, 10), stopped).messages,
    ).toEqual([]);
    expect(
      planFor(told(ServerAlertCondition.Working, 61), stopped).messages,
    ).toEqual([
      expect.objectContaining({
        subject: ServerAlertSubject.BackgroundWork,
        condition: ServerAlertCondition.Failing,
      }),
    ]);
  });

  test("not read says nothing, and changes nothing", () => {
    const before: ServerAlertState = told(ServerAlertCondition.Working);
    const plan: ServerAlertPlan = planFor(before, null);

    expect(plan.messages).toEqual([]);
    expect(plan.state[ServerAlertSubject.BackgroundWork]).toEqual(
      before[ServerAlertSubject.BackgroundWork],
    );
  });

  describe("its words", () => {
    const textOf: (
      condition: ServerAlertCondition,
      backgroundWork: ServerAlertBackgroundWorkSignal | null,
    ) => { title: string; body: string } = (
      condition: ServerAlertCondition,
      backgroundWork: ServerAlertBackgroundWorkSignal | null,
    ): { title: string; body: string } => {
      return ServerAlertsUtil.getText({
        message: {
          subject: ServerAlertSubject.BackgroundWork,
          condition,
          channels: [ServerAlertChannel.SMS],
        },
        serverName: "oneuptime.acme.io",
        probes: null,
        clusterSignals: { backgroundWork },
      });
    };

    test("name the server and the queues no server works, what waits, and where to look", () => {
      expect(
        textOf(
          ServerAlertCondition.Failing,
          ServerAlertsUtil.evaluateBackgroundWork(STOPPED),
        ),
      ).toEqual({
        title: "Background work on oneuptime.acme.io stopped",
        body: "No server takes jobs from WorkerCritical, WorkerNotifications, Worker, so on-call paging and escalations wait. See OneUptime Health in the Admin Dashboard.",
      });
      expect(
        textOf(ServerAlertCondition.Failing, {
          isFailing: true,
          withoutWorkers: ["WorkerNotifications"],
          overdue: null,
        }).body,
      ).toBe(
        "No server takes jobs from WorkerNotifications, so subscriber notifications wait. See OneUptime Health in the Admin Dashboard.",
      );
    });

    test("say how late the scheduled jobs are", () => {
      expect(
        textOf(ServerAlertCondition.Failing, {
          isFailing: true,
          withoutWorkers: [],
          overdue: { name: "WorkerCritical", count: 4 },
        }),
      ).toEqual({
        title: "Background work on oneuptime.acme.io is late",
        body: "4 scheduled jobs of the WorkerCritical queue are more than five minutes late. See OneUptime Health in the Admin Dashboard.",
      });
    });

    test("say when it works again", () => {
      expect(textOf(ServerAlertCondition.Working, null)).toEqual({
        title: "Background work on oneuptime.acme.io runs again",
        body: "A server takes jobs from every queue of oneuptime.acme.io again, and its scheduled jobs run on time.",
      });
    });

    test("fit in an SMS", () => {
      for (const condition of [
        ServerAlertCondition.Failing,
        ServerAlertCondition.Working,
      ]) {
        const text: { title: string; body: string } = textOf(
          condition,
          ServerAlertsUtil.evaluateBackgroundWork(STOPPED),
        );

        expect(text.body.length).toBeLessThanOrEqual(160);
      }
    });
  });
});
