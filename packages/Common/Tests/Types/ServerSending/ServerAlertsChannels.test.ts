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
import ServerChannelAlerts, {
  ServerAlertExtendedChannel,
} from "../../../Types/ServerSending/ServerChannelAlerts";
import {
  ServerChannelStatus,
  ServerExtendedSendingChannel,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { describe, expect, test } from "@jest/globals";

/*
 * TELLING MASTER ADMINS WHEN THE SERVER'S SMS, CALLS, PUSH, WHATSAPP OR
 * TELEGRAM STOP SENDING (#12938).
 *
 * Each is a subject of the Outage Notifications, as email is: working ->
 * failing is told, at most once an hour, and failing -> working again on
 * the next look (#13065), never through the channel that stopped, with
 * for how long and, for SMS
 * and calls, Twilio's error code and what it means - never Twilio's own
 * words, which can name a recipient, and never a clock time.
 */

const NOW: Date = new Date("2026-12-04T10:00:00.000Z");

const minutesAgo: (minutes: number) => string = (minutes: number): string => {
  return new Date(NOW.getTime() - minutes * 60 * 1000).toISOString();
};

const EVERYWHERE: ServerAlertSettings = {
  smsNumber: "+15550100",
  isPushOn: true,
  adminNotificationEmail: "ops@example.test",
};

// Twilio's words for a refused token, as the server keeps them.
const TWILIO_AUTH_FAILURE: string = "Authenticate (Twilio error 20003)";

function answer(
  states: Partial<Record<ServerSendingChannel, ServerSendingState>> = {},
  failure: { failingSince: string | null; lastFailure: string | null } = {
    failingSince: minutesAgo(20),
    lastFailure: TWILIO_AUTH_FAILURE,
  },
): ServerSendingStatusAnswer {
  return {
    channels: [
      ServerSendingChannel.Email,
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
      ServerSendingChannel.Push,
    ].map((channel: ServerSendingChannel): ServerChannelStatus => {
      const state: ServerSendingState =
        states[channel] || ServerSendingState.Working;

      return {
        channel: channel,
        state: state,
        hasWorked: true,
        lastWorkedAt: minutesAgo(600),
        failingSince:
          state === ServerSendingState.Failing ? failure.failingSince : null,
        lastFailure:
          state === ServerSendingState.Failing ? failure.lastFailure : null,
        setUpProblem: state === ServerSendingState.NotSetUp ? "Not set." : null,
      };
    }),
    globalProbes: { total: 2, reporting: 2 },
  };
}

function extended(
  states: Partial<Record<ServerExtendedSendingChannel, ServerSendingState>>,
): Array<ServerAlertExtendedChannel> {
  return [
    ServerExtendedSendingChannel.WhatsApp,
    ServerExtendedSendingChannel.Telegram,
  ].map((channel: ServerExtendedSendingChannel): ServerAlertExtendedChannel => {
    const state: ServerSendingState =
      states[channel] || ServerSendingState.NotSetUp;

    return {
      channel: channel,
      state: state,
      failingSince:
        state === ServerSendingState.Failing ? minutesAgo(45) : null,
      lastFailure:
        state === ServerSendingState.Failing
          ? "Recipient +15555550123 is not a valid WhatsApp user"
          : null,
    };
  });
}

function told(
  condition: ServerAlertCondition,
  toldMinutesAgo: number | null = null,
): ServerAlertState[ServerAlertSubject] {
  return {
    told: condition,
    toldAt: toldMinutesAgo === null ? null : minutesAgo(toldMinutesAgo),
    triedAt: toldMinutesAgo === null ? null : minutesAgo(toldMinutesAgo),
  };
}

const WORKING: ServerAlertState = {
  [ServerAlertSubject.Email]: told(ServerAlertCondition.Working),
  [ServerAlertSubject.SMS]: told(ServerAlertCondition.Working),
  [ServerAlertSubject.Call]: told(ServerAlertCondition.Working),
  [ServerAlertSubject.Push]: told(ServerAlertCondition.Working),
  [ServerAlertSubject.WhatsApp]: told(ServerAlertCondition.Working),
  [ServerAlertSubject.Telegram]: told(ServerAlertCondition.Working),
  [ServerAlertSubject.GlobalProbes]: told(ServerAlertCondition.Working),
};

/*
 * Each new subject: how the server says it fails, and the channels a
 * message about it may take - every channel master admins chose but its
 * own.
 */
type ChannelCase = {
  subject: ServerAlertSubject;
  failing: {
    answer: ServerSendingStatusAnswer;
    extendedChannels: Array<ServerAlertExtendedChannel>;
  };
  working: {
    answer: ServerSendingStatusAnswer;
    extendedChannels: Array<ServerAlertExtendedChannel>;
  };
  channels: Array<ServerAlertChannel>;
};

const CASES: Array<ChannelCase> = [
  {
    subject: ServerAlertSubject.SMS,
    failing: {
      answer: answer({
        [ServerSendingChannel.SMS]: ServerSendingState.Failing,
      }),
      extendedChannels: extended({}),
    },
    working: { answer: answer(), extendedChannels: extended({}) },
    channels: [ServerAlertChannel.Push, ServerAlertChannel.Email],
  },
  {
    subject: ServerAlertSubject.Call,
    failing: {
      answer: answer({
        [ServerSendingChannel.Call]: ServerSendingState.Failing,
      }),
      extendedChannels: extended({}),
    },
    working: { answer: answer(), extendedChannels: extended({}) },
    channels: [
      ServerAlertChannel.Push,
      ServerAlertChannel.SMS,
      ServerAlertChannel.Email,
    ],
  },
  {
    subject: ServerAlertSubject.Push,
    failing: {
      answer: answer({
        [ServerSendingChannel.Push]: ServerSendingState.Failing,
      }),
      extendedChannels: extended({}),
    },
    working: { answer: answer(), extendedChannels: extended({}) },
    channels: [ServerAlertChannel.SMS, ServerAlertChannel.Email],
  },
  {
    subject: ServerAlertSubject.WhatsApp,
    failing: {
      answer: answer(),
      extendedChannels: extended({
        [ServerExtendedSendingChannel.WhatsApp]: ServerSendingState.Failing,
      }),
    },
    working: {
      answer: answer(),
      extendedChannels: extended({
        [ServerExtendedSendingChannel.WhatsApp]: ServerSendingState.Working,
      }),
    },
    channels: [
      ServerAlertChannel.Push,
      ServerAlertChannel.SMS,
      ServerAlertChannel.Email,
    ],
  },
  {
    subject: ServerAlertSubject.Telegram,
    failing: {
      answer: answer(),
      extendedChannels: extended({
        [ServerExtendedSendingChannel.Telegram]: ServerSendingState.Failing,
      }),
    },
    working: {
      answer: answer(),
      extendedChannels: extended({
        [ServerExtendedSendingChannel.Telegram]: ServerSendingState.Working,
      }),
    },
    channels: [
      ServerAlertChannel.Push,
      ServerAlertChannel.SMS,
      ServerAlertChannel.Email,
    ],
  },
];

function planAt(data: {
  now: Date;
  state: ServerAlertState;
  answer: ServerSendingStatusAnswer;
  extendedChannels: Array<ServerAlertExtendedChannel>;
  settings?: ServerAlertSettings;
}): ServerAlertPlan {
  return ServerAlertsUtil.plan({
    answer: data.answer,
    state: data.state,
    settings: data.settings || EVERYWHERE,
    now: data.now,
    clusterSignals: { extendedChannels: data.extendedChannels },
  });
}

function about(
  plan: ServerAlertPlan,
  subject: ServerAlertSubject,
): Array<ServerAlertMessage> {
  return plan.messages.filter((message: ServerAlertMessage): boolean => {
    return message.subject === subject;
  });
}

describe.each(CASES)(
  "the server's own $subject (#12938)",
  (entry: ChannelCase) => {
    test("working -> failing -> working is told twice, never through itself", () => {
      const state: ServerAlertState = WORKING;

      // Working, as told: nothing to say.
      const quiet: ServerAlertPlan = planAt({
        now: NOW,
        state: state,
        ...entry.working,
      });

      expect(about(quiet, entry.subject)).toEqual([]);

      // It fails: told, by every chosen channel but its own.
      const failing: ServerAlertPlan = planAt({
        now: NOW,
        state: state,
        ...entry.failing,
      });

      expect(about(failing, entry.subject)).toEqual([
        {
          subject: entry.subject,
          condition: ServerAlertCondition.Failing,
          channels: entry.channels,
        },
      ]);

      const afterFailing: ServerAlertState = ServerAlertsUtil.afterSending({
        state: failing.state,
        message: about(failing, entry.subject)[0]!,
        sentThrough: [entry.channels[0]!],
        now: NOW,
      });

      // Still failing five minutes on: nothing more.
      expect(
        about(
          planAt({
            now: new Date(NOW.getTime() + 5 * 60 * 1000),
            state: afterFailing,
            ...entry.failing,
          }),
          entry.subject,
        ),
      ).toEqual([]);

      // Working again twenty minutes on: told on that look (#13065).
      const working: ServerAlertPlan = planAt({
        now: new Date(NOW.getTime() + 20 * 60 * 1000),
        state: afterFailing,
        ...entry.working,
      });

      expect(about(working, entry.subject)).toEqual([
        {
          subject: entry.subject,
          condition: ServerAlertCondition.Working,
          channels: entry.channels,
        },
      ]);

      const afterWorking: ServerAlertState = ServerAlertsUtil.afterSending({
        state: working.state,
        message: about(working, entry.subject)[0]!,
        sentThrough: [entry.channels[0]!],
        now: new Date(NOW.getTime() + 20 * 60 * 1000),
      });

      // Failing again within the hour of that: it waits for the hour.
      expect(
        about(
          planAt({
            now: new Date(NOW.getTime() + 30 * 60 * 1000),
            state: afterWorking,
            ...entry.failing,
          }),
          entry.subject,
        ),
      ).toEqual([]);
      expect(
        about(
          planAt({
            now: new Date(
              NOW.getTime() + 20 * 60 * 1000 + SERVER_ALERT_MIN_INTERVAL_MS,
            ),
            state: afterWorking,
            ...entry.failing,
          }),
          entry.subject,
        ),
      ).toHaveLength(1);
    });

    test("its words say for how long, where to look, and never the provider's words", () => {
      const text: { title: string; body: string } = ServerAlertsUtil.getText({
        message: {
          subject: entry.subject,
          condition: ServerAlertCondition.Failing,
          channels: entry.channels,
        },
        serverName: "oneuptime.acme.io",
        probes: entry.failing.answer.globalProbes,
        clusterSignals: { extendedChannels: entry.failing.extendedChannels },
        answer: entry.failing.answer,
        now: NOW,
      });

      expect(text.title).toContain("oneuptime.acme.io");
      expect(text.title).toContain("stopped working");
      expect(text.body).toMatch(/for (20|45) minutes/);
      expect(text.body).toContain("Admin Dashboard");
      // No clock time, and none of what the provider said.
      expect(text.body).not.toMatch(/\d{2}:\d{2}/);
      expect(text.body).not.toContain("Authenticate");
      expect(text.body).not.toContain("+15555550123");

      const again: { title: string; body: string } = ServerAlertsUtil.getText({
        message: {
          subject: entry.subject,
          condition: ServerAlertCondition.Working,
          channels: entry.channels,
        },
        serverName: "oneuptime.acme.io",
        probes: entry.working.answer.globalProbes,
        clusterSignals: { extendedChannels: entry.working.extendedChannels },
        answer: entry.working.answer,
        now: NOW,
      });

      expect(again.title).toMatch(/works? again/);
    });
  },
);

describe("SMS and calls say Twilio's code and what it means", () => {
  test("a refused auth token: Twilio error 20003 and its meaning, never Twilio's words", () => {
    const text: { title: string; body: string } = ServerAlertsUtil.getText({
      message: {
        subject: ServerAlertSubject.SMS,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.Push],
      },
      serverName: "oneuptime.acme.io",
      probes: null,
      answer: answer({
        [ServerSendingChannel.SMS]: ServerSendingState.Failing,
      }),
      now: NOW,
    });

    expect(text).toEqual({
      title: "SMS from oneuptime.acme.io stopped working",
      body: "SMS from oneuptime.acme.io has been failing for 20 minutes, so on-call pages by SMS do not reach anyone. Twilio error 20003: Twilio did not accept the account's credentials. See why in the Admin Dashboard, under Settings > Call and SMS.",
    });
  });

  test("a code OneUptime has no words for is named alone, and a failure with no code names none", () => {
    expect(
      ServerChannelAlerts.getTwilioCodeWords(
        "'From' +15555550199 is not a Twilio phone number (Twilio error 21659)",
      ),
    ).toBe("Twilio error 21659.");
    expect(
      ServerChannelAlerts.getTwilioCodeWords("connect ECONNREFUSED 10.0.0.1"),
    ).toBeNull();
    expect(ServerChannelAlerts.getTwilioCodeWords(null)).toBeNull();
  });

  test("a failure with no time kept says it fails, not for how long", () => {
    const text: { title: string; body: string } = ServerAlertsUtil.getText({
      message: {
        subject: ServerAlertSubject.Call,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.Push],
      },
      serverName: "oneuptime.acme.io",
      probes: null,
      answer: answer(
        { [ServerSendingChannel.Call]: ServerSendingState.Failing },
        { failingSince: null, lastFailure: null },
      ),
      now: NOW,
    });

    expect(text.body).toBe(
      "Phone calls from oneuptime.acme.io are failing, so on-call pages by phone call do not reach anyone. See why in the Admin Dashboard, under Settings > Call and SMS.",
    );
  });
});

describe("what is not a change", () => {
  test.each([
    ["not set up", ServerSendingState.NotSetUp],
    ["not tried since its settings changed", ServerSendingState.Untested],
  ])(
    "SMS %s says nothing, and what was told stands",
    (_name: string, state: ServerSendingState) => {
      const plan: ServerAlertPlan = planAt({
        now: NOW,
        state: WORKING,
        answer: answer({ [ServerSendingChannel.SMS]: state }),
        extendedChannels: extended({
          [ServerExtendedSendingChannel.WhatsApp]: ServerSendingState.Working,
          [ServerExtendedSendingChannel.Telegram]: ServerSendingState.Working,
        }),
      });

      expect(about(plan, ServerAlertSubject.SMS)).toEqual([]);
      expect(plan.state[ServerAlertSubject.SMS]).toEqual(
        WORKING[ServerAlertSubject.SMS],
      );
    },
  );

  test("WhatsApp and Telegram not read say nothing of them", () => {
    expect(
      ServerAlertsUtil.getCondition(
        ServerAlertSubject.WhatsApp,
        answer(),
        null,
        null,
        null,
      ),
    ).toBeNull();
    expect(
      ServerAlertsUtil.getCondition(
        ServerAlertSubject.Telegram,
        answer(),
        null,
        null,
        { extendedChannels: null },
      ),
    ).toBeNull();
  });

  test("the stored state of the subjects before them reads back as it was", () => {
    const before: ServerAlertState = {
      [ServerAlertSubject.Email]: told(ServerAlertCondition.Failing, 30),
      [ServerAlertSubject.GlobalProbes]: told(ServerAlertCondition.Working, 90),
    };

    expect(ServerAlertsUtil.readState(ServerAlertsUtil.toJSON(before))).toEqual(
      before,
    );
  });
});

describe("with the push relay unreachable", () => {
  const PUSH_FAILING: ServerSendingStatusAnswer = answer({
    [ServerSendingChannel.Push]: ServerSendingState.Failing,
  });

  test("push failing goes by SMS when a number is set, never by push", () => {
    expect(
      ServerAlertsUtil.getChannels(ServerAlertSubject.Push, PUSH_FAILING, {
        smsNumber: "+15550100",
        isPushOn: true,
        adminNotificationEmail: null,
      }),
    ).toEqual([ServerAlertChannel.SMS]);
  });

  test("else by the Admin Notification Email", () => {
    expect(
      ServerAlertsUtil.getChannels(ServerAlertSubject.Push, PUSH_FAILING, {
        smsNumber: null,
        isPushOn: true,
        adminNotificationEmail: "ops@example.test",
      }),
    ).toEqual([ServerAlertChannel.Email]);
  });

  test("and SMS failing is never sent by SMS", () => {
    expect(
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.SMS,
        answer({ [ServerSendingChannel.SMS]: ServerSendingState.Failing }),
        EVERYWHERE,
      ),
    ).not.toContain(ServerAlertChannel.SMS);
  });
});
