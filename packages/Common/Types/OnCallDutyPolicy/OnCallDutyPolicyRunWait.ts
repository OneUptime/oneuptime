import OneUptimeDate from "../Date";
import WorkingHours from "./WorkingHours";

/*
 * A RUN THAT WAITS TO PAGE, AND HOW IT SAYS SO.
 *
 * An on-call policy's run can be held: it is created waiting
 * (OnCallDutyPolicyStatus.Waiting) with the moment it starts paging
 * (OnCallDutyPolicyExecutionLog.pagingStartsAt), pages nobody until then, and
 * is started at its first escalation rule when that moment comes
 * (OnCallDutyPolicyExecutionLog:ExecutePendingExecutions). An on-call rule
 * that pages only during working hours holds the runs it starts outside them
 * (OnCallRuleWhenToPage), one set to After OneUptime AI holds them while AI
 * works (OnCallPolicyAiHold), and OnCallDutyPolicyService.executePolicy
 * holds a run for any caller that names the moment. A run that went through
 * its levels and reached nobody because a schedule of its policy is in its
 * off hours waits for that schedule's on-call hours to begin, then starts
 * again from its first level (OnCallEscalationAdvance, #12654).
 *
 * Acknowledged or resolved while it waits, the record needs nobody paged: the
 * run ends there, paging nobody. An archived policy pages no one: its run
 * ends there too, saying so (OnCallDutyPolicyArchive).
 *
 * The run's status message says why it waits and when it pages - the words
 * its record's feed, its Slack and Microsoft Teams message and the Execution
 * Logs table show - and, once it ended without paging, why. Those readers
 * tell the messages apart by how they start, as they do the messages of a
 * run that ended (OnCallDutyPolicyRunEnding).
 */

// "Waiting for working hours. Paging starts Wed 09:00 (Europe/London)."
export const ON_CALL_POLICY_RUN_WAITING_FOR_WORKING_HOURS_MESSAGE_START: string =
  "Waiting for working hours. ";

// A run that waits for any other reason: "Waiting. Paging starts Wed 09:00 (UTC)."
export const ON_CALL_POLICY_RUN_WAITING_MESSAGE_START: string = "Waiting. ";

/*
 * A run that reached nobody because a schedule of its policy is in its off
 * hours, waiting for its on-call hours to begin (#12654): "Waiting for
 * on-call hours. Paging starts Mon 08:00 (Europe/Copenhagen)."
 */
export const ON_CALL_POLICY_RUN_WAITING_FOR_ON_CALL_HOURS_MESSAGE_START: string =
  "Waiting for on-call hours. ";

/*
 * A run OneUptime AI holds while it works (OnCallPolicyAiHold): "Waiting for
 * OneUptime AI. Paging starts 02:10 (UTC) unless it resolves this."
 */
export const ON_CALL_POLICY_RUN_WAITING_FOR_ONEUPTIME_AI_MESSAGE_START: string =
  "Waiting for OneUptime AI. ";

// What every waiting run's message says after why it waits.
const PAGING_STARTS: string = "Paging starts ";

// How a run OneUptime AI holds ends its message, and how every other ends it.
const UNLESS_ONEUPTIME_AI_RESOLVES_THIS: string = " unless it resolves this.";
const SENTENCE_END: string = ".";

export function getOnCallPolicyRunWaitingMessage(data: {
  pagingStartsAt: Date;
  // The zone the moment is told in: the rule's. UTC without one.
  timezone?: string | undefined;
  // When the message is written: a moment a week or more away names its date.
  now: Date;
  isWaitingForWorkingHours: boolean;
  isWaitingForOneUptimeAI?: boolean | undefined;
  // A schedule of its policy is in its off hours (#12654).
  isWaitingForOnCallHours?: boolean | undefined;
}): string {
  const moment: string = WorkingHours.describeMoment({
    at: data.pagingStartsAt,
    timezone: data.timezone,
    now: data.now,
  });

  if (data.isWaitingForOneUptimeAI) {
    return `${ON_CALL_POLICY_RUN_WAITING_FOR_ONEUPTIME_AI_MESSAGE_START}${PAGING_STARTS}${moment}${UNLESS_ONEUPTIME_AI_RESOLVES_THIS}`;
  }

  let start: string = ON_CALL_POLICY_RUN_WAITING_MESSAGE_START;

  if (data.isWaitingForWorkingHours) {
    start = ON_CALL_POLICY_RUN_WAITING_FOR_WORKING_HOURS_MESSAGE_START;
  } else if (data.isWaitingForOnCallHours) {
    start = ON_CALL_POLICY_RUN_WAITING_FOR_ON_CALL_HOURS_MESSAGE_START;
  }

  return `${start}${PAGING_STARTS}${moment}${SENTENCE_END}`;
}

/*
 * WHY A WAITING RUN WAITS, READ BACK FROM ITS MESSAGE (#7552).
 *
 * The run's message is written in English for every reader - its record's
 * feed, its Slack and Microsoft Teams message - and the Execution Logs
 * table drew it as it was: English on a German or a Persian page, and on
 * an Arabic or Persian one laid out right to left, its full stop first and
 * "(Europe/London)" turned round. The table now words the line itself from
 * the run: why it waits, read here, and when paging starts, from the run's
 * own pagingStartsAt in the reader's date and time. A message that is not
 * one of these, whole - a caller's own, a line written some other way -
 * reads null, and is drawn as written, set apart.
 */
export enum OnCallPolicyRunWaitReason {
  // An on-call rule that pages only during working hours holds it.
  WorkingHours = "WorkingHours",
  // OneUptime AI holds it while it works, unless it resolves the record.
  OneUptimeAI = "OneUptimeAI",
  /*
   * It reached nobody because a schedule of its policy is in its off
   * hours, and waits for its on-call hours to begin (#12654).
   */
  OnCallHours = "OnCallHours",
  // Any other hold: a caller that named the moment.
  Other = "Other",
}

const WAITING_MESSAGE_SHAPES: ReadonlyArray<{
  start: string;
  end: string;
  reason: OnCallPolicyRunWaitReason;
}> = [
  {
    start: ON_CALL_POLICY_RUN_WAITING_FOR_ONEUPTIME_AI_MESSAGE_START,
    end: UNLESS_ONEUPTIME_AI_RESOLVES_THIS,
    reason: OnCallPolicyRunWaitReason.OneUptimeAI,
  },
  {
    start: ON_CALL_POLICY_RUN_WAITING_FOR_WORKING_HOURS_MESSAGE_START,
    end: SENTENCE_END,
    reason: OnCallPolicyRunWaitReason.WorkingHours,
  },
  {
    start: ON_CALL_POLICY_RUN_WAITING_FOR_ON_CALL_HOURS_MESSAGE_START,
    end: SENTENCE_END,
    reason: OnCallPolicyRunWaitReason.OnCallHours,
  },
  {
    start: ON_CALL_POLICY_RUN_WAITING_MESSAGE_START,
    end: SENTENCE_END,
    reason: OnCallPolicyRunWaitReason.Other,
  },
];

/*
 * Why a waiting run waits, from its message as
 * getOnCallPolicyRunWaitingMessage writes it - its start, "Paging starts ",
 * a moment, and its end - or null for any other message.
 */
export function readOnCallPolicyRunWaitReason(
  statusMessage: string | null | undefined,
): OnCallPolicyRunWaitReason | null {
  const message: string = (statusMessage || "").trim();

  for (const shape of WAITING_MESSAGE_SHAPES) {
    const opening: string = `${shape.start}${PAGING_STARTS}`;

    if (
      message.length > opening.length + shape.end.length &&
      message.startsWith(opening) &&
      message.endsWith(shape.end)
    ) {
      return shape.reason;
    }
  }

  return null;
}

/*
 * WHEN A RUN THAT WAITS COMES DUE (issue #6708).
 *
 * One reading of a waiting run's moment (pagingStartsAt) for the worker
 * deciding the run pages now (isOnCallPolicyRunWaitOver) and for the page
 * it then starts, timed from the moment it was due
 * (getOnCallPolicyRunPagingDueAt, notification.time_to_send): the worker
 * runs once a minute, so a run is started up to a minute after its moment
 * - and longer when the worker fell behind - and that lateness is the
 * platform's, so its page is timed from the moment, not from the tick.
 */
export interface OnCallPolicyRunWaitMoment {
  pagingStartsAt?: Date | string | null | undefined;
  now: Date;
}

/*
 * Whether a waiting run's moment has come at `now`, as the worker has
 * always decided it: its moment is not after now, counted in whole
 * seconds. A run with no moment, or one that is no moment, pages at once.
 */
export function isOnCallPolicyRunWaitOver(
  data: OnCallPolicyRunWaitMoment,
): boolean {
  if (!data.pagingStartsAt) {
    return true;
  }

  return !OneUptimeDate.isAfter(
    OneUptimeDate.fromString(data.pagingStartsAt),
    data.now,
  );
}

/*
 * The moment a run that waited was due to page: its moment, once that has
 * come (isOnCallPolicyRunWaitOver) - however late the worker got to it -
 * and `now` for a run started before it, its hold ended early by a rule
 * that now matches its record (WaitingRunsOnRecordChange) or by OneUptime
 * AI handing it off, and for a run with no moment, or one that is no
 * moment. Never after `now`: a moment a little ahead - two servers' clocks
 * apart, or a later millisecond of the same second - is now.
 */
export function getOnCallPolicyRunPagingDueAt(
  data: OnCallPolicyRunWaitMoment,
): Date {
  const pagingStartsAt: Date | null = data.pagingStartsAt
    ? OneUptimeDate.fromString(data.pagingStartsAt)
    : null;

  if (
    !pagingStartsAt ||
    isNaN(pagingStartsAt.getTime()) ||
    pagingStartsAt.getTime() > data.now.getTime()
  ) {
    return new Date(data.now.getTime());
  }

  return new Date(pagingStartsAt.getTime());
}

// Whether a waiting run's message says OneUptime AI holds it.
export function isOnCallPolicyRunWaitingForOneUptimeAI(
  statusMessage: string | null | undefined,
): boolean {
  return (statusMessage || "").startsWith(
    ON_CALL_POLICY_RUN_WAITING_FOR_ONEUPTIME_AI_MESSAGE_START,
  );
}

/*
 * Whether a waiting run's message says it waits for a schedule's on-call
 * hours to begin (#12654).
 */
export function isOnCallPolicyRunWaitingForOnCallHours(
  statusMessage: string | null | undefined,
): boolean {
  return (statusMessage || "").startsWith(
    ON_CALL_POLICY_RUN_WAITING_FOR_ON_CALL_HOURS_MESSAGE_START,
  );
}

// Whether a waiting run's message says it waits for working hours.
export function isOnCallPolicyRunWaitingForWorkingHours(
  statusMessage: string | null | undefined,
): boolean {
  return (statusMessage || "").startsWith(
    ON_CALL_POLICY_RUN_WAITING_FOR_WORKING_HOURS_MESSAGE_START,
  );
}

/*
 * WHY A RUN THAT WAITED STARTED PAGING EARLY: its record changed - raised to
 * a higher severity, say - and now matches an on-call rule that pages right
 * away (WaitingRunsOnRecordChange). Plain text, kept on the run
 * (pagingStartedEarlyReason) and said in its record's feed and its Slack and
 * Microsoft Teams message:
 *
 *   The alert now matches on-call rule "P1 alerts", which pages right away.
 *   The incident now matches on-call rules "P1" and "Payments", which page
 *   right away.
 *
 * Two rule names at most, each cut to a length that keeps the whole within
 * the column; any more are counted.
 */
export const ON_CALL_POLICY_RUN_STARTED_EARLY_REASON_MAX_LENGTH: number = 500;

const STARTED_EARLY_RULE_NAME_MAX_LENGTH: number = 150;

const RECORD_KIND_SUBJECTS: Record<string, string> = {
  alert: "The alert",
  incident: "The incident",
  "alert episode": "The alert episode",
  "incident episode": "The incident episode",
};

export function getOnCallPolicyRunStartedEarlyReason(data: {
  // "alert", "incident", "alert episode" or "incident episode".
  recordKind: string;
  // The rules that page right away and now match the record.
  ruleNames: Array<string>;
}): string {
  const subject: string =
    RECORD_KIND_SUBJECTS[data.recordKind] || `The ${data.recordKind}`;

  const names: Array<string> = data.ruleNames
    .map((name: string): string => {
      const trimmed: string = (name || "").trim();

      return trimmed.length > STARTED_EARLY_RULE_NAME_MAX_LENGTH
        ? `${trimmed.slice(0, STARTED_EARLY_RULE_NAME_MAX_LENGTH - 1)}…`
        : trimmed;
    })
    .filter((name: string): boolean => {
      return name.length > 0;
    });

  const quoted: Array<string> = Array.from(new Set(names)).map(
    (name: string): string => {
      return `"${name}"`;
    },
  );

  if (quoted.length === 0) {
    return `${subject} now matches an on-call rule that pages right away.`;
  }

  if (quoted.length === 1) {
    return `${subject} now matches on-call rule ${quoted[0]}, which pages right away.`;
  }

  const listed: string =
    quoted.length === 2
      ? `${quoted[0]} and ${quoted[1]}`
      : `${quoted[0]}, ${quoted[1]} and ${quoted.length - 2} more`;

  return `${subject} now matches on-call rules ${listed}, which page right away.`;
}

/*
 * How the message of a run that ended while it waited, because its record
 * was handled, starts. Not "Execution completed because ...": that is a run
 * that stopped paging (OnCallDutyPolicyRunEnding), and this one never began.
 */
export const ON_CALL_POLICY_RUN_ENDED_WHILE_WAITING_MESSAGE_START: string =
  "Execution completed without paging because ";

// "Execution completed without paging because alert is acknowledged or resolved."
export function getOnCallPolicyRunEndedWhileWaitingMessage(
  recordKind: string,
): string {
  return `${ON_CALL_POLICY_RUN_ENDED_WHILE_WAITING_MESSAGE_START}${recordKind} is acknowledged or resolved.`;
}

export function isOnCallPolicyRunEndedWhileWaiting(
  statusMessage: string | null | undefined,
): boolean {
  return (statusMessage || "").startsWith(
    ON_CALL_POLICY_RUN_ENDED_WHILE_WAITING_MESSAGE_START,
  );
}
