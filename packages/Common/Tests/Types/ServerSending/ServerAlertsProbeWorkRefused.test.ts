import ServerAlertsUtil, {
  SERVER_ALERT_MIN_INTERVAL_MS,
  ServerAlertChannel,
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
import {
  ProbeWorkRefusal,
  ProbeWorkRefusals,
  REFUSAL_EPISODE_QUIET_MS,
} from "../../../Types/Probe/ProbeWorkRefusals";
import { describe, expect, test } from "@jest/globals";

/*
 * MASTER ADMINS ARE TOLD WHEN APP REPLICAS STOP HANDING THE PROBES THEIR
 * WORK (OneUptime issue #11323).
 *
 * Outage Notifications told master admins of email, of global probes that
 * stop reporting and of one that falls behind, and never of the replicas:
 * on 27 November 2026 every replica refused every probe its work for twelve
 * hours, and a server whose probes are all custom ones heard nothing. Now:
 *
 *   - while a replica refuses most probe requests, the subject is failing;
 *     once none has for REFUSAL_EPISODE_QUIET_MS, working; in between,
 *     nothing changes, so what was told stands;
 *   - told by the rules of every subject: only a change, the first look
 *     only noted, at most once an hour - through push, SMS and the Admin
 *     Notification Email;
 *   - so an outage of twelve hours is told once, and once more when it is
 *     over; a replica that flaps for hours is told once; a few minutes'
 *     burst over before anyone looked, never;
 *   - with which replicas, for how long and how many probes they refused.
 */

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;

// When the 27 November 2026 outage began.
const OUTAGE: number = Date.parse("2026-11-27T04:09:46.000Z");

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
    // A server whose probes are all custom ones has no global probe.
    globalProbes: null,
  };
}

const EVERYWHERE: ServerAlertSettings = {
  smsNumber: "+15550100",
  isPushOn: true,
  adminNotificationEmail: "ops@example.test",
};

const NOWHERE: ServerAlertSettings = {
  smsNumber: null,
  isPushOn: false,
  adminNotificationEmail: null,
};

function replica(data: {
  name: string;
  since: number;
  lastRefusingAt: number;
  isRefusingNow: boolean;
  probes?: number;
}): ProbeWorkRefusal {
  return {
    replica: data.name,
    since: new Date(data.since).toISOString(),
    lastRefusingAt: new Date(data.lastRefusingAt).toISOString(),
    isRefusingNow: data.isRefusingNow,
    asked: 12000,
    refused: 11990,
    probes: data.probes ?? 57,
  };
}

function fleet(...replicas: Array<ProbeWorkRefusal>): ProbeWorkRefusals {
  return { replicas: replicas, replicasReporting: 3 };
}

// Every replica of the outage, refusing at `at`.
function outageAt(at: number): ProbeWorkRefusals {
  return fleet(
    ...["app-7f9c-x2kqp:1", "app-7f9c-hm2zs:1", "app-7f9c-q8w4n:1"].map(
      (name: string): ProbeWorkRefusal => {
        return replica({
          name: name,
          since: OUTAGE,
          lastRefusingAt: Math.floor(at / MINUTE) * MINUTE,
          isRefusingNow: true,
        });
      },
    ),
  );
}

interface Told {
  at: number;
  message: ServerAlertMessage;
}

/*
 * The job's runs, every five minutes from `from` to `to`: what each reads of
 * the replicas, and what it tells, as TellMasterAdmins does - each message
 * sent through every channel it may go by.
 */
function runTheJob(data: {
  from: number;
  to: number;
  state: ServerAlertState;
  read: (at: number) => ProbeWorkRefusals | null;
  settings?: ServerAlertSettings;
}): { told: Array<Told>; state: ServerAlertState } {
  let state: ServerAlertState = data.state;
  const told: Array<Told> = [];

  for (let at: number = data.from; at <= data.to; at += 5 * MINUTE) {
    const plan: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state: state,
      settings: data.settings || EVERYWHERE,
      now: new Date(at),
      probeWorkRefusals: data.read(at),
    });

    state = plan.state;

    for (const message of plan.messages) {
      told.push({ at, message });
      state = ServerAlertsUtil.afterSending({
        state: state,
        message: message,
        sentThrough: message.channels,
        now: new Date(at),
      });
    }
  }

  return { told, state };
}

const WORKING: ServerAlertState = {
  [ServerAlertSubject.ProbeWorkRefused]: {
    told: ServerAlertCondition.Working,
    toldAt: null,
    triedAt: null,
  },
};

describe("whether App replicas hand the probes their work", () => {
  test("failing while a replica refuses now; working once none is in an episode; nothing in between, nor when they could not be read", () => {
    const condition: (
      refusals: ProbeWorkRefusals | null | undefined,
    ) => ServerAlertCondition | null = (
      refusals: ProbeWorkRefusals | null | undefined,
    ): ServerAlertCondition | null => {
      return ServerAlertsUtil.getCondition(
        ServerAlertSubject.ProbeWorkRefused,
        answer(),
        null,
        refusals,
      );
    };

    expect(condition(outageAt(OUTAGE + 10 * MINUTE))).toBe(
      ServerAlertCondition.Failing,
    );
    expect(
      condition(
        fleet(
          replica({
            name: "app-a:1",
            since: OUTAGE,
            lastRefusingAt: OUTAGE + 10 * MINUTE,
            isRefusingNow: false,
          }),
        ),
      ),
    ).toBeNull();
    expect(condition(fleet())).toBe(ServerAlertCondition.Working);
    expect(condition(null)).toBeNull();
    expect(condition(undefined)).toBeNull();
  });

  test("the first look only notes where it stands", () => {
    const plan: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state: {},
      settings: EVERYWHERE,
      now: new Date(OUTAGE),
      probeWorkRefusals: fleet(),
    });

    expect(plan.messages).toEqual([]);
    expect(plan.hasStateChanged).toBe(true);
    expect(plan.state[ServerAlertSubject.ProbeWorkRefused]?.told).toBe(
      ServerAlertCondition.Working,
    );
  });

  test("a server with no global probe at all is told: through push, SMS and the Admin Notification Email", () => {
    const plan: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state: WORKING,
      settings: EVERYWHERE,
      now: new Date(OUTAGE + 5 * MINUTE),
      probeWorkRefusals: outageAt(OUTAGE + 5 * MINUTE),
    });

    expect(plan.messages).toEqual([
      {
        subject: ServerAlertSubject.ProbeWorkRefused,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);
  });

  test("with no channel to carry it nothing is sent, and it waits for one", () => {
    const plan: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state: WORKING,
      settings: NOWHERE,
      now: new Date(OUTAGE + 5 * MINUTE),
      probeWorkRefusals: outageAt(OUTAGE + 5 * MINUTE),
    });

    expect(plan.messages).toEqual([]);
  });
});

describe("once an episode", () => {
  test("twelve hours of every replica refusing every probe is told once, and once more when the replicas are restarted", () => {
    const restartedAt: number = Date.parse("2026-11-27T16:24:00.000Z");

    const { told } = runTheJob({
      from: Date.parse("2026-11-27T04:00:00.000Z"),
      to: Date.parse("2026-11-27T18:00:00.000Z"),
      state: WORKING,
      read: (at: number): ProbeWorkRefusals => {
        // The alarm is raised three minutes in; the restart forgets it all.
        return at >= OUTAGE + 3 * MINUTE && at < restartedAt
          ? outageAt(at)
          : fleet();
      },
    });

    expect(
      told.map((entry: Told): string => {
        return `${new Date(entry.at).toISOString()} ${entry.message.condition}`;
      }),
    ).toEqual([
      "2026-11-27T04:15:00.000Z failing",
      "2026-11-27T16:25:00.000Z working",
    ]);
  });

  test("a replica that flaps for three hours - refusing, then handing out, then refusing - is told once, and once more half an hour after it settles", () => {
    const settledAt: number = OUTAGE + 3 * HOUR;
    let lastRefusingAt: number = OUTAGE;

    const { told } = runTheJob({
      from: OUTAGE,
      to: settledAt + 2 * HOUR,
      state: WORKING,
      read: (at: number): ProbeWorkRefusals => {
        const minute: number = Math.floor((at - OUTAGE) / MINUTE);
        // Four minutes refusing, then two handing out, over and over.
        const isRefusingNow: boolean = at < settledAt && minute % 6 < 4;

        if (isRefusingNow) {
          lastRefusingAt = at;
        }

        if (at - lastRefusingAt >= REFUSAL_EPISODE_QUIET_MS) {
          return fleet();
        }

        return fleet(
          replica({
            name: "app-7f9c-x2kqp:1",
            since: OUTAGE,
            lastRefusingAt: lastRefusingAt,
            isRefusingNow: isRefusingNow,
          }),
        );
      },
    });

    expect(
      told.map((entry: Told): ServerAlertCondition => {
        return entry.message.condition;
      }),
    ).toEqual([ServerAlertCondition.Failing, ServerAlertCondition.Working]);
    // Told of the end only once half an hour had gone by with no refusal.
    expect(told[1]!.at - lastRefusingAt).toBeGreaterThanOrEqual(
      REFUSAL_EPISODE_QUIET_MS,
    );
  });

  test("a burst over before anyone looked is never told: the first look finds it stopped, and half an hour later it is as it was", () => {
    const { told, state } = runTheJob({
      from: OUTAGE,
      to: OUTAGE + 2 * HOUR,
      state: WORKING,
      read: (at: number): ProbeWorkRefusals => {
        // Refused from 04:11 to 04:16, between two runs, then stopped.
        const stoppedAt: number = OUTAGE + 6 * MINUTE;

        return at > stoppedAt && at - stoppedAt < REFUSAL_EPISODE_QUIET_MS
          ? fleet(
              replica({
                name: "app-a:1",
                since: OUTAGE + MINUTE,
                lastRefusingAt: stoppedAt,
                isRefusingNow: false,
              }),
            )
          : fleet();
      },
    });

    expect(told).toEqual([]);
    expect(state[ServerAlertSubject.ProbeWorkRefused]?.told).toBe(
      ServerAlertCondition.Working,
    );
  });

  test("a replica that refuses again within the hour after the end was told waits for that hour, and is told only if it still refuses then", () => {
    const toldWorkingAt: number = OUTAGE;

    const { told } = runTheJob({
      from: OUTAGE + 5 * MINUTE,
      to: OUTAGE + 2 * HOUR,
      state: {
        [ServerAlertSubject.ProbeWorkRefused]: {
          told: ServerAlertCondition.Working,
          toldAt: new Date(toldWorkingAt).toISOString(),
          triedAt: new Date(toldWorkingAt).toISOString(),
        },
      },
      read: (at: number): ProbeWorkRefusals => {
        return outageAt(at);
      },
    });

    expect(told).toHaveLength(1);
    expect(told[0]!.at - toldWorkingAt).toBeGreaterThanOrEqual(
      SERVER_ALERT_MIN_INTERVAL_MS,
    );
  });
});

describe("the words: which replicas, for how long, how many probes", () => {
  const text: (data: {
    condition: ServerAlertCondition;
    refusals: ProbeWorkRefusals | null;
    now: number;
  }) => { title: string; body: string } = (data: {
    condition: ServerAlertCondition;
    refusals: ProbeWorkRefusals | null;
    now: number;
  }): { title: string; body: string } => {
    return ServerAlertsUtil.getText({
      message: {
        subject: ServerAlertSubject.ProbeWorkRefused,
        condition: data.condition,
        channels: [ServerAlertChannel.SMS],
      },
      serverName: "oneuptime.com",
      probes: null,
      probeWorkRefusals: data.refusals,
      now: new Date(data.now),
    });
  };

  test("one replica: its name, for how long, and the probes it refused", () => {
    expect(
      text({
        condition: ServerAlertCondition.Failing,
        refusals: fleet(
          replica({
            name: "oneuptime-app-7f9c5d8b4-x2kqp:1",
            since: OUTAGE,
            lastRefusingAt: OUTAGE + 12 * MINUTE,
            isRefusingNow: true,
            probes: 57,
          }),
        ),
        now: OUTAGE + 12 * MINUTE + 30 * 1000,
      }),
    ).toEqual({
      title: "An App replica of oneuptime.com is not handing probes their work",
      body: "App replica oneuptime-app-7f9c5d8b4-x2kqp:1 of oneuptime.com has answered most probe requests for work busy for 12 minutes, refusing 57 probes their work: their monitors are checked late, or not at all. See OneUptime Health in the Admin Dashboard.",
    });
  });

  test("one probe is a probe", () => {
    expect(
      text({
        condition: ServerAlertCondition.Failing,
        refusals: fleet(
          replica({
            name: "app-a:1",
            since: OUTAGE,
            lastRefusingAt: OUTAGE + 11 * HOUR,
            isRefusingNow: true,
            probes: 1,
          }),
        ),
        now: OUTAGE + 11 * HOUR + 50 * MINUTE,
      }).body,
    ).toBe(
      "App replica app-a:1 of oneuptime.com has answered most probe requests for work busy for 11 hours, refusing 1 probe their work: their monitors are checked late, or not at all. See OneUptime Health in the Admin Dashboard.",
    );
  });

  test("several replicas: how many, the first two by name, the rest counted, and at least the most probes any one refused", () => {
    expect(
      text({
        condition: ServerAlertCondition.Failing,
        refusals: outageAt(OUTAGE + 3 * HOUR),
        now: OUTAGE + 3 * HOUR,
      }),
    ).toEqual({
      title:
        "3 App replicas of oneuptime.com are not handing probes their work",
      body: "3 App replicas of oneuptime.com have answered most probe requests for work busy for 3 hours: app-7f9c-x2kqp:1, app-7f9c-hm2zs:1 and 1 more. They refused at least 57 probes their work: their monitors are checked late, or not at all. See OneUptime Health in the Admin Dashboard.",
    });

    expect(
      text({
        condition: ServerAlertCondition.Failing,
        refusals: fleet(
          replica({
            name: "app-a:1",
            since: OUTAGE,
            lastRefusingAt: OUTAGE + 2 * MINUTE,
            isRefusingNow: true,
          }),
          replica({
            name: "app-b:1",
            since: OUTAGE,
            lastRefusingAt: OUTAGE + 2 * MINUTE,
            isRefusingNow: true,
          }),
        ),
        now: OUTAGE + 3 * MINUTE,
      }).body,
    ).toContain(": app-a:1 and app-b:1. They refused");
  });

  test("only the replicas that refuse now are named", () => {
    const body: string = text({
      condition: ServerAlertCondition.Failing,
      refusals: fleet(
        replica({
          name: "stopped:1",
          since: OUTAGE - HOUR,
          lastRefusingAt: OUTAGE,
          isRefusingNow: false,
          probes: 400,
        }),
        replica({
          name: "refusing:1",
          since: OUTAGE,
          lastRefusingAt: OUTAGE + 4 * MINUTE,
          isRefusingNow: true,
          probes: 5,
        }),
      ),
      now: OUTAGE + 5 * MINUTE,
    }).body;

    expect(body).toContain("App replica refusing:1 of oneuptime.com");
    expect(body).toContain("for 5 minutes, refusing 5 probes");
    expect(body).not.toContain("stopped:1");
  });

  test("handing the work out again", () => {
    expect(
      text({
        condition: ServerAlertCondition.Working,
        refusals: fleet(),
        now: OUTAGE + 12 * HOUR,
      }),
    ).toEqual({
      title: "App replicas of oneuptime.com hand probes their work again",
      body: "App replicas of oneuptime.com hand probes their work again: none answers most probe requests busy.",
    });
  });

  test("no clock time in any of them: they go to every master admin, and to a number and an address that are nobody's", () => {
    for (const condition of [
      ServerAlertCondition.Failing,
      ServerAlertCondition.Working,
    ]) {
      const words: { title: string; body: string } = text({
        condition: condition,
        refusals: outageAt(OUTAGE + 3 * HOUR),
        now: OUTAGE + 3 * HOUR,
      });

      expect(`${words.title} ${words.body}`).not.toMatch(
        /\d{1,2}:\d{2}|UTC|AM\b|PM\b/,
      );
    }
  });
});
