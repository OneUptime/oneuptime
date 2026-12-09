import CustomChannelAlerts, {
  ServerAlertCustomChannelsSignal,
} from "../../../Types/CustomNotificationChannel/CustomChannelAlerts";
import CustomChannelHealthUtil, {
  CustomChannelFailure,
  CustomChannelHealthEntry,
  CustomChannelHealthFact,
} from "../../../Types/CustomNotificationChannel/CustomChannelHealth";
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
import { describe, expect, test } from "@jest/globals";

/*
 * MASTER ADMINS ARE TOLD WHEN A CUSTOM CHANNEL STOPS DELIVERING PAGES
 * (#12943).
 *
 * A custom channel is often how a page reaches a phone at all, and its
 * failures went to the server's log alone. Now it is one of the Outage
 * Notifications' subjects:
 *
 *   - failing while a channel that is on fails, working again once none
 *     does and one has delivered; nothing to say while no channel is on,
 *     or none has delivered or failed, so what was told stands;
 *   - told by the rules of every subject: only a change, the first look
 *     only noted, at most once an hour but for the all-clear, on the next
 *     look (#13065), through push, SMS and the Admin Notification Email;
 *   - in words that name the channel and why ("HTTP 503"), never its URL.
 */

const MINUTE: number = 60 * 1000;

const NOW: Date = new Date("2026-12-04T09:00:00.000Z");

const EMPTY: CustomChannelHealthEntry = CustomChannelHealthUtil.readEntry(null);

const channel: (data: {
  name: string;
  pagesEveryone?: boolean;
  failure?: CustomChannelFailure;
  statusCode?: number;
  delivered?: boolean;
}) => CustomChannelHealthFact = (data: {
  name: string;
  pagesEveryone?: boolean;
  failure?: CustomChannelFailure;
  statusCode?: number;
  delivered?: boolean;
}): CustomChannelHealthFact => {
  let entry: CustomChannelHealthEntry = EMPTY;

  if (data.delivered) {
    entry = CustomChannelHealthUtil.withOutcome(
      entry,
      { isDelivered: true },
      NOW,
    );
  }

  if (data.failure) {
    entry = CustomChannelHealthUtil.withOutcome(
      entry,
      {
        isDelivered: false,
        failure: data.failure,
        statusCode: data.statusCode,
        attempts: 3,
      },
      NOW,
    );
  }

  return CustomChannelHealthUtil.getFact({
    id: data.name,
    name: data.name,
    pagesEveryone: data.pagesEveryone !== false,
    deliveryHealth: CustomChannelHealthUtil.toJSON(entry),
  });
};

const signal: (
  ...channels: Array<CustomChannelHealthFact>
) => ServerAlertCustomChannelsSignal = (
  ...channels: Array<CustomChannelHealthFact>
): ServerAlertCustomChannelsSignal => {
  return { channels: channels };
};

function answer(): ServerSendingStatusAnswer {
  return {
    channels: [
      ServerSendingChannel.Email,
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
      ServerSendingChannel.Push,
    ].map((sendingChannel: ServerSendingChannel): ServerChannelStatus => {
      return {
        channel: sendingChannel,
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

describe("where the custom channels stand", () => {
  test("failing while a channel that is on fails, whatever the others do", () => {
    expect(
      CustomChannelAlerts.isFailing(
        signal(
          channel({ name: "Pager", delivered: true }),
          channel({
            name: "CorpoApp",
            failure: CustomChannelFailure.HttpStatus,
            statusCode: 503,
          }),
        ),
      ),
    ).toBe(true);
  });

  test("working once none fails and one has delivered", () => {
    expect(
      CustomChannelAlerts.isFailing(
        signal(
          channel({ name: "Pager", delivered: true }),
          channel({ name: "New" }),
        ),
      ),
    ).toBe(false);
  });

  test("nothing to say with no channel on, none tried, or the channels not read", () => {
    expect(CustomChannelAlerts.isFailing(signal())).toBeNull();
    expect(
      CustomChannelAlerts.isFailing(signal(channel({ name: "New" }))),
    ).toBeNull();
    expect(CustomChannelAlerts.isFailing(null)).toBeNull();
    expect(CustomChannelAlerts.isFailing(undefined)).toBeNull();
  });
});

describe("the words", () => {
  test("one channel: its name, why, and that it pages everyone - never its URL", () => {
    const text: { title: string; body: string } = CustomChannelAlerts.getText({
      isFailing: true,
      server: "oneuptime.acme.io",
      signal: signal(
        channel({
          name: "CorpoApp",
          failure: CustomChannelFailure.HttpStatus,
          statusCode: 503,
        }),
      ),
    });

    expect(text).toEqual({
      title:
        "Custom channel CorpoApp of oneuptime.acme.io stopped delivering pages",
      body: "Custom channel CorpoApp of oneuptime.acme.io stopped delivering pages (HTTP 503). It pages everyone, so on-call pages may not reach people. See it in the Admin Dashboard, under Settings > Custom Channels.",
    });
  });

  test("one channel people add themselves: pages through it do not arrive", () => {
    expect(
      CustomChannelAlerts.getText({
        isFailing: true,
        server: "oneuptime.acme.io",
        signal: signal(
          channel({
            name: "Pager",
            pagesEveryone: false,
            failure: CustomChannelFailure.Timeout,
          }),
        ),
      }).body,
    ).toBe(
      "Custom channel Pager of oneuptime.acme.io stopped delivering pages (no answer in time). Pages through it do not arrive. See it in the Admin Dashboard, under Settings > Custom Channels.",
    );
  });

  test("several channels: the first two by name, the rest counted", () => {
    const text: { title: string; body: string } = CustomChannelAlerts.getText({
      isFailing: true,
      server: "oneuptime.acme.io",
      signal: signal(
        channel({
          name: "Opt-in",
          pagesEveryone: false,
          failure: CustomChannelFailure.ConnectionRefused,
        }),
        channel({
          name: "CorpoApp",
          failure: CustomChannelFailure.HttpStatus,
          statusCode: 503,
        }),
        channel({
          name: "Gateway",
          pagesEveryone: false,
          failure: CustomChannelFailure.Certificate,
        }),
      ),
    });

    expect(text.title).toBe(
      "3 custom channels of oneuptime.acme.io stopped delivering pages",
    );
    expect(text.body).toBe(
      "3 custom channels of oneuptime.acme.io stopped delivering pages: CorpoApp (HTTP 503), Opt-in (connection refused) and 1 more. See them in the Admin Dashboard, under Settings > Custom Channels.",
    );
  });

  test("working again", () => {
    expect(
      CustomChannelAlerts.getText({
        isFailing: false,
        server: "oneuptime.acme.io",
        signal: signal(channel({ name: "CorpoApp", delivered: true })),
      }),
    ).toEqual({
      title: "Custom channels of oneuptime.acme.io deliver pages again",
      body: "Custom channels of oneuptime.acme.io deliver pages again: none is failing.",
    });
  });
});

describe("as an Outage Notifications subject", () => {
  const failing: ServerAlertCustomChannelsSignal = signal(
    channel({
      name: "CorpoApp",
      failure: CustomChannelFailure.HttpStatus,
      statusCode: 503,
    }),
  );

  const working: ServerAlertCustomChannelsSignal = signal(
    channel({ name: "CorpoApp", delivered: true }),
  );

  const plan: (data: {
    state: ServerAlertState;
    customChannels: ServerAlertCustomChannelsSignal | null;
    now: Date;
  }) => ServerAlertPlan = (data: {
    state: ServerAlertState;
    customChannels: ServerAlertCustomChannelsSignal | null;
    now: Date;
  }): ServerAlertPlan => {
    return ServerAlertsUtil.plan({
      answer: answer(),
      state: data.state,
      settings: EVERYWHERE,
      now: data.now,
      clusterSignals: { customChannels: data.customChannels },
    });
  };

  test("the first look tells a channel failing already once, and only notes one that works (#12787)", () => {
    const first: ServerAlertPlan = plan({
      state: {},
      customChannels: failing,
      now: NOW,
    });

    expect(
      first.messages.filter((message: ServerAlertMessage): boolean => {
        return message.subject === ServerAlertSubject.CustomChannels;
      }),
    ).toEqual([
      {
        subject: ServerAlertSubject.CustomChannels,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);
    expect(first.hasStateChanged).toBe(true);
    expect(first.state[ServerAlertSubject.CustomChannels]?.told).toBe(
      ServerAlertCondition.Working,
    );

    const noted: ServerAlertPlan = plan({
      state: {},
      customChannels: working,
      now: NOW,
    });

    expect(
      noted.messages.filter((message: ServerAlertMessage): boolean => {
        return message.subject === ServerAlertSubject.CustomChannels;
      }),
    ).toEqual([]);
    expect(noted.state[ServerAlertSubject.CustomChannels]?.told).toBe(
      ServerAlertCondition.Working,
    );
  });

  test("a channel that stops delivering is told through push, SMS and the Admin Notification Email, and once more when it delivers again", () => {
    const noted: ServerAlertState = plan({
      state: {},
      customChannels: working,
      now: NOW,
    }).state;

    const broke: ServerAlertPlan = plan({
      state: noted,
      customChannels: failing,
      now: new Date(NOW.getTime() + 5 * MINUTE),
    });

    expect(broke.messages).toEqual([
      {
        subject: ServerAlertSubject.CustomChannels,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);

    expect(
      ServerAlertsUtil.getText({
        message: broke.messages[0]!,
        serverName: "oneuptime.acme.io",
        probes: null,
        clusterSignals: { customChannels: failing },
      }).title,
    ).toBe(
      "Custom channel CorpoApp of oneuptime.acme.io stopped delivering pages",
    );

    const told: ServerAlertState = ServerAlertsUtil.afterSending({
      state: broke.state,
      message: broke.messages[0]!,
      sentThrough: [ServerAlertChannel.Push],
      now: new Date(NOW.getTime() + 5 * MINUTE),
    });

    // Still failing: nothing more is said.
    expect(
      plan({
        state: told,
        customChannels: failing,
        now: new Date(NOW.getTime() + 2 * SERVER_ALERT_MIN_INTERVAL_MS),
      }).messages,
    ).toEqual([]);

    // Delivered again within the hour: said on that look (#13065).
    expect(
      plan({
        state: told,
        customChannels: working,
        now: new Date(NOW.getTime() + 10 * MINUTE),
      }).messages[0],
    ).toMatchObject({
      subject: ServerAlertSubject.CustomChannels,
      condition: ServerAlertCondition.Working,
    });

    expect(
      plan({
        state: told,
        customChannels: working,
        now: new Date(
          NOW.getTime() + 5 * MINUTE + SERVER_ALERT_MIN_INTERVAL_MS,
        ),
      }).messages[0],
    ).toMatchObject({
      subject: ServerAlertSubject.CustomChannels,
      condition: ServerAlertCondition.Working,
    });
  });

  test("channels not read, or none on, change nothing told", () => {
    // Every other subject already noted, so only custom channels could move.
    const noted: ServerAlertState = plan({
      state: {},
      customChannels: null,
      now: NOW,
    }).state;

    const told: ServerAlertState = {
      ...noted,
      [ServerAlertSubject.CustomChannels]: {
        told: ServerAlertCondition.Failing,
        toldAt: NOW.toISOString(),
        triedAt: NOW.toISOString(),
      },
    };

    for (const customChannels of [null, signal()]) {
      const next: ServerAlertPlan = plan({
        state: told,
        customChannels: customChannels,
        now: new Date(NOW.getTime() + 2 * SERVER_ALERT_MIN_INTERVAL_MS),
      });

      expect(next.messages).toEqual([]);
      expect(next.hasStateChanged).toBe(false);
      expect(next.state[ServerAlertSubject.CustomChannels]).toEqual(
        told[ServerAlertSubject.CustomChannels],
      );
    }
  });

  test("what was told is kept, and read back", () => {
    const first: ServerAlertPlan = plan({
      state: {},
      customChannels: failing,
      now: NOW,
    });
    const state: ServerAlertState = ServerAlertsUtil.afterSending({
      state: first.state,
      message: first.messages.find((message: ServerAlertMessage): boolean => {
        return message.subject === ServerAlertSubject.CustomChannels;
      })!,
      sentThrough: [ServerAlertChannel.Push],
      now: NOW,
    });

    expect(
      ServerAlertsUtil.readState(
        JSON.parse(JSON.stringify(ServerAlertsUtil.toJSON(state))),
      )[ServerAlertSubject.CustomChannels],
    ).toEqual({
      told: ServerAlertCondition.Failing,
      toldAt: NOW.toISOString(),
      triedAt: NOW.toISOString(),
      // When master admins were first told, for its reminders (#12788).
      since: NOW.toISOString(),
    });
  });
});
