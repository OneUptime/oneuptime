import ExceptionInstance from "../../../Models/AnalyticsModels/ExceptionInstance";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import URL from "../../../Types/API/URL";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { JSONObject } from "../../../Types/JSON";
import {
  boundExceptionMessage,
  boundStackTrace,
  ExceptionTemplateItem,
  getListedExceptions,
  ListedExceptions,
  MAX_TEMPLATE_EXCEPTIONS,
  placesExceptions,
} from "../../../Types/Monitor/ExceptionMonitor/ExceptionTemplateVariables";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStepExceptionMonitor, {
  MonitorStepExceptionMonitorUtil,
} from "../../../Types/Monitor/MonitorStepExceptionMonitor";
import ObjectID from "../../../Types/ObjectID";
import DatabaseConfig from "../../DatabaseConfig";
import ExceptionInstanceService, {
  ExceptionFingerprintCount,
} from "../../Services/ExceptionInstanceService";
import TelemetryExceptionService from "../../Services/TelemetryExceptionService";
import AnalyticsQuery from "../../Types/AnalyticsDatabase/Query";
import DatabaseQuery from "../../Types/Database/Query";
import QueryHelper from "../../Types/Database/QueryHelper";
import Sort from "../../Types/Database/Sort";
import logger, { LogAttributes } from "../Logger";
import TelemetryUsageResourceNames from "../TelemetryUsage/TelemetryUsageResourceNames";
import DataToProcess from "./DataToProcess";
import {
  ExcludedExceptions,
  NO_EXCLUDED_EXCEPTIONS,
} from "./ExceptionMonitorExclusion";
import ExceptionMonitorMeasureReader from "./ExceptionMonitorMeasures";

/*
 * THE EXCEPTIONS AN EXCEPTIONS MONITOR'S INCIDENT OR ALERT IS ABOUT (#12517).
 *
 * What {{exceptions}} holds in the title, description and remediation notes
 * of an incident or alert an Exceptions monitor opens: the exceptions the
 * criteria that opened it judged (ExceptionTemplateVariables), the most
 * occurrences in the window first, at most MAX_TEMPLATE_EXCEPTIONS, each with
 * its type, message, stack trace, service, environment, occurrences in the
 * window and the link to its page.
 *
 * Read only when a record is really being opened, and only when one of its
 * templates names {{exceptions}}: the worker registers what its check
 * counted, beside its answer (register), and MonitorIncident and MonitorAlert
 * ask for the exceptions just before they render a record's text (read). A
 * monitor whose templates never name them reads nothing more than it always
 * did, and nothing is added to the check's answer, which the monitor's logs
 * keep. The answer is the key of a WeakMap, so what is registered goes with
 * it; read once for every record of the check that asks the same.
 *
 * Every read is the monitor's project's: the occurrences by the very query
 * the check counted with, the exceptions by its project id, so a fingerprint
 * another project's exception shares never brings that exception in. A
 * merged exception's occurrences count for the one it was merged into, as
 * everywhere (TelemetryExceptionService.getGroupFingerprints). A read that
 * fails, or runs out of time, leaves the list empty: the record still opens.
 */

/*
 * The most exceptions read as candidates before their counts choose the
 * ones listed: more than are listed, so the merged ones and those that
 * count for one exception still leave enough.
 */
export const TEMPLATE_EXCEPTION_CANDIDATE_LIMIT: number = 25;

// What a check of an Exceptions monitor counted.
export interface ExceptionMonitorCheck {
  projectId: ObjectID;
  config: MonitorStepExceptionMonitor;
  /*
   * The occurrence count query of the window, the resolved and archived
   * exceptions left out: what its exceptionCount counted.
   */
  countQuery: AnalyticsQuery<ExceptionInstance>;
  /*
   * The resolved and archived exceptions it left out, and the window's
   * occurrences per fingerprint its count read (ExceptionMonitorExclusion,
   * #12264): the entity filter's new and regressed exceptions are the
   * groups of those it counted, with no read of the window again.
   */
  excluded?: ExcludedExceptions | undefined;
  windowCounts?: ReadonlyMap<string, number> | undefined;
  // When its window ended (MonitorTelemetryMonitor.monitorException).
  evaluateUntil: Date;
}

interface RegisteredCheck extends ExceptionMonitorCheck {
  // Each list read for this check, by which exceptions it lists.
  reads: Map<string, Promise<Array<ExceptionTemplateItem>>>;
}

// A candidate exception, with what its occurrences in the window say.
interface TalliedException {
  exception: TelemetryException;
  occurrenceCount: number;
  environment: string;
}

type CheckKey = Record<string, unknown>;

const COUNTED_EXCEPTIONS: ListedExceptions = {
  newExceptions: false,
  regressedExceptions: false,
};

export default class ExceptionMonitorTemplateExceptions {
  private static readonly checks: WeakMap<CheckKey, RegisteredCheck> =
    new WeakMap<CheckKey, RegisteredCheck>();

  // What a check counted, beside the answer it gives (MonitorTelemetryMonitor).
  public static register(answer: unknown, check: ExceptionMonitorCheck): void {
    if (!answer || typeof answer !== "object") {
      return;
    }

    ExceptionMonitorTemplateExceptions.checks.set(answer as CheckKey, {
      ...check,
      reads: new Map<string, Promise<Array<ExceptionTemplateItem>>>(),
    });
  }

  /*
   * The exceptions a record of this check is about, as a template places
   * them: [] for a check nothing was registered for - any monitor but an
   * Exceptions one - and when none of `templates` names {{exceptions}}.
   */
  public static async read(data: {
    dataToProcess: DataToProcess | undefined;
    criteriaInstance: MonitorCriteriaInstance | undefined;
    // The record's title, description and remediation notes templates.
    templates: ReadonlyArray<string | null | undefined>;
  }): Promise<Array<JSONObject>> {
    const check: RegisteredCheck | undefined =
      data.dataToProcess && typeof data.dataToProcess === "object"
        ? ExceptionMonitorTemplateExceptions.checks.get(
            data.dataToProcess as unknown as CheckKey,
          )
        : undefined;

    if (!check || !placesExceptions(data.templates)) {
      return [];
    }

    const listed: ListedExceptions = getListedExceptions(data.criteriaInstance);

    const items: Array<ExceptionTemplateItem> =
      listed.newExceptions || listed.regressedExceptions
        ? await ExceptionMonitorTemplateExceptions.readOnce(check, listed)
        : [];

    /*
     * A criteria that judges new or regressed exceptions with Any may have
     * matched on another of its filters, with none in the window: it is
     * about the exceptions the monitor counted then.
     */
    const listedItems: Array<ExceptionTemplateItem> =
      items.length > 0
        ? items
        : await ExceptionMonitorTemplateExceptions.readOnce(
            check,
            COUNTED_EXCEPTIONS,
          );

    return listedItems.map((item: ExceptionTemplateItem): JSONObject => {
      return { ...item };
    });
  }

  // A list read once for its check, whoever asks for it: never throws.
  private static readOnce(
    check: RegisteredCheck,
    listed: ListedExceptions,
  ): Promise<Array<ExceptionTemplateItem>> {
    const key: string = `${listed.newExceptions}|${listed.regressedExceptions}`;
    const existing: Promise<Array<ExceptionTemplateItem>> | undefined =
      check.reads.get(key);

    if (existing) {
      return existing;
    }

    const read: Promise<Array<ExceptionTemplateItem>> = (async (): Promise<
      Array<ExceptionTemplateItem>
    > => {
      try {
        return await ExceptionMonitorTemplateExceptions.readExceptions(
          check,
          listed,
        );
      } catch (err) {
        logger.error(
          "Could not read the exceptions an Exceptions monitor's incident or alert names; it is opened without them.",
          { projectId: check.projectId.toString() } as LogAttributes,
        );
        logger.error(err);
        return [];
      }
    })();

    check.reads.set(key, read);

    return read;
  }

  public static async readExceptions(
    check: ExceptionMonitorCheck,
    listed: ListedExceptions,
  ): Promise<Array<ExceptionTemplateItem>> {
    const candidates: Array<TelemetryException> =
      listed.newExceptions || listed.regressedExceptions
        ? await ExceptionMonitorTemplateExceptions.readJudgedExceptions(
            check,
            listed,
          )
        : await ExceptionMonitorTemplateExceptions.readCountedExceptions(check);

    if (candidates.length === 0) {
      return [];
    }

    const tallied: Array<TalliedException> =
      await ExceptionMonitorTemplateExceptions.tally(check, candidates);

    return await ExceptionMonitorTemplateExceptions.describe(check, tallied);
  }

  /*
   * The exceptions the monitor counted the most occurrences of: the
   * fingerprints its count query finds most often, each as the exception
   * its occurrences count for, in the monitor's project. With the window's
   * occurrences per fingerprint its count read, the most frequent of those
   * it counted are named and read alone (#12264), so one it leaves out
   * never takes a place, however many the window holds.
   */
  private static async readCountedExceptions(
    check: ExceptionMonitorCheck,
  ): Promise<Array<TelemetryException>> {
    const leftOut: ExcludedExceptions =
      check.excluded || NO_EXCLUDED_EXCEPTIONS;
    let query: AnalyticsQuery<ExceptionInstance> = check.countQuery;

    if (check.windowCounts) {
      const mostFrequent: Array<string> =
        ExceptionMonitorTemplateExceptions.getMostFrequent(
          check.windowCounts,
          leftOut,
        );

      if (mostFrequent.length === 0) {
        return [];
      }

      query = { ...check.countQuery, fingerprint: new Includes(mostFrequent) };
    }

    const counts: Array<ExceptionFingerprintCount> = (
      await ExceptionInstanceService.countPerFingerprint({
        query,
        limit: TEMPLATE_EXCEPTION_CANDIDATE_LIMIT,
        props: { isRoot: true },
      })
    ).filter((count: ExceptionFingerprintCount): boolean => {
      return !leftOut.has(count.fingerprint);
    });

    if (counts.length === 0) {
      return [];
    }

    const exceptionsByFingerprint: Map<
      string,
      Array<TelemetryException>
    > = await TelemetryExceptionService.findByOccurrenceFingerprints({
      projectId: check.projectId,
      fingerprints: counts.map((count: ExceptionFingerprintCount): string => {
        return count.fingerprint;
      }),
      select: { _id: true, fingerprint: true },
      limit: TEMPLATE_EXCEPTION_CANDIDATE_LIMIT * 4,
      props: { isRoot: true },
    });

    // Each exception once, with the occurrences of all its fingerprints.
    const candidates: Map<
      string,
      { exception: TelemetryException; count: number }
    > = new Map();

    for (const count of counts) {
      const exception: TelemetryException | undefined =
        exceptionsByFingerprint.get(count.fingerprint)?.[0];
      const id: string = exception?.id?.toString().toLowerCase() || "";

      if (!exception || !id || !exception.fingerprint) {
        continue;
      }

      const candidate: { exception: TelemetryException; count: number } =
        candidates.get(id) || { exception, count: 0 };

      candidate.count += count.count;
      candidates.set(id, candidate);
    }

    return Array.from(candidates.values())
      .sort((a: { count: number }, b: { count: number }): number => {
        return b.count - a.count;
      })
      .map((candidate: { exception: TelemetryException }) => {
        return candidate.exception;
      });
  }

  /*
   * The fingerprints of the window's occurrences the monitor counted, the
   * most first - ties by fingerprint, as countPerFingerprint orders them -
   * at most TEMPLATE_EXCEPTION_CANDIDATE_LIMIT.
   */
  public static getMostFrequent(
    counts: ReadonlyMap<string, number>,
    leftOut: ExcludedExceptions,
  ): Array<string> {
    return Array.from(counts.entries())
      .filter(([fingerprint, count]: [string, number]): boolean => {
        return Boolean(fingerprint) && count > 0 && !leftOut.has(fingerprint);
      })
      .sort((a: [string, number], b: [string, number]): number => {
        if (a[1] !== b[1]) {
          return b[1] - a[1];
        }

        return a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0;
      })
      .slice(0, TEMPLATE_EXCEPTION_CANDIDATE_LIMIT)
      .map(([fingerprint]: [string, number]): string => {
        return fingerprint;
      });
  }

  /*
   * The new or regressed exceptions the criteria judged: the exception
   * groups the measures counted (ExceptionMonitorMeasureReader) - the
   * monitor's filters, first seen or back in its window, only those of the
   * window's occurrences when it has an entity filter - the latest first.
   * New ones before regressed ones when the criteria checks both.
   */
  private static async readJudgedExceptions(
    check: ExceptionMonitorCheck,
    listed: ListedExceptions,
  ): Promise<Array<TelemetryException>> {
    // Every type it keeps is one it leaves out: no group can match.
    if (MonitorStepExceptionMonitorUtil.keepsNoType(check.config)) {
      return [];
    }

    const window: InBetween<Date> = ExceptionMonitorMeasureReader.getWindow({
      config: check.config,
      evaluateUntil: check.evaluateUntil,
    });

    const fingerprints: Array<string> | undefined =
      MonitorStepExceptionMonitorUtil.hasEntityFilter(check.config)
        ? ExceptionMonitorMeasureReader.toGroupFingerprints(
            check.windowCounts ||
              (await ExceptionInstanceService.countByFingerprint({
                query: { ...check.countQuery, time: window },
                props: { isRoot: true },
              })),
            check.excluded || NO_EXCLUDED_EXCEPTIONS,
          )
        : undefined;

    // No matching occurrence in the window: no group to list.
    if (fingerprints && fingerprints.length === 0) {
      return [];
    }

    const groupQuery: DatabaseQuery<TelemetryException> =
      ExceptionMonitorMeasureReader.getGroupQuery({
        projectId: check.projectId,
        config: check.config,
        fingerprints,
      });

    const reads: Array<Promise<Array<TelemetryException>>> = [];

    if (listed.newExceptions) {
      reads.push(
        ExceptionMonitorTemplateExceptions.findExceptions(
          {
            ...groupQuery,
            firstSeenAt: QueryHelper.inBetween(
              window.startValue,
              window.endValue,
              { includesEnd: window.includesEnd },
            ),
          },
          { firstSeenAt: SortOrder.Descending },
        ),
      );
    }

    if (listed.regressedExceptions) {
      reads.push(
        ExceptionMonitorTemplateExceptions.findExceptions(
          {
            ...groupQuery,
            regressedAt: QueryHelper.inBetween(
              window.startValue,
              window.endValue,
              { includesEnd: window.includesEnd },
            ),
            // Came back and still open: resolved again since, it is fixed.
            isResolved: false,
          },
          { regressedAt: SortOrder.Descending },
        ),
      );
    }

    const found: Array<TelemetryException> = [];
    const seen: Set<string> = new Set();

    for (const exceptions of await Promise.all(reads)) {
      for (const exception of exceptions) {
        const id: string = exception.id?.toString().toLowerCase() || "";

        if (!id || !exception.fingerprint || seen.has(id)) {
          continue;
        }

        seen.add(id);
        found.push(exception);
      }
    }

    return found;
  }

  private static async findExceptions(
    query: DatabaseQuery<TelemetryException>,
    sort: Sort<TelemetryException>,
  ): Promise<Array<TelemetryException>> {
    return await TelemetryExceptionService.findBy({
      query,
      select: { _id: true, fingerprint: true },
      sort,
      limit: TEMPLATE_EXCEPTION_CANDIDATE_LIMIT,
      skip: 0,
      props: { isRoot: true },
    });
  }

  /*
   * Each candidate's occurrences in the window - those of every fingerprint
   * its occurrences carry, counted by the monitor's own count query, so a
   * resolved or archived exception merged into it stays left out - and the
   * environment of the newest of them. The most occurrences first, in the
   * candidates' order where they tie, at most MAX_TEMPLATE_EXCEPTIONS.
   */
  private static async tally(
    check: ExceptionMonitorCheck,
    candidates: Array<TelemetryException>,
  ): Promise<Array<TalliedException>> {
    const groupFingerprints: Map<
      string,
      Array<string>
    > = await TelemetryExceptionService.getGroupFingerprints({
      projectId: check.projectId,
      exceptions: candidates.map((exception: TelemetryException) => {
        return { id: exception.id!, fingerprint: exception.fingerprint! };
      }),
    });

    // What the monitor leaves out, and what its window query left out of it.
    const leftOut: Set<string> = new Set<string>([
      ...(check.excluded ? check.excluded.values() : []),
      ...(check.countQuery.fingerprint instanceof IncludesNone
        ? (check.countQuery.fingerprint.values as Array<unknown>).map(
            (fingerprint: unknown): string => {
              return String(fingerprint);
            },
          )
        : []),
    ]);

    const fingerprintsOf: (exception: TelemetryException) => Array<string> = (
      exception: TelemetryException,
    ): Array<string> => {
      return (
        groupFingerprints.get(exception.id!.toString().toLowerCase()) || [
          exception.fingerprint!,
        ]
      ).filter((fingerprint: string): boolean => {
        return Boolean(fingerprint) && !leftOut.has(fingerprint);
      });
    };

    const fingerprints: Array<string> = Array.from(
      new Set(candidates.flatMap(fingerprintsOf)),
    );

    const counts: Array<ExceptionFingerprintCount> =
      fingerprints.length > 0
        ? await ExceptionInstanceService.countPerFingerprint({
            query: {
              ...check.countQuery,
              fingerprint: new Includes(fingerprints),
            },
            limit: fingerprints.length,
            props: { isRoot: true },
          })
        : [];

    const countByFingerprint: Map<string, ExceptionFingerprintCount> = new Map(
      counts.map(
        (
          count: ExceptionFingerprintCount,
        ): [string, ExceptionFingerprintCount] => {
          return [count.fingerprint, count];
        },
      ),
    );

    return candidates
      .map((exception: TelemetryException, index: number) => {
        let occurrenceCount: number = 0;
        let newest: ExceptionFingerprintCount | undefined = undefined;

        for (const fingerprint of fingerprintsOf(exception)) {
          const count: ExceptionFingerprintCount | undefined =
            countByFingerprint.get(fingerprint);

          if (!count) {
            continue;
          }

          occurrenceCount += count.count;

          if (!newest || count.latestTime > newest.latestTime) {
            newest = count;
          }
        }

        return {
          tallied: {
            exception,
            occurrenceCount,
            environment: newest?.latestEnvironment || "",
          },
          index,
        };
      })
      .sort(
        (
          a: { tallied: TalliedException; index: number },
          b: { tallied: TalliedException; index: number },
        ): number => {
          return (
            b.tallied.occurrenceCount - a.tallied.occurrenceCount ||
            a.index - b.index
          );
        },
      )
      .slice(0, MAX_TEMPLATE_EXCEPTIONS)
      .map((entry: { tallied: TalliedException }): TalliedException => {
        return entry.tallied;
      });
  }

  /*
   * The listed exceptions as a template places them: what each says, read
   * for these few alone, its service's name and the link to its page.
   */
  private static async describe(
    check: ExceptionMonitorCheck,
    tallied: Array<TalliedException>,
  ): Promise<Array<ExceptionTemplateItem>> {
    const details: Array<TelemetryException> =
      await TelemetryExceptionService.findBy({
        query: {
          projectId: check.projectId,
          _id: QueryHelper.any(
            tallied.map((entry: TalliedException): string => {
              return entry.exception.id!.toString();
            }),
          ),
        },
        select: {
          _id: true,
          exceptionType: true,
          message: true,
          stackTrace: true,
          environment: true,
          primaryEntityId: true,
          primaryEntityType: true,
        },
        limit: tallied.length,
        skip: 0,
        props: { isRoot: true },
      });

    const detailById: Map<string, TelemetryException> = new Map();

    for (const detail of details) {
      const id: string = detail.id?.toString().toLowerCase() || "";

      if (id) {
        detailById.set(id, detail);
      }
    }

    const serviceNames: Map<string, string> =
      await TelemetryUsageResourceNames.resolve({
        projectId: check.projectId,
        resources: details
          .filter((detail: TelemetryException): boolean => {
            return Boolean(detail.primaryEntityId);
          })
          .map((detail: TelemetryException) => {
            return {
              primaryEntityId: detail.primaryEntityId!.toString(),
              primaryEntityType: detail.primaryEntityType || null,
            };
          }),
        props: { isRoot: true },
      });

    const dashboardUrl: string = (
      await DatabaseConfig.getDashboardUrl()
    ).toString();

    const items: Array<ExceptionTemplateItem> = [];

    for (const entry of tallied) {
      const id: string = entry.exception.id!.toString();
      const detail: TelemetryException | undefined = detailById.get(
        id.toLowerCase(),
      );

      // Deleted since it was counted: nothing left to say of it.
      if (!detail) {
        continue;
      }

      items.push({
        type: detail.exceptionType || "",
        message: boundExceptionMessage(detail.message),
        stackTrace: boundStackTrace(detail.stackTrace),
        serviceName:
          serviceNames.get(detail.primaryEntityId?.toString() || "") || "",
        environment: entry.environment || detail.environment || "",
        occurrenceCount: entry.occurrenceCount,
        url: URL.fromString(dashboardUrl)
          .addRoute(`/${check.projectId.toString()}/exceptions/${id}`)
          .toString(),
      });
    }

    return items;
  }
}
