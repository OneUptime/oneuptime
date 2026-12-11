import OnCallDutyPolicyExecutionLogTimeline from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import UserOnCallLogTimeline from "../../../Models/DatabaseModels/UserOnCallLogTimeline";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import OnCallDutyPolicyEscalationRuleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyExecutionLogTimelineService from "../../../Server/Services/OnCallDutyPolicyExecutionLogTimelineService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import UserOnCallLogTimelineService, {
  getFeedEventOfStatus,
} from "../../../Server/Services/UserOnCallLogTimelineService";
import UserService from "../../../Server/Services/UserService";
import logger from "../../../Server/Utils/Logger";
import OnCallPolicyRunMessage from "../../../Server/Utils/Workspace/LiveMessages/OnCallPolicyRunMessage";
import URL from "../../../Types/API/URL";
import { Green500, Red500, Yellow500 } from "../../../Types/BrandColors";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import OnCallDutyExecutionLogTimelineStatus from "../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import {
  ON_CALL_PAGE_SENT_STATUS_MESSAGE,
  OnCallPageNotificationEvent,
} from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import UserNotificationStatus from "../../../Types/UserNotification/UserNotificationStatus";
import { mdText } from "../../../Utils/Markdown/FeedMarkdown";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * HOW EACH PAGE REACHED ITS PERSON, IN THE RECORD'S FEED, FROM THE PAGE'S
 * NOTIFICATIONS (#6568).
 *
 * The run's line for a person (OnCallDutyPolicyExecutionLogTimeline) is an
 * entry in the feed of the incident or alert the run pages about; the
 * person's notifications of it - one row of their on-call timeline each
 * (UserOnCallLogTimeline) - say how it reached them. These run the real
 * services against reads and feeds held in memory: the line's entry names
 * the channels its notifications went out by, or the one its person
 * answered from; a notification that goes out after that entry, or could
 * not be sent, is an entry of its own (addNotificationToFeed), asked for
 * by the notification's own hooks.
 */

const PROJECT: ObjectID = new ObjectID("0f800000-0000-4000-8000-0000000000c1");
const POLICY: ObjectID = new ObjectID("0f800000-0000-4000-8000-0000000000c2");
const INCIDENT: ObjectID = new ObjectID("0f800000-0000-4000-8000-0000000000c3");
const ALERT: ObjectID = new ObjectID("0f800000-0000-4000-8000-0000000000c4");
const LINE: ObjectID = new ObjectID("0f800000-0000-4000-8000-0000000000c5");
const RUN: ObjectID = new ObjectID("0f800000-0000-4000-8000-0000000000c6");
const EPISODE: ObjectID = new ObjectID("0f800000-0000-4000-8000-0000000000c7");
const ANA: ObjectID = new ObjectID("0f800000-0000-4000-8000-0000000000a1");

const START: number = Date.parse("2026-11-10T09:00:00.000Z");

const POLICY_MD: string =
  "On-call policy **[Payments](https://oneuptime.test/dashboard/policies/payments)**";
const POLICY_IN_SENTENCE_MD: string =
  "on-call policy **[Payments](https://oneuptime.test/dashboard/policies/payments)**";
const RULE_MD: string = "**First line** (Level 1 of 3)";

type AnyFunction = (...args: Array<unknown>) => Promise<unknown>;

interface Entry {
  record: "incident" | "alert" | "alertEpisode" | "incidentEpisode";
  markdown: string;
  color: Color;
  eventType: string;
}

let entries: Array<Entry>;
let deliveries: Array<UserOnCallLogTimeline>;
let line: OnCallDutyPolicyExecutionLogTimeline;
let deliveryReads: Array<Record<string, unknown>>;

// Ana's line on the run: Level 1 of 3 of policy Payments, for an incident.
function lineOf(
  data: Partial<OnCallDutyPolicyExecutionLogTimeline> & {
    isDirectPage?: boolean;
  },
): OnCallDutyPolicyExecutionLogTimeline {
  const row: OnCallDutyPolicyExecutionLogTimeline =
    new OnCallDutyPolicyExecutionLogTimeline();
  row.id = LINE;
  row.projectId = PROJECT;
  row.onCallDutyPolicyExecutionLogId = RUN;
  row.alertSentToUserId = ANA;
  row.triggeredByIncidentId = INCIDENT;

  if (!data.isDirectPage) {
    row.onCallDutyPolicyId = POLICY;
    row.onCallDutyPolicy = { id: POLICY, name: "Payments" } as never;
    row.onCallDutyPolicyEscalationRule = {
      name: "First line",
      order: 1,
    } as never;
  } else {
    row.onCallDutyPolicyExecutionLog = {
      triggeredByWorkflowName: "Page SRE",
    } as never;
  }

  const rest: Record<string, unknown> = { ...data };
  delete rest["isDirectPage"];
  Object.assign(row, rest);

  return row;
}

// One notification of Ana's page, written `minutes` after it started.
function notificationOf(data: {
  minutes: number;
  status: UserNotificationStatus;
  method: keyof UserOnCallLogTimeline;
  isAcknowledged?: boolean;
  statusMessage?: string;
}): UserOnCallLogTimeline {
  const row: UserOnCallLogTimeline = new UserOnCallLogTimeline();
  row.id = ObjectID.generate();
  row.projectId = PROJECT;
  row.userId = ANA;
  row.onCallDutyPolicyExecutionLogId = RUN;
  row.onCallDutyPolicyExecutionLogTimelineId = LINE;
  row.createdAt = new Date(START + data.minutes * 60_000);
  row.status = data.status;
  (row as unknown as Record<string, unknown>)[data.method] =
    ObjectID.generate();

  if (data.isAcknowledged) {
    row.isAcknowledged = true;
    row.acknowledgedAt = new Date(START + (data.minutes + 1) * 60_000);
  }

  if (data.statusMessage) {
    row.statusMessage = data.statusMessage;
  }

  deliveries.push(row);

  return row;
}

function record(
  kind: Entry["record"],
): (data: {
  feedInfoInMarkdown: string;
  displayColor: Color;
  incidentFeedEventType?: string;
  alertFeedEventType?: string;
  alertEpisodeFeedEventType?: string;
  incidentEpisodeFeedEventType?: string;
}) => Promise<void> {
  return async (data: {
    feedInfoInMarkdown: string;
    displayColor: Color;
    incidentFeedEventType?: string;
    alertFeedEventType?: string;
    alertEpisodeFeedEventType?: string;
    incidentEpisodeFeedEventType?: string;
  }): Promise<void> => {
    entries.push({
      record: kind,
      markdown: data.feedInfoInMarkdown,
      color: data.displayColor,
      eventType: String(
        data.incidentFeedEventType ||
          data.alertFeedEventType ||
          data.alertEpisodeFeedEventType ||
          data.incidentEpisodeFeedEventType,
      ),
    });
  };
}

beforeEach(() => {
  entries = [];
  deliveries = [];
  deliveryReads = [];
  line = lineOf({});

  jest.spyOn(logger, "debug").mockImplementation((() => {
    return undefined;
  }) as never);
  jest.spyOn(logger, "error").mockImplementation((() => {
    return undefined;
  }) as never);

  jest
    .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "findOneById")
    .mockImplementation((async () => {
      return line;
    }) as never);

  jest
    .spyOn(OnCallDutyPolicyService, "getOnCallDutyPolicyLinkInDashboard")
    .mockResolvedValue(
      URL.fromString("https://oneuptime.test/dashboard/policies/payments"),
    );

  jest
    .spyOn(OnCallDutyPolicyEscalationRuleService, "countBy")
    .mockResolvedValue(new PositiveNumber(3));

  jest
    .spyOn(UserService, "getUserMarkdownString")
    .mockResolvedValue(mdText`Ana Lopez`);

  jest
    .spyOn(OnCallDutyPolicyExecutionLogService, "getDirectPagePager")
    .mockResolvedValue({ workflowName: "Page SRE" });

  // The page's notifications, as the database answers the step's read.
  jest.spyOn(UserOnCallLogTimelineService, "findBy").mockImplementation((async (
    data: { query: Record<string, unknown> } & Record<string, unknown>,
  ) => {
    deliveryReads.push(data);

    return deliveries.filter((row: UserOnCallLogTimeline) => {
      return (
        row.onCallDutyPolicyExecutionLogTimelineId?.toString() ===
        String(data.query["onCallDutyPolicyExecutionLogTimelineId"])
      );
    });
  }) as never);

  jest
    .spyOn(IncidentFeedService, "createIncidentFeedItem")
    .mockImplementation(record("incident") as never);
  jest
    .spyOn(AlertFeedService, "createAlertFeedItem")
    .mockImplementation(record("alert") as never);
  jest
    .spyOn(AlertEpisodeFeedService, "createAlertEpisodeFeedItem")
    .mockImplementation(record("alertEpisode") as never);
  jest
    .spyOn(IncidentEpisodeFeedService, "createIncidentEpisodeFeedItem")
    .mockImplementation(record("incidentEpisode") as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function lineEntry(): Promise<void> {
  await OnCallDutyPolicyExecutionLogTimelineService.addToIncidentOrAlertFeed({
    onCallDutyPolicyExecutionLogTimelineId: LINE,
  });
}

async function notificationEntry(
  notification: UserOnCallLogTimeline,
  event: OnCallPageNotificationEvent,
): Promise<void> {
  await OnCallDutyPolicyExecutionLogTimelineService.addNotificationToFeed({
    onCallDutyPolicyExecutionLogTimelineId: LINE,
    userOnCallLogTimelineId: notification.id!,
    event: event,
  });
}

function markdowns(): Array<string> {
  return entries.map((entry: Entry) => {
    return entry.markdown;
  });
}

describe("a page sent names the channels its notifications are going out by", () => {
  beforeEach(() => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
      statusMessage: ON_CALL_PAGE_SENT_STATUS_MESSAGE,
    });
  });

  test("each one on its way or out - sending or sent - and not the one that could not be sent: the page is under way", async () => {
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sent,
      method: "userSmsId",
    });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sending,
      method: "userEmailId",
    });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Error,
      method: "userTelegramId",
      statusMessage: "Telegram is not verified for +15551234567.",
    });

    await lineEntry();

    expect(markdowns()).toEqual([
      `${POLICY_MD} is paging **Ana Lopez** via SMS and email at ${RULE_MD}.`,
    ]);
    expect(entries[0]!.color).toEqual(Green500);
    expect(markdowns()[0]).not.toContain("+1555");
  });

  test("reads only this page's notifications, by the run's index, as OneUptime", async () => {
    await lineEntry();

    expect(deliveryReads).toHaveLength(1);
    expect(deliveryReads[0]!["query"]).toEqual({
      projectId: PROJECT,
      onCallDutyPolicyExecutionLogId: RUN,
      onCallDutyPolicyExecutionLogTimelineId: LINE,
    });
    expect(deliveryReads[0]!["props"]).toEqual({ isRoot: true });
  });

  test("a read of the notifications that fails costs the entry its channels, never the entry", async () => {
    jest
      .spyOn(UserOnCallLogTimelineService, "findBy")
      .mockRejectedValue(new Error("connection reset"));

    await lineEntry();

    expect(markdowns()).toEqual([
      `${POLICY_MD} is paging **Ana Lopez** at ${RULE_MD}.`,
    ]);
  });

  test("goes to an alert's feed for an alert's run, and to an episode's", async () => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
      triggeredByIncidentId: undefined as never,
      triggeredByAlertId: ALERT,
      triggeredByAlertEpisodeId: EPISODE,
    });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sent,
      method: "userPushId",
    });

    await lineEntry();

    expect(
      entries.map((entry: Entry) => {
        return [entry.record, entry.eventType, entry.markdown];
      }),
    ).toEqual([
      [
        "alert",
        "OnCallPolicy",
        `${POLICY_MD} is paging **Ana Lopez** via push notification at ${RULE_MD}.`,
      ],
      [
        "alertEpisode",
        "OnCallNotification",
        `${POLICY_MD} is paging **Ana Lopez** via push notification at ${RULE_MD}.`,
      ],
    ]);
  });

  test("a direct page names them too", async () => {
    line = lineOf({
      isDirectPage: true,
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sent,
      method: "userPushId",
    });

    await lineEntry();

    expect(markdowns()).toEqual([
      "Workflow **Page SRE** is paging **Ana Lopez** via push notification.",
    ]);
  });
});

/*
 * REGRESSION (#13776): a page's entry is written the moment its
 * notifications are handed to their senders, before any provider answers -
 * yet it said "paged Ana Lopez via SMS and email", and when the mail server
 * then refused the email, the next entry, in the same minute, said "could
 * not page Ana Lopez via email". The first now says the page is under way,
 * and the second what became of the email.
 */
describe("REGRESSION #13776: a page whose email cannot be sent as it goes out", () => {
  test("its entry says the page is under way, then the next says the email could not be sent - never that the email reached them", async () => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
      statusMessage: ON_CALL_PAGE_SENT_STATUS_MESSAGE,
    });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sending,
      method: "userSmsId",
    });
    const email: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sending,
      method: "userEmailId",
    });

    // Both are with their senders as Ana's step is marked sent.
    await lineEntry();

    // The mail server refuses the email a second later.
    email.status = UserNotificationStatus.Error;
    email.statusMessage =
      "Could not send email to ana@example.com: 550 mailbox unavailable.";
    await notificationEntry(email, OnCallPageNotificationEvent.Failed);

    expect(markdowns()).toEqual([
      `${POLICY_MD} is paging **Ana Lopez** via SMS and email at ${RULE_MD}.`,
      `${POLICY_MD} could not page **Ana Lopez** via email at ${RULE_MD}.`,
    ]);
    expect(
      entries.map((entry: Entry) => {
        return entry.color;
      }),
    ).toEqual([Green500, Red500]);

    for (const markdown of markdowns()) {
      // Neither says the page reached her, nor why the email failed.
      expect(markdown).not.toContain("paged **Ana Lopez**");
      expect(markdown).not.toContain("ana@example.com");
      expect(markdown).not.toContain("550");
    }
  });

  test("so does a direct page's", async () => {
    line = lineOf({
      isDirectPage: true,
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sending,
      method: "userSmsId",
    });
    const email: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sending,
      method: "userEmailId",
    });

    await lineEntry();

    email.status = UserNotificationStatus.Error;
    await notificationEntry(email, OnCallPageNotificationEvent.Failed);

    expect(markdowns()).toEqual([
      "Workflow **Page SRE** is paging **Ana Lopez** via SMS and email.",
      "Workflow **Page SRE** could not page **Ana Lopez** via email.",
    ]);
  });
});

describe("an answer names the notification it came from", () => {
  test("acknowledged from a phone call - and not with the person's email address", async () => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged,
      statusMessage: "Incident acknowledged by Ana Lopez (ana@example.com)",
    });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sent,
      method: "userEmailId",
    });
    notificationOf({
      minutes: 10,
      status: UserNotificationStatus.Acknowledged,
      method: "userCallId",
      isAcknowledged: true,
    });

    await lineEntry();

    expect(markdowns()).toEqual([
      `**Ana Lopez** acknowledged the page from ${POLICY_IN_SENTENCE_MD} at ${RULE_MD} via phone call.`,
    ]);
    expect(markdowns()[0]).not.toContain("ana@example.com");
  });

  test("acknowledged in the Dashboard or the app: no notification says so, and none is named", async () => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged,
    });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sent,
      method: "userSmsId",
    });

    await lineEntry();

    expect(markdowns()).toEqual([
      `**Ana Lopez** acknowledged the page from ${POLICY_IN_SENTENCE_MD} at ${RULE_MD}.`,
    ]);
  });

  test("escalated from an SMS", async () => {
    line = lineOf({ status: OnCallDutyExecutionLogTimelineStatus.PassedOn });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.PassedOn,
      method: "userSmsId",
    });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sent,
      method: "userEmailId",
    });

    await lineEntry();

    expect(markdowns()).toEqual([
      `**Ana Lopez** escalated the page from ${POLICY_IN_SENTENCE_MD} at ${RULE_MD} via SMS.`,
    ]);
  });
});

describe("a line that reached nobody does not read notifications", () => {
  test.each([
    OnCallDutyExecutionLogTimelineStatus.Skipped,
    OnCallDutyExecutionLogTimelineStatus.Error,
  ])("%s", async (status: OnCallDutyExecutionLogTimelineStatus) => {
    line = lineOf({ status: status });

    await lineEntry();

    expect(entries).toHaveLength(1);
    expect(deliveryReads).toHaveLength(0);
  });

  test("nor does a page sent to nobody", async () => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
      alertSentToUserId: undefined as never,
    });

    await lineEntry();

    expect(deliveryReads).toHaveLength(0);
  });
});

describe("a notification after the page's own entry", () => {
  beforeEach(() => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
      statusMessage: ON_CALL_PAGE_SENT_STATUS_MESSAGE,
    });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sent,
      method: "userSmsId",
    });
    notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sent,
      method: "userEmailId",
    });
  });

  test("a call ten minutes on pages them again, in green", async () => {
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.Sending,
      method: "userCallId",
    });

    await notificationEntry(call, OnCallPageNotificationEvent.SentLater);

    expect(markdowns()).toEqual([
      `${POLICY_MD} is paging **Ana Lopez** again via phone call at ${RULE_MD}.`,
    ]);
    expect(entries[0]!.color).toEqual(Green500);
    expect(entries[0]!.eventType).toBe("OnCallPolicy");
  });

  test("a push repeated by a channel the feed named already is no news", async () => {
    const sms: UserOnCallLogTimeline = notificationOf({
      minutes: 5,
      status: UserNotificationStatus.Sending,
      method: "userSmsId",
    });

    await notificationEntry(sms, OnCallPageNotificationEvent.SentLater);

    expect(entries).toEqual([]);
  });

  test("one sent before the page's own entry is among that entry's channels: no entry of its own", async () => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.Executing,
    });
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sending,
      method: "userCallId",
    });

    await notificationEntry(call, OnCallPageNotificationEvent.SentLater);

    expect(entries).toEqual([]);
  });

  test("one that could not be sent is told of, in red, without its reason", async () => {
    const sms: UserOnCallLogTimeline = deliveries[0]!;
    sms.status = UserNotificationStatus.Error;
    sms.statusMessage = "Could not send SMS to +15551234567: carrier refused.";

    await notificationEntry(sms, OnCallPageNotificationEvent.Failed);

    expect(markdowns()).toEqual([
      `${POLICY_MD} could not page **Ana Lopez** via SMS at ${RULE_MD}.`,
    ]);
    expect(entries[0]!.color).toEqual(Red500);
    expect(markdowns()[0]).not.toContain("+1555");
    expect(markdowns()[0]).not.toContain("carrier");
  });

  test("one that could not be sent before the page's own entry is told of then", async () => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.Executing,
    });
    const telegram: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Error,
      method: "userTelegramId",
    });

    await notificationEntry(telegram, OnCallPageNotificationEvent.Failed);

    expect(markdowns()).toEqual([
      `${POLICY_MD} could not page **Ana Lopez** via Telegram at ${RULE_MD}.`,
    ]);
  });

  test("a channel that fails a second time is told of once", async () => {
    deliveries[0]!.status = UserNotificationStatus.Error;
    const again: UserOnCallLogTimeline = notificationOf({
      minutes: 5,
      status: UserNotificationStatus.Error,
      method: "userSmsId",
    });

    await notificationEntry(again, OnCallPageNotificationEvent.Failed);

    expect(entries).toEqual([]);
  });

  test.each([
    OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged,
    OnCallDutyExecutionLogTimelineStatus.PassedOn,
  ])(
    "a failure that comes back once the page is answered (%s) no longer tells how the page went",
    async (status: OnCallDutyExecutionLogTimelineStatus) => {
      line = lineOf({ status: status });
      const push: UserOnCallLogTimeline = notificationOf({
        minutes: 0,
        status: UserNotificationStatus.Error,
        method: "userPushId",
      });

      await notificationEntry(push, OnCallPageNotificationEvent.Failed);

      expect(entries).toEqual([]);
    },
  );

  test("a call that rang and was not picked up is told of, in yellow, of the person - never how it ended", async () => {
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.NotAnswered,
      method: "userCallId",
      statusMessage:
        "Call ID: CA0123456789abcdef0123456789abcdef. The call was not answered: the line was busy, or the call was declined.",
    });

    await notificationEntry(call, OnCallPageNotificationEvent.NotAnswered);

    expect(markdowns()).toEqual([
      `**Ana Lopez** did not answer the phone call from ${POLICY_IN_SENTENCE_MD} at ${RULE_MD}.`,
    ]);
    expect(entries[0]!.color).toEqual(Yellow500);
    expect(entries[0]!.eventType).toBe("OnCallPolicy");
    expect(markdowns()[0]).not.toContain("busy");
    expect(markdowns()[0]).not.toContain("CA0123");
  });

  /*
   * #6594: a call voicemail answered is not answered, and the feed says so
   * after the sentence, read from the call's line: the person may hear the
   * message. Its line's other words - the call's id - never reach the feed.
   */
  test.each([
    [
      "Call ID: CA0123456789abcdef0123456789abcdef. The call was not answered: it went to voicemail, and a message was left.",
      "It went to voicemail, and a message was left.",
    ],
    [
      "Call ID: CA0123456789abcdef0123456789abcdef. The call was not answered: it went to voicemail, and no message was left.",
      "It went to voicemail, and no message was left.",
    ],
    [
      "Call ID: CA0123456789abcdef0123456789abcdef. The call was not answered: a fax machine picked up.",
      "A fax machine picked up.",
    ],
  ])(
    "a call a machine answered says so after the sentence (%s)",
    async (statusMessage: string, sentence: string) => {
      const call: UserOnCallLogTimeline = notificationOf({
        minutes: 10,
        status: UserNotificationStatus.NotAnswered,
        method: "userCallId",
        statusMessage: statusMessage,
      });

      await notificationEntry(call, OnCallPageNotificationEvent.NotAnswered);

      expect(markdowns()).toEqual([
        `**Ana Lopez** did not answer the phone call from ${POLICY_IN_SENTENCE_MD} at ${RULE_MD}. ${sentence}`,
      ]);
      expect(entries[0]!.color).toEqual(Yellow500);
      expect(markdowns()[0]).not.toContain("CA0123");
      // The step's notifications are read with their lines.
      expect(
        (deliveryReads[0]!["select"] as Record<string, unknown>)[
          "statusMessage"
        ],
      ).toBe(true);
    },
  );

  test("a direct page's call that went to voicemail says so too, from whoever paged", async () => {
    line = lineOf({
      isDirectPage: true,
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    });
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.NotAnswered,
      method: "userCallId",
      statusMessage:
        "Call ID: CA0123456789abcdef0123456789abcdef. The call was not answered: it went to voicemail, and a message was left.",
    });

    await notificationEntry(call, OnCallPageNotificationEvent.NotAnswered);

    expect(markdowns()).toEqual([
      "**Ana Lopez** did not answer the phone call from workflow **Page SRE**. It went to voicemail, and a message was left.",
    ]);
  });

  test("a call that went to voicemail once the page was answered - acknowledged by its SMS - says nothing", async () => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged,
    });
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.NotAnswered,
      method: "userCallId",
      statusMessage:
        "Call ID: CA0123456789abcdef0123456789abcdef. The call was not answered: it went to voicemail, and a message was left.",
    });

    await notificationEntry(call, OnCallPageNotificationEvent.NotAnswered);

    expect(entries).toEqual([]);
  });

  test("a second call that went to voicemail is told of once: the first said the person did not answer", async () => {
    notificationOf({
      minutes: 10,
      status: UserNotificationStatus.NotAnswered,
      method: "userCallId",
      statusMessage:
        "Call ID: CA0123456789abcdef0123456789abcdef. The call was not answered: it rang out.",
    });
    const second: UserOnCallLogTimeline = notificationOf({
      minutes: 20,
      status: UserNotificationStatus.NotAnswered,
      method: "userCallId",
      statusMessage:
        "Call ID: CA0123456789abcdef0123456789abcdef. The call was not answered: it went to voicemail, and a message was left.",
    });

    await notificationEntry(second, OnCallPageNotificationEvent.NotAnswered);

    expect(entries).toEqual([]);
  });

  test("a second call that rings out is told of once: the first said as much", async () => {
    notificationOf({
      minutes: 10,
      status: UserNotificationStatus.NotAnswered,
      method: "userCallId",
    });
    const second: UserOnCallLogTimeline = notificationOf({
      minutes: 20,
      status: UserNotificationStatus.NotAnswered,
      method: "userCallId",
    });

    await notificationEntry(second, OnCallPageNotificationEvent.NotAnswered);

    expect(entries).toEqual([]);
  });

  test("an SMS marked not answered is no news: only a call rings", async () => {
    const sms: UserOnCallLogTimeline = deliveries[0]!;
    sms.status = UserNotificationStatus.NotAnswered;

    await notificationEntry(sms, OnCallPageNotificationEvent.NotAnswered);

    expect(entries).toEqual([]);
  });

  test.each([
    OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged,
    OnCallDutyExecutionLogTimelineStatus.PassedOn,
    OnCallDutyExecutionLogTimelineStatus.Skipped,
  ])(
    "a call that rings out once the page is answered (%s) - acknowledged by its SMS while the phone rang - says nothing",
    async (status: OnCallDutyExecutionLogTimelineStatus) => {
      line = lineOf({ status: status });
      const call: UserOnCallLogTimeline = notificationOf({
        minutes: 0,
        status: UserNotificationStatus.NotAnswered,
        method: "userCallId",
      });

      await notificationEntry(call, OnCallPageNotificationEvent.NotAnswered);

      expect(entries).toEqual([]);
    },
  );

  test("a direct page's call not picked up reads as its answer would: from whoever paged", async () => {
    line = lineOf({
      isDirectPage: true,
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    });
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.NotAnswered,
      method: "userCallId",
    });

    await notificationEntry(call, OnCallPageNotificationEvent.NotAnswered);

    expect(markdowns()).toEqual([
      "**Ana Lopez** did not answer the phone call from workflow **Page SRE**.",
    ]);
    expect(entries[0]!.color).toEqual(Yellow500);
  });

  test("a notification that is not one of this page's is no news of it", async () => {
    const elsewhere: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.Sending,
      method: "userCallId",
    });
    elsewhere.onCallDutyPolicyExecutionLogTimelineId = ObjectID.generate();

    await notificationEntry(elsewhere, OnCallPageNotificationEvent.SentLater);

    expect(entries).toEqual([]);
  });

  test("a page of no record has no feed to tell", async () => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
      triggeredByIncidentId: undefined as never,
    });
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.Sending,
      method: "userCallId",
    });

    await notificationEntry(call, OnCallPageNotificationEvent.SentLater);

    expect(entries).toEqual([]);
  });

  test("a direct page's notification reads as its other entries do", async () => {
    line = lineOf({
      isDirectPage: true,
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    });
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.Sending,
      method: "userCallId",
    });

    await notificationEntry(call, OnCallPageNotificationEvent.SentLater);

    expect(markdowns()).toEqual([
      "Workflow **Page SRE** is paging **Ana Lopez** again via phone call.",
    ]);
  });

  test("an incident episode's run tells the episode's feed", async () => {
    line = lineOf({
      status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
      triggeredByIncidentId: undefined as never,
      triggeredByIncidentEpisodeId: EPISODE,
    });
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.Sending,
      method: "userCallId",
    });

    await notificationEntry(call, OnCallPageNotificationEvent.SentLater);

    expect(
      entries.map((entry: Entry) => {
        return [entry.record, entry.eventType];
      }),
    ).toEqual([["incidentEpisode", "OnCallNotification"]]);
  });

  test("never throws: a feed entry is no reason for a notification not to go out", async () => {
    jest
      .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "findOneById")
      .mockRejectedValue(new Error("connection reset"));

    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.Sending,
      method: "userCallId",
    });

    await expect(
      notificationEntry(call, OnCallPageNotificationEvent.SentLater),
    ).resolves.toBeUndefined();
    expect(entries).toEqual([]);
    expect(logger.error).toHaveBeenCalled();
  });
});

describe("the notification's own hooks ask for its entry", () => {
  let asked: Array<{
    onCallDutyPolicyExecutionLogTimelineId: ObjectID;
    userOnCallLogTimelineId: ObjectID;
    event: OnCallPageNotificationEvent;
  }>;

  beforeEach(() => {
    asked = [];

    jest.spyOn(OnCallPolicyRunMessage, "refresh").mockImplementation(() => {
      return undefined;
    });

    jest
      .spyOn(
        OnCallDutyPolicyExecutionLogTimelineService,
        "addNotificationToFeed",
      )
      .mockImplementation((async (data: {
        onCallDutyPolicyExecutionLogTimelineId: ObjectID;
        userOnCallLogTimelineId: ObjectID;
        event: OnCallPageNotificationEvent;
      }) => {
        asked.push(data);
      }) as never);

    // The rows an update wrote, read back by id.
    jest
      .spyOn(UserOnCallLogTimelineService, "findBy")
      .mockImplementation((async () => {
        return deliveries;
      }) as never);
  });

  function hook(name: string): AnyFunction {
    return (
      UserOnCallLogTimelineService as unknown as Record<string, AnyFunction>
    )[name]!.bind(UserOnCallLogTimelineService) as AnyFunction;
  }

  async function created(row: UserOnCallLogTimeline): Promise<void> {
    await hook("onCreateSuccess")(
      { createBy: { data: row, props: { isRoot: true } }, carryForward: null },
      row,
    );
  }

  async function updated(
    row: UserOnCallLogTimeline,
    status: UserNotificationStatus,
    carryForward: unknown,
  ): Promise<void> {
    await hook("onUpdateSuccess")(
      {
        updateBy: {
          query: { _id: row.id!.toString() },
          data: { status: status },
          props: { isRoot: true },
        },
        carryForward: carryForward,
      },
      [row.id],
    );
  }

  test("written as it goes out: a notification that may be later than its page's entry", async () => {
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.Sending,
      method: "userCallId",
    });

    await created(call);

    expect(asked).toEqual([
      {
        onCallDutyPolicyExecutionLogTimelineId: LINE,
        userOnCallLogTimelineId: call.id!,
        event: OnCallPageNotificationEvent.SentLater,
      },
    ]);
  });

  test("written as not sent - a channel that is not verified: one that could not be sent", async () => {
    const telegram: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Error,
      method: "userTelegramId",
    });

    await created(telegram);

    expect(asked[0]!.event).toBe(OnCallPageNotificationEvent.Failed);
  });

  test("a notification of no page, or by no channel, asks for nothing", async () => {
    const noPage: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sending,
      method: "userSmsId",
    });
    noPage.onCallDutyPolicyExecutionLogTimelineId = undefined as never;

    const noChannel: UserOnCallLogTimeline = new UserOnCallLogTimeline();
    noChannel.id = ObjectID.generate();
    noChannel.onCallDutyPolicyExecutionLogTimelineId = LINE;
    noChannel.status = UserNotificationStatus.Error;

    const skipped: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Skipped,
      method: "userSmsId",
    });

    await created(noPage);
    await created(noChannel);
    await created(skipped);

    expect(asked).toEqual([]);
  });

  test("marked not sent after all: one that could not be sent", async () => {
    const sms: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Error,
      method: "userSmsId",
    });

    await updated(sms, UserNotificationStatus.Error, {
      statusBeforeUpdate: {
        [sms.id!.toString()]: UserNotificationStatus.Sending,
      },
    });

    expect(asked).toEqual([
      {
        onCallDutyPolicyExecutionLogTimelineId: LINE,
        userOnCallLogTimelineId: sms.id!,
        event: OnCallPageNotificationEvent.Failed,
      },
    ]);
  });

  test("marked not sent a second time - a skip, then the error it threw - is told of once", async () => {
    const sms: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Error,
      method: "userSmsId",
    });

    await updated(sms, UserNotificationStatus.Error, {
      statusBeforeUpdate: {
        [sms.id!.toString()]: UserNotificationStatus.Error,
      },
    });

    expect(asked).toEqual([]);
  });

  test("a status not read before the update counts as a change", async () => {
    const sms: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Error,
      method: "userSmsId",
    });

    await updated(sms, UserNotificationStatus.Error, null);

    expect(asked).toHaveLength(1);
  });

  test("marked not answered - a call that rang out, or found the line busy - asks for a call not answered", async () => {
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.NotAnswered,
      method: "userCallId",
    });

    await updated(call, UserNotificationStatus.NotAnswered, {
      statusBeforeUpdate: {
        [call.id!.toString()]: UserNotificationStatus.Sent,
      },
    });

    expect(asked).toEqual([
      {
        onCallDutyPolicyExecutionLogTimelineId: LINE,
        userOnCallLogTimelineId: call.id!,
        event: OnCallPageNotificationEvent.NotAnswered,
      },
    ]);
  });

  test("marked not answered a second time - Twilio retries a callback - is told of once", async () => {
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.NotAnswered,
      method: "userCallId",
    });

    await updated(call, UserNotificationStatus.NotAnswered, {
      statusBeforeUpdate: {
        [call.id!.toString()]: UserNotificationStatus.NotAnswered,
      },
    });

    expect(asked).toEqual([]);
  });

  test("a call that failed before is a change when it is marked not answered, and the other way round", async () => {
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.NotAnswered,
      method: "userCallId",
    });

    await updated(call, UserNotificationStatus.NotAnswered, {
      statusBeforeUpdate: {
        [call.id!.toString()]: UserNotificationStatus.Error,
      },
    });

    call.status = UserNotificationStatus.Error;

    await updated(call, UserNotificationStatus.Error, {
      statusBeforeUpdate: {
        [call.id!.toString()]: UserNotificationStatus.NotAnswered,
      },
    });

    expect(
      asked.map((one: { event: OnCallPageNotificationEvent }) => {
        return one.event;
      }),
    ).toEqual([
      OnCallPageNotificationEvent.NotAnswered,
      OnCallPageNotificationEvent.Failed,
    ]);
  });

  test("a row that reads back as something else - answered between the write and the read - asks for nothing", async () => {
    const call: UserOnCallLogTimeline = notificationOf({
      minutes: 10,
      status: UserNotificationStatus.Acknowledged,
      method: "userCallId",
    });

    await updated(call, UserNotificationStatus.NotAnswered, {
      statusBeforeUpdate: {
        [call.id!.toString()]: UserNotificationStatus.Sent,
      },
    });

    expect(asked).toEqual([]);
  });

  test("marked sent, or acknowledged, asks for nothing: the page's own entries say so", async () => {
    const sms: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sent,
      method: "userSmsId",
    });

    await updated(sms, UserNotificationStatus.Sent, null);
    await updated(sms, UserNotificationStatus.Acknowledged, null);

    expect(asked).toEqual([]);
  });

  test("the status before an update that marks one not sent is read with the update held to those rows", async () => {
    const sms: UserOnCallLogTimeline = notificationOf({
      minutes: 0,
      status: UserNotificationStatus.Sending,
      method: "userSmsId",
    });

    const held: jest.Mock = jest
      .spyOn(UserOnCallLogTimelineService, "findRowsAndHoldUpdateToThem")
      .mockResolvedValue([sms] as never) as unknown as jest.Mock;

    const onUpdate: { carryForward: unknown } = (await hook("onBeforeUpdate")({
      query: { _id: sms.id!.toString() },
      data: { status: UserNotificationStatus.Error },
      props: { isRoot: true },
    })) as { carryForward: unknown };

    expect(held).toHaveBeenCalledTimes(1);
    expect(onUpdate.carryForward).toEqual({
      statusBeforeUpdate: {
        [sms.id!.toString()]: UserNotificationStatus.Sending,
      },
    });

    // So does one that marks a call not answered.
    held.mockClear();

    await hook("onBeforeUpdate")({
      query: { _id: sms.id!.toString() },
      data: { status: UserNotificationStatus.NotAnswered },
      props: { isRoot: true },
    });

    expect(held).toHaveBeenCalledTimes(1);

    // Any other update reads nothing first.
    held.mockClear();

    await hook("onBeforeUpdate")({
      query: { _id: sms.id!.toString() },
      data: { status: UserNotificationStatus.Sent },
      props: { isRoot: true },
    });

    expect(held).not.toHaveBeenCalled();
  });
});

describe("what the feed hears of an update, and how it is drawn", () => {
  test("an update to Error is a notification that could not be sent; to Not Answered, a call not answered", () => {
    expect(getFeedEventOfStatus(UserNotificationStatus.Error)).toBe(
      OnCallPageNotificationEvent.Failed,
    );
    expect(getFeedEventOfStatus(UserNotificationStatus.NotAnswered)).toBe(
      OnCallPageNotificationEvent.NotAnswered,
    );
  });

  test("an update to any other status - or none - tells the feed nothing", () => {
    for (const status of [
      UserNotificationStatus.Sending,
      UserNotificationStatus.Sent,
      UserNotificationStatus.Acknowledged,
      UserNotificationStatus.PassedOn,
      UserNotificationStatus.Skipped,
      undefined,
      null,
      "Something else",
    ]) {
      expect(getFeedEventOfStatus(status)).toBeNull();
    }
  });

  test("one that could not be sent is red; a call not answered is a warning - the page still stands - and one sent later is green", () => {
    expect(
      OnCallDutyPolicyExecutionLogTimelineService.getNotificationColor(
        OnCallPageNotificationEvent.Failed,
      ),
    ).toEqual(Red500);
    expect(
      OnCallDutyPolicyExecutionLogTimelineService.getNotificationColor(
        OnCallPageNotificationEvent.NotAnswered,
      ),
    ).toEqual(Yellow500);
    expect(
      OnCallDutyPolicyExecutionLogTimelineService.getNotificationColor(
        OnCallPageNotificationEvent.SentLater,
      ),
    ).toEqual(Green500);
  });
});
