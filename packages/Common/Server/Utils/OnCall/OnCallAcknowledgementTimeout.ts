import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeStateTimeline from "../../../Models/DatabaseModels/AlertEpisodeStateTimeline";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeStateTimeline from "../../../Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import UserOnCallLog from "../../../Models/DatabaseModels/UserOnCallLog";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import {
  getOnCallAcknowledgementTimeoutInMinutes,
  getOnCallPageAgainDueAt,
  hasOnCallPagesAgainLeft,
  isOnCallAcknowledgementTimeoutDue,
  isOnCallPageAgainRun,
} from "../../../Types/OnCallDutyPolicy/OnCallAcknowledgementTimeout";
import { OnCallPageRecordType } from "../../../Types/OnCallDutyPolicy/OnCallPagePassOn";
import { isOnCallObserverPage } from "../../../Types/OnCallDutyPolicy/OnCallObserverPage";
import { isOnCallPageAnsweredAsAPage } from "../../../Types/OnCallDutyPolicy/OnCallAcknowledgePage";
import { isOnCallPolicyStartedByHand } from "../../../Types/OnCallDutyPolicy/OnCallPolicyStartedByHand";
import OnCallDutyPolicyStatus from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import UserNotificationExecutionStatus from "../../../Types/UserNotification/UserNotificationExecutionStatus";
import AcknowledgedStateUtil from "../../../Utils/AcknowledgedState";
import ResolvedStateUtil, {
  ResolvedStateTimelineRow,
} from "../../../Utils/ResolvedState";
import { StateListType } from "../../../Utils/StateOrder";
import AlertEpisodeService from "../../Services/AlertEpisodeService";
import AlertEpisodeStateTimelineService from "../../Services/AlertEpisodeStateTimelineService";
import AlertService from "../../Services/AlertService";
import AlertStateService from "../../Services/AlertStateService";
import AlertStateTimelineService from "../../Services/AlertStateTimelineService";
import IncidentEpisodeService from "../../Services/IncidentEpisodeService";
import IncidentEpisodeStateTimelineService from "../../Services/IncidentEpisodeStateTimelineService";
import IncidentService from "../../Services/IncidentService";
import IncidentStateService from "../../Services/IncidentStateService";
import IncidentStateTimelineService from "../../Services/IncidentStateTimelineService";
import OnCallDutyPolicyExecutionLogService from "../../Services/OnCallDutyPolicyExecutionLogService";
import UserOnCallLogService from "../../Services/UserOnCallLogService";
import UserOnCallLogTimelineService from "../../Services/UserOnCallLogTimelineService";
import OnCallPersonPageAnswer from "./OnCallPersonPageAnswer";
import QueryHelper from "../../Types/Database/QueryHelper";
import Select from "../../Types/Database/Select";
import logger, { LogAttributes } from "../Logger";
import {
  getOnCallPageOverRecordDeletedReason,
  getOnCallPageOverRecordResolvedReason,
  ON_CALL_PAGE_OVER_PAGE_ACKNOWLEDGED_REASON,
  ON_CALL_PAGE_OVER_PAGE_AGAIN_ACKNOWLEDGED_REASON,
} from "../../../Types/OnCallDutyPolicy/OnCallPageEnding";
import OnCallPageAgainClaimsInFlight, {
  OnCallPageAgainClaim,
} from "./OnCallPageAgainClaimsInFlight";
import CaptureSpan from "../Telemetry/CaptureSpan";

/*
 * THE ACKNOWLEDGEMENT TIMEOUT, ON THE SERVER: THE CLOCK, AND PAGING AGAIN.
 *
 * What it is for, and every decision about it, is in
 * Types/OnCallDutyPolicy/OnCallAcknowledgementTimeout. This is the one place
 * that does it.
 *
 * THE CLOCK. A policy whose acknowledgement timeout is on keeps one clock
 * for each record it paged about, on its LATEST run for that record
 * (OnCallDutyPolicyExecutionLog.acknowledgementTimeoutStartedAt) - so there
 * is one per record and policy, whatever the record's runs, and a page
 * again simply becomes the run that holds it. It starts:
 *
 *   - when the record moves into a state that counts as acknowledged from
 *     one that does not (onRecordStateChanged, which every state timeline
 *     calls): from the Dashboard, the mobile app, Slack or Microsoft Teams,
 *     the API, a workflow, or an answered page, which acknowledges the
 *     record that way;
 *   - when a page of the policy's latest run for the record is
 *     acknowledged (onPageAcknowledged): the way a page again is answered,
 *     since its record was acknowledged all along. A late answer to an
 *     older run's page starts nothing: that page is no longer the policy's
 *     word on the record.
 *
 * Moving on within the acknowledged states ("Acknowledged" to
 * "Investigating") is no new acknowledgement and leaves the clock alone. A
 * resolve stops every clock of the record.
 *
 * PAGING AGAIN. Every minute the worker
 * (OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout) reads
 * every running clock, through a partial index of them, and for each
 * (pageAgainIfDue), with the policy and the record as they are NOW:
 *
 *   - the policy archived or gone, or its timeout turned off: the clock
 *     stops;
 *   - not run out yet - by the policy's timeout today, so a changed number
 *     of minutes applies to a clock already running: nothing;
 *   - the record gone, resolved, or no longer acknowledged: the clock
 *     stops;
 *   - the policy paged again about the record as often as it may: the clock
 *     stops;
 *   - otherwise the clock is CLAIMED - stopped with one atomic
 *     compare-and-set of the moment it read - and whoever wins pages again
 *     (OnCallDutyPolicyExecutionLogService.startPageAgain). Two ticks, or
 *     two worker replicas, page again once; a clock started again by an
 *     acknowledgement in the same moment is left to run.
 *
 * Every entry point is best effort and never throws: a clock that could not
 * be started is logged, and acknowledging, a state change and the worker's
 * other runs go on.
 */

export type OnCallTimeoutRecordKind =
  | "incident"
  | "alert"
  | "incident episode"
  | "alert episode";

// The column of a run that names a record of each kind.
type RunRecordColumn =
  | "triggeredByIncidentId"
  | "triggeredByAlertId"
  | "triggeredByIncidentEpisodeId"
  | "triggeredByAlertEpisodeId";

// A record, as the clock reads it: its project and current state.
interface TimeoutRecord {
  projectId: ObjectID;
  stateId: ObjectID | null;
}

// A row of a record's state timeline: what it moved into, when, and who.
interface TimeoutTimelineRow extends ResolvedStateTimelineRow {
  createdByUserId?: ObjectID | null | undefined;
}

// One kind of record, as the clock reads it.
interface TimeoutRecordAccess {
  kind: OnCallTimeoutRecordKind;
  runColumn: RunRecordColumn;
  list: StateListType.IncidentState | StateListType.AlertState;
  readRecord: (recordId: ObjectID) => Promise<TimeoutRecord | null>;
  readStates: (projectId: ObjectID) => Promise<Array<unknown>>;
  readTimeline: (recordId: ObjectID) => Promise<Array<TimeoutTimelineRow>>;
}

// A run's clock to stop if it still reads the time it was read with.
interface RunClock {
  executionLogId: ObjectID;
  expectedStartedAt: Date;
}

/*
 * What starting a policy's clock for a record takes (planClockOfRuns): the
 * run whose clock starts, and the clocks of its other runs that stop.
 */
interface ClockOfRunsPlan {
  start: ObjectID;
  stops: Array<RunClock>;
}

// How many rows of a record's state timeline are read to find who acknowledged it.
const TIMELINE_ROWS_READ: number = 100;

const readIncidentStates: (
  projectId: ObjectID,
) => Promise<Array<unknown>> = async (
  projectId: ObjectID,
): Promise<Array<unknown>> => {
  return await IncidentStateService.getAllIncidentStates({
    projectId: projectId,
    props: { isRoot: true },
  });
};

const readAlertStates: (
  projectId: ObjectID,
) => Promise<Array<unknown>> = async (
  projectId: ObjectID,
): Promise<Array<unknown>> => {
  return await AlertStateService.getAllAlertStates({
    projectId: projectId,
    props: { isRoot: true },
  });
};

const INCIDENT: TimeoutRecordAccess = {
  kind: "incident",
  runColumn: "triggeredByIncidentId",
  list: StateListType.IncidentState,
  readRecord: async (recordId: ObjectID): Promise<TimeoutRecord | null> => {
    const incident: Incident | null = await IncidentService.findOneById({
      id: recordId,
      select: { projectId: true, currentIncidentStateId: true },
      props: { isRoot: true },
    });

    return incident?.projectId
      ? {
          projectId: incident.projectId,
          stateId: incident.currentIncidentStateId || null,
        }
      : null;
  },
  readStates: readIncidentStates,
  readTimeline: async (
    recordId: ObjectID,
  ): Promise<Array<TimeoutTimelineRow>> => {
    const rows: Array<IncidentStateTimeline> =
      await IncidentStateTimelineService.findBy({
        query: { incidentId: recordId },
        select: {
          incidentStateId: true,
          startsAt: true,
          createdByUserId: true,
        },
        sort: { startsAt: SortOrder.Descending },
        skip: 0,
        limit: TIMELINE_ROWS_READ,
        props: { isRoot: true },
      });

    return rows.map((row: IncidentStateTimeline): TimeoutTimelineRow => {
      return {
        stateId: row.incidentStateId,
        startsAt: row.startsAt,
        createdByUserId: row.createdByUserId,
      };
    });
  },
};

const ALERT: TimeoutRecordAccess = {
  kind: "alert",
  runColumn: "triggeredByAlertId",
  list: StateListType.AlertState,
  readRecord: async (recordId: ObjectID): Promise<TimeoutRecord | null> => {
    const alert: Alert | null = await AlertService.findOneById({
      id: recordId,
      select: { projectId: true, currentAlertStateId: true },
      props: { isRoot: true },
    });

    return alert?.projectId
      ? {
          projectId: alert.projectId,
          stateId: alert.currentAlertStateId || null,
        }
      : null;
  },
  readStates: readAlertStates,
  readTimeline: async (
    recordId: ObjectID,
  ): Promise<Array<TimeoutTimelineRow>> => {
    const rows: Array<AlertStateTimeline> =
      await AlertStateTimelineService.findBy({
        query: { alertId: recordId },
        select: { alertStateId: true, startsAt: true, createdByUserId: true },
        sort: { startsAt: SortOrder.Descending },
        skip: 0,
        limit: TIMELINE_ROWS_READ,
        props: { isRoot: true },
      });

    return rows.map((row: AlertStateTimeline): TimeoutTimelineRow => {
      return {
        stateId: row.alertStateId,
        startsAt: row.startsAt,
        createdByUserId: row.createdByUserId,
      };
    });
  },
};

const INCIDENT_EPISODE: TimeoutRecordAccess = {
  kind: "incident episode",
  runColumn: "triggeredByIncidentEpisodeId",
  list: StateListType.IncidentState,
  readRecord: async (recordId: ObjectID): Promise<TimeoutRecord | null> => {
    const episode: IncidentEpisode | null =
      await IncidentEpisodeService.findOneById({
        id: recordId,
        select: { projectId: true, currentIncidentStateId: true },
        props: { isRoot: true },
      });

    return episode?.projectId
      ? {
          projectId: episode.projectId,
          stateId: episode.currentIncidentStateId || null,
        }
      : null;
  },
  readStates: readIncidentStates,
  readTimeline: async (
    recordId: ObjectID,
  ): Promise<Array<TimeoutTimelineRow>> => {
    const rows: Array<IncidentEpisodeStateTimeline> =
      await IncidentEpisodeStateTimelineService.findBy({
        query: { incidentEpisodeId: recordId },
        select: {
          incidentStateId: true,
          startsAt: true,
          createdByUserId: true,
        },
        sort: { startsAt: SortOrder.Descending },
        skip: 0,
        limit: TIMELINE_ROWS_READ,
        props: { isRoot: true },
      });

    return rows.map((row: IncidentEpisodeStateTimeline): TimeoutTimelineRow => {
      return {
        stateId: row.incidentStateId,
        startsAt: row.startsAt,
        createdByUserId: row.createdByUserId,
      };
    });
  },
};

const ALERT_EPISODE: TimeoutRecordAccess = {
  kind: "alert episode",
  runColumn: "triggeredByAlertEpisodeId",
  list: StateListType.AlertState,
  readRecord: async (recordId: ObjectID): Promise<TimeoutRecord | null> => {
    const episode: AlertEpisode | null = await AlertEpisodeService.findOneById({
      id: recordId,
      select: { projectId: true, currentAlertStateId: true },
      props: { isRoot: true },
    });

    return episode?.projectId
      ? {
          projectId: episode.projectId,
          stateId: episode.currentAlertStateId || null,
        }
      : null;
  },
  readStates: readAlertStates,
  readTimeline: async (
    recordId: ObjectID,
  ): Promise<Array<TimeoutTimelineRow>> => {
    const rows: Array<AlertEpisodeStateTimeline> =
      await AlertEpisodeStateTimelineService.findBy({
        query: { alertEpisodeId: recordId },
        select: { alertStateId: true, startsAt: true, createdByUserId: true },
        sort: { startsAt: SortOrder.Descending },
        skip: 0,
        limit: TIMELINE_ROWS_READ,
        props: { isRoot: true },
      });

    return rows.map((row: AlertEpisodeStateTimeline): TimeoutTimelineRow => {
      return {
        stateId: row.alertStateId,
        startsAt: row.startsAt,
        createdByUserId: row.createdByUserId,
      };
    });
  },
};

const RECORD_ACCESS: Record<OnCallTimeoutRecordKind, TimeoutRecordAccess> = {
  incident: INCIDENT,
  alert: ALERT,
  "incident episode": INCIDENT_EPISODE,
  "alert episode": ALERT_EPISODE,
};

// A record's type in a page's route, as the clock names its kind.
const RECORD_KIND_OF_PAGE: Record<
  OnCallPageRecordType,
  OnCallTimeoutRecordKind
> = {
  [OnCallPageRecordType.Incident]: "incident",
  [OnCallPageRecordType.Alert]: "alert",
  [OnCallPageRecordType.IncidentEpisode]: "incident episode",
  [OnCallPageRecordType.AlertEpisode]: "alert episode",
};

// The statuses of a person's page still going out to them.
const OPEN_PAGE_STATUSES: Array<UserNotificationExecutionStatus> = [
  UserNotificationExecutionStatus.Scheduled,
  UserNotificationExecutionStatus.Started,
  UserNotificationExecutionStatus.Executing,
];

// The statuses of a run still paging its people.
const PAGING_RUN_STATUSES: Array<OnCallDutyPolicyStatus> = [
  OnCallDutyPolicyStatus.Scheduled,
  OnCallDutyPolicyStatus.Started,
  OnCallDutyPolicyStatus.Executing,
];

// Where a record stands, for the clock.
export interface OnCallTimeoutRecordState {
  // In a state that counts as acknowledged - resolved ones included.
  isAcknowledged: boolean;
  isResolved: boolean;
}

// A change of a record's state timeline: who made it, and when.
export interface OnCallTimeoutRecordChange {
  // Nobody by name: an API key, a workflow, a monitor.
  createdByUserId: ObjectID | null;
  startsAt: Date | null;
}

/*
 * Where a record stands, and who took it there, and when
 * (readRecordStanding). Each change is undefined when the record is not
 * there yet - not acknowledged, not resolved - or its timeline shows no such
 * change, and null when its timeline could not be read.
 */
export interface OnCallTimeoutRecordStanding extends OnCallTimeoutRecordState {
  /*
   * Its latest acknowledgement: the latest move into a state that counts as
   * acknowledged from one that did not - a resolve straight from a state
   * before Acknowledged is one too (AcknowledgedState).
   */
  acknowledgement?: OnCallTimeoutRecordChange | null | undefined;
  // Its latest move into a resolved state from one that was not.
  resolution?: OnCallTimeoutRecordChange | null | undefined;
}

// Why a clock stopped without paging again.
export enum OnCallAcknowledgementTimeoutStop {
  PolicyGone = "PolicyGone",
  PolicyArchived = "PolicyArchived",
  TimeoutOff = "TimeoutOff",
  RecordGone = "RecordGone",
  RecordResolved = "RecordResolved",
  RecordNotAcknowledged = "RecordNotAcknowledged",
  NoPagesAgainLeft = "NoPagesAgainLeft",
}

// What the worker did with one running clock.
export enum OnCallPageAgainOutcome {
  // The clock has not run out yet.
  NotDue = "NotDue",
  // The clock stopped without paging again: `stoppedBecause` says why.
  Stopped = "Stopped",
  // Another tick stopped it first, or a new acknowledgement started it again.
  TakenElsewhere = "TakenElsewhere",
  /*
   * The clock ran out while a run of the policy a person started by hand
   * (OnCallPolicyStartedByHand) is still paging about the record: its people
   * are being paged already, until one of them answers - which starts the
   * clock again - so the policy does not page them a second time. The clock
   * runs on, and is asked again at the next tick.
   */
  StillPaging = "StillPaging",
  // The policy paged again: `pageAgainRunId` is the new run.
  PagedAgain = "PagedAgain",
}

export interface OnCallPageAgainResult {
  runId: ObjectID;
  outcome: OnCallPageAgainOutcome;
  stoppedBecause?: OnCallAcknowledgementTimeoutStop | undefined;
  pageAgainRunId?: ObjectID | undefined;
  pageAgainNumber?: number | undefined;
}

// What the worker reads of each run whose clock runs.
export const CLOCK_RUN_SELECT: Select<OnCallDutyPolicyExecutionLog> = {
  _id: true,
  projectId: true,
  onCallDutyPolicyId: true,
  acknowledgementTimeoutStartedAt: true,
  pageAgainNumber: true,
  acknowledgedByUserId: true,
  lastExecutedEscalationRuleId: true,
  userNotificationEventType: true,
  triggeredByIncidentId: true,
  triggeredByAlertId: true,
  triggeredByAlertEpisodeId: true,
  triggeredByIncidentEpisodeId: true,
  onCallDutyPolicy: {
    _id: true,
    isArchived: true,
    acknowledgementTimeoutInMinutes: true,
    /*
     * When the policy was last changed: a page again whose timeout was cut
     * past its moment is timed from the change (getOnCallPageAgainDueAt).
     */
    updatedAt: true,
  },
};

// A policy's run for a record, as the clock compares them.
const PAIR_RUN_SELECT: Select<OnCallDutyPolicyExecutionLog> = {
  _id: true,
  createdAt: true,
  pageAgainNumber: true,
  acknowledgementTimeoutStartedAt: true,
  // An observer's page never pages again (OnCallObserverPage).
  isObserverPage: true,
  /*
   * A run a person started by hand (OnCallPolicyStartedByHand) that is still
   * paging holds the policy's page again back: all it asks.
   */
  onCallDutyPolicyId: true,
  triggeredByUserId: true,
  triggeredByWorkflowId: true,
  userNotificationEventType: true,
  status: true,
  acknowledgedAt: true,
};

// Which record a run pages about, for which policy, and which page again it is.
const RUN_RECORD_SELECT: Select<OnCallDutyPolicyExecutionLog> = {
  _id: true,
  createdAt: true,
  pageAgainNumber: true,
  onCallDutyPolicyId: true,
  triggeredByIncidentId: true,
  triggeredByAlertId: true,
  triggeredByAlertEpisodeId: true,
  triggeredByIncidentEpisodeId: true,
};

/*
 * How long before its claim a page again's run may say it was written: the
 * claim's moment is the worker's clock, the run's the database's.
 */
const PAGE_AGAIN_WRITTEN_SLACK_MS: number = 30 * 1000;

export default class OnCallAcknowledgementTimeout {
  // The kind of record a run pages about, and its id; null for none.
  public static getRunRecord(run: {
    triggeredByIncidentId?: ObjectID | undefined | null;
    triggeredByAlertId?: ObjectID | undefined | null;
    triggeredByAlertEpisodeId?: ObjectID | undefined | null;
    triggeredByIncidentEpisodeId?: ObjectID | undefined | null;
  }): { kind: OnCallTimeoutRecordKind; recordId: ObjectID } | null {
    if (run.triggeredByIncidentId) {
      return { kind: "incident", recordId: run.triggeredByIncidentId };
    }

    if (run.triggeredByAlertId) {
      return { kind: "alert", recordId: run.triggeredByAlertId };
    }

    if (run.triggeredByIncidentEpisodeId) {
      return {
        kind: "incident episode",
        recordId: run.triggeredByIncidentEpisodeId,
      };
    }

    if (run.triggeredByAlertEpisodeId) {
      return { kind: "alert episode", recordId: run.triggeredByAlertEpisodeId };
    }

    return null;
  }

  /*
   * Where a record stands - acknowledged, resolved - by the one rule
   * (Common/Utils/AcknowledgedState, ResolvedState). Null when it is gone.
   */
  @CaptureSpan()
  public static async readRecordState(data: {
    kind: OnCallTimeoutRecordKind;
    recordId: ObjectID;
  }): Promise<OnCallTimeoutRecordState | null> {
    const access: TimeoutRecordAccess = RECORD_ACCESS[data.kind];
    const record: TimeoutRecord | null = await access.readRecord(data.recordId);

    if (!record) {
      return null;
    }

    const states: Array<unknown> = await access.readStates(record.projectId);

    return {
      isAcknowledged: AcknowledgedStateUtil.isAcknowledged({
        list: access.list,
        states: states,
        stateId: record.stateId,
      }),
      isResolved: ResolvedStateUtil.isResolved({
        list: access.list,
        states: states,
        stateId: record.stateId,
      }),
    };
  }

  /*
   * Where a record stands (readRecordState), and who took it there, and
   * when, by its state timeline: its latest acknowledgement, and - when it
   * is resolved - its latest resolve. What a page about the record says once
   * somebody took it, as Slack and Microsoft Teams say it of a press that
   * came too late: "Incident INC-42 was already acknowledged by Ana Lopez at
   * 5:28 AM UTC." (OnCallAcknowledgePage). The timeline is read only for a
   * record that is acknowledged. Null when the record is gone; a timeline
   * that cannot be read leaves the changes null, and the standing stands.
   */
  @CaptureSpan()
  public static async readRecordStanding(data: {
    kind: OnCallTimeoutRecordKind;
    recordId: ObjectID;
  }): Promise<OnCallTimeoutRecordStanding | null> {
    const access: TimeoutRecordAccess = RECORD_ACCESS[data.kind];
    const record: TimeoutRecord | null = await access.readRecord(data.recordId);

    if (!record) {
      return null;
    }

    const states: Array<unknown> = await access.readStates(record.projectId);

    const isAcknowledged: boolean = AcknowledgedStateUtil.isAcknowledged({
      list: access.list,
      states: states,
      stateId: record.stateId,
    });
    const isResolved: boolean = ResolvedStateUtil.isResolved({
      list: access.list,
      states: states,
      stateId: record.stateId,
    });

    if (!isAcknowledged) {
      return { isAcknowledged: isAcknowledged, isResolved: isResolved };
    }

    let timeline: Array<TimeoutTimelineRow>;

    try {
      timeline = await access.readTimeline(data.recordId);
    } catch (err) {
      logger.error(
        `Could not read the state timeline of ${data.kind} ${data.recordId.toString()}; saying where it stands without who took it there.`,
      );
      logger.error(err as Error);

      return {
        isAcknowledged: isAcknowledged,
        isResolved: isResolved,
        acknowledgement: null,
        ...(isResolved ? { resolution: null } : {}),
      };
    }

    // The latest of the rows, as who and when; undefined for none.
    const latest: (
      rows: Array<TimeoutTimelineRow>,
    ) => OnCallTimeoutRecordChange | undefined = (
      rows: Array<TimeoutTimelineRow>,
    ): OnCallTimeoutRecordChange | undefined => {
      const row: TimeoutTimelineRow | undefined = rows[rows.length - 1];

      return row
        ? {
            createdByUserId: row.createdByUserId || null,
            startsAt: row.startsAt || null,
          }
        : undefined;
    };

    const acknowledgement: OnCallTimeoutRecordChange | undefined = latest(
      AcknowledgedStateUtil.getAcknowledgementRows({
        list: access.list,
        states: states,
        timeline: timeline,
      }),
    );

    const resolution: OnCallTimeoutRecordChange | undefined = isResolved
      ? latest(
          ResolvedStateUtil.getResolutionRows({
            list: access.list,
            states: states,
            timeline: timeline,
          }),
        )
      : undefined;

    return {
      isAcknowledged: isAcknowledged,
      isResolved: isResolved,
      ...(acknowledgement ? { acknowledgement: acknowledgement } : {}),
      ...(resolution ? { resolution: resolution } : {}),
    };
  }

  /*
   * A RECORD'S STATE CHANGED: every state timeline asks this once the
   * change is saved, for the record's current state.
   *
   *   - Resolved: every clock of the record stops - nothing is left to page
   *     again about.
   *   - Acknowledged, from a state that was not: a new acknowledgement. The
   *     clock of every policy that paged about the record and pages again
   *     after an acknowledgement starts now, on the policy's latest run for
   *     the record.
   *   - Anything else - moving on within the acknowledged states, say -
   *     leaves the clocks alone.
   *
   * Every change is handed on to the pages that go on until answered, too
   * (OnCallPersonPageAnswer): its author, paged about the record by a page a
   * person asked for or a policy a person started by hand, answers their
   * page by acknowledging it. Here, as the one hook every state timeline
   * calls, with the states it reads anyway.
   *
   * Never throws: a clock that could not start is logged, and the state
   * change stands.
   */
  @CaptureSpan()
  public static async onRecordStateChanged(data: {
    kind: OnCallTimeoutRecordKind;
    recordId: ObjectID;
    projectId: ObjectID;
    // The record's state now, and the state it moved from (none for its first).
    stateId: ObjectID;
    previousStateId?: ObjectID | null | undefined;
    // Who changed it; none for a change OneUptime made on its own.
    changedByUserId?: ObjectID | null | undefined;
  }): Promise<void> {
    try {
      const access: TimeoutRecordAccess = RECORD_ACCESS[data.kind];
      const states: Array<unknown> = await access.readStates(data.projectId);

      const isResolved: boolean = ResolvedStateUtil.isResolved({
        list: access.list,
        states: states,
        stateId: data.stateId,
      });

      await OnCallPersonPageAnswer.onRecordStateChanged({
        kind: data.kind,
        recordId: data.recordId,
        projectId: data.projectId,
        changedByUserId: data.changedByUserId,
        isAcknowledged: AcknowledgedStateUtil.isAcknowledged({
          list: access.list,
          states: states,
          stateId: data.stateId,
        }),
        isResolved: isResolved,
      });

      if (isResolved) {
        await this.stopEveryClockOfRecord({
          access: access,
          recordId: data.recordId,
        });

        return;
      }

      const isAcknowledged: boolean = AcknowledgedStateUtil.isAcknowledged({
        list: access.list,
        states: states,
        stateId: data.stateId,
      });

      const wasAcknowledged: boolean = data.previousStateId
        ? AcknowledgedStateUtil.isAcknowledged({
            list: access.list,
            states: states,
            stateId: data.previousStateId,
          })
        : false;

      if (!isAcknowledged || wasAcknowledged) {
        return;
      }

      await this.startClocksOfRecord({
        access: access,
        recordId: data.recordId,
        startedAt: OneUptimeDate.getCurrentDate(),
      });
    } catch (err) {
      logger.error(
        `Could not start or stop the acknowledgement timeout of ${data.kind} ${data.recordId.toString()} after its state changed.`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      logger.error(err as Error);
    }
  }

  /*
   * RECORDS OF ONE KIND MOVED INTO ONE STATE TOGETHER, BY ONEUPTIME - an
   * episode's alerts with it, an incident's linked alerts (AlertStatesChange,
   * #12329): what onRecordStateChanged does for each of them, with one read
   * of their runs for them all, and one write of each kind its clocks need.
   *
   *   - Resolved: every clock of each of them stops.
   *   - Acknowledged: the clocks of each one that was not acknowledged before
   *     start now, each on its policy's latest run for it.
   *
   * Nobody changed them, so no page is answered (OnCallPersonPageAnswer).
   * Never throws: a clock that could not start is logged, and the state
   * changes stand.
   */
  @CaptureSpan()
  public static async onRecordsStateChanged(data: {
    kind: OnCallTimeoutRecordKind;
    projectId: ObjectID;
    // The state they are in now.
    stateId: ObjectID;
    // Each, with the state it moved from (none for its first).
    records: Array<{
      recordId: ObjectID;
      previousStateId?: ObjectID | null | undefined;
    }>;
  }): Promise<void> {
    if (data.records.length === 0) {
      return;
    }

    try {
      const access: TimeoutRecordAccess = RECORD_ACCESS[data.kind];
      const states: Array<unknown> = await access.readStates(data.projectId);

      if (
        ResolvedStateUtil.isResolved({
          list: access.list,
          states: states,
          stateId: data.stateId,
        })
      ) {
        await this.stopEveryClockOfRecords({
          access: access,
          recordIds: data.records.map(
            (record: { recordId: ObjectID }): ObjectID => {
              return record.recordId;
            },
          ),
        });

        return;
      }

      if (
        !AcknowledgedStateUtil.isAcknowledged({
          list: access.list,
          states: states,
          stateId: data.stateId,
        })
      ) {
        return;
      }

      // A new acknowledgement only: moving on within the acknowledged states starts nothing.
      const acknowledgedNow: Array<ObjectID> = [];

      for (const record of data.records) {
        const wasAcknowledged: boolean = record.previousStateId
          ? AcknowledgedStateUtil.isAcknowledged({
              list: access.list,
              states: states,
              stateId: record.previousStateId,
            })
          : false;

        if (!wasAcknowledged) {
          acknowledgedNow.push(record.recordId);
        }
      }

      if (acknowledgedNow.length === 0) {
        return;
      }

      await this.startClocksOfRecords({
        access: access,
        recordIds: acknowledgedNow,
        startedAt: OneUptimeDate.getCurrentDate(),
      });
    } catch (err) {
      logger.error(
        `Could not start or stop the acknowledgement timeouts of ${data.records.length} ${data.kind}s after their state changed together.`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      logger.error(err as Error);
    }
  }

  /*
   * A PAGE OF A RUN WAS ACKNOWLEDGED (UserOnCallLogTimelineService), once
   * the record it pages about is acknowledged too: a new acknowledgement.
   * When the run is its policy's latest for the record, and the policy pages
   * again after an acknowledgement, the clock starts again at
   * `acknowledgedAt` - how a page again is answered. Never throws.
   */
  @CaptureSpan()
  public static async onPageAcknowledged(data: {
    executionLogId: ObjectID;
    acknowledgedAt: Date;
  }): Promise<void> {
    try {
      const run: OnCallDutyPolicyExecutionLog | null =
        await OnCallDutyPolicyExecutionLogService.findOneById({
          id: data.executionLogId,
          select: {
            _id: true,
            onCallDutyPolicyId: true,
            triggeredByIncidentId: true,
            triggeredByAlertId: true,
            triggeredByAlertEpisodeId: true,
            triggeredByIncidentEpisodeId: true,
            isObserverPage: true,
            onCallDutyPolicy: {
              _id: true,
              isArchived: true,
              acknowledgementTimeoutInMinutes: true,
            },
          },
          props: { isRoot: true },
        });

      const record: {
        kind: OnCallTimeoutRecordKind;
        recordId: ObjectID;
      } | null = run ? this.getRunRecord(run) : null;

      if (
        !run ||
        !run.onCallDutyPolicyId ||
        !record ||
        !this.doesPolicyPageAgain(run)
      ) {
        return;
      }

      const state: OnCallTimeoutRecordState | null =
        await this.readRecordState(record);

      if (!state || !state.isAcknowledged || state.isResolved) {
        return;
      }

      await this.startClock({
        access: RECORD_ACCESS[record.kind],
        recordId: record.recordId,
        onCallDutyPolicyId: run.onCallDutyPolicyId,
        startedAt: data.acknowledgedAt,
        onlyOnRunId: run.id!,
      });
    } catch (err) {
      logger.error(
        `Could not start the acknowledgement timeout again after a page of on-call execution log ${data.executionLogId.toString()} was acknowledged.`,
      );
      logger.error(err as Error);
    }
  }

  /*
   * ONE RUN OF THE WORKER: every running clock, each paged again about when
   * it has run out (pageAgainIfDue). One clock that fails is logged and the
   * others go on. Never throws.
   */
  @CaptureSpan()
  public static async run(
    now?: Date | undefined,
  ): Promise<Array<OnCallPageAgainResult>> {
    const at: Date = now || OneUptimeDate.getCurrentDate();
    const results: Array<OnCallPageAgainResult> = [];

    /*
     * Pages again whose process stopped between their clock stop and their
     * start (issue #8549), first: a clock given back runs out at once, and
     * is paged again by this very tick.
     */
    await this.settlePagesAgainInFlight(at);

    let runs: Array<OnCallDutyPolicyExecutionLog> = [];

    try {
      runs = await OnCallDutyPolicyExecutionLogService.findAllBy({
        query: {
          acknowledgementTimeoutStartedAt: QueryHelper.notNull(),
        },
        select: CLOCK_RUN_SELECT,
        props: { isRoot: true },
      });
    } catch (err) {
      logger.error(
        "Could not read the running acknowledgement timeouts; trying again in a minute.",
      );
      logger.error(err as Error);
      return results;
    }

    for (const run of runs) {
      try {
        results.push(await this.pageAgainIfDue({ run: run, now: at }));
      } catch (err) {
        logger.error(
          `Could not page again for on-call execution log ${run.id?.toString()}; its clock runs on.`,
          { projectId: run.projectId?.toString() } as LogAttributes,
        );
        logger.error(err as Error);
      }
    }

    return results;
  }

  /*
   * One running clock, at `now` (see the header): stops it, leaves it, or
   * pages again. `run` is the run as the worker read it (CLOCK_RUN_SELECT).
   */
  @CaptureSpan()
  public static async pageAgainIfDue(data: {
    run: OnCallDutyPolicyExecutionLog;
    now: Date;
  }): Promise<OnCallPageAgainResult> {
    const run: OnCallDutyPolicyExecutionLog = data.run;
    const runId: ObjectID = run.id!;
    const startedAt: Date | undefined = run.acknowledgementTimeoutStartedAt
      ? OneUptimeDate.fromString(run.acknowledgementTimeoutStartedAt)
      : undefined;

    if (!startedAt) {
      return { runId: runId, outcome: OnCallPageAgainOutcome.NotDue };
    }

    // The policy as it is now.
    if (!run.onCallDutyPolicyId || !run.onCallDutyPolicy) {
      return await this.stop({
        run: run,
        startedAt: startedAt,
        because: OnCallAcknowledgementTimeoutStop.PolicyGone,
      });
    }

    if (run.onCallDutyPolicy.isArchived === true) {
      return await this.stop({
        run: run,
        startedAt: startedAt,
        because: OnCallAcknowledgementTimeoutStop.PolicyArchived,
      });
    }

    const minutes: number | null = getOnCallAcknowledgementTimeoutInMinutes(
      run.onCallDutyPolicy,
    );

    if (minutes === null) {
      return await this.stop({
        run: run,
        startedAt: startedAt,
        because: OnCallAcknowledgementTimeoutStop.TimeoutOff,
      });
    }

    if (
      !isOnCallAcknowledgementTimeoutDue({
        startedAt: startedAt,
        minutes: minutes,
        now: data.now,
      })
    ) {
      return { runId: runId, outcome: OnCallPageAgainOutcome.NotDue };
    }

    // The record as it is now.
    const record: {
      kind: OnCallTimeoutRecordKind;
      recordId: ObjectID;
    } | null = this.getRunRecord(run);

    const state: OnCallTimeoutRecordState | null = record
      ? await this.readRecordState(record)
      : null;

    if (!record || !state) {
      return await this.stop({
        run: run,
        startedAt: startedAt,
        because: OnCallAcknowledgementTimeoutStop.RecordGone,
      });
    }

    if (state.isResolved) {
      return await this.stop({
        run: run,
        startedAt: startedAt,
        because: OnCallAcknowledgementTimeoutStop.RecordResolved,
      });
    }

    if (!state.isAcknowledged) {
      return await this.stop({
        run: run,
        startedAt: startedAt,
        because: OnCallAcknowledgementTimeoutStop.RecordNotAcknowledged,
      });
    }

    /*
     * A run of the policy a person started by hand is still paging about the
     * record (OnCallPolicyStartedByHand): it goes on until one of its people
     * answers it, whoever acknowledged the record, so its people are being
     * paged already. Paging again on top of it would page them twice. The
     * clock runs on: an answer starts it again (onPageAcknowledged), and a
     * run that ends with nobody answering leaves it to page again then.
     */
    if (
      await this.isPolicyStillPagingByHand({
        access: RECORD_ACCESS[record.kind],
        recordId: record.recordId,
        onCallDutyPolicyId: run.onCallDutyPolicyId,
      })
    ) {
      return { runId: runId, outcome: OnCallPageAgainOutcome.StillPaging };
    }

    const pagesAgainSoFar: number = await this.countPagesAgain({
      access: RECORD_ACCESS[record.kind],
      recordId: record.recordId,
      onCallDutyPolicyId: run.onCallDutyPolicyId,
    });

    if (!hasOnCallPagesAgainLeft(pagesAgainSoFar)) {
      return await this.stop({
        run: run,
        startedAt: startedAt,
        because: OnCallAcknowledgementTimeoutStop.NoPagesAgainLeft,
      });
    }

    const pageAgainNumber: number = pagesAgainSoFar + 1;

    /*
     * When the page again was due, for its time to send (OnCallPageTiming,
     * issue #6708): when its clock ran out - the moment this worker decided
     * it is due by (isOnCallAcknowledgementTimeoutDue), however late the
     * worker got to it - or, for a timeout cut past that moment, when the
     * policy was changed (issue #6847). Read once, for the page again and
     * for a later tick that starts it in its place.
     */
    const pageAgainDueAt: Date = getOnCallPageAgainDueAt({
      startedAt: startedAt,
      minutes: minutes,
      policyChangedAt: run.onCallDutyPolicy.updatedAt,
    });

    /*
     * The page again, kept in flight from just before its clock stop until
     * its start is kept (OnCallPageAgainClaimsInFlight, issue #8549): a
     * process that stops in between - before its run is written, or just
     * after - is settled by a later tick (settlePagesAgainInFlight), rather
     * than leaving the clock stopped and nobody reminded.
     */
    const claim: OnCallPageAgainClaim = {
      claimedAt: data.now,
      clockStartedAt: startedAt,
      pageAgainNumber: pageAgainNumber,
      startAtRuleId: run.lastExecutedEscalationRuleId?.toString() || null,
      acknowledgedByUserId: null,
      minutes: minutes,
      dueAt: pageAgainDueAt,
      pageAgainRunId: null,
    };

    await OnCallPageAgainClaimsInFlight.keep(runId, claim);

    /*
     * Claimed: the clock is stopped as it was read. Whoever stops it pages
     * again; a tick that lost, or a clock an acknowledgement just started
     * again, does nothing.
     */
    const claimed: boolean =
      await OnCallDutyPolicyExecutionLogService.stopAcknowledgementTimeoutClock(
        {
          executionLogId: runId,
          expectedStartedAt: startedAt,
        },
      );

    if (!claimed) {
      await OnCallPageAgainClaimsInFlight.forget(runId);
      return { runId: runId, outcome: OnCallPageAgainOutcome.TakenElsewhere };
    }

    const acknowledgedByUserId: ObjectID | null =
      run.acknowledgedByUserId ||
      (await this.readAcknowledger({
        access: RECORD_ACCESS[record.kind],
        recordId: record.recordId,
      }));

    claim.acknowledgedByUserId = acknowledgedByUserId?.toString() || null;
    await OnCallPageAgainClaimsInFlight.keep(runId, claim);

    logger.debug(
      `The ${record.kind} ${record.recordId.toString()} is still not resolved ${minutes} minutes after it was acknowledged: on-call execution log ${runId.toString()} pages again (${pageAgainNumber}).`,
      { projectId: run.projectId?.toString() } as LogAttributes,
    );

    /*
     * The page again's run, once it is written. One that never was - the
     * database failed as it was written - has nobody to page and no run to
     * hand on, and the clock stopped above would never run out again: it
     * is given back, so the next tick pages again (issue #8514).
     */
    const created: { runId: ObjectID | null } = { runId: null };
    let pageAgainRunId: ObjectID | null;

    try {
      pageAgainRunId = await OnCallDutyPolicyExecutionLogService.startPageAgain(
        {
          projectId: run.projectId!,
          onCallDutyPolicyId: run.onCallDutyPolicyId,
          triggeredByIncidentId: run.triggeredByIncidentId,
          triggeredByAlertId: run.triggeredByAlertId,
          triggeredByAlertEpisodeId: run.triggeredByAlertEpisodeId,
          triggeredByIncidentEpisodeId: run.triggeredByIncidentEpisodeId,
          userNotificationEventType: run.userNotificationEventType!,
          pageAgainNumber: pageAgainNumber,
          minutes: minutes,
          recordKind: record.kind,
          startAtRuleId: run.lastExecutedEscalationRuleId || undefined,
          acknowledgedByUserId: acknowledgedByUserId || undefined,
          /*
           * Its page is timed from when it was due (pageAgainDueAt, above):
           * when the clock ran out, however late the worker got to it, or
           * when a timeout cut past that moment was changed.
           */
          dueAt: pageAgainDueAt,
          onRunCreated: async (
            pageAgainRunIdCreated: ObjectID,
          ): Promise<void> => {
            created.runId = pageAgainRunIdCreated;

            // Its run is written: a later tick keeps its start, if its process stops now.
            claim.pageAgainRunId = pageAgainRunIdCreated.toString();
            await OnCallPageAgainClaimsInFlight.keep(runId, claim);
          },
        },
      );
    } catch (err) {
      if (!created.runId) {
        await OnCallDutyPolicyExecutionLogService.restartAcknowledgementTimeoutClock(
          {
            executionLogId: runId,
            startedAt: startedAt,
          },
        );
      }

      await OnCallPageAgainClaimsInFlight.forget(runId);

      throw err;
    }

    await OnCallPageAgainClaimsInFlight.forget(runId);

    return {
      runId: runId,
      outcome: OnCallPageAgainOutcome.PagedAgain,
      pageAgainRunId: pageAgainRunId || undefined,
      pageAgainNumber: pageAgainNumber,
    };
  }

  /*
   * Whether a run is over for its people: the run is a page again
   * (isOnCallPageAgainRun) and somebody acknowledged it, or its record is
   * resolved - what ends a page again, since its record was acknowledged
   * all along. A page a person asked for (OnCallPersonPage) ends the same
   * way: somebody it paged answered it, or its record is resolved. Any
   * other run is over once its record is acknowledged, and is not asked
   * here. Returns why it is over - "this page again is acknowledged", "this
   * page is acknowledged", "incident is resolved" - or null.
   */
  @CaptureSpan()
  public static async getPageAgainOverReason(data: {
    run: {
      pageAgainNumber?: number | null | undefined;
      acknowledgedAt?: Date | null | undefined;
    };
    kind: OnCallTimeoutRecordKind;
    recordId: ObjectID;
  }): Promise<string | null> {
    if (data.run.acknowledgedAt) {
      return isOnCallPageAgainRun(data.run)
        ? ON_CALL_PAGE_OVER_PAGE_AGAIN_ACKNOWLEDGED_REASON
        : ON_CALL_PAGE_OVER_PAGE_ACKNOWLEDGED_REASON;
    }

    const state: OnCallTimeoutRecordState | null = await this.readRecordState({
      kind: data.kind,
      recordId: data.recordId,
    });

    if (!state) {
      return getOnCallPageOverRecordDeletedReason(data.kind);
    }

    return state.isResolved
      ? getOnCallPageOverRecordResolvedReason(data.kind)
      : null;
  }

  /*
   * ACKNOWLEDGES A PERSON'S PAGES AGAIN ABOUT A RECORD - from the Dashboard
   * and the app, signed in as them (OnCallPagePassOnAPI). A page again's
   * record was acknowledged all along, so the record's own Acknowledge is
   * not offered; the person acknowledges their page instead, as its link, a
   * call's 1 or a text would (UserOnCallLogTimelineService.acknowledgePage):
   * their notifications still due stop, the page again is answered and ends,
   * and the clock starts again.
   *
   * So is a page a person asked for (OnCallPersonPage) or a policy a person
   * started by hand (OnCallPolicyStartedByHand) about a record somebody
   * acknowledged already: it goes on until one of its people answers it, and
   * this is how they answer it there (isOnCallPageAnsweredAsAPage). Never an
   * observer's page, which is marked seen instead.
   *
   * Only the person's own pages of those kinds that are still going out to
   * them; nothing once the record is resolved (every page of it is over).
   * Returns how many it acknowledged: none is an answer too - not paged, or
   * answered already.
   */
  @CaptureSpan()
  public static async acknowledgePagesAgainForRecord(data: {
    userId: ObjectID;
    projectId: ObjectID;
    recordType: OnCallPageRecordType;
    recordId: ObjectID;
  }): Promise<number> {
    const kind: OnCallTimeoutRecordKind = RECORD_KIND_OF_PAGE[data.recordType];
    const access: TimeoutRecordAccess = RECORD_ACCESS[kind];

    const logs: Array<UserOnCallLog> = await UserOnCallLogService.findBy({
      query: {
        projectId: data.projectId,
        userId: data.userId,
        status: QueryHelper.any(OPEN_PAGE_STATUSES),
        [access.runColumn]: data.recordId,
      },
      select: {
        _id: true,
        userId: true,
        onCallDutyPolicyExecutionLogId: true,
        onCallDutyPolicyExecutionLogTimelineId: true,
        triggeredByIncidentId: true,
        triggeredByAlertId: true,
        triggeredByAlertEpisodeId: true,
        triggeredByIncidentEpisodeId: true,
        // What tells the kinds answered as a page apart, and the answer.
        onCallDutyPolicyExecutionLog: {
          pageAgainNumber: true,
          acknowledgedAt: true,
          onCallDutyPolicyId: true,
          triggeredByUserId: true,
          triggeredByWorkflowId: true,
          isObserverPage: true,
          userNotificationEventType: true,
        },
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    const pagesAgain: Array<UserOnCallLog> = logs.filter(
      (log: UserOnCallLog): boolean => {
        return (
          isOnCallPageAnsweredAsAPage(log.onCallDutyPolicyExecutionLog) &&
          !log.onCallDutyPolicyExecutionLog?.acknowledgedAt
        );
      },
    );

    if (pagesAgain.length === 0) {
      return 0;
    }

    const state: OnCallTimeoutRecordState | null = await this.readRecordState({
      kind: kind,
      recordId: data.recordId,
    });

    // Resolved, or gone: every page of it is over, with nothing to answer.
    if (!state || state.isResolved) {
      return 0;
    }

    const acknowledgedAt: Date = OneUptimeDate.getCurrentDate();

    for (const log of pagesAgain) {
      await UserOnCallLogTimelineService.acknowledgePage({
        userOnCallLogId: log.id!,
        userId: data.userId,
        onCallDutyPolicyExecutionLogId: log.onCallDutyPolicyExecutionLogId,
        onCallDutyPolicyExecutionLogTimelineId:
          log.onCallDutyPolicyExecutionLogTimelineId,
        triggeredByIncidentId: log.triggeredByIncidentId,
        triggeredByAlertId: log.triggeredByAlertId,
        triggeredByAlertEpisodeId: log.triggeredByAlertEpisodeId,
        triggeredByIncidentEpisodeId: log.triggeredByIncidentEpisodeId,
        acknowledgedAt: acknowledgedAt,
      });
    }

    return pagesAgain.length;
  }

  /*
   * Whether a run's policy pages again after an acknowledgement, as read with
   * it. An observer's page never does (OnCallObserverPage): getting the
   * record resolved is its responders' work, and the run is read with
   * isObserverPage wherever this is asked.
   */
  private static doesPolicyPageAgain(
    run: OnCallDutyPolicyExecutionLog,
  ): boolean {
    return Boolean(
      !isOnCallObserverPage(run) &&
        run.onCallDutyPolicy &&
        run.onCallDutyPolicy.isArchived !== true &&
        getOnCallAcknowledgementTimeoutInMinutes(run.onCallDutyPolicy) !== null,
    );
  }

  // Stops a clock that has nothing left to count for, as it was read.
  private static async stop(data: {
    run: OnCallDutyPolicyExecutionLog;
    startedAt: Date;
    because: OnCallAcknowledgementTimeoutStop;
  }): Promise<OnCallPageAgainResult> {
    const stopped: boolean =
      await OnCallDutyPolicyExecutionLogService.stopAcknowledgementTimeoutClock(
        {
          executionLogId: data.run.id!,
          expectedStartedAt: data.startedAt,
        },
      );

    return stopped
      ? {
          runId: data.run.id!,
          outcome: OnCallPageAgainOutcome.Stopped,
          stoppedBecause: data.because,
        }
      : { runId: data.run.id!, outcome: OnCallPageAgainOutcome.TakenElsewhere };
  }

  /*
   * The clock of every policy that paged about a record and pages again
   * after an acknowledgement starts, each on the policy's latest run for it.
   */
  private static async startClocksOfRecord(data: {
    access: TimeoutRecordAccess;
    recordId: ObjectID;
    startedAt: Date;
  }): Promise<void> {
    const runs: Array<OnCallDutyPolicyExecutionLog> =
      await OnCallDutyPolicyExecutionLogService.findBy({
        query: {
          [data.access.runColumn]: data.recordId,
          onCallDutyPolicyId: QueryHelper.notNull(),
        },
        select: {
          _id: true,
          onCallDutyPolicyId: true,
          isObserverPage: true,
          onCallDutyPolicy: {
            _id: true,
            isArchived: true,
            acknowledgementTimeoutInMinutes: true,
          },
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    const policyIds: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const run of runs) {
      if (run.onCallDutyPolicyId && this.doesPolicyPageAgain(run)) {
        policyIds.set(
          run.onCallDutyPolicyId.toString().toLowerCase(),
          run.onCallDutyPolicyId,
        );
      }
    }

    for (const onCallDutyPolicyId of policyIds.values()) {
      await this.startClock({
        access: data.access,
        recordId: data.recordId,
        onCallDutyPolicyId: onCallDutyPolicyId,
        startedAt: data.startedAt,
      });
    }
  }

  /*
   * Starts one policy's clock for a record at `startedAt`, on the policy's
   * latest run for it - only when that is `onlyOnRunId`, when given - and
   * stops any other of its runs' clocks, so there is one. A policy that has
   * paged again as often as it may starts no clock.
   */
  private static async startClock(data: {
    access: TimeoutRecordAccess;
    recordId: ObjectID;
    onCallDutyPolicyId: ObjectID;
    startedAt: Date;
    onlyOnRunId?: ObjectID | undefined;
  }): Promise<void> {
    /*
     * The policy's runs that paged responders: an observer's page of the
     * same policy for the record (OnCallObserverPage) has no clock of its
     * own, and is no run to page again from.
     */
    const runs: Array<OnCallDutyPolicyExecutionLog> = (
      await this.readPolicyRunsForRecord(data)
    ).filter((run: OnCallDutyPolicyExecutionLog): boolean => {
      return !isOnCallObserverPage(run);
    });

    await this.startClockOfRuns({
      runs: runs,
      startedAt: data.startedAt,
      onlyOnRunId: data.onlyOnRunId,
    });
  }

  /*
   * Starts a policy's clock for a record on the latest of `runs` - its runs
   * for the record that paged responders, the latest first - and stops any
   * other of their clocks (startClock).
   */
  private static async startClockOfRuns(data: {
    runs: Array<OnCallDutyPolicyExecutionLog>;
    startedAt: Date;
    onlyOnRunId?: ObjectID | undefined;
  }): Promise<void> {
    const plan: ClockOfRunsPlan | null = this.planClockOfRuns(data);

    if (!plan) {
      return;
    }

    for (const stop of plan.stops) {
      await OnCallDutyPolicyExecutionLogService.stopAcknowledgementTimeoutClock(
        stop,
      );
    }

    await OnCallDutyPolicyExecutionLogService.startAcknowledgementTimeoutClock({
      executionLogId: plan.start,
      startedAt: data.startedAt,
    });
  }

  /*
   * What starting a policy's clock for a record on the latest of `runs`
   * takes (startClockOfRuns): that run's clock starts, and every other of
   * their clocks stops. None when the policy has paged again as often as it
   * may, or its latest run is not `onlyOnRunId`, when given.
   */
  private static planClockOfRuns(data: {
    runs: Array<OnCallDutyPolicyExecutionLog>;
    onlyOnRunId?: ObjectID | undefined;
  }): ClockOfRunsPlan | null {
    const runs: Array<OnCallDutyPolicyExecutionLog> = data.runs;
    const latest: OnCallDutyPolicyExecutionLog | undefined = runs[0];

    if (!latest || !latest.id) {
      return null;
    }

    if (
      data.onlyOnRunId &&
      latest.id.toString().toLowerCase() !==
        data.onlyOnRunId.toString().toLowerCase()
    ) {
      return null;
    }

    if (!hasOnCallPagesAgainLeft(this.getPagesAgainSoFar(runs))) {
      return null;
    }

    const stops: Array<RunClock> = [];

    for (const run of runs.slice(1)) {
      if (run.id && run.acknowledgementTimeoutStartedAt) {
        stops.push({
          executionLogId: run.id,
          expectedStartedAt: OneUptimeDate.fromString(
            run.acknowledgementTimeoutStartedAt,
          ),
        });
      }
    }

    return { start: latest.id, stops: stops };
  }

  // Every clock of a record stops: it is resolved.
  private static async stopEveryClockOfRecord(data: {
    access: TimeoutRecordAccess;
    recordId: ObjectID;
  }): Promise<void> {
    const runs: Array<OnCallDutyPolicyExecutionLog> =
      await OnCallDutyPolicyExecutionLogService.findBy({
        query: {
          [data.access.runColumn]: data.recordId,
          acknowledgementTimeoutStartedAt: QueryHelper.notNull(),
        },
        select: {
          _id: true,
          acknowledgementTimeoutStartedAt: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    for (const run of runs) {
      if (run.id && run.acknowledgementTimeoutStartedAt) {
        await OnCallDutyPolicyExecutionLogService.stopAcknowledgementTimeoutClock(
          {
            executionLogId: run.id,
            expectedStartedAt: OneUptimeDate.fromString(
              run.acknowledgementTimeoutStartedAt,
            ),
          },
        );
      }
    }
  }

  /*
   * Every clock of each of the records stops: they are resolved. One read of
   * their runs whose clocks run, and one write stopping them all - each if
   * it still reads what was read, as stopEveryClockOfRecord stops one.
   */
  private static async stopEveryClockOfRecords(data: {
    access: TimeoutRecordAccess;
    recordIds: Array<ObjectID>;
  }): Promise<void> {
    const runs: Array<OnCallDutyPolicyExecutionLog> =
      await OnCallDutyPolicyExecutionLogService.findBy({
        query: {
          [data.access.runColumn]: QueryHelper.any(data.recordIds),
          acknowledgementTimeoutStartedAt: QueryHelper.notNull(),
        },
        select: {
          _id: true,
          acknowledgementTimeoutStartedAt: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    const clocks: Array<RunClock> = [];

    for (const run of runs) {
      if (run.id && run.acknowledgementTimeoutStartedAt) {
        clocks.push({
          executionLogId: run.id,
          expectedStartedAt: OneUptimeDate.fromString(
            run.acknowledgementTimeoutStartedAt,
          ),
        });
      }
    }

    await OnCallDutyPolicyExecutionLogService.stopAcknowledgementTimeoutClocks(
      clocks,
    );
  }

  /*
   * startClocksOfRecord for each of the records, with one read of their
   * runs - every run of a policy about them, the latest first, which is
   * what startClock reads of each record and policy - for them all, and one
   * write stopping the clocks that stop and one starting those that start.
   */
  private static async startClocksOfRecords(data: {
    access: TimeoutRecordAccess;
    recordIds: Array<ObjectID>;
    startedAt: Date;
  }): Promise<void> {
    const runs: Array<OnCallDutyPolicyExecutionLog> =
      await OnCallDutyPolicyExecutionLogService.findBy({
        query: {
          [data.access.runColumn]: QueryHelper.any(data.recordIds),
          onCallDutyPolicyId: QueryHelper.notNull(),
        },
        select: {
          ...PAIR_RUN_SELECT,
          [data.access.runColumn]: true,
          onCallDutyPolicy: {
            _id: true,
            isArchived: true,
            acknowledgementTimeoutInMinutes: true,
          },
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    /*
     * A read that came back full may have left out the oldest runs, which
     * say how often a policy has paged again: each record is read on its
     * own instead, as one record's change reads it.
     */
    if (runs.length >= LIMIT_PER_PROJECT) {
      for (const recordId of data.recordIds) {
        await this.startClocksOfRecord({
          access: data.access,
          recordId: recordId,
          startedAt: data.startedAt,
        });
      }

      return;
    }

    // Each record's runs of each policy, the latest first, as they were read.
    const runsOfPairs: Map<
      string,
      Array<OnCallDutyPolicyExecutionLog>
    > = new Map<string, Array<OnCallDutyPolicyExecutionLog>>();

    for (const run of runs) {
      const recordId: ObjectID | undefined = run[data.access.runColumn];

      if (!recordId || !run.onCallDutyPolicyId) {
        continue;
      }

      const pair: string = `${recordId.toString().toLowerCase()} ${run.onCallDutyPolicyId.toString().toLowerCase()}`;
      runsOfPairs.set(pair, [...(runsOfPairs.get(pair) || []), run]);
    }

    const stops: Array<RunClock> = [];
    const starts: Array<ObjectID> = [];

    for (const runsOfPair of runsOfPairs.values()) {
      // The policy pages again after an acknowledgement (startClocksOfRecord).
      if (
        !runsOfPair.some((run: OnCallDutyPolicyExecutionLog): boolean => {
          return this.doesPolicyPageAgain(run);
        })
      ) {
        continue;
      }

      // Its runs that paged responders (startClock).
      const plan: ClockOfRunsPlan | null = this.planClockOfRuns({
        runs: runsOfPair.filter(
          (run: OnCallDutyPolicyExecutionLog): boolean => {
            return !isOnCallObserverPage(run);
          },
        ),
      });

      if (plan) {
        stops.push(...plan.stops);
        starts.push(plan.start);
      }
    }

    // As for one record: the other clocks stop before the latest starts.
    await OnCallDutyPolicyExecutionLogService.stopAcknowledgementTimeoutClocks(
      stops,
    );
    await OnCallDutyPolicyExecutionLogService.startAcknowledgementTimeoutClocks(
      {
        executionLogIds: starts,
        startedAt: data.startedAt,
      },
    );
  }

  /*
   * Whether a run of the policy a person started by hand
   * (OnCallPolicyStartedByHand) is still paging about the record, nobody it
   * paged having answered it yet.
   */
  private static async isPolicyStillPagingByHand(data: {
    access: TimeoutRecordAccess;
    recordId: ObjectID;
    onCallDutyPolicyId: ObjectID;
  }): Promise<boolean> {
    const runs: Array<OnCallDutyPolicyExecutionLog> =
      await this.readPolicyRunsForRecord(data);

    return runs.some((run: OnCallDutyPolicyExecutionLog): boolean => {
      return (
        isOnCallPolicyStartedByHand(run) &&
        !run.acknowledgedAt &&
        PAGING_RUN_STATUSES.includes(run.status as OnCallDutyPolicyStatus)
      );
    });
  }

  // A policy's runs for a record, the latest first.
  private static async readPolicyRunsForRecord(data: {
    access: TimeoutRecordAccess;
    recordId: ObjectID;
    onCallDutyPolicyId: ObjectID;
  }): Promise<Array<OnCallDutyPolicyExecutionLog>> {
    return await OnCallDutyPolicyExecutionLogService.findBy({
      query: {
        [data.access.runColumn]: data.recordId,
        onCallDutyPolicyId: data.onCallDutyPolicyId,
      },
      select: PAIR_RUN_SELECT,
      sort: {
        createdAt: SortOrder.Descending,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });
  }

  /*
   * SETTLES THE PAGES AGAIN A STOPPED PROCESS LEFT IN FLIGHT (issue #8549):
   * each one still in flight a while after its clock stop
   * (OnCallPageAgainClaimsInFlight). A page again whose run was never
   * written has its clock given back - this tick pages again; one whose run
   * was written has its start kept, for the stuck-run job and the
   * policy-run worker to start it from where it starts, the person who
   * acknowledged first. A run written whose id the process never kept is
   * found by its record and number. One that cannot be settled now is
   * tried at the next tick. Never throws.
   */
  private static async settlePagesAgainInFlight(now: Date): Promise<void> {
    const claims: Map<string, OnCallPageAgainClaim> =
      await OnCallPageAgainClaimsInFlight.readAll();

    for (const [id, claim] of claims) {
      if (!OnCallPageAgainClaimsInFlight.isToSettle(claim, now)) {
        continue;
      }

      const runId: ObjectID = new ObjectID(id);

      try {
        const pageAgainRunId: ObjectID | null = claim.pageAgainRunId
          ? new ObjectID(claim.pageAgainRunId)
          : await this.findPageAgainWritten({ runId: runId, claim: claim });

        if (pageAgainRunId) {
          const isKept: boolean =
            await OnCallDutyPolicyExecutionLogService.keepPageAgainStartIfMissing(
              {
                runId: pageAgainRunId,
                startAtRuleId: claim.startAtRuleId,
                acknowledgedByUserId: claim.acknowledgedByUserId,
                minutes: claim.minutes,
                dueAt: claim.dueAt,
              },
            );

          if (isKept) {
            logger.warn(
              `On-call execution log ${pageAgainRunId.toString()}: its page again's process stopped before it kept its start; kept now, for it to be started from where it starts.`,
            );
          }
        } else {
          // Only a clock still stopped: one an acknowledgement started again, or never stopped, runs on.
          const isGivenBack: boolean =
            await OnCallDutyPolicyExecutionLogService.restartAcknowledgementTimeoutClock(
              {
                executionLogId: runId,
                startedAt: claim.clockStartedAt,
                throwOnError: true,
              },
            );

          if (isGivenBack) {
            logger.warn(
              `On-call execution log ${runId.toString()}: its page again's process stopped before its run was written; its clock is given back, and it pages again.`,
            );
          }
        }

        await OnCallPageAgainClaimsInFlight.forget(runId);
      } catch (err) {
        logger.error(
          `Could not settle the page again in flight of on-call execution log ${runId.toString()}; tried again next tick.`,
        );
        logger.error(err as Error);
      }
    }
  }

  // The page again a stopped process wrote for a run, though it never kept its id: by its record and number.
  private static async findPageAgainWritten(data: {
    runId: ObjectID;
    claim: OnCallPageAgainClaim;
  }): Promise<ObjectID | null> {
    const run: OnCallDutyPolicyExecutionLog | null =
      await OnCallDutyPolicyExecutionLogService.findOneById({
        id: data.runId,
        select: RUN_RECORD_SELECT,
        props: { isRoot: true },
      });

    const record: {
      kind: OnCallTimeoutRecordKind;
      recordId: ObjectID;
    } | null = run ? this.getRunRecord(run) : null;

    if (!run || !record || !run.onCallDutyPolicyId) {
      return null;
    }

    const written: OnCallDutyPolicyExecutionLog | undefined = (
      await this.readPolicyRunsForRecord({
        access: RECORD_ACCESS[record.kind],
        recordId: record.recordId,
        onCallDutyPolicyId: run.onCallDutyPolicyId,
      })
    ).find((candidate: OnCallDutyPolicyExecutionLog): boolean => {
      return this.isPageAgainOfClaim(candidate, data.claim);
    });

    return written?.id || null;
  }

  /*
   * THE PAGE AGAIN IN FLIGHT OF A STUCK RUN (issues #8549, #8590), for the
   * stuck-run job to keep its start before it hands it over: after a
   * worker outage it may run before the page-again tick settles it. Found
   * by its run's id, or - its process stopped before it kept that id - as
   * the page again its claim wrote: a run of the same record and policy,
   * with its number, written once it was claimed. Null for none, and when
   * it cannot be read: the run is then handed over as any stuck run is.
   * Never throws.
   */
  public static async findPageAgainInFlightOfRun(data: {
    runId: ObjectID;
    pagesAgainInFlight: Map<string, OnCallPageAgainClaim>;
  }): Promise<OnCallPageAgainClaim | null> {
    const claims: Array<[string, OnCallPageAgainClaim]> = Array.from(
      data.pagesAgainInFlight.entries(),
    );

    const byRunId: [string, OnCallPageAgainClaim] | undefined = claims.find(
      ([, claim]: [string, OnCallPageAgainClaim]): boolean => {
        return claim.pageAgainRunId === data.runId.toString();
      },
    );

    if (byRunId) {
      return byRunId[1];
    }

    const withoutRunId: Array<[string, OnCallPageAgainClaim]> = claims.filter(
      ([, claim]: [string, OnCallPageAgainClaim]): boolean => {
        return !claim.pageAgainRunId;
      },
    );

    if (withoutRunId.length === 0) {
      return null;
    }

    try {
      const run: OnCallDutyPolicyExecutionLog | null =
        await OnCallDutyPolicyExecutionLogService.findOneById({
          id: data.runId,
          select: RUN_RECORD_SELECT,
          props: { isRoot: true },
        });

      const record: {
        kind: OnCallTimeoutRecordKind;
        recordId: ObjectID;
      } | null = run ? this.getRunRecord(run) : null;

      if (!run || !record || !run.onCallDutyPolicyId) {
        return null;
      }

      for (const [pagedRunId, claim] of withoutRunId) {
        if (!this.isPageAgainOfClaim(run, claim)) {
          continue;
        }

        // The run whose clock the page again stopped: the same record, of the same policy.
        const paged: OnCallDutyPolicyExecutionLog | null =
          await OnCallDutyPolicyExecutionLogService.findOneById({
            id: new ObjectID(pagedRunId),
            select: RUN_RECORD_SELECT,
            props: { isRoot: true },
          });

        const pagedRecord: {
          kind: OnCallTimeoutRecordKind;
          recordId: ObjectID;
        } | null = paged ? this.getRunRecord(paged) : null;

        if (
          paged &&
          pagedRecord &&
          paged.onCallDutyPolicyId?.toString() ===
            run.onCallDutyPolicyId.toString() &&
          pagedRecord.kind === record.kind &&
          pagedRecord.recordId.toString() === record.recordId.toString()
        ) {
          return claim;
        }
      }
    } catch (err) {
      logger.error(
        `Could not read the page again in flight of on-call execution log ${data.runId.toString()}; it is handed over as any stuck run is.`,
      );
      logger.error(err as Error);
    }

    return null;
  }

  // Whether a run is the page again a claim wrote: its number, written once it was claimed.
  private static isPageAgainOfClaim(
    run: OnCallDutyPolicyExecutionLog,
    claim: OnCallPageAgainClaim,
  ): boolean {
    return (
      isOnCallPageAgainRun(run) &&
      Number(run.pageAgainNumber) === claim.pageAgainNumber &&
      Boolean(run.createdAt) &&
      new Date(run.createdAt!).getTime() >=
        claim.claimedAt.getTime() - PAGE_AGAIN_WRITTEN_SLACK_MS
    );
  }

  // How many times a policy has paged again about a record: its latest page again's number.
  private static async countPagesAgain(data: {
    access: TimeoutRecordAccess;
    recordId: ObjectID;
    onCallDutyPolicyId: ObjectID;
  }): Promise<number> {
    return this.getPagesAgainSoFar(await this.readPolicyRunsForRecord(data));
  }

  private static getPagesAgainSoFar(
    runs: Array<OnCallDutyPolicyExecutionLog>,
  ): number {
    let count: number = 0;

    for (const run of runs) {
      if (isOnCallPageAgainRun(run)) {
        count = Math.max(count, Number(run.pageAgainNumber));
      }
    }

    return count;
  }

  /*
   * Who acknowledged a record last, by its state timeline: who moved it
   * into a state that counts as acknowledged, from one that did not, the
   * latest time it did. Null when nobody did by name - an API key, a
   * workflow - or it cannot be read.
   */
  private static async readAcknowledger(data: {
    access: TimeoutRecordAccess;
    recordId: ObjectID;
  }): Promise<ObjectID | null> {
    try {
      const record: TimeoutRecord | null = await data.access.readRecord(
        data.recordId,
      );

      if (!record) {
        return null;
      }

      const [states, timeline]: [Array<unknown>, Array<TimeoutTimelineRow>] =
        await Promise.all([
          data.access.readStates(record.projectId),
          data.access.readTimeline(data.recordId),
        ]);

      const acknowledgements: Array<TimeoutTimelineRow> =
        AcknowledgedStateUtil.getAcknowledgementRows({
          list: data.access.list,
          states: states,
          timeline: timeline,
        });

      return (
        acknowledgements[acknowledgements.length - 1]?.createdByUserId || null
      );
    } catch (err) {
      logger.error(
        `Could not read who acknowledged ${data.access.kind} ${data.recordId.toString()}; paging again without them.`,
      );
      logger.error(err as Error);
      return null;
    }
  }
}
