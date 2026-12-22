import OnCallDutyExecutionLogTimelineStatus from "./OnCalDutyExecutionLogTimelineStatus";
import UserNotificationExecutionStatus from "../UserNotification/UserNotificationExecutionStatus";
import UserNotificationStatus from "../UserNotification/UserNotificationStatus";
import { isOnCallPageLineReached } from "./OnCallEmptyLevel";
import { readStuckNotificationMinutes } from "./OnCallSentLine";

/*
 * A LEVEL WHOSE EVERY PAGE WAS REPORTED UNDELIVERED DOES NOT HOLD THE PAGE
 * UP (#12945).
 *
 * A level waits its "Escalate after" for the people it paged to
 * acknowledge, and a level that reached nobody as it paged - nobody to
 * page, or every page skipped or refused as it was sent - holds no wait at
 * all (OnCallEmptyLevel). What a provider says later changed nothing: an
 * SMS the carrier reported undelivered (Twilio 30003, 30034), a call that
 * ended failed, a push Expo said it could not deliver, a WhatsApp message
 * Meta reported failed, an email the mail service reported bounced
 * (#13086). The level waited out its whole wait for people none
 * of whose pages arrived, often 15 or 30 minutes, while the next level heard
 * nothing.
 *
 * So a level is looked at again whenever one of its notifications is
 * written as not delivered, and whenever one of its people's pages has sent
 * all it was going to (OnCallUndeliveredLevel, on the server). When no page
 * of it can reach anybody any more, the run moves on to the next level at
 * once, in the one way a run moves on (OnCallEscalationAdvance), and the
 * level says so in a line of its own (below), which the record's feed, the
 * Execution Timeline and the on-call logs read back.
 *
 * Only on what is certain, since paging is what wakes somebody up. A level
 * is not delivered when every person it paged has a page that is done
 * (their notification log Completed, or ended in Error) and was not
 * answered, and every notification of those pages ended undelivered - an
 * Error, never the stuck check's verdict, which a send that finishes late
 * writes over - with at least one of them. Anything else holds the level
 * to its wait, as it always did:
 *
 *   - a notification still Sending, or Sent and not reported otherwise -
 *     an email is Sent until the server's own mail service reports it
 *     bounced (EmailEventRecorder, #13086); one sent through a project's
 *     own SMTP server is never reported on, and stays Sent;
 *   - a call Not Answered: it rang their phone. The wait is the time to
 *     pick it up, or to see it and answer the page another way;
 *   - a notification acknowledged, or escalated from;
 *   - a page whose person's own rules still have something to send - a
 *     call ten minutes on, a repeat until acknowledged;
 *   - a page merged into the person's open page from another run
 *     (OnCallPageMerge): that page may well reach them;
 *   - a page escalated: its person saw it.
 *
 * A notification that never went out (Skipped) counts neither way.
 *
 * And only of a level that reached somebody as it paged: one of its
 * people's lines on the run's timeline says their page went out
 * (isOnCallPageLineReached). A level that reached nobody then moved on at
 * once already (OnCallEmptyLevel), so the two never both move one run on
 * from one level; a line that cannot be read says nothing went out.
 *
 * The level moves on to its NEXT level only. The last level of a pass waits
 * out its wait as it always has, and only then does the policy start again
 * or end: going round again at once would page the same people within a
 * minute or two of the pages that just failed - a phone switched off for
 * the night fails again - and burn through every repeat of the policy in
 * minutes. An empty level the move passes at once, at the end of the pass,
 * leaves the run waiting for the same moment.
 *
 * React-free and server-safe: the server, the dashboard and their tests read
 * it.
 */

// The level's own line, once every page it sent was reported undelivered.
export const ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE: string =
  "No page at this level was delivered, so the policy moved on at once.";

// Whether a timeline line is the one a level whose pages were not delivered gets.
export function isOnCallLevelNotDeliveredMessage(
  message: string | undefined | null,
): boolean {
  return (
    (message || "").trim() === ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE
  );
}

// One notification of a person's page (UserOnCallLogTimeline), as it stands.
export interface OnCallLevelNotification {
  status?: UserNotificationStatus | string | null | undefined;
  statusMessage?: string | null | undefined;
}

// One person's page at a level (UserOnCallLog), with its notifications.
export interface OnCallLevelPage {
  status?: UserNotificationExecutionStatus | string | null | undefined;
  acknowledgedAt?: Date | string | null | undefined;
  /*
   * What the person's line on the run's timeline says of the page
   * (OnCallDutyPolicyExecutionLogTimeline): whether it went out as the
   * level paged. None when the line was not read.
   */
  lineStatus?: OnCallDutyExecutionLogTimelineStatus | string | null | undefined;
  notifications: Array<OnCallLevelNotification>;
}

/*
 * The statuses of a person's page that has sent all it is going to: its
 * rules went through (Completed), or it ended in Error and is not tried
 * again. A page still Executing has rules to come; one Already Paged waits
 * on another run's page; one Passed On was seen by its person.
 */
export const ON_CALL_LEVEL_PAGE_DONE_STATUSES: ReadonlyArray<UserNotificationExecutionStatus> =
  [
    UserNotificationExecutionStatus.Completed,
    UserNotificationExecutionStatus.Error,
  ];

/*
 * Whether a notification ended undelivered: an Error that is not the stuck
 * check's verdict - no result came back, and a send that finishes late
 * writes its own over it (OnCallNotificationStatus).
 */
export function isOnCallNotificationNotDelivered(
  notification: OnCallLevelNotification,
): boolean {
  return (
    notification.status === UserNotificationStatus.Error &&
    readStuckNotificationMinutes(notification.statusMessage) === null
  );
}

/*
 * Whether a person's page can reach them no more: it sent all it was going
 * to, nobody answered it, and every notification of it that went out ended
 * undelivered - which a page that sent nothing at all also is. One page
 * that is not holds its whole level to its wait.
 */
export function isOnCallPageNotDelivered(page: OnCallLevelPage): boolean {
  if (
    page.acknowledgedAt ||
    !ON_CALL_LEVEL_PAGE_DONE_STATUSES.includes(
      page.status as UserNotificationExecutionStatus,
    )
  ) {
    return false;
  }

  return page.notifications.every(
    (notification: OnCallLevelNotification): boolean => {
      // Never went out: it reached nobody, and was reported as nothing.
      return (
        notification.status === UserNotificationStatus.Skipped ||
        isOnCallNotificationNotDelivered(notification)
      );
    },
  );
}

/*
 * Whether no page of a level can reach anybody any more, one was reported
 * undelivered, and the level reached somebody as it paged: the pages of
 * the people it paged, each with its notifications and its line. False for
 * anything that may still reach somebody, or has (see above), for a level
 * that moved on at once as it paged, and for a level with no page to read.
 */
export function isOnCallLevelNotDelivered(
  pages: Array<OnCallLevelPage>,
): boolean {
  if (
    !pages.every((page: OnCallLevelPage): boolean => {
      return isOnCallPageNotDelivered(page);
    })
  ) {
    return false;
  }

  const isAnyNotDelivered: boolean = pages.some(
    (page: OnCallLevelPage): boolean => {
      return page.notifications.some(
        (notification: OnCallLevelNotification): boolean => {
          return isOnCallNotificationNotDelivered(notification);
        },
      );
    },
  );

  // A line not read says nothing went out: the level is left to its wait.
  const hasReachedAnybody: boolean = pages.some(
    (page: OnCallLevelPage): boolean => {
      return (
        Boolean(page.lineStatus) && isOnCallPageLineReached(page.lineStatus)
      );
    },
  );

  return isAnyNotDelivered && hasReachedAnybody;
}
