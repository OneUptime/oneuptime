import ServerAlertsUtil, {
  SERVER_ALERT_MIN_INTERVAL_MS,
  SERVER_ALERT_REMINDER_MS,
  ServerAlertChannel,
  ServerAlertClickhouseDiskSignal,
  ServerAlertClusterSignals,
  ServerAlertCondition,
  ServerAlertMessage,
  ServerAlertPlan,
  ServerAlertSettings,
  ServerAlertState,
  ServerAlertSubject,
  ServerAlertValkeySnapshot,
  getServerAlertSettings,
  isServerAlertPushOnByDefault,
} from "../../../Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { InstallationHealthProbeBehind } from "../../../Types/InstallationHealth/InstallationHealth";
import {
  InstanceCapacityClickhouseDiskReading,
  InstanceCapacityClickhouseDiskSettings,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import { describe, expect, test } from "@jest/globals";

/*
 * TELLING MASTER ADMINS WHEN EMAIL OR THE GLOBAL PROBES STOP (#6879).
 *
 * The rules the job follows: only a change is told - working to failing,
 * failing to working again - and the first look only notes where things
 * stand; the all-clear after a failing message on the next look, and
 * anything else at most an hour after the last message about a thing, a
 * change in that hour said once it is over and only if it still holds
 * (#13065); never through the channel the message is about, nor one the
 * server cannot send through now; a change no channel can carry waits,
 * and nothing is thrown. Where it goes is the master admins' choice, and
 * OneUptime Cloud sends nothing until its operator chooses.
 */

const NOW: Date = new Date("2026-11-18T10:00:00.000Z");

const minutesAgo: (minutes: number) => string = (minutes: number): string => {
  return new Date(NOW.getTime() - minutes * 60 * 1000).toISOString();
};

function channel(
  sendingChannel: ServerSendingChannel,
  state: ServerSendingState,
): ServerChannelStatus {
  return {
    channel: sendingChannel,
    state: state,
  } as ServerChannelStatus;
}

function answer(
  states: Partial<Record<ServerSendingChannel, ServerSendingState>> = {},
  probes: { total: number; reporting: number } | null = {
    total: 2,
    reporting: 2,
  },
): ServerSendingStatusAnswer {
  return {
    channels: [
      ServerSendingChannel.Email,
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
      ServerSendingChannel.Push,
    ].map((sendingChannel: ServerSendingChannel): ServerChannelStatus => {
      return channel(
        sendingChannel,
        states[sendingChannel] || ServerSendingState.Working,
      );
    }),
    globalProbes: probes,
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
  triedMinutesAgo: number | null = null,
): ServerAlertState[ServerAlertSubject] {
  return {
    told: condition,
    toldAt: toldMinutesAgo === null ? null : minutesAgo(toldMinutesAgo),
    triedAt: triedMinutesAgo === null ? null : minutesAgo(triedMinutesAgo),
  };
}

function planOf(data: {
  answer: ServerSendingStatusAnswer;
  state?: ServerAlertState;
  settings?: ServerAlertSettings;
}): ServerAlertPlan {
  return ServerAlertsUtil.plan({
    answer: data.answer,
    state: data.state || {},
    settings: data.settings || EVERYWHERE,
    now: NOW,
  });
}

const WORKING_STATE: ServerAlertState = {
  [ServerAlertSubject.Email]: told(ServerAlertCondition.Working),
  // The server's SMS, calls and push, which answer() says work (#12938).
  [ServerAlertSubject.SMS]: told(ServerAlertCondition.Working),
  [ServerAlertSubject.Call]: told(ServerAlertCondition.Working),
  [ServerAlertSubject.Push]: told(ServerAlertCondition.Working),
  [ServerAlertSubject.GlobalProbes]: told(ServerAlertCondition.Working),
};

describe("only a change is told", () => {
  test("the first look tells what fails already, once, and notes the rest (#12787)", () => {
    const plan: ServerAlertPlan = planOf({
      answer: answer({
        [ServerSendingChannel.Email]: ServerSendingState.Failing,
      }),
    });

    expect(plan.messages).toEqual([
      {
        subject: ServerAlertSubject.Email,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.Push, ServerAlertChannel.SMS],
      },
    ]);
    expect(plan.hasStateChanged).toBe(true);
    // Noted as working until a channel takes it, so it is told once.
    expect(plan.state[ServerAlertSubject.Email]).toEqual(
      told(ServerAlertCondition.Working),
    );
    expect(plan.state[ServerAlertSubject.GlobalProbes]?.told).toBe(
      ServerAlertCondition.Working,
    );
  });

  test("what fails at the first look is told once, and not again while it fails", () => {
    const failing: ServerSendingStatusAnswer = answer({
      [ServerSendingChannel.Email]: ServerSendingState.Failing,
    });
    const first: ServerAlertPlan = planOf({ answer: failing });
    const sent: ServerAlertState = ServerAlertsUtil.afterSending({
      state: first.state,
      message: first.messages[0]!,
      sentThrough: [ServerAlertChannel.Push],
      now: NOW,
    });
    const later: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: failing,
      state: sent,
      settings: EVERYWHERE,
      now: new Date(NOW.getTime() + 3 * SERVER_ALERT_MIN_INTERVAL_MS),
    });

    expect(later.messages).toEqual([]);
    expect(later.hasStateChanged).toBe(false);
  });

  test("what fails at the first look and no channel carries waits for one", () => {
    const plan: ServerAlertPlan = planOf({
      answer: answer({
        [ServerSendingChannel.Email]: ServerSendingState.Failing,
      }),
      settings: {
        smsNumber: null,
        isPushOn: false,
        adminNotificationEmail: "ops@example.test",
      },
    });

    expect(plan.messages).toEqual([]);
    expect(plan.state[ServerAlertSubject.Email]?.told).toBe(
      ServerAlertCondition.Working,
    );
  });

  test("the server's own SMS, calls and push failing at the first look are only noted (#12938)", () => {
    const plan: ServerAlertPlan = planOf({
      answer: answer({
        [ServerSendingChannel.SMS]: ServerSendingState.Failing,
        [ServerSendingChannel.Call]: ServerSendingState.Failing,
        [ServerSendingChannel.Push]: ServerSendingState.Failing,
      }),
    });

    expect(plan.messages).toEqual([]);
    expect(plan.state[ServerAlertSubject.SMS]?.told).toBe(
      ServerAlertCondition.Failing,
    );
    expect(plan.state[ServerAlertSubject.Call]?.told).toBe(
      ServerAlertCondition.Failing,
    );
    expect(plan.state[ServerAlertSubject.Push]?.told).toBe(
      ServerAlertCondition.Failing,
    );
  });

  test("getFirstLook: failing is noted as working, but for a channel subject", () => {
    expect(
      ServerAlertsUtil.getFirstLook(
        ServerAlertSubject.GlobalProbes,
        ServerAlertCondition.Failing,
      ),
    ).toEqual(told(ServerAlertCondition.Working));
    expect(
      ServerAlertsUtil.getFirstLook(
        ServerAlertSubject.GlobalProbes,
        ServerAlertCondition.Working,
      ),
    ).toEqual(told(ServerAlertCondition.Working));
    expect(
      ServerAlertsUtil.getFirstLook(
        ServerAlertSubject.SMS,
        ServerAlertCondition.Failing,
      ),
    ).toEqual(told(ServerAlertCondition.Failing));
  });

  test("email that worked and now fails is told, never by email", () => {
    const plan: ServerAlertPlan = planOf({
      answer: answer({
        [ServerSendingChannel.Email]: ServerSendingState.Failing,
      }),
      state: WORKING_STATE,
    });

    expect(plan.messages).toEqual([
      {
        subject: ServerAlertSubject.Email,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.Push, ServerAlertChannel.SMS],
      },
    ]);
  });

  test("email that failed and works again is told once more", () => {
    const plan: ServerAlertPlan = planOf({
      answer: answer(),
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.Email]: told(ServerAlertCondition.Failing, 90, 90),
      },
    });

    expect(plan.messages).toEqual([
      {
        subject: ServerAlertSubject.Email,
        condition: ServerAlertCondition.Working,
        channels: [ServerAlertChannel.Push, ServerAlertChannel.SMS],
      },
    ]);
  });

  test("nothing is told while nothing changes, and nothing is written", () => {
    const failing: ServerAlertPlan = planOf({
      answer: answer({
        [ServerSendingChannel.Email]: ServerSendingState.Failing,
      }),
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.Email]: told(ServerAlertCondition.Failing, 5, 5),
      },
    });

    expect(failing.messages).toEqual([]);
    expect(failing.hasStateChanged).toBe(false);

    const working: ServerAlertPlan = planOf({
      answer: answer(),
      state: WORKING_STATE,
    });

    expect(working.messages).toEqual([]);
    expect(working.hasStateChanged).toBe(false);
  });

  test.each([
    ["not set up", ServerSendingState.NotSetUp],
    ["not tried since its settings changed", ServerSendingState.Untested],
  ])(
    "email %s is nothing to tell, and what was told stays",
    (_name: string, state: ServerSendingState) => {
      const plan: ServerAlertPlan = planOf({
        answer: answer({ [ServerSendingChannel.Email]: state }),
        state: WORKING_STATE,
      });

      expect(plan.messages).toEqual([]);
      expect(plan.state).toEqual(WORKING_STATE);
    },
  );

  test("every global probe gone quiet is told, by email too", () => {
    const plan: ServerAlertPlan = planOf({
      answer: answer({}, { total: 3, reporting: 0 }),
      state: WORKING_STATE,
    });

    expect(plan.messages).toEqual([
      {
        subject: ServerAlertSubject.GlobalProbes,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);
  });

  test("one probe of three gone quiet is not every probe, and is not told", () => {
    expect(
      planOf({
        answer: answer({}, { total: 3, reporting: 2 }),
        state: WORKING_STATE,
      }).messages,
    ).toEqual([]);
  });

  test("a server with no global probes has nothing to tell of them", () => {
    expect(
      ServerAlertsUtil.getCondition(
        ServerAlertSubject.GlobalProbes,
        answer({}, null),
      ),
    ).toBeNull();
    expect(
      ServerAlertsUtil.getCondition(
        ServerAlertSubject.GlobalProbes,
        answer({}, { total: 0, reporting: 0 }),
      ),
    ).toBeNull();
  });
});

describe("at most one message about a thing an hour", () => {
  test("a thing that stops again within the hour of the last message waits", () => {
    // Told it works again ten minutes ago; it fails again now.
    const plan: ServerAlertPlan = planOf({
      answer: answer({
        [ServerSendingChannel.Email]: ServerSendingState.Failing,
      }),
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.Email]: told(ServerAlertCondition.Working, 10, 10),
      },
    });

    expect(plan.messages).toEqual([]);
  });

  test("and is told once the hour is over, if it still holds", () => {
    const plan: ServerAlertPlan = planOf({
      answer: answer({
        [ServerSendingChannel.Email]: ServerSendingState.Failing,
      }),
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.Email]: told(
          ServerAlertCondition.Working,
          SERVER_ALERT_MIN_INTERVAL_MS / 60000,
          SERVER_ALERT_MIN_INTERVAL_MS / 60000,
        ),
      },
    });

    expect(plan.messages).toHaveLength(1);
    expect(plan.messages[0]!.condition).toBe(ServerAlertCondition.Failing);
  });

  test("email that flaps back within the hour says nothing more: what was told still holds", () => {
    // Told failing ten minutes ago; it worked a moment, and fails again now.
    const plan: ServerAlertPlan = planOf({
      answer: answer({
        [ServerSendingChannel.Email]: ServerSendingState.Failing,
      }),
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.Email]: told(ServerAlertCondition.Failing, 10, 10),
      },
    });

    expect(plan.messages).toEqual([]);
  });

  test("a try that no channel took is tried again only after the hour", () => {
    const state: ServerAlertState = ServerAlertsUtil.afterSending({
      state: WORKING_STATE,
      message: {
        subject: ServerAlertSubject.Email,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.SMS],
      },
      sentThrough: [],
      now: NOW,
    });

    // Not told: it is still the change to tell.
    expect(state[ServerAlertSubject.Email]?.told).toBe(
      ServerAlertCondition.Working,
    );
    expect(state[ServerAlertSubject.Email]?.triedAt).toBe(NOW.toISOString());

    expect(
      ServerAlertsUtil.plan({
        answer: answer({
          [ServerSendingChannel.Email]: ServerSendingState.Failing,
        }),
        state: state,
        settings: EVERYWHERE,
        now: new Date(NOW.getTime() + 5 * 60 * 1000),
      }).messages,
    ).toEqual([]);
    expect(
      ServerAlertsUtil.plan({
        answer: answer({
          [ServerSendingChannel.Email]: ServerSendingState.Failing,
        }),
        state: state,
        settings: EVERYWHERE,
        now: new Date(NOW.getTime() + SERVER_ALERT_MIN_INTERVAL_MS),
      }).messages,
    ).toHaveLength(1);
  });

  test("a message any channel took is told", () => {
    const message: ServerAlertMessage = {
      subject: ServerAlertSubject.Email,
      condition: ServerAlertCondition.Failing,
      channels: [ServerAlertChannel.Push, ServerAlertChannel.SMS],
    };

    expect(
      ServerAlertsUtil.afterSending({
        state: WORKING_STATE,
        message,
        sentThrough: [ServerAlertChannel.Push],
        now: NOW,
      })[ServerAlertSubject.Email],
    ).toEqual({
      told: ServerAlertCondition.Failing,
      toldAt: NOW.toISOString(),
      triedAt: NOW.toISOString(),
      // When they were first told it stopped, for its reminders (#12788).
      since: NOW.toISOString(),
    });
  });
});

/*
 * THE ALL-CLEAR GOES OUT ON THE NEXT LOOK (#13065).
 *
 * The hour is for a thing that flaps, so it is told in the state it
 * settled on. It held back the all-clear of one that failed once and
 * recovered too: a global Runner told stopped at 10:00 that heartbeated at
 * 10:05 was told back at 11:00, and the PagerDuty and Opsgenie incidents,
 * and the OneUptime project's alert, its message opened stayed open and
 * escalating until then. The first all-clear after a failing message goes
 * out on the next look; the hour holds for what follows it.
 */
describe("the all-clear goes out on the next look after the failing message (#13065)", () => {
  test("email told failing five minutes ago that works again is told so now, not an hour after", () => {
    const plan: ServerAlertPlan = planOf({
      answer: answer(),
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.Email]: told(ServerAlertCondition.Failing, 5, 5),
      },
    });

    expect(plan.messages).toEqual([
      {
        subject: ServerAlertSubject.Email,
        condition: ServerAlertCondition.Working,
        channels: [ServerAlertChannel.Push, ServerAlertChannel.SMS],
      },
    ]);
  });

  test("so does the all-clear right after a reminder", () => {
    const plan: ServerAlertPlan = planOf({
      answer: answer(),
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.Email]: {
          ...told(ServerAlertCondition.Failing, 2, 2)!,
          since: minutesAgo(60 * 24 + 2),
        },
      },
    });

    expect(
      plan.messages.map((message: ServerAlertMessage): string => {
        return `${message.subject}:${message.condition}`;
      }),
    ).toEqual([`${ServerAlertSubject.Email}:${ServerAlertCondition.Working}`]);
  });

  test("a thing that flaps is told at most a couple of times an hour: what follows the all-clear waits for the hour", () => {
    const failing: ServerSendingStatusAnswer = answer({
      [ServerSendingChannel.Email]: ServerSendingState.Failing,
    });
    const at: (minutes: number) => Date = (minutes: number): Date => {
      return new Date(NOW.getTime() + minutes * 60 * 1000);
    };
    let state: ServerAlertState = WORKING_STATE;
    const sent: Array<string> = [];

    // Email fails at 10:00, works at 10:05, and keeps flapping every 5 minutes.
    for (let minutes: number = 0; minutes <= 125; minutes += 5) {
      const plan: ServerAlertPlan = ServerAlertsUtil.plan({
        answer: (minutes / 5) % 2 === 0 ? failing : answer(),
        state: state,
        settings: EVERYWHERE,
        now: at(minutes),
      });

      state = plan.state;

      for (const message of plan.messages) {
        sent.push(`${minutes}:${message.condition}`);
        state = ServerAlertsUtil.afterSending({
          state: state,
          message: message,
          sentThrough: [ServerAlertChannel.Push],
          now: at(minutes),
        });
      }
    }

    // Failing at once, back on the next look, failing again an hour after that.
    expect(sent).toEqual([
      `0:${ServerAlertCondition.Failing}`,
      `5:${ServerAlertCondition.Working}`,
      `70:${ServerAlertCondition.Failing}`,
      `75:${ServerAlertCondition.Working}`,
    ]);
  });

  test("an all-clear no channel took is tried again an hour later, not on every look", () => {
    const state: ServerAlertState = ServerAlertsUtil.afterSending({
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.Email]: told(ServerAlertCondition.Failing, 10, 10),
      },
      message: {
        subject: ServerAlertSubject.Email,
        condition: ServerAlertCondition.Working,
        channels: [ServerAlertChannel.Push],
      },
      sentThrough: [],
      now: NOW,
    });

    const planAt: (minutes: number) => ServerAlertPlan = (
      minutes: number,
    ): ServerAlertPlan => {
      return ServerAlertsUtil.plan({
        answer: answer(),
        state: state,
        settings: EVERYWHERE,
        now: new Date(NOW.getTime() + minutes * 60 * 1000),
      });
    };

    expect(planAt(5).messages).toEqual([]);
    expect(planAt(SERVER_ALERT_MIN_INTERVAL_MS / 60000).messages).toHaveLength(
      1,
    );
  });

  test("a thing only noted failing at the first look, which nobody was told of, is due as before", () => {
    // Noted failing, never told, never tried: told it works, as before.
    expect(
      ServerAlertsUtil.isMessageDue(
        told(ServerAlertCondition.Failing)!,
        ServerAlertCondition.Working,
        NOW,
      ),
    ).toBe(true);
    // Tried and not taken ten minutes ago: an hour after that try.
    expect(
      ServerAlertsUtil.isMessageDue(
        told(ServerAlertCondition.Failing, null, 10)!,
        ServerAlertCondition.Working,
        NOW,
      ),
    ).toBe(false);
  });

  test("a change to failing, and a reminder, still wait for the hour", () => {
    expect(
      ServerAlertsUtil.isMessageDue(
        told(ServerAlertCondition.Working, 10, 10)!,
        ServerAlertCondition.Failing,
        NOW,
      ),
    ).toBe(false);
    expect(
      ServerAlertsUtil.isMessageDue(
        told(ServerAlertCondition.Failing, 10, 10)!,
        ServerAlertCondition.Failing,
        NOW,
      ),
    ).toBe(false);
  });
});

describe("never through the failing channel, nor one that cannot send", () => {
  test("email is never told by email, even with an Admin Notification Email", () => {
    for (const channels of [
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.Email,
        answer({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
        EVERYWHERE,
      ),
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.Email,
        answer(),
        EVERYWHERE,
      ),
    ]) {
      expect(channels).not.toContain(ServerAlertChannel.Email);
    }
  });

  test.each([[ServerSendingState.Failing], [ServerSendingState.NotSetUp]])(
    "a channel that is %s is left out",
    (state: ServerSendingState) => {
      expect(
        ServerAlertsUtil.getChannels(
          ServerAlertSubject.GlobalProbes,
          answer({
            [ServerSendingChannel.SMS]: state,
            [ServerSendingChannel.Push]: state,
          }),
          EVERYWHERE,
        ),
      ).toEqual([ServerAlertChannel.Email]);
    },
  );

  test("a channel not tried yet is used", () => {
    expect(
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.Email,
        answer({ [ServerSendingChannel.SMS]: ServerSendingState.Untested }),
        EVERYWHERE,
      ),
    ).toContain(ServerAlertChannel.SMS);
  });

  test("with no channel that can carry it, nothing is planned and the change waits", () => {
    const plan: ServerAlertPlan = planOf({
      answer: answer({
        [ServerSendingChannel.Email]: ServerSendingState.Failing,
        [ServerSendingChannel.SMS]: ServerSendingState.NotSetUp,
        [ServerSendingChannel.Push]: ServerSendingState.Failing,
      }),
      state: WORKING_STATE,
    });

    expect(plan.messages).toEqual([]);
    expect(plan.state[ServerAlertSubject.Email]?.told).toBe(
      ServerAlertCondition.Working,
    );
    expect(plan.hasStateChanged).toBe(false);
  });

  test("only the channels master admins chose", () => {
    expect(
      ServerAlertsUtil.getChannels(ServerAlertSubject.GlobalProbes, answer(), {
        smsNumber: null,
        isPushOn: false,
        adminNotificationEmail: "ops@example.test",
      }),
    ).toEqual([ServerAlertChannel.Email]);
    expect(
      ServerAlertsUtil.getChannels(ServerAlertSubject.Email, answer(), {
        smsNumber: null,
        isPushOn: false,
        adminNotificationEmail: "ops@example.test",
      }),
    ).toEqual([]);
  });
});

describe("where it goes, as master admins chose", () => {
  test("push is on until a master admin turns it off, on a self-hosted server", () => {
    expect(isServerAlertPushOnByDefault(false)).toBe(true);
    expect(
      getServerAlertSettings({
        smsNumber: null,
        isPushOn: null,
        adminNotificationEmail: null,
        isBillingEnabled: false,
      }),
    ).toEqual({
      smsNumber: null,
      isPushOn: true,
      adminNotificationEmail: null,
      isMasterAdminsFallbackOn: true,
    });
    expect(
      getServerAlertSettings({
        smsNumber: "+15550100",
        isPushOn: false,
        adminNotificationEmail: "ops@example.test",
        isBillingEnabled: false,
      }),
    ).toEqual({
      smsNumber: "+15550100",
      isPushOn: false,
      adminNotificationEmail: "ops@example.test",
      isMasterAdminsFallbackOn: true,
    });
  });

  test("OneUptime Cloud sends nothing until its operator chooses", () => {
    expect(isServerAlertPushOnByDefault(true)).toBe(false);
    expect(
      getServerAlertSettings({
        smsNumber: null,
        isPushOn: null,
        adminNotificationEmail: "ops@example.test",
        isBillingEnabled: true,
      }),
    ).toEqual({
      smsNumber: null,
      isPushOn: false,
      adminNotificationEmail: null,
      isMasterAdminsFallbackOn: false,
    });
    expect(
      getServerAlertSettings({
        smsNumber: null,
        isPushOn: true,
        adminNotificationEmail: "ops@example.test",
        isBillingEnabled: true,
      }),
    ).toEqual({
      smsNumber: null,
      isPushOn: true,
      adminNotificationEmail: "ops@example.test",
      isMasterAdminsFallbackOn: true,
    });
  });
});

describe("what is kept, and what is said", () => {
  test("the state reads back as written, and anything else as nothing told", () => {
    const state: ServerAlertState = {
      [ServerAlertSubject.Email]: told(ServerAlertCondition.Failing, 3, 3),
    };

    expect(ServerAlertsUtil.readState(ServerAlertsUtil.toJSON(state))).toEqual(
      state,
    );
    expect(ServerAlertsUtil.readState(null)).toEqual({});
    expect(ServerAlertsUtil.readState([])).toEqual({});
    expect(
      ServerAlertsUtil.readState({ email: { told: "maybe" }, globalProbes: 3 }),
    ).toEqual({});
  });

  test("the words name the server and never a mail server's answer", () => {
    const text: { title: string; body: string } = ServerAlertsUtil.getText({
      message: {
        subject: ServerAlertSubject.Email,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.SMS],
      },
      serverName: "oneuptime.acme.io",
      probes: null,
    });

    expect(text.title).toContain("oneuptime.acme.io");
    expect(text.body).toContain("Settings > Emails");
    expect(text.body.length).toBeLessThanOrEqual(160);
  });

  test("the probes' words say how many report again", () => {
    expect(
      ServerAlertsUtil.getText({
        message: {
          subject: ServerAlertSubject.GlobalProbes,
          condition: ServerAlertCondition.Working,
          channels: [ServerAlertChannel.Push],
        },
        serverName: "oneuptime.acme.io",
        probes: { total: 3, reporting: 2 },
      }).body,
    ).toContain("2 of 3");
  });
});

/*
 * A GLOBAL PROBE BEHIND (#9500): its monitors checked, or its network
 * devices polled, later than their interval. Told as the rest is - only a
 * change, at most once an hour, the first look only noted, to master
 * admins only, by push, SMS and the Admin Notification Email - and said of
 * the probes that report: while none does, "no global probe is reporting"
 * says more.
 */
describe("a global probe behind", () => {
  const PROBE_ONE: string = "11111111-1111-4111-8111-111111111111";
  const PROBE_TWO: string = "22222222-2222-4222-8222-222222222222";

  const BEHIND_ON_MONITORS: Array<InstallationHealthProbeBehind> = [
    {
      id: PROBE_ONE,
      name: "Probe-1",
      since: minutesAgo(10),
      work: ProbeBehindWork.MonitorChecks,
    },
  ];

  const KEEPING_UP_STATE: ServerAlertState = {
    ...WORKING_STATE,
    [ServerAlertSubject.GlobalProbesBehind]: told(ServerAlertCondition.Working),
  };

  function behindPlan(data: {
    behind: Array<InstallationHealthProbeBehind> | null | undefined;
    state?: ServerAlertState;
    probes?: { total: number; reporting: number } | null;
    settings?: ServerAlertSettings;
  }): ServerAlertPlan {
    return ServerAlertsUtil.plan({
      answer: answer(
        {},
        data.probes === undefined ? { total: 2, reporting: 2 } : data.probes,
      ),
      state: data.state || KEEPING_UP_STATE,
      settings: data.settings || EVERYWHERE,
      now: NOW,
      // Not read at all is no key, as the server leaves it out.
      ...(data.behind === undefined ? {} : { globalProbesBehind: data.behind }),
    });
  }

  function behindMessages(plan: ServerAlertPlan): Array<ServerAlertMessage> {
    return plan.messages.filter((message: ServerAlertMessage): boolean => {
      return message.subject === ServerAlertSubject.GlobalProbesBehind;
    });
  }

  test("one falling behind is told by push, SMS and the Admin Notification Email", () => {
    expect(behindMessages(behindPlan({ behind: BEHIND_ON_MONITORS }))).toEqual([
      {
        subject: ServerAlertSubject.GlobalProbesBehind,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);
  });

  test("keeping up again is told once more", () => {
    expect(
      behindMessages(
        behindPlan({
          behind: [],
          state: {
            ...WORKING_STATE,
            [ServerAlertSubject.GlobalProbesBehind]: told(
              ServerAlertCondition.Failing,
              90,
              90,
            ),
          },
        }),
      ),
    ).toEqual([
      {
        subject: ServerAlertSubject.GlobalProbesBehind,
        condition: ServerAlertCondition.Working,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);
  });

  test("a probe behind at the first look is told once; keeping up is only noted (#12787)", () => {
    const plan: ServerAlertPlan = behindPlan({
      behind: BEHIND_ON_MONITORS,
      state: WORKING_STATE,
    });

    expect(behindMessages(plan)).toEqual([
      {
        subject: ServerAlertSubject.GlobalProbesBehind,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);
    expect(plan.hasStateChanged).toBe(true);
    expect(plan.state[ServerAlertSubject.GlobalProbesBehind]?.told).toBe(
      ServerAlertCondition.Working,
    );

    const keepingUp: ServerAlertPlan = behindPlan({
      behind: [],
      state: WORKING_STATE,
    });

    expect(behindMessages(keepingUp)).toEqual([]);
    expect(keepingUp.state[ServerAlertSubject.GlobalProbesBehind]?.told).toBe(
      ServerAlertCondition.Working,
    );
  });

  test("still behind, or still keeping up, says nothing and writes nothing", () => {
    const stillBehind: ServerAlertPlan = behindPlan({
      behind: BEHIND_ON_MONITORS,
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.GlobalProbesBehind]: told(
          ServerAlertCondition.Failing,
          120,
          120,
        ),
      },
    });
    expect(stillBehind.messages).toEqual([]);
    expect(stillBehind.hasStateChanged).toBe(false);

    const stillKeepingUp: ServerAlertPlan = behindPlan({ behind: [] });
    expect(stillKeepingUp.messages).toEqual([]);
    expect(stillKeepingUp.hasStateChanged).toBe(false);
  });

  test("another probe falling behind while one already is says nothing more: it is the same thing", () => {
    const plan: ServerAlertPlan = behindPlan({
      behind: [
        ...BEHIND_ON_MONITORS,
        {
          id: PROBE_TWO,
          name: "Probe-2",
          since: minutesAgo(1),
          work: ProbeBehindWork.DevicePolls,
        },
      ],
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.GlobalProbesBehind]: told(
          ServerAlertCondition.Failing,
          120,
          120,
        ),
      },
    });

    expect(plan.messages).toEqual([]);
  });

  test("catching up is told on the next look, and falling behind again within the hour of that waits (#13065)", () => {
    expect(
      behindMessages(
        behindPlan({
          behind: [],
          state: {
            ...WORKING_STATE,
            [ServerAlertSubject.GlobalProbesBehind]: told(
              ServerAlertCondition.Failing,
              20,
              20,
            ),
          },
        }),
      ).map((message: ServerAlertMessage): ServerAlertCondition => {
        return message.condition;
      }),
    ).toEqual([ServerAlertCondition.Working]);
    expect(
      behindMessages(
        behindPlan({
          behind: BEHIND_ON_MONITORS,
          state: {
            ...WORKING_STATE,
            [ServerAlertSubject.GlobalProbesBehind]: told(
              ServerAlertCondition.Working,
              20,
              20,
            ),
          },
        }),
      ),
    ).toEqual([]);
    expect(SERVER_ALERT_MIN_INTERVAL_MS).toBe(60 * 60 * 1000);
  });

  test("while no global probe reports, or there is none, nothing is said of probes behind", () => {
    for (const probes of [{ total: 2, reporting: 0 }, null]) {
      const plan: ServerAlertPlan = behindPlan({
        behind: [],
        probes: probes,
        state: {
          ...WORKING_STATE,
          [ServerAlertSubject.GlobalProbesBehind]: told(
            ServerAlertCondition.Failing,
            120,
            120,
          ),
        },
      });

      expect(behindMessages(plan)).toEqual([]);
      expect(plan.state[ServerAlertSubject.GlobalProbesBehind]?.told).toBe(
        ServerAlertCondition.Failing,
      );
    }
  });

  test("probes behind that could not be read say nothing, and change nothing", () => {
    for (const behind of [null, undefined]) {
      const plan: ServerAlertPlan = behindPlan({
        behind: behind,
        state: WORKING_STATE,
      });

      expect(behindMessages(plan)).toEqual([]);
      expect(plan.state[ServerAlertSubject.GlobalProbesBehind]).toBeUndefined();
    }
  });

  test("OneUptime Cloud says nothing of it until its operator chooses", () => {
    const plan: ServerAlertPlan = behindPlan({
      behind: BEHIND_ON_MONITORS,
      settings: getServerAlertSettings({
        smsNumber: null,
        isPushOn: null,
        adminNotificationEmail: "ops@example.test",
        isBillingEnabled: true,
      }),
    });

    expect(plan.messages).toEqual([]);
  });

  test("the state reads back with it, and is kept apart from the probes reporting", () => {
    const state: ServerAlertState = {
      [ServerAlertSubject.GlobalProbes]: told(ServerAlertCondition.Working),
      [ServerAlertSubject.GlobalProbesBehind]: told(
        ServerAlertCondition.Failing,
        3,
        3,
      ),
    };

    expect(ServerAlertsUtil.readState(ServerAlertsUtil.toJSON(state))).toEqual(
      state,
    );
  });

  describe("its words", () => {
    function textOf(
      condition: ServerAlertCondition,
      behind: Array<InstallationHealthProbeBehind>,
      probes: { total: number; reporting: number } = {
        total: 2,
        reporting: 2,
      },
    ): { title: string; body: string } {
      return ServerAlertsUtil.getText({
        message: {
          subject: ServerAlertSubject.GlobalProbesBehind,
          condition: condition,
          channels: [ServerAlertChannel.SMS],
        },
        serverName: "oneuptime.acme.io",
        probes: probes,
        globalProbesBehind: behind,
      });
    }

    test("name the probe, the server and what it is behind on, where to look, and fit in an SMS", () => {
      const monitors: { title: string; body: string } = textOf(
        ServerAlertCondition.Failing,
        BEHIND_ON_MONITORS,
      );

      expect(monitors.title).toBe(
        "Global probe Probe-1 of oneuptime.acme.io is behind",
      );
      expect(monitors.body).toBe(
        "Global probe Probe-1 of oneuptime.acme.io is behind: its monitors are checked less often than set. See OneUptime Health in the Admin Dashboard.",
      );

      const devices: { title: string; body: string } = textOf(
        ServerAlertCondition.Failing,
        [{ ...BEHIND_ON_MONITORS[0]!, work: ProbeBehindWork.DevicePolls }],
      );
      expect(devices.body).toContain(
        "its network devices are polled less often than set",
      );

      const both: { title: string; body: string } = textOf(
        ServerAlertCondition.Failing,
        [
          ...BEHIND_ON_MONITORS,
          { ...BEHIND_ON_MONITORS[0]!, work: ProbeBehindWork.DevicePolls },
        ],
      );
      expect(both.title).toBe(
        "Global probe Probe-1 of oneuptime.acme.io is behind",
      );
      expect(both.body).toContain(
        "its monitors and devices are checked less often than set",
      );

      for (const text of [monitors, devices, both]) {
        expect(text.body.length).toBeLessThanOrEqual(160);
      }
    });

    test("an entry from a reader that names no work is its monitors'", () => {
      expect(
        textOf(ServerAlertCondition.Failing, [
          { id: PROBE_ONE, name: "Probe-1", since: minutesAgo(5) },
        ]).body,
      ).toContain("its monitors are checked less often than set");
    });

    test("several probes behind are named, each once", () => {
      const text: { title: string; body: string } = textOf(
        ServerAlertCondition.Failing,
        [
          ...BEHIND_ON_MONITORS,
          { ...BEHIND_ON_MONITORS[0]!, work: ProbeBehindWork.DevicePolls },
          {
            id: PROBE_TWO,
            name: "Probe-2",
            since: minutesAgo(2),
            work: ProbeBehindWork.DevicePolls,
          },
        ],
      );

      expect(text.title).toBe(
        "2 global probes of oneuptime.acme.io are behind",
      );
      expect(text.body).toContain("are behind: Probe-1, Probe-2.");
      expect(text.body).toContain("OneUptime Health");
    });

    test("keeping up again says so, and how many do not report, since a probe that stopped is not one that caught up", () => {
      expect(textOf(ServerAlertCondition.Working, []).body).toBe(
        "Global probes of oneuptime.acme.io keep up again: none is behind.",
      );
      expect(
        textOf(ServerAlertCondition.Working, [], { total: 3, reporting: 2 })
          .body,
      ).toBe(
        "Global probes of oneuptime.acme.io keep up again: none that reports is behind. 1 of 3 does not report.",
      );
      expect(
        textOf(ServerAlertCondition.Working, [], { total: 3, reporting: 1 })
          .body,
      ).toContain("2 of 3 do not report.");
    });
  });
});

describe("Day 2 cluster outage alerts (#12025)", () => {
  const HEALTHY_SIGNALS: ServerAlertClusterSignals = {
    valkeyPressure: { isFailing: false },
    postgresConnections: {
      isFailing: false,
      activeConnections: 30,
      maxConnections: 100,
      utilizationPercent: 30,
    },
    clickhouseBackpressure: { isFailing: false },
  };

  const CLUSTER_WORKING_STATE: ServerAlertState = {
    ...WORKING_STATE,
    [ServerAlertSubject.ValkeyPressure]: told(ServerAlertCondition.Working),
    [ServerAlertSubject.PostgresConnections]: told(
      ServerAlertCondition.Working,
    ),
    [ServerAlertSubject.ClickhouseBackpressure]: told(
      ServerAlertCondition.Working,
    ),
  };

  test("evaluateValkeyPressure catches wrong policy, >=85% memory, and evicted keys across primary and Queue Valkey", () => {
    expect(ServerAlertsUtil.evaluateValkeyPressure({})).toBe(null);

    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        primary: {
          maxMemoryPolicy: "noeviction",
          usedMemoryInBytes: 50,
          maxMemoryInBytes: 100,
          evictedKeys: 0,
        },
      }),
    ).toEqual({ isFailing: false });

    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        primary: { maxMemoryPolicy: "allkeys-lru", evictedKeys: 0 },
      }),
    ).toMatchObject({
      isFailing: true,
      instance: "Valkey",
      reason: expect.stringContaining("allkeys-lru"),
    });

    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        primary: {
          maxMemoryPolicy: "noeviction",
          usedMemoryInBytes: 50,
          maxMemoryInBytes: 100,
          evictedKeys: 0,
        },
        queue: {
          maxMemoryPolicy: "noeviction",
          usedMemoryInBytes: 94,
          maxMemoryInBytes: 100,
          evictedKeys: 0,
        },
      }),
    ).toMatchObject({
      isFailing: true,
      instance: "Queue Valkey",
      reason: expect.stringContaining("94%"),
    });

    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        primary: {
          maxMemoryPolicy: "noeviction",
          usedMemoryInBytes: 40,
          maxMemoryInBytes: 100,
          evictedKeys: 12,
        },
      }),
    ).toMatchObject({
      isFailing: true,
      instance: "Valkey",
      reason: expect.stringContaining("12"),
    });
  });

  /*
   * OneUptime Health's one rule (HealthThresholds, #12768): failing where
   * the doctor calls Valkey's memory something to fix - 85%, or the line
   * ingest refuses telemetry at on the Valkey holding the queue, when
   * lower - and working again only below the near line, 70%.
   */
  test("evaluateValkeyPressure fails from 85%, or the refusal line, and stands between the lines", () => {
    const valkeyAt: (percent: number) => ServerAlertValkeySnapshot = (
      percent: number,
    ): ServerAlertValkeySnapshot => {
      return {
        maxMemoryPolicy: "noeviction",
        usedMemoryInBytes: percent,
        maxMemoryInBytes: 100,
        evictedKeys: 0,
      };
    };

    expect(
      ServerAlertsUtil.evaluateValkeyPressure({ primary: valkeyAt(85) }),
    ).toMatchObject({ isFailing: true, instance: "Valkey" });
    expect(
      ServerAlertsUtil.evaluateValkeyPressure({ primary: valkeyAt(84) }),
    ).toBe(null);
    expect(
      ServerAlertsUtil.evaluateValkeyPressure({ primary: valkeyAt(70) }),
    ).toBe(null);
    expect(
      ServerAlertsUtil.evaluateValkeyPressure({ primary: valkeyAt(69) }),
    ).toEqual({ isFailing: false });

    // Refusing telemetry from 75%: on the Valkey that holds the queue only.
    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        primary: valkeyAt(76),
        telemetryRefusePercent: 75,
      }),
    ).toMatchObject({ isFailing: true, instance: "Valkey" });
    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        primary: valkeyAt(76),
        queue: valkeyAt(10),
        telemetryRefusePercent: 75,
      }),
    ).toBe(null);
    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        primary: valkeyAt(10),
        queue: valkeyAt(76),
        telemetryRefusePercent: 75,
      }),
    ).toMatchObject({ isFailing: true, instance: "Queue Valkey" });

    // A cause other than memory fails between the lines too.
    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        primary: valkeyAt(75),
        queue: { ...valkeyAt(10), evictedKeys: 3 },
      }),
    ).toMatchObject({ isFailing: true, instance: "Queue Valkey" });
  });

  /*
   * Keys evicted lately, not since Valkey started (ValkeyCounters,
   * #12769): one burst a month ago no longer keeps the alert failing, and
   * it recovers by itself half an hour after the last eviction.
   */
  test("evaluateValkeyPressure fails on keys evicted in the last half hour, and recovers once none are", () => {
    const DAY: number = 24 * 60 * 60;
    const valkeyEvicting: (
      inWindow: number | null,
    ) => ServerAlertValkeySnapshot = (
      inWindow: number | null,
    ): ServerAlertValkeySnapshot => {
      return {
        maxMemoryPolicy: "noeviction",
        usedMemoryInBytes: 40,
        maxMemoryInBytes: 100,
        evictedKeys: 8410,
        uptimeInSeconds: 40 * DAY,
        runId: "run-1",
        counterWindow:
          inWindow === null
            ? null
            : {
                seconds: 30 * 60,
                evictedKeys: inWindow,
                rejectedConnections: 0,
              },
      };
    };

    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        primary: valkeyEvicting(1240),
      }),
    ).toEqual({
      isFailing: true,
      instance: "Valkey",
      reason: "1240 keys were evicted in the last 30 minutes",
    });

    expect(
      ServerAlertsUtil.evaluateValkeyPressure({ primary: valkeyEvicting(0) }),
    ).toEqual({ isFailing: false });

    // No earlier reading, on a Valkey up for days: they cannot be placed.
    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        primary: valkeyEvicting(null),
      }),
    ).toEqual({ isFailing: false });

    // On a Valkey up for less than an hour, they are recent.
    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        queue: {
          ...valkeyEvicting(null),
          evictedKeys: 42,
          uptimeInSeconds: 20 * 60,
        },
      }),
    ).toEqual({
      isFailing: true,
      instance: "Queue Valkey",
      reason: "42 keys were evicted in the last 20 minutes",
    });
  });

  test("evaluatePostgresConnections flags >=90% of max_connections and returns null when unreadable", () => {
    expect(ServerAlertsUtil.evaluatePostgresConnections(null)).toBe(null);
    expect(
      ServerAlertsUtil.evaluatePostgresConnections({
        activeConnections: 10,
        maxConnections: 0,
      }),
    ).toBe(null);

    /*
     * Working again only below the near line, 80% (HealthThresholds,
     * #12768): between the lines what was last told stands.
     */
    expect(
      ServerAlertsUtil.evaluatePostgresConnections({
        activeConnections: 89,
        maxConnections: 100,
      }),
    ).toBe(null);
    expect(
      ServerAlertsUtil.evaluatePostgresConnections({
        activeConnections: 79,
        maxConnections: 100,
      }),
    ).toEqual({
      isFailing: false,
      activeConnections: 79,
      maxConnections: 100,
      utilizationPercent: 79,
    });
    // Judged unrounded, as the doctor and Capacity judge it: 89.6% is not 90%.
    expect(
      ServerAlertsUtil.evaluatePostgresConnections({
        activeConnections: 896,
        maxConnections: 1000,
      }),
    ).toBe(null);

    expect(
      ServerAlertsUtil.evaluatePostgresConnections({
        activeConnections: 92,
        maxConnections: 100,
      }),
    ).toEqual({
      isFailing: true,
      activeConnections: 92,
      maxConnections: 100,
      utilizationPercent: 92,
    });
  });

  test("cluster signals failing at the first look are told once (#12787)", () => {
    const plan: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state: WORKING_STATE,
      settings: EVERYWHERE,
      now: NOW,
      clusterSignals: {
        valkeyPressure: { isFailing: true, instance: "Valkey" },
        postgresConnections: { isFailing: true },
        clickhouseBackpressure: { isFailing: true },
      },
    });

    expect(
      plan.messages.map((message: ServerAlertMessage): ServerAlertSubject => {
        return message.subject;
      }),
    ).toEqual([
      ServerAlertSubject.ValkeyPressure,
      ServerAlertSubject.PostgresConnections,
      ServerAlertSubject.ClickhouseBackpressure,
    ]);
    expect(plan.hasStateChanged).toBe(true);
    expect(plan.state[ServerAlertSubject.ValkeyPressure]?.told).toBe(
      ServerAlertCondition.Working,
    );
    expect(plan.state[ServerAlertSubject.PostgresConnections]?.told).toBe(
      ServerAlertCondition.Working,
    );
    expect(plan.state[ServerAlertSubject.ClickhouseBackpressure]?.told).toBe(
      ServerAlertCondition.Working,
    );
  });

  test("working -> failing transitions alert via Push, SMS, and Admin Notification Email", () => {
    const signals: ServerAlertClusterSignals = {
      valkeyPressure: {
        isFailing: true,
        instance: "Queue Valkey",
        reason: "memory is at 95% of its limit",
      },
      postgresConnections: {
        isFailing: true,
        activeConnections: 92,
        maxConnections: 100,
        utilizationPercent: 92,
      },
      clickhouseBackpressure: { isFailing: true },
    };

    const plan: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state: CLUSTER_WORKING_STATE,
      settings: EVERYWHERE,
      now: NOW,
      clusterSignals: signals,
    });

    expect(plan.messages).toEqual([
      {
        subject: ServerAlertSubject.ValkeyPressure,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
      {
        subject: ServerAlertSubject.PostgresConnections,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
      {
        subject: ServerAlertSubject.ClickhouseBackpressure,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);

    for (const msg of plan.messages) {
      const text: { title: string; body: string } = ServerAlertsUtil.getText({
        message: msg,
        serverName: "oneuptime.acme.io",
        probes: { total: 2, reporting: 2 },
        clusterSignals: signals,
      });

      expect(text.title).toContain("oneuptime.acme.io");
      expect(text.body).toContain("OneUptime Health");
      expect(text.body.length).toBeLessThanOrEqual(200);
    }
  });

  test("failing -> working recovery goes out on the next look, however recently the failing message went, and sends recovery text (#13065)", () => {
    const recentFailing: ServerAlertState = {
      ...WORKING_STATE,
      [ServerAlertSubject.ValkeyPressure]: told(
        ServerAlertCondition.Failing,
        20,
      ),
      [ServerAlertSubject.PostgresConnections]: told(
        ServerAlertCondition.Failing,
        61,
      ),
      [ServerAlertSubject.ClickhouseBackpressure]: told(
        ServerAlertCondition.Failing,
        5,
      ),
    };

    const plan: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state: recentFailing,
      settings: EVERYWHERE,
      now: NOW,
      clusterSignals: HEALTHY_SIGNALS,
    });

    // Each told it is back now: twenty minutes, an hour and five minutes after it was told it stopped.
    expect(
      plan.messages.map((m: ServerAlertMessage): ServerAlertSubject => {
        return m.subject;
      }),
    ).toEqual([
      ServerAlertSubject.ValkeyPressure,
      ServerAlertSubject.PostgresConnections,
      ServerAlertSubject.ClickhouseBackpressure,
    ]);

    const pgRecovery: { title: string; body: string } =
      ServerAlertsUtil.getText({
        message: plan.messages[1]!,
        serverName: "oneuptime.acme.io",
        probes: null,
        clusterSignals: HEALTHY_SIGNALS,
      });
    expect(pgRecovery.title).toContain("healthy again");

    const chRecovery: { title: string; body: string } =
      ServerAlertsUtil.getText({
        message: plan.messages[2]!,
        serverName: "oneuptime.acme.io",
        probes: null,
        clusterSignals: HEALTHY_SIGNALS,
      });
    expect(chRecovery.title).toContain("accepting telemetry inserts again");
  });

  test("null/unread cluster signals say nothing and leave saved state unchanged", () => {
    const state: ServerAlertState = {
      ...CLUSTER_WORKING_STATE,
      [ServerAlertSubject.ValkeyPressure]: told(
        ServerAlertCondition.Failing,
        90,
      ),
    };

    const plan: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state,
      settings: EVERYWHERE,
      now: NOW,
      clusterSignals: {
        valkeyPressure: null,
        postgresConnections: null,
        clickhouseBackpressure: null,
      },
    });

    expect(plan.messages).toEqual([]);
    expect(plan.hasStateChanged).toBe(false);
    expect(ServerAlertsUtil.readState(ServerAlertsUtil.toJSON(state))).toEqual(
      state,
    );
  });
});

describe("master admins' own email, when nothing they chose takes it (#12787)", () => {
  const FALLBACK: ServerAlertSettings = {
    smsNumber: null,
    isPushOn: true,
    adminNotificationEmail: null,
    isMasterAdminsFallbackOn: true,
  };

  test("comes last, after every way master admins chose", () => {
    expect(
      ServerAlertsUtil.getChannels(ServerAlertSubject.GlobalProbes, answer(), {
        ...EVERYWHERE,
        isMasterAdminsFallbackOn: true,
      }),
    ).toEqual([
      ServerAlertChannel.Push,
      ServerAlertChannel.SMS,
      ServerAlertChannel.Email,
      ServerAlertChannel.MasterAdmins,
    ]);
    expect(
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.GlobalProbes,
        answer(),
        FALLBACK,
      ),
    ).toEqual([ServerAlertChannel.Push, ServerAlertChannel.MasterAdmins]);
  });

  test("is never used to say that email stopped, nor while email cannot send", () => {
    expect(
      ServerAlertsUtil.getChannels(ServerAlertSubject.Email, answer(), {
        ...FALLBACK,
        isPushOn: false,
      }),
    ).toEqual([]);
    expect(
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.GlobalProbes,
        answer({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
        FALLBACK,
      ),
    ).toEqual([ServerAlertChannel.Push]);
    expect(
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.GlobalProbes,
        answer({ [ServerSendingChannel.Email]: ServerSendingState.NotSetUp }),
        { ...FALLBACK, isPushOn: false },
      ),
    ).toEqual([]);
  });

  test("is off where master admins have not chosen it", () => {
    for (const isMasterAdminsFallbackOn of [false, undefined]) {
      expect(
        ServerAlertsUtil.getChannels(
          ServerAlertSubject.GlobalProbes,
          answer(),
          {
            ...FALLBACK,
            isPushOn: false,
            isMasterAdminsFallbackOn: isMasterAdminsFallbackOn,
          },
        ),
      ).toEqual([]);
    }
  });

  test("a fresh server with only email working still tells master admins of a Valkey breach", () => {
    const plan: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer({
        [ServerSendingChannel.SMS]: ServerSendingState.NotSetUp,
        [ServerSendingChannel.Call]: ServerSendingState.NotSetUp,
      }),
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.ValkeyPressure]: told(ServerAlertCondition.Working),
      },
      settings: getServerAlertSettings({
        smsNumber: null,
        isPushOn: null,
        adminNotificationEmail: null,
        isBillingEnabled: false,
      }),
      now: NOW,
      clusterSignals: {
        valkeyPressure: { isFailing: true, instance: "Valkey" },
      },
    });

    expect(plan.messages).toEqual([
      {
        subject: ServerAlertSubject.ValkeyPressure,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.Push, ServerAlertChannel.MasterAdmins],
      },
    ]);
  });
});

/*
 * #12788: one set of rules for every outage notification. A thing master
 * admins were told stopped, and that fails still, is told again a day after
 * it was last told, saying for how long since they were first told - in the
 * title, and in the body an SMS carries alone. Never what the first look
 * only noted, and a reminder no channel takes waits an hour, as any message.
 */
describe("a thing that fails still is told again a day on (#12788)", () => {
  const DAY_IN_MINUTES: number = SERVER_ALERT_REMINDER_MS / 60000;
  const EMAIL_FAILING: ServerSendingStatusAnswer = answer({
    [ServerSendingChannel.Email]: ServerSendingState.Failing,
  });

  function failingFor(
    toldMinutesAgo: number,
    data: {
      sinceMinutesAgo?: number | undefined;
      triedMinutesAgo?: number | undefined;
    } = {},
  ): ServerAlertState {
    return {
      ...WORKING_STATE,
      [ServerAlertSubject.Email]: {
        told: ServerAlertCondition.Failing,
        toldAt: minutesAgo(toldMinutesAgo),
        triedAt: minutesAgo(data.triedMinutesAgo ?? toldMinutesAgo),
        ...(data.sinceMinutesAgo === undefined
          ? {}
          : { since: minutesAgo(data.sinceMinutesAgo) }),
      },
    };
  }

  test("not before a day has gone by since it was last told; then once more", () => {
    expect(
      planOf({
        answer: EMAIL_FAILING,
        state: failingFor(DAY_IN_MINUTES - 1, {
          sinceMinutesAgo: DAY_IN_MINUTES - 1,
        }),
      }).messages,
    ).toEqual([]);

    expect(
      planOf({
        answer: EMAIL_FAILING,
        state: failingFor(DAY_IN_MINUTES, {
          sinceMinutesAgo: 2 * DAY_IN_MINUTES,
        }),
      }).messages,
    ).toEqual([
      {
        subject: ServerAlertSubject.Email,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.Push, ServerAlertChannel.SMS],
        isReminder: true,
        since: minutesAgo(2 * DAY_IN_MINUTES),
      },
    ]);
  });

  test("a thing that works again, or works still, is never reminded of", () => {
    expect(
      planOf({
        answer: answer(),
        state: {
          ...WORKING_STATE,
          [ServerAlertSubject.Email]: told(
            ServerAlertCondition.Working,
            3 * DAY_IN_MINUTES,
            3 * DAY_IN_MINUTES,
          ),
        },
      }).messages,
    ).toEqual([]);
  });

  test("what the first look only noted failing is never reminded of", () => {
    expect(
      planOf({
        answer: answer({
          [ServerSendingChannel.SMS]: ServerSendingState.Failing,
        }),
        state: {
          ...WORKING_STATE,
          [ServerAlertSubject.SMS]: told(ServerAlertCondition.Failing),
        },
      }).messages,
    ).toEqual([]);
  });

  test("a reminder no channel took is tried again an hour later, not before", () => {
    expect(
      planOf({
        answer: EMAIL_FAILING,
        state: failingFor(DAY_IN_MINUTES + 30, { triedMinutesAgo: 30 }),
      }).messages,
    ).toEqual([]);
    expect(
      planOf({
        answer: EMAIL_FAILING,
        state: failingFor(DAY_IN_MINUTES + 61, { triedMinutesAgo: 61 }),
      }).messages,
    ).toHaveLength(1);
  });

  test("a state kept before reminders counts from when it was last told", () => {
    const plan: ServerAlertPlan = planOf({
      answer: EMAIL_FAILING,
      state: failingFor(DAY_IN_MINUTES + 120),
    });

    expect(plan.messages[0]?.since).toBe(minutesAgo(DAY_IN_MINUTES + 120));
  });

  test("its words say for how long, in the title and in the body an SMS carries", () => {
    const text: { title: string; body: string } = ServerAlertsUtil.getText({
      message: {
        subject: ServerAlertSubject.Email,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.SMS],
        isReminder: true,
        since: minutesAgo(DAY_IN_MINUTES + 120),
      },
      serverName: "oneuptime.acme.io",
      probes: null,
      now: NOW,
    });

    expect(text).toEqual({
      title:
        "Still, after 26 hours: Email from oneuptime.acme.io stopped working",
      body: "Still, after 26 hours: Email from oneuptime.acme.io stopped working: nobody gets email from it until it is fixed. See why in the Admin Dashboard, under Settings > Emails.",
    });

    // When they were first told is not known: still, without how long.
    expect(
      ServerAlertsUtil.getReminderText({
        text: { title: "T", body: "B" },
        since: null,
        now: NOW,
      }),
    ).toEqual({ title: "Still: T", body: "Still: B" });
  });

  test("when master admins were first told is kept while it fails, and dropped once it works", () => {
    const message: ServerAlertMessage = {
      subject: ServerAlertSubject.Email,
      condition: ServerAlertCondition.Failing,
      channels: [ServerAlertChannel.Push],
    };

    // A thing that stops: from now.
    const stopped: ServerAlertState = ServerAlertsUtil.afterSending({
      state: WORKING_STATE,
      message: message,
      sentThrough: [ServerAlertChannel.Push],
      now: NOW,
    });

    expect(stopped[ServerAlertSubject.Email]).toEqual({
      told: ServerAlertCondition.Failing,
      toldAt: NOW.toISOString(),
      triedAt: NOW.toISOString(),
      since: NOW.toISOString(),
    });

    // A reminder: told now, since as it was.
    const dayOn: Date = new Date(NOW.getTime() + SERVER_ALERT_REMINDER_MS);
    const reminded: ServerAlertState = ServerAlertsUtil.afterSending({
      state: stopped,
      message: { ...message, isReminder: true, since: NOW.toISOString() },
      sentThrough: [ServerAlertChannel.Push],
      now: dayOn,
    });

    expect(reminded[ServerAlertSubject.Email]).toEqual({
      told: ServerAlertCondition.Failing,
      toldAt: dayOn.toISOString(),
      triedAt: dayOn.toISOString(),
      since: NOW.toISOString(),
    });

    // A reminder no channel took: tried, and since kept.
    expect(
      ServerAlertsUtil.afterSending({
        state: stopped,
        message: { ...message, isReminder: true },
        sentThrough: [],
        now: dayOn,
      })[ServerAlertSubject.Email],
    ).toEqual({
      told: ServerAlertCondition.Failing,
      toldAt: NOW.toISOString(),
      triedAt: dayOn.toISOString(),
      since: NOW.toISOString(),
    });

    // Working again: since is dropped.
    expect(
      ServerAlertsUtil.afterSending({
        state: reminded,
        message: { ...message, condition: ServerAlertCondition.Working },
        sentThrough: [ServerAlertChannel.Push],
        now: dayOn,
      })[ServerAlertSubject.Email],
    ).toEqual({
      told: ServerAlertCondition.Working,
      toldAt: dayOn.toISOString(),
      triedAt: dayOn.toISOString(),
    });
  });

  test("since reads back only while it fails, and only as a time", () => {
    expect(
      ServerAlertsUtil.readState({
        email: {
          told: ServerAlertCondition.Failing,
          toldAt: minutesAgo(5),
          triedAt: minutesAgo(5),
          since: minutesAgo(90),
        },
        sms: {
          told: ServerAlertCondition.Working,
          toldAt: minutesAgo(5),
          triedAt: minutesAgo(5),
          since: minutesAgo(90),
        },
        push: {
          told: ServerAlertCondition.Failing,
          toldAt: minutesAgo(5),
          triedAt: minutesAgo(5),
          since: "not a time",
        },
      }),
    ).toEqual({
      [ServerAlertSubject.Email]: {
        told: ServerAlertCondition.Failing,
        toldAt: minutesAgo(5),
        triedAt: minutesAgo(5),
        since: minutesAgo(90),
      },
      [ServerAlertSubject.SMS]: told(ServerAlertCondition.Working, 5, 5),
      [ServerAlertSubject.Push]: told(ServerAlertCondition.Failing, 5, 5),
    });
  });
});

describe("ClickHouse's disk almost full (#12783)", () => {
  const GB: number = 1000 * 1000 * 1000;

  // ClickHouse's disks, each at its share used of 100 GB.
  const disksAt: (
    ...percents: Array<number>
  ) => Array<InstanceCapacityClickhouseDiskReading> = (
    ...percents: Array<number>
  ): Array<InstanceCapacityClickhouseDiskReading> => {
    return percents.map(
      (
        percent: number,
        index: number,
      ): InstanceCapacityClickhouseDiskReading => {
        return {
          host: `chi-oneuptime-0-${index}`,
          diskName: "default",
          usedBytes: percent * GB,
          totalBytes: 100 * GB,
        };
      },
    );
  };

  const signalAt: (
    percent: number,
    settings?: InstanceCapacityClickhouseDiskSettings,
  ) => ServerAlertClickhouseDiskSignal | null = (
    percent: number,
    settings?: InstanceCapacityClickhouseDiskSettings,
  ): ServerAlertClickhouseDiskSignal | null => {
    return ServerAlertsUtil.evaluateClickhouseDisk({
      disks: disksAt(percent),
      settings,
    });
  };

  const DISK_WORKING_STATE: ServerAlertState = {
    ...WORKING_STATE,
    [ServerAlertSubject.ClickhouseDisk]: told(ServerAlertCondition.Working),
  };

  test("fails from 90%, works again below 85%, and says nothing in between", () => {
    expect(signalAt(90)).toEqual({
      isFailing: true,
      host: "chi-oneuptime-0-0",
      diskName: "default",
      percent: 90,
      criticalPercent: 90,
    });
    expect(signalAt(97)?.isFailing).toBe(true);
    expect(signalAt(89.9)).toBe(null);
    expect(signalAt(85)).toBe(null);
    expect(signalAt(84.9)?.isFailing).toBe(false);
    expect(signalAt(20)?.isFailing).toBe(false);
  });

  test("the fullest disk of all is the one told of", () => {
    expect(
      ServerAlertsUtil.evaluateClickhouseDisk({ disks: disksAt(40, 93, 60) }),
    ).toMatchObject({
      isFailing: true,
      host: "chi-oneuptime-0-1",
      percent: 93,
    });
  });

  test("a threshold above 90% on the ClickHouse page moves the line with it", () => {
    const settings: InstanceCapacityClickhouseDiskSettings = {
      isNotificationOn: true,
      nearLimitPercent: 95,
    };

    expect(signalAt(92, settings)).toBe(null);
    expect(signalAt(95, settings)).toMatchObject({
      isFailing: true,
      criticalPercent: 95,
    });
    expect(signalAt(89, settings)?.isFailing).toBe(false);
  });

  test("nothing is said while the notification is off, or the disks could not be read", () => {
    expect(
      signalAt(99, { isNotificationOn: false, nearLimitPercent: 80 }),
    ).toBe(null);
    expect(ServerAlertsUtil.evaluateClickhouseDisk({ disks: null })).toBe(null);
    expect(ServerAlertsUtil.evaluateClickhouseDisk({ disks: [] })).toBe(null);
    expect(
      ServerAlertsUtil.evaluateClickhouseDisk({
        disks: [{ host: "a", diskName: "d", usedBytes: 5, totalBytes: 0 }],
      }),
    ).toBe(null);
  });

  test("almost full is told by push, SMS and the Admin Notification Email; room again once more", () => {
    const failing: ServerAlertClusterSignals = {
      clickhouseDisk: signalAt(93.7)!,
    };
    const plan: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state: DISK_WORKING_STATE,
      settings: EVERYWHERE,
      now: NOW,
      clusterSignals: failing,
    });

    expect(plan.messages).toEqual([
      {
        subject: ServerAlertSubject.ClickhouseDisk,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);

    const text: { title: string; body: string } = ServerAlertsUtil.getText({
      message: plan.messages[0]!,
      serverName: "oneuptime.acme.io",
      probes: null,
      clusterSignals: failing,
    });

    expect(text).toEqual({
      title: "ClickHouse's disk on oneuptime.acme.io is almost full",
      body: "ClickHouse's disk default on chi-oneuptime-0-0 is 93% full. Once it is full, ClickHouse stops saving telemetry. See OneUptime Health in the Admin Dashboard.",
    });
    expect(text.body.length).toBeLessThanOrEqual(200);

    // An hour on, it has room again.
    const working: ServerAlertClusterSignals = {
      clickhouseDisk: signalAt(70)!,
    };
    const later: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.ClickhouseDisk]: told(
          ServerAlertCondition.Failing,
          61,
        ),
      },
      settings: EVERYWHERE,
      now: NOW,
      clusterSignals: working,
    });

    expect(later.messages).toHaveLength(1);
    expect(
      ServerAlertsUtil.getText({
        message: later.messages[0]!,
        serverName: "oneuptime.acme.io",
        probes: null,
        clusterSignals: working,
      }),
    ).toEqual({
      title: "ClickHouse's disk on oneuptime.acme.io has room again",
      body: "ClickHouse's disk default on chi-oneuptime-0-0 is 70% full, no longer almost full.",
    });
  });

  /*
   * Almost full at the first look - the first run after the upgrade that
   * brought it - is told once, as any subject failing then is (#12787).
   */
  test("the first look tells it once, and a disk between the lines changes nothing", () => {
    const first: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state: WORKING_STATE,
      settings: EVERYWHERE,
      now: NOW,
      clusterSignals: { clickhouseDisk: signalAt(95) },
    });

    expect(first.messages).toEqual([
      {
        subject: ServerAlertSubject.ClickhouseDisk,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);
    expect(first.state[ServerAlertSubject.ClickhouseDisk]?.told).toBe(
      ServerAlertCondition.Working,
    );

    const between: ServerAlertPlan = ServerAlertsUtil.plan({
      answer: answer(),
      state: {
        ...WORKING_STATE,
        [ServerAlertSubject.ClickhouseDisk]: told(
          ServerAlertCondition.Failing,
          120,
        ),
      },
      settings: EVERYWHERE,
      now: NOW,
      clusterSignals: { clickhouseDisk: signalAt(87) },
    });

    expect(between.messages).toEqual([]);
    expect(between.hasStateChanged).toBe(false);
  });

  test("the state reads back with it", () => {
    const state: ServerAlertState = {
      ...DISK_WORKING_STATE,
      [ServerAlertSubject.ClickhouseDisk]: told(
        ServerAlertCondition.Failing,
        10,
        10,
      ),
    };

    expect(ServerAlertsUtil.readState(ServerAlertsUtil.toJSON(state))).toEqual(
      state,
    );
  });
});
