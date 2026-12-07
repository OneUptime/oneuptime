import ServerAlertsUtil, {
  SERVER_ALERT_MIN_INTERVAL_MS,
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertMessage,
  ServerAlertPlan,
  ServerAlertSettings,
  ServerAlertState,
  ServerAlertSubject,
  ServerAlertSubjectState,
} from "../../../Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import {
  DisconnectedGlobalProbe,
  GlobalProbesDisconnected,
} from "../../../Types/Probe/GlobalProbesDisconnected";
import {
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { getInstallationHealthFindingKind } from "../../../Types/InstallationHealth/InstallationHealthHistory";
import FindingAlertsUtil from "../../../Types/ServerSending/FindingAlerts";
import { describe, expect, test } from "@jest/globals";

/*
 * MASTER ADMINS ARE TOLD WHEN A GLOBAL PROBE STOPS REPORTING WHILE ANOTHER
 * STILL REPORTS (#12953).
 *
 * By the rules of every subject - a change, one already failing at the
 * first look (#12787), and a reminder a day on while it fails (#12788), at
 * most once an hour but for the all-clear, on the next look (#13065),
 * through push, SMS and the Admin Notification Email -
 * and each probe told of once: the one that stops is named, another that
 * stops while it is down is named too, and all of them reporting again is
 * told once. While none reports, the existing "No global probe is
 * reporting" says it, and this says nothing. OneUptime Health's finding
 * of it is told here alone, never again as one of its findings
 * (FindingAlerts).
 */

const MINUTE: number = 60 * 1000;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const PROBE_1: string = "11111111-1111-4111-8111-111111111111";
const PROBE_2: string = "22222222-2222-4222-8222-222222222222";
const PROBE_3: string = "33333333-3333-4333-8333-333333333333";

const minutesFromNow: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(NOW.getTime() + minutes * MINUTE);
};

function answer(
  globalProbes: { total: number; reporting: number } = {
    total: 3,
    reporting: 2,
  },
): ServerSendingStatusAnswer {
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
    globalProbes: globalProbes,
  };
}

const EVERYWHERE: ServerAlertSettings = {
  smsNumber: "+15550100",
  isPushOn: true,
  adminNotificationEmail: "ops@example.test",
};

const stopped: (id: string, name: string) => DisconnectedGlobalProbe = (
  id: string,
  name: string,
): DisconnectedGlobalProbe => {
  return {
    id: id,
    name: name,
    lastAlive: new Date(NOW.getTime() - 6 * MINUTE).toISOString(),
    monitors: 15,
    unchecked: 12,
  };
};

// The global probes, those named stopped and the rest reporting.
const probes: (
  stoppedIds: Array<string>,
  gone?: Array<string>,
) => GlobalProbesDisconnected = (
  stoppedIds: Array<string>,
  gone: Array<string> = [],
): GlobalProbesDisconnected => {
  const all: Array<{ id: string; name: string }> = [
    { id: PROBE_1, name: "Probe-1" },
    { id: PROBE_2, name: "Probe-2" },
    { id: PROBE_3, name: "Probe-3" },
  ].filter((probe: { id: string }): boolean => {
    return !gone.includes(probe.id);
  });

  return {
    disconnected: all
      .filter((probe: { id: string }): boolean => {
        return stoppedIds.includes(probe.id);
      })
      .map((probe: { id: string; name: string }): DisconnectedGlobalProbe => {
        return stopped(probe.id, probe.name);
      }),
    reporting: all.filter((probe: { id: string }): boolean => {
      return !stoppedIds.includes(probe.id);
    }),
  };
};

function planOf(data: {
  state: ServerAlertState;
  globalProbesDisconnected: GlobalProbesDisconnected | null | undefined;
  now?: Date;
}): ServerAlertPlan {
  return ServerAlertsUtil.plan({
    answer: answer(),
    state: data.state,
    settings: EVERYWHERE,
    now: data.now || NOW,
    clusterSignals: {
      globalProbesDisconnected: data.globalProbesDisconnected,
    },
  });
}

function aboutThem(plan: ServerAlertPlan): Array<ServerAlertMessage> {
  return plan.messages.filter((message: ServerAlertMessage): boolean => {
    return message.subject === ServerAlertSubject.GlobalProbesDisconnected;
  });
}

// The job: what it plans, sent through every channel, kept.
function lookAt(
  state: ServerAlertState,
  globalProbesDisconnected: GlobalProbesDisconnected | null,
  now: Date,
): { state: ServerAlertState; messages: Array<ServerAlertMessage> } {
  const plan: ServerAlertPlan = planOf({
    state: state,
    globalProbesDisconnected: globalProbesDisconnected,
    now: now,
  });
  let next: ServerAlertState = plan.state;

  for (const message of plan.messages) {
    next = ServerAlertsUtil.afterSending({
      state: next,
      message: message,
      sentThrough: message.channels,
      now: now,
    });
  }

  return { state: next, messages: aboutThem(plan) };
}

const subjectState: (state: ServerAlertState) => ServerAlertSubjectState = (
  state: ServerAlertState,
): ServerAlertSubjectState => {
  return state[
    ServerAlertSubject.GlobalProbesDisconnected
  ] as ServerAlertSubjectState;
};

describe("whether a global probe stopped, as Outage Notifications tell it", () => {
  test("failing while one is stopped and another reports, working once all report", () => {
    expect(
      ServerAlertsUtil.getCondition(
        ServerAlertSubject.GlobalProbesDisconnected,
        answer(),
        null,
        null,
        { globalProbesDisconnected: probes([PROBE_2]) },
      ),
    ).toBe(ServerAlertCondition.Failing);
    expect(
      ServerAlertsUtil.getCondition(
        ServerAlertSubject.GlobalProbesDisconnected,
        answer(),
        null,
        null,
        { globalProbesDisconnected: probes([]) },
      ),
    ).toBe(ServerAlertCondition.Working);
  });

  test("nothing to say while none reports, or they were not read: the existing notification says it", () => {
    for (const globalProbesDisconnected of [
      null,
      undefined,
      probes([PROBE_1, PROBE_2, PROBE_3]),
    ]) {
      expect(
        ServerAlertsUtil.getCondition(
          ServerAlertSubject.GlobalProbesDisconnected,
          answer({ total: 3, reporting: 0 }),
          null,
          null,
          { globalProbesDisconnected: globalProbesDisconnected },
        ),
      ).toBeNull();
    }

    // The existing one is as it was: none reporting is failing.
    expect(
      ServerAlertsUtil.getCondition(
        ServerAlertSubject.GlobalProbes,
        answer({ total: 3, reporting: 0 }),
        null,
        null,
        { globalProbesDisconnected: probes([PROBE_1, PROBE_2, PROBE_3]) },
      ),
    ).toBe(ServerAlertCondition.Failing);
  });
});

describe("Probe-2 stops while Probe-1 reports", () => {
  test("one message when it stops, none while it stays stopped, one when it reports again", () => {
    // The first look only notes that all report.
    let look: { state: ServerAlertState; messages: Array<ServerAlertMessage> } =
      lookAt({}, probes([]), minutesFromNow(-60));

    expect(look.messages).toEqual([]);
    expect(subjectState(look.state).told).toBe(ServerAlertCondition.Working);

    // Probe-2 stops: told, naming it, through every channel.
    look = lookAt(look.state, probes([PROBE_2]), NOW);
    expect(look.messages).toEqual([
      {
        subject: ServerAlertSubject.GlobalProbesDisconnected,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
        about: [PROBE_2],
      },
    ]);
    expect(subjectState(look.state).about).toEqual([PROBE_2]);

    // Stopped for hours: nothing more.
    for (let minute: number = 5; minute <= 180; minute += 5) {
      look = lookAt(look.state, probes([PROBE_2]), minutesFromNow(minute));
      expect(look.messages).toEqual([]);
    }

    // It reports again: told once.
    look = lookAt(look.state, probes([]), minutesFromNow(185));
    expect(look.messages).toEqual([
      {
        subject: ServerAlertSubject.GlobalProbesDisconnected,
        condition: ServerAlertCondition.Working,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
        about: [PROBE_2],
      },
    ]);
    expect(subjectState(look.state)).toEqual({
      told: ServerAlertCondition.Working,
      toldAt: minutesFromNow(185).toISOString(),
      triedAt: minutesFromNow(185).toISOString(),
    });

    look = lookAt(look.state, probes([]), minutesFromNow(190));
    expect(look.messages).toEqual([]);
  });

  test("back within the hour of its message: told on the next look, as every subject is (#13065)", () => {
    let look: { state: ServerAlertState; messages: Array<ServerAlertMessage> } =
      lookAt({}, probes([]), minutesFromNow(-60));

    look = lookAt(look.state, probes([PROBE_2]), NOW);
    expect(look.messages).toHaveLength(1);

    // Back ten minutes on: said now, naming it.
    look = lookAt(look.state, probes([]), minutesFromNow(10));
    expect(
      look.messages.map((message: ServerAlertMessage): string => {
        return `${message.condition} ${(message.about || []).join(",")}`;
      }),
    ).toEqual([`${ServerAlertCondition.Working} ${PROBE_2}`]);
    expect(subjectState(look.state).told).toBe(ServerAlertCondition.Working);

    // Stopped again five minutes later: within the hour of that, it waits.
    look = lookAt(look.state, probes([PROBE_2]), minutesFromNow(15));
    expect(look.messages).toEqual([]);

    look = lookAt(
      look.state,
      probes([PROBE_2]),
      new Date(minutesFromNow(10).getTime() + SERVER_ALERT_MIN_INTERVAL_MS),
    );
    expect(
      look.messages.map((message: ServerAlertMessage): string => {
        return `${message.condition} ${(message.about || []).join(",")}`;
      }),
    ).toEqual([`${ServerAlertCondition.Failing} ${PROBE_2}`]);
  });

  test("one that keeps stopping and starting is told of at most twice an hour: when it stops, and when it is back", () => {
    let look: { state: ServerAlertState; messages: Array<ServerAlertMessage> } =
      lookAt({}, probes([]), minutesFromNow(-60));
    const told: Array<string> = [];

    // Down five minutes, up five, for fifty minutes.
    for (let minute: number = 0; minute <= 50; minute += 5) {
      look = lookAt(
        look.state,
        probes(minute % 10 === 0 ? [PROBE_2] : []),
        minutesFromNow(minute),
      );
      for (const message of look.messages) {
        told.push(`${minute} ${message.condition}`);
      }
    }

    expect(told).toEqual([
      `0 ${ServerAlertCondition.Failing}`,
      `5 ${ServerAlertCondition.Working}`,
    ]);
  });

  test("another that stops while Probe-2 is down is named too, once the hour allows", () => {
    let look: { state: ServerAlertState; messages: Array<ServerAlertMessage> } =
      lookAt({}, probes([]), minutesFromNow(-60));

    look = lookAt(look.state, probes([PROBE_2]), NOW);

    // Probe-3 stops ten minutes on: waits for the hour.
    look = lookAt(look.state, probes([PROBE_2, PROBE_3]), minutesFromNow(10));
    expect(look.messages).toEqual([]);

    look = lookAt(look.state, probes([PROBE_2, PROBE_3]), minutesFromNow(60));
    expect(
      look.messages.map((message: ServerAlertMessage): string => {
        return `${message.condition} ${(message.about || []).join(",")}`;
      }),
    ).toEqual([`${ServerAlertCondition.Failing} ${PROBE_3}`]);
    expect(subjectState(look.state).about).toEqual([PROBE_2, PROBE_3]);

    // Both back: one message, naming both.
    look = lookAt(look.state, probes([]), minutesFromNow(120));
    expect(look.messages[0]!.about).toEqual([PROBE_2, PROBE_3]);
  });

  test("one named that is back while another is down is named again if it stops again", () => {
    let look: { state: ServerAlertState; messages: Array<ServerAlertMessage> } =
      lookAt({}, probes([]), minutesFromNow(-60));

    look = lookAt(look.state, probes([PROBE_2, PROBE_3]), NOW);
    expect(look.messages[0]!.about).toEqual([PROBE_2, PROBE_3]);

    // Probe-2 is back, Probe-3 is not: kept no more, without a word.
    look = lookAt(look.state, probes([PROBE_3]), minutesFromNow(30));
    expect(look.messages).toEqual([]);
    expect(subjectState(look.state).about).toEqual([PROBE_3]);

    // Probe-2 stops again.
    look = lookAt(look.state, probes([PROBE_2, PROBE_3]), minutesFromNow(90));
    expect(look.messages[0]!.about).toEqual([PROBE_2]);
  });

  test("a probe named that was deleted since is over without a word: nothing says every probe is back", () => {
    let look: { state: ServerAlertState; messages: Array<ServerAlertMessage> } =
      lookAt({}, probes([]), minutesFromNow(-60));

    look = lookAt(look.state, probes([PROBE_2]), NOW);

    look = lookAt(look.state, probes([], [PROBE_2]), minutesFromNow(90));
    expect(look.messages).toEqual([]);
    expect(subjectState(look.state).told).toBe(ServerAlertCondition.Working);
    expect(subjectState(look.state).about).toBeUndefined();

    // And the next one that stops is told of.
    look = lookAt(look.state, probes([PROBE_3], [PROBE_2]), minutesFromNow(95));
    expect(look.messages[0]!.about).toEqual([PROBE_3]);
  });

  /*
   * The first look tells what fails already, once, as it does of every
   * subject since #12787 (getFirstLook): a server upgraded while a global
   * probe was down says so, naming it, and not again while it stays down.
   */
  test("the first look while one is stopped tells it once, naming it", () => {
    let look: {
      state: ServerAlertState;
      messages: Array<ServerAlertMessage>;
    } = lookAt({}, probes([PROBE_2]), NOW);

    expect(look.messages).toEqual([
      {
        subject: ServerAlertSubject.GlobalProbesDisconnected,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
        about: [PROBE_2],
      },
    ]);
    expect(subjectState(look.state)).toEqual({
      told: ServerAlertCondition.Failing,
      toldAt: NOW.toISOString(),
      triedAt: NOW.toISOString(),
      about: [PROBE_2],
      since: NOW.toISOString(),
    });

    look = lookAt(look.state, probes([PROBE_2]), minutesFromNow(90));
    expect(look.messages).toEqual([]);
  });

  test("still stopped a day after its message: told once more, naming it, with for how long", () => {
    let look: { state: ServerAlertState; messages: Array<ServerAlertMessage> } =
      lookAt({}, probes([]), minutesFromNow(-60));

    look = lookAt(look.state, probes([PROBE_2, PROBE_3]), NOW);
    expect(look.messages[0]!.about).toEqual([PROBE_2, PROBE_3]);

    // Probe-3 is back; Probe-2 is not, a day on.
    const aDayOn: Date = minutesFromNow(24 * 60);

    look = lookAt(look.state, probes([PROBE_2]), aDayOn);
    expect(look.messages).toEqual([
      {
        subject: ServerAlertSubject.GlobalProbesDisconnected,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
        isReminder: true,
        since: NOW.toISOString(),
        about: [PROBE_2],
      },
    ]);
    expect(subjectState(look.state)).toEqual({
      told: ServerAlertCondition.Failing,
      toldAt: aDayOn.toISOString(),
      triedAt: aDayOn.toISOString(),
      about: [PROBE_2],
      since: NOW.toISOString(),
    });

    const text: { title: string; body: string } = ServerAlertsUtil.getText({
      message: look.messages[0]!,
      serverName: "oneuptime.example.test",
      probes: { total: 3, reporting: 2 },
      clusterSignals: { globalProbesDisconnected: probes([PROBE_2]) },
      now: aDayOn,
    });

    // Hours until two days, as every reminder says (forHowLong).
    expect(text.title).toBe(
      "Still, after 24 hours: Global probe Probe-2 of oneuptime.example.test stopped reporting",
    );
    expect(
      text.body.startsWith("Still, after 24 hours: Global probe Probe-2"),
    ).toBe(true);

    // Not again the next hour; once more the day after.
    look = lookAt(look.state, probes([PROBE_2]), minutesFromNow(25 * 60));
    expect(look.messages).toEqual([]);

    look = lookAt(look.state, probes([PROBE_2]), minutesFromNow(48 * 60));
    expect(
      look.messages.map((message: ServerAlertMessage): string => {
        return `${message.isReminder} ${message.since} ${(message.about || []).join(",")}`;
      }),
    ).toEqual([`true ${NOW.toISOString()} ${PROBE_2}`]);
  });

  test("a probe that stops while another was told of a day ago is a change, not a reminder", () => {
    let look: { state: ServerAlertState; messages: Array<ServerAlertMessage> } =
      lookAt({}, probes([]), minutesFromNow(-60));

    look = lookAt(look.state, probes([PROBE_2]), NOW);

    look = lookAt(
      look.state,
      probes([PROBE_2, PROBE_3]),
      minutesFromNow(24 * 60),
    );
    expect(look.messages).toEqual([
      {
        subject: ServerAlertSubject.GlobalProbesDisconnected,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
        about: [PROBE_3],
      },
    ]);
    // Told since Probe-2 stopped: a reminder says for how long it all lasts.
    expect(subjectState(look.state).since).toBe(NOW.toISOString());
    expect(subjectState(look.state).about).toEqual([PROBE_2, PROBE_3]);
  });

  test("OneUptime Health's finding of it is not told again among the findings", () => {
    const key: string = `${InstallationHealthFindingId.GlobalProbeDisconnected}-${PROBE_2}`;

    expect(
      FindingAlertsUtil.isToldOf({
        findingKey: key,
        kind: getInstallationHealthFindingKind(key),
        level: InstallationHealthLevel.Fix,
      }),
    ).toBe(false);
  });

  test("while every global probe is stopped, nothing more is said of the one that stopped first", () => {
    let look: { state: ServerAlertState; messages: Array<ServerAlertMessage> } =
      lookAt({}, probes([]), minutesFromNow(-60));

    look = lookAt(look.state, probes([PROBE_2]), NOW);
    look = lookAt(
      look.state,
      probes([PROBE_1, PROBE_2, PROBE_3]),
      minutesFromNow(90),
    );

    expect(look.messages).toEqual([]);
    expect(subjectState(look.state).about).toEqual([PROBE_2]);
  });
});

describe("what is kept, and what is said", () => {
  test("a try no channel took keeps the probes named before, and names them later", () => {
    const state: ServerAlertState = ServerAlertsUtil.afterSending({
      state: {
        [ServerAlertSubject.GlobalProbesDisconnected]: {
          told: ServerAlertCondition.Failing,
          toldAt: NOW.toISOString(),
          triedAt: NOW.toISOString(),
          about: [PROBE_2],
        },
      },
      message: {
        subject: ServerAlertSubject.GlobalProbesDisconnected,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.SMS],
        about: [PROBE_3],
      },
      sentThrough: [],
      now: minutesFromNow(60),
    });

    expect(subjectState(state)).toEqual({
      told: ServerAlertCondition.Failing,
      toldAt: NOW.toISOString(),
      triedAt: minutesFromNow(60).toISOString(),
      about: [PROBE_2],
    });
  });

  test("the state reads back as written, the probes named included; anything else is not kept", () => {
    const state: ServerAlertState = {
      [ServerAlertSubject.GlobalProbesDisconnected]: {
        told: ServerAlertCondition.Failing,
        toldAt: NOW.toISOString(),
        triedAt: NOW.toISOString(),
        about: [PROBE_2, PROBE_3],
      },
    };

    expect(ServerAlertsUtil.readState(ServerAlertsUtil.toJSON(state))).toEqual(
      state,
    );
    expect(
      ServerAlertsUtil.readState({
        globalProbesDisconnected: {
          told: "failing",
          toldAt: null,
          triedAt: null,
          about: [PROBE_2, 3, null],
        },
      }),
    ).toEqual({
      [ServerAlertSubject.GlobalProbesDisconnected]: {
        told: ServerAlertCondition.Failing,
        toldAt: null,
        triedAt: null,
        about: [PROBE_2],
      },
    });
  });

  test("the words name the probe, for how long, and its monitors", () => {
    expect(
      ServerAlertsUtil.getText({
        message: {
          subject: ServerAlertSubject.GlobalProbesDisconnected,
          condition: ServerAlertCondition.Failing,
          channels: [ServerAlertChannel.SMS],
          about: [PROBE_2],
        },
        serverName: "oneuptime.acme.io",
        probes: { total: 3, reporting: 2 },
        clusterSignals: { globalProbesDisconnected: probes([PROBE_2]) },
        now: NOW,
      }),
    ).toEqual({
      title: "Global probe Probe-2 of oneuptime.acme.io stopped reporting",
      body: "Global probe Probe-2 of oneuptime.acme.io has not reported for 6 minutes. 12 monitors are checked by no other probe, and 3 are checked from fewer probes than set. See OneUptime Health in the Admin Dashboard.",
    });

    expect(
      ServerAlertsUtil.getText({
        message: {
          subject: ServerAlertSubject.GlobalProbesDisconnected,
          condition: ServerAlertCondition.Working,
          channels: [ServerAlertChannel.SMS],
          about: [PROBE_2],
        },
        serverName: "oneuptime.acme.io",
        probes: { total: 3, reporting: 3 },
        clusterSignals: { globalProbesDisconnected: probes([]) },
        now: NOW,
      }).body,
    ).toBe("Global probe Probe-2 of oneuptime.acme.io reports again.");
  });
});
