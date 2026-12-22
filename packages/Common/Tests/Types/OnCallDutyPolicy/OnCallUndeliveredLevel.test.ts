import { describe, expect, test } from "@jest/globals";
import OnCallDutyExecutionLogTimelineStatus from "../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import {
  OnCallLogLineCode,
  readOnCallLogLine,
} from "../../../Types/OnCallDutyPolicy/OnCallLogLine";
import { getStuckNotificationStatusMessage } from "../../../Types/OnCallDutyPolicy/OnCallSentLine";
import {
  isOnCallLevelNotDelivered,
  isOnCallLevelNotDeliveredMessage,
  isOnCallNotificationNotDelivered,
  isOnCallPageNotDelivered,
  ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE,
  OnCallLevelNotification,
  OnCallLevelPage,
} from "../../../Types/OnCallDutyPolicy/OnCallUndeliveredLevel";
import UserNotificationExecutionStatus from "../../../Types/UserNotification/UserNotificationExecutionStatus";
import UserNotificationStatus from "../../../Types/UserNotification/UserNotificationStatus";

/*
 * WHETHER NO PAGE OF A LEVEL CAN REACH ANYBODY ANY MORE (#12945).
 *
 * A level moves on before its wait only on what is certain: every person
 * it paged has a page that sent all it was going to, nobody answered, and
 * every notification of theirs ended undelivered - with at least one of
 * them - and the level reached somebody as it paged. Anything that may
 * still reach somebody holds the level to its wait, as it always did.
 * Unless a test says otherwise, each person's line on the run's timeline
 * says their page went out (Notification Sent).
 */

const UNDELIVERED: OnCallLevelNotification = {
  status: UserNotificationStatus.Error,
  statusMessage: "Twilio error 30003: Unreachable destination handset.",
};

function page(
  notifications: Array<OnCallLevelNotification>,
  status: UserNotificationExecutionStatus = UserNotificationExecutionStatus.Completed,
  lineStatus: OnCallDutyExecutionLogTimelineStatus | null = OnCallDutyExecutionLogTimelineStatus.NotificationSent,
): OnCallLevelPage {
  return {
    status: status,
    lineStatus: lineStatus,
    notifications: notifications,
  };
}

describe("a notification not delivered", () => {
  test("an Error a provider, a carrier or the send wrote", () => {
    expect(isOnCallNotificationNotDelivered(UNDELIVERED)).toBe(true);
    expect(
      isOnCallNotificationNotDelivered({
        status: UserNotificationStatus.Error,
      }),
    ).toBe(true);
  });

  test("never the stuck check's verdict: a send that finishes late writes over it", () => {
    expect(
      isOnCallNotificationNotDelivered({
        status: UserNotificationStatus.Error,
        statusMessage: getStuckNotificationStatusMessage(10),
      }),
    ).toBe(false);
  });

  test("nothing else: sent, sending, not answered, acknowledged, escalated from, skipped", () => {
    for (const status of [
      UserNotificationStatus.Sent,
      UserNotificationStatus.Sending,
      UserNotificationStatus.NotAnswered,
      UserNotificationStatus.Acknowledged,
      UserNotificationStatus.PassedOn,
      UserNotificationStatus.Skipped,
    ]) {
      expect(isOnCallNotificationNotDelivered({ status: status })).toBe(false);
    }
  });
});

describe("a level none of whose pages was delivered", () => {
  test("its only page, one SMS reported undelivered", () => {
    expect(isOnCallLevelNotDelivered([page([UNDELIVERED])])).toBe(true);
  });

  test("every person's every notification undelivered, their pages done or ended in Error", () => {
    expect(
      isOnCallLevelNotDelivered([
        page([UNDELIVERED, { status: UserNotificationStatus.Error }]),
        page([UNDELIVERED], UserNotificationExecutionStatus.Error),
      ]),
    ).toBe(true);
  });

  test("a notification that never went out counts neither way", () => {
    expect(
      isOnCallLevelNotDelivered([
        page([{ status: UserNotificationStatus.Skipped }, UNDELIVERED]),
      ]),
    ).toBe(true);
    expect(
      isOnCallLevelNotDelivered([
        page([{ status: UserNotificationStatus.Skipped }]),
      ]),
    ).toBe(false);
  });

  test("a person whose page sent nothing at all does not hold the level, nor does it move it", () => {
    expect(isOnCallLevelNotDelivered([page([]), page([UNDELIVERED])])).toBe(
      true,
    );
    expect(isOnCallLevelNotDelivered([page([])])).toBe(false);
  });

  test("no page to read: the level waits", () => {
    expect(isOnCallLevelNotDelivered([])).toBe(false);
  });
});

describe("a person's page that can reach them no more", () => {
  test("it sent all it was going to, and every notification of it ended undelivered", () => {
    expect(isOnCallPageNotDelivered(page([UNDELIVERED]))).toBe(true);
    expect(
      isOnCallPageNotDelivered(
        page([UNDELIVERED], UserNotificationExecutionStatus.Error),
      ),
    ).toBe(true);
  });

  test("one that sent nothing at all can reach nobody either", () => {
    expect(isOnCallPageNotDelivered(page([]))).toBe(true);
    expect(
      isOnCallPageNotDelivered(
        page([{ status: UserNotificationStatus.Skipped }]),
      ),
    ).toBe(true);
  });

  test("not one answered, with rules still to send, or with a notification that may have arrived", () => {
    expect(
      isOnCallPageNotDelivered({
        status: UserNotificationExecutionStatus.Completed,
        acknowledgedAt: "2026-10-16T03:01:00.000Z",
        notifications: [UNDELIVERED],
      }),
    ).toBe(false);
    expect(
      isOnCallPageNotDelivered(
        page([UNDELIVERED], UserNotificationExecutionStatus.Executing),
      ),
    ).toBe(false);
    expect(
      isOnCallPageNotDelivered(
        page([UNDELIVERED, { status: UserNotificationStatus.Sent }]),
      ),
    ).toBe(false);
  });

  test("its line on the run's timeline is not its to read: the level reads it", () => {
    expect(
      isOnCallPageNotDelivered(
        page(
          [UNDELIVERED],
          UserNotificationExecutionStatus.Completed,
          OnCallDutyExecutionLogTimelineStatus.Error,
        ),
      ),
    ).toBe(true);
  });
});

describe("only a level that reached somebody as it paged", () => {
  test("a level whose every page failed or was skipped as it was sent moved on at once already", () => {
    for (const lineStatus of [
      OnCallDutyExecutionLogTimelineStatus.Error,
      OnCallDutyExecutionLogTimelineStatus.Skipped,
    ]) {
      expect(
        isOnCallLevelNotDelivered([
          page(
            [UNDELIVERED],
            UserNotificationExecutionStatus.Error,
            lineStatus,
          ),
          page(
            [UNDELIVERED],
            UserNotificationExecutionStatus.Completed,
            lineStatus,
          ),
        ]),
      ).toBe(false);
    }
  });

  test("a line that was not read says nothing went out", () => {
    expect(
      isOnCallLevelNotDelivered([
        page([UNDELIVERED], UserNotificationExecutionStatus.Completed, null),
      ]),
    ).toBe(false);
    expect(
      isOnCallLevelNotDelivered([
        {
          status: UserNotificationExecutionStatus.Completed,
          notifications: [UNDELIVERED],
        },
      ]),
    ).toBe(false);
  });

  test("one person whose page went out is enough", () => {
    expect(
      isOnCallLevelNotDelivered([
        page(
          [UNDELIVERED],
          UserNotificationExecutionStatus.Error,
          OnCallDutyExecutionLogTimelineStatus.Error,
        ),
        page(
          [UNDELIVERED],
          UserNotificationExecutionStatus.Completed,
          OnCallDutyExecutionLogTimelineStatus.Executing,
        ),
      ]),
    ).toBe(true);
  });
});

describe("what holds a level to its wait", () => {
  test("a notification not reported yet, or still being sent", () => {
    expect(
      isOnCallLevelNotDelivered([
        page([UNDELIVERED, { status: UserNotificationStatus.Sent }]),
      ]),
    ).toBe(false);
    expect(
      isOnCallLevelNotDelivered([
        page([UNDELIVERED]),
        page([{ status: UserNotificationStatus.Sending }]),
      ]),
    ).toBe(false);
  });

  test("an email: until a bounce is read back, it is sent", () => {
    expect(
      isOnCallLevelNotDelivered([
        page([
          UNDELIVERED,
          {
            status: UserNotificationStatus.Sent,
            statusMessage: "Email sent.",
          },
        ]),
      ]),
    ).toBe(false);
  });

  test("a call not answered: it rang their phone", () => {
    expect(
      isOnCallLevelNotDelivered([
        page([UNDELIVERED, { status: UserNotificationStatus.NotAnswered }]),
      ]),
    ).toBe(false);
  });

  test("a notification acknowledged or escalated from", () => {
    expect(
      isOnCallLevelNotDelivered([
        page([UNDELIVERED, { status: UserNotificationStatus.Acknowledged }]),
      ]),
    ).toBe(false);
    expect(
      isOnCallLevelNotDelivered([
        page([UNDELIVERED, { status: UserNotificationStatus.PassedOn }]),
      ]),
    ).toBe(false);
  });

  test("the stuck check's verdict: the send may still finish", () => {
    expect(
      isOnCallLevelNotDelivered([
        page([
          {
            status: UserNotificationStatus.Error,
            statusMessage: getStuckNotificationStatusMessage(10),
          },
        ]),
      ]),
    ).toBe(false);
  });

  test("a page with rules still to send, merged into another page, escalated, or starting", () => {
    for (const status of [
      UserNotificationExecutionStatus.Executing,
      UserNotificationExecutionStatus.AlreadyPaged,
      UserNotificationExecutionStatus.PassedOn,
      UserNotificationExecutionStatus.Scheduled,
      UserNotificationExecutionStatus.Started,
    ]) {
      expect(isOnCallLevelNotDelivered([page([UNDELIVERED], status)])).toBe(
        false,
      );
    }
  });

  test("a page acknowledged", () => {
    expect(
      isOnCallLevelNotDelivered([
        {
          status: UserNotificationExecutionStatus.Completed,
          acknowledgedAt: new Date("2026-10-16T03:01:00.000Z"),
          notifications: [UNDELIVERED],
        },
      ]),
    ).toBe(false);
  });
});

describe("the level's line", () => {
  test("says the policy moved on, and is told from every other line", () => {
    expect(ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE).toBe(
      "No page at this level was delivered, so the policy moved on at once.",
    );
    expect(
      isOnCallLevelNotDeliveredMessage(
        ` ${ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE} `,
      ),
    ).toBe(true);
    expect(
      isOnCallLevelNotDeliveredMessage(
        "Nobody at this level could be paged, so the policy moved on at once.",
      ),
    ).toBe(false);
    expect(isOnCallLevelNotDeliveredMessage(undefined)).toBe(false);
  });

  test("the on-call logs read it as a code of its own, to word it in the reader's language", () => {
    expect(
      readOnCallLogLine(ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE),
    ).toEqual({ code: OnCallLogLineCode.LevelNotDelivered });
  });
});
