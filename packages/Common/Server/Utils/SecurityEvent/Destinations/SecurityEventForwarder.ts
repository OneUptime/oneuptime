import SecurityEventDestination from "../../../../Models/DatabaseModels/SecurityEventDestination";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject, JSONValue } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  SecurityEventDestinationDefinition,
  getSecurityEventDestinationDefinition,
} from "../../../../Types/SecurityEvent/Destinations/SecurityEventDestinationCatalog";
import SecurityEventDestinationScope from "../../../../Types/SecurityEvent/Destinations/SecurityEventDestinationScope";
import { SETUP_TEST_PRODUCT_NAME } from "../../../../Types/SecurityEvent/SecuritySetupTest";
import {
  SecurityEventRecord,
  readSecurityEventRecord,
} from "../../../../Utils/SecurityEvent/Destinations/SecurityEventRecord";
import SecurityEventDestinationService from "../../../Services/SecurityEventDestinationService";
import SecurityEventService, {
  SecurityEventArrivalKey,
  SecurityEventArrivalRange,
  compareSecurityEventArrivalKeys,
  readSecurityEventArrivalKey,
} from "../../../Services/SecurityEventService";
import Semaphore, { SemaphoreMutex } from "../../../Infrastructure/Semaphore";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import ConnectorErrorMessage from "../ConnectorErrorMessage";
import {
  SecurityProjectWatermark,
  SecurityProjectsStatement,
  buildForwardProjectsStatement,
  projectsWithTurnsDue,
  readWatermarks,
} from "../SecurityProjectReads";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import SecurityProjectWork, {
  SecurityProjectWorkDefinition,
  SecurityProjectWorkLease,
  UNLIMITED_SECURITY_PROJECT_WORK_LEASE,
} from "../SecurityProjectWork";
import SecurityEventDestinationRegistry from "./SecurityEventDestinationRegistry";
import {
  SecurityEventDestinationSettings,
  SecurityEventSendResult,
  SecurityEventSender,
} from "./Types";

/*
 * Sends each enabled Security Event Destination what arrived since its
 * cursor: every minute, a window at a time, oldest first.
 *
 *   - Events are read by when they ARRIVED (createdAt), so an event that
 *     happened a while before it reached OneUptime - an imported alert, a
 *     log scanned a minute later - is still sent, once. A window waits
 *     FORWARD_SETTLE_IN_SECONDS so the events of its last seconds have
 *     landed, and is read in a fixed order, so the same window reads the
 *     same way again.
 *   - Only the destination's project is read, only what it asked for (its
 *     detections, or every event), and never what was imported from the
 *     same product: Google SecOps is not sent its own alerts back. The
 *     setup test's simulated events are never sent anywhere.
 *   - A window is done when everything in it was sent or refused one by
 *     one. When the SIEM stops answering, the cursor stays at the window,
 *     with the last of its events already delivered, and the next run goes
 *     on from the event after it - nothing is sent twice, nothing skipped.
 *     A run sends at most FORWARD_MAX_EVENTS_PER_RUN events, for as long as
 *     its turn has time; one that stops part way through a window keeps its
 *     place the same way.
 *   - A page is read from the event the last one ended at, never at an
 *     offset into the window (#12243): an offset makes ClickHouse read and
 *     sort every event of the window before it again, so a window of fifty
 *     pages read fifty windows' worth. Once a window turns out to be longer
 *     than a page, where each of its pages ends is read once, and each page
 *     then reads only its own seconds of the table.
 *   - A destination that fell further behind than a day (it was off, or
 *     its SIEM was down) skips ahead to the last day rather than flood the
 *     SIEM with a backlog; the result says so.
 */

export const FORWARD_SETTLE_IN_SECONDS: number = 30;
export const FORWARD_WINDOW_IN_SECONDS: number = 5 * 60;
export const FORWARD_MAX_WINDOWS_PER_RUN: number = 12;
/*
 * The most events one run sends. A run that reaches it part way through a
 * window stops there, and the next goes on from the event after.
 */
export const FORWARD_MAX_EVENTS_PER_RUN: number = 50000;
export const FORWARD_PAGE_SIZE: number = 1000;
export const FORWARD_MAX_BACKLOG_IN_HOURS: number = 24;
// Events that happened this long before they arrived are not sent.
export const FORWARD_LATE_EVENT_WINDOW_IN_HOURS: number = 24;

export interface SecurityEventForwardResult {
  sent: number;
  rejected: number;
  rejectionReason: string;
  windows: number;
  skippedBacklog: boolean;
  failure: string;
  // The window the send stopped in, and how many of its events were delivered.
  partialWindowStart: string;
  partialWindowProcessed: number;
  /*
   * The last of them, by when it arrived (ISO) and its id: where the next
   * run goes on from (#12243). Empty when none of the window's were.
   */
  partialWindowLastArrivedAt: string;
  partialWindowLastId: string;
  sentFrom: string;
  sentTo: string;
}

/*
 * The work is spread by project (SecurityProjectWork): the cron queues one
 * turn for each project with an enabled destination.
 */
export const SECURITY_EVENT_FORWARD_PROJECT_WORK: SecurityProjectWorkDefinition =
  {
    jobName: "SecurityEvents:ForwardProject",
    key: "security-event-forward",
    maxConcurrentProjects: 8,
  };

function readCursor(value: string | undefined): Date | null {
  if (!value) {
    return null;
  }

  const date: Date = new Date(value);

  return Number.isNaN(date.getTime()) ? null : date;
}

function readNumber(value: JSONValue | undefined): number {
  const number: number = typeof value === "number" ? value : Number(value);

  return Number.isFinite(number) && number > 0 ? Math.trunc(number) : 0;
}

// The last event a stopped send delivered, as its result keeps it.
function readStoppedAt(result: JSONObject): SecurityEventArrivalKey | null {
  const lastArrivedAt: JSONValue | undefined =
    result["partialWindowLastArrivedAt"];
  const createdAt: Date | null = readCursor(
    typeof lastArrivedAt === "string" ? lastArrivedAt : undefined,
  );
  const id: JSONValue | undefined = result["partialWindowLastId"];

  if (!createdAt || typeof id !== "string" || !id) {
    return null;
  }

  return { createdAt, id };
}

/*
 * An event's place, as findArrivedEvents returned it. Every stored event
 * has one (createdAt and _id are required columns): one without would send
 * its page again, so it is an error, not a guess.
 */
function readPlace(row: JSONObject): SecurityEventArrivalKey {
  const place: SecurityEventArrivalKey | null =
    readSecurityEventArrivalKey(row);

  if (!place) {
    throw new Error(
      "A security event read to send has no arrival time or id, so where the send got to cannot be kept.",
    );
  }

  return place;
}

// Where a send stopped in a window, for the next run to go on from.
function keepPlace(
  result: SecurityEventForwardResult,
  data: {
    windowStart: Date;
    processed: number;
    after: SecurityEventArrivalKey | null;
  },
): void {
  result.partialWindowStart = data.windowStart.toISOString();
  result.partialWindowProcessed = data.processed;
  result.partialWindowLastArrivedAt = data.after
    ? data.after.createdAt.toISOString()
    : "";
  result.partialWindowLastId = data.after ? data.after.id : "";
}

// The first page end past an event: where the page after it stops.
function findPageEndAfter(
  ends: Array<SecurityEventArrivalKey>,
  after: SecurityEventArrivalKey,
): SecurityEventArrivalKey | null {
  for (const end of ends) {
    if (compareSecurityEventArrivalKeys(end, after) > 0) {
      return end;
    }
  }

  return null;
}

export default class SecurityEventForwarder {
  /*
   * The cron's half: the projects with an enabled destination, in one read,
   * and those with security events that arrived after what their sends
   * read through put in line (#12148) - a send that failed or stopped part
   * way has not read them, so it is tried again - or whose last send is a
   * few minutes old. Returns how many projects were put in line.
   */
  @CaptureSpan()
  public static async enqueueProjectsWithEnabledDestinations(
    now: Date = OneUptimeDate.getCurrentDate(),
  ): Promise<number> {
    const statement: SecurityProjectsStatement =
      buildForwardProjectsStatement();
    const watermarks: Array<SecurityProjectWatermark> = readWatermarks(
      await SecurityEventDestinationService.getRepository().manager.query(
        statement.sql,
        statement.params,
      ),
    );

    return SecurityProjectWork.enqueueProjects(
      SECURITY_EVENT_FORWARD_PROJECT_WORK,
      await projectsWithTurnsDue({
        watermarks,
        tableOf: (): string => {
          return AnalyticsTableName.SecurityEvent;
        },
        now,
      }),
      now,
    );
  }

  // One project's turn: a send to each of its enabled destinations.
  @CaptureSpan()
  public static async forwardProject(
    projectId: ObjectID,
    lease: SecurityProjectWorkLease = UNLIMITED_SECURITY_PROJECT_WORK_LEASE,
  ): Promise<void> {
    const destinations: Array<SecurityEventDestination> =
      await SecurityEventDestinationService.findAllBy({
        query: { projectId, isEnabled: true },
        select: {
          _id: true,
          projectId: true,
          provider: true,
          sendScope: true,
          cursor: true,
          lastSendResult: true,
        },
        sort: { _id: SortOrder.Ascending },
        props: { isRoot: true },
      });

    for (const destination of destinations) {
      if (!lease.hasTimeLeft()) {
        return;
      }

      await this.forwardWithLock(destination, lease);

      if (!(await lease.keep())) {
        return;
      }
    }
  }

  // One send per destination at a time, across every worker.
  private static async forwardWithLock(
    destination: SecurityEventDestination,
    lease: SecurityProjectWorkLease,
  ): Promise<void> {
    if (!destination.id || !destination.projectId) {
      return;
    }

    let mutex: SemaphoreMutex | null = null;

    try {
      mutex = await Semaphore.lock({
        namespace: "SecurityEventForward",
        key: destination.id.toString(),
        lockTimeout: 10 * 60 * 1000,
        acquireAttemptsLimit: 1,
      });
    } catch {
      // A send to this destination is already under way.
      return;
    }

    try {
      await this.forwardDestination(destination, { lease });
    } catch (error) {
      logger.error(
        `SecurityEventForwarder: destination ${destination.id.toString()} failed:`,
      );
      logger.error(error);

      const destinationId: ObjectID = destination.id;

      await ConnectorErrorMessage.recordFailure({
        label: `SecurityEventForwarder: destination ${destinationId.toString()}`,
        write: async (): Promise<void> => {
          await SecurityEventDestinationService.updateOneById({
            id: destinationId,
            data: {
              lastAttemptAt: OneUptimeDate.getCurrentDate(),
              lastError: ConnectorErrorMessage.toMessage(error),
            },
            props: { isRoot: true },
          });
        },
      });
    } finally {
      if (mutex) {
        await Semaphore.release(mutex).catch((): void => {
          // The lock runs out on its own.
        });
      }
    }
  }

  @CaptureSpan()
  public static async forwardDestination(
    destination: SecurityEventDestination,
    options: {
      sender?: SecurityEventSender | undefined;
      lease?: SecurityProjectWorkLease | undefined;
    } = {},
  ): Promise<SecurityEventForwardResult> {
    const lease: SecurityProjectWorkLease =
      options.lease || UNLIMITED_SECURITY_PROJECT_WORK_LEASE;
    const projectId: ObjectID = destination.projectId!;
    const definition: SecurityEventDestinationDefinition | undefined =
      getSecurityEventDestinationDefinition(destination.provider);

    if (!definition) {
      throw new Error(
        `Unknown destination provider "${String(destination.provider)}".`,
      );
    }

    const settings: SecurityEventDestinationSettings =
      await SecurityEventDestinationService.getSettings(destination);
    const sender: SecurityEventSender =
      options.sender ||
      SecurityEventDestinationRegistry.getSender(definition.provider);

    const now: Date = OneUptimeDate.getCurrentDate();
    const until: Date = OneUptimeDate.addRemoveSeconds(
      now,
      -FORWARD_SETTLE_IN_SECONDS,
    );
    const oldestAllowed: Date = OneUptimeDate.addRemoveHours(
      now,
      -FORWARD_MAX_BACKLOG_IN_HOURS,
    );

    let cursor: Date = readCursor(destination.cursor) || until;
    let skippedBacklog: boolean = false;

    /*
     * A send that stopped part way through a window goes on from the event
     * after the last one it delivered (#12243). A place kept before sends
     * kept that event - only how many of the window's were delivered - is
     * turned into it once, in the window's first read.
     */
    const previous: JSONObject = destination.lastSendResult || {};
    const resumes: boolean =
      previous["partialWindowStart"] === cursor.toISOString();
    let stoppedAt: SecurityEventArrivalKey | null = resumes
      ? readStoppedAt(previous)
      : null;
    let processedBefore: number = resumes
      ? readNumber(previous["partialWindowProcessed"])
      : 0;

    if (OneUptimeDate.isBefore(cursor, oldestAllowed)) {
      cursor = oldestAllowed;
      skippedBacklog = true;
      stoppedAt = null;
      processedBefore = 0;
    }

    const result: SecurityEventForwardResult = {
      sent: 0,
      rejected: 0,
      rejectionReason: "",
      windows: 0,
      skippedBacklog,
      failure: "",
      partialWindowStart: "",
      partialWindowProcessed: 0,
      partialWindowLastArrivedAt: "",
      partialWindowLastId: "",
      sentFrom: cursor.toISOString(),
      sentTo: cursor.toISOString(),
    };

    const findingsOnly: boolean =
      destination.sendScope !== SecurityEventDestinationScope.AllEvents;

    // Events read this run, against FORWARD_MAX_EVENTS_PER_RUN.
    let readThisRun: number = 0;

    while (
      OneUptimeDate.isBefore(cursor, until) &&
      result.windows < FORWARD_MAX_WINDOWS_PER_RUN
    ) {
      const nextEnd: Date = OneUptimeDate.addRemoveSeconds(
        cursor,
        FORWARD_WINDOW_IN_SECONDS,
      );
      const windowEnd: Date = OneUptimeDate.isBefore(nextEnd, until)
        ? nextEnd
        : until;
      const arrivals: SecurityEventArrivalRange = {
        projectId,
        arrivedAfter: cursor,
        arrivedUntil: windowEnd,
        happenedAfter: OneUptimeDate.addRemoveHours(
          cursor,
          -FORWARD_LATE_EVENT_WINDOW_IN_HOURS,
        ),
        findingsOnly,
        excludeProductNames: [
          ...definition.importedProductNames,
          SETUP_TEST_PRODUCT_NAME,
        ],
      };

      // The last of the window's events dealt with, and how many were.
      let after: SecurityEventArrivalKey | null = stoppedAt;
      let processedInWindow: number = processedBefore;
      // Where each of the window's pages ends, once it is known to be long.
      let pageEnds: Array<SecurityEventArrivalKey> | null = null;
      let stopped: boolean = false;
      let windowDone: boolean = false;

      if (!after && processedInWindow > 0) {
        // A place kept as a count: the event it counted up to.
        const reached: Array<SecurityEventArrivalKey> =
          await SecurityEventService.findArrivedPageEnds({
            ...arrivals,
            pageSize: processedInWindow,
            limit: processedInWindow,
          });

        if (reached[0]) {
          after = reached[0];
        } else {
          // The window holds no more than were delivered.
          windowDone = true;
        }
      }

      while (!windowDone) {
        if (readThisRun >= FORWARD_MAX_EVENTS_PER_RUN || !lease.hasTimeLeft()) {
          // Out of this run's budget: the next goes on from this event.
          keepPlace(result, {
            windowStart: cursor,
            processed: processedInWindow,
            after,
          });
          stopped = true;
          break;
        }

        /*
         * A long window - its first page came back full, or a run before
         * stopped in it: where each of its pages ends, read once for as
         * many as the run may still send, so that each page then reads its
         * own seconds of the table rather than the rest of the window.
         */
        if (after && !pageEnds) {
          pageEnds = await SecurityEventService.findArrivedPageEnds({
            ...arrivals,
            after,
            pageSize: FORWARD_PAGE_SIZE,
            limit:
              Math.ceil(
                (FORWARD_MAX_EVENTS_PER_RUN - readThisRun) / FORWARD_PAGE_SIZE,
              ) * FORWARD_PAGE_SIZE,
          });
        }

        const pageEnd: SecurityEventArrivalKey | null =
          after && pageEnds ? findPageEndAfter(pageEnds, after) : null;

        const rows: Array<JSONObject> =
          await SecurityEventService.findArrivedEvents({
            ...arrivals,
            after,
            until: pageEnd,
            limit: FORWARD_PAGE_SIZE,
          });

        if (rows.length === 0) {
          if (pageEnd) {
            // Nothing is left up to where the page was to end: on from there.
            after = pageEnd;
            continue;
          }

          break;
        }

        readThisRun += rows.length;

        const records: Array<SecurityEventRecord> = rows.map(
          (row: JSONObject): SecurityEventRecord => {
            return readSecurityEventRecord(row);
          },
        );

        const sendResult: SecurityEventSendResult = await sender.send({
          settings,
          events: records,
        });

        result.sent += sendResult.sent;
        result.rejected += sendResult.rejected;
        result.rejectionReason =
          result.rejectionReason || sendResult.rejectionReason;
        processedInWindow += sendResult.processed;

        // The last event dealt with: the page's last, unless the send stopped.
        const dealtWith: number = sendResult.failure
          ? Math.min(Math.max(0, Math.trunc(sendResult.processed)), rows.length)
          : rows.length;

        if (dealtWith > 0) {
          after = readPlace(rows[dealtWith - 1]!);
        }

        if (sendResult.failure) {
          result.failure = sendResult.failure;
          keepPlace(result, {
            windowStart: cursor,
            processed: processedInWindow,
            after,
          });
          stopped = true;
          break;
        }

        if (rows.length < FORWARD_PAGE_SIZE) {
          if (!pageEnd) {
            // The window's last page.
            break;
          }

          // Every event up to where the page was to end was read.
          after = pageEnd;
        }

        if (!(await lease.keep())) {
          // Another send may have the project now: stop at this event.
          keepPlace(result, {
            windowStart: cursor,
            processed: processedInWindow,
            after,
          });
          stopped = true;
          break;
        }
      }

      if (stopped) {
        break;
      }

      cursor = windowEnd;
      stoppedAt = null;
      processedBefore = 0;
      result.windows += 1;
      result.sentTo = cursor.toISOString();
    }

    await SecurityEventDestinationService.updateOneById({
      id: destination.id!,
      data: {
        cursor: cursor.toISOString(),
        lastAttemptAt: now,
        lastSendResult: { ...result } as never,
        lastError: (result.failure || null) as unknown as string,
        ...(result.sent > 0 ? { lastSentAt: now } : {}),
      },
      props: { isRoot: true },
    });

    return result;
  }
}
