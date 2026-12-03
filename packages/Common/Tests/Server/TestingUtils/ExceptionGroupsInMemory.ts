import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import DatabaseConfig from "../../../Server/DatabaseConfig";
import ExceptionInstanceService, {
  ExceptionFingerprintCount,
} from "../../../Server/Services/ExceptionInstanceService";
import TelemetryExceptionService from "../../../Server/Services/TelemetryExceptionService";
import TelemetryUsageResourceNames, {
  TelemetryUsageResourceRef,
} from "../../../Server/Utils/TelemetryUsage/TelemetryUsageResourceNames";
import URL from "../../../Types/API/URL";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import { jest } from "@jest/globals";

/*
 * A project's exception groups (Postgres TelemetryException) and their
 * occurrences (ClickHouse ExceptionInstance), kept in memory and read the way
 * the services read them, for suites about what an Exceptions monitor's
 * incident or alert says of its exceptions ({{exceptions}}, #12517):
 *
 *   - ExceptionInstanceService.countPerFingerprint counts the occurrences of
 *     the query's project, by its fingerprint condition (Includes or
 *     IncludesNone), with the environment of each fingerprint's newest one;
 *   - TelemetryExceptionService.findByOccurrenceFingerprints answers each
 *     fingerprint with its exception, a merged one's with its survivor;
 *   - getGroupFingerprints answers an exception with its own fingerprint and
 *     those of the exceptions merged into it;
 *   - findBy reads groups by project, service, fingerprint, id, first seen or
 *     back in a window (newest first) and resolved state - merged ones left
 *     out, as the service leaves them out;
 *   - the services' names and the dashboard's address are given.
 *
 * Every read is logged, so a suite can say what was read, and of which
 * project. Call it in beforeEach; restore with jest.restoreAllMocks.
 */

export interface ExceptionGroupRow {
  id: string;
  projectId: ObjectID;
  fingerprint: string;
  exceptionType: string;
  message: string;
  stackTrace: string;
  environment?: string | undefined;
  serviceId?: ObjectID | undefined;
  // The exception it was merged into, by id.
  mergedInto?: string | undefined;
  firstSeenAt?: Date | undefined;
  regressedAt?: Date | undefined;
  isResolved?: boolean | undefined;
}

export interface ExceptionOccurrenceRow {
  projectId: ObjectID;
  fingerprint: string;
  environment: string;
  // How long before the check's end it happened.
  minutesAgo: number;
}

export interface ExceptionReads {
  counts: Array<{ query: Record<string, unknown>; limit: number }>;
  groupFinds: Array<Record<string, unknown>>;
  fingerprintLookups: Array<{
    projectId: ObjectID;
    fingerprints: Array<string>;
  }>;
  nameLookups: Array<{
    projectId: ObjectID;
    resources: Array<TelemetryUsageResourceRef>;
  }>;
}

// The values of an Includes, an IncludesNone or a QueryHelper.any.
export function valuesOf(operator: unknown): Array<string> {
  if (operator instanceof Includes || operator instanceof IncludesNone) {
    return (operator.values as Array<unknown>).map(String);
  }

  const values: unknown = Object.values(
    (operator as { objectLiteralParameters?: Record<string, unknown> })
      .objectLiteralParameters || {},
  )[0];

  return Array.isArray(values) ? values.map(String) : [];
}

// The window of a QueryHelper.inBetween condition.
export function windowOf(operator: unknown): {
  start: Date;
  end: Date;
  includesEnd: boolean;
} {
  const raw: {
    getSql: (alias: string) => string;
    objectLiteralParameters: Record<string, Date>;
  } = operator as never;
  const [start, end] = Object.values(raw.objectLiteralParameters) as [
    Date,
    Date,
  ];

  return { start, end, includesEnd: raw.getSql("x").includes("<=") };
}

function inWindow(at: Date | undefined, operator: unknown): boolean {
  if (!at) {
    return false;
  }

  const window: { start: Date; end: Date; includesEnd: boolean } =
    windowOf(operator);

  return (
    at.getTime() >= window.start.getTime() &&
    (window.includesEnd
      ? at.getTime() <= window.end.getTime()
      : at.getTime() < window.end.getTime())
  );
}

function sameProject(
  row: { projectId: ObjectID },
  projectId: unknown,
): boolean {
  return row.projectId.toString() === String(projectId);
}

function toModel(row: ExceptionGroupRow): TelemetryException {
  const model: TelemetryException = new TelemetryException();
  model._id = row.id;
  model.projectId = row.projectId;
  model.fingerprint = row.fingerprint;
  model.exceptionType = row.exceptionType;
  model.message = row.message;
  model.stackTrace = row.stackTrace;
  if (row.environment !== undefined) {
    model.environment = row.environment;
  }

  if (row.serviceId) {
    model.primaryEntityId = row.serviceId;
  }

  model.primaryEntityType = ServiceType.OpenTelemetry;
  return model;
}

export function mockExceptionGroupsInMemory(input: {
  groups: () => Array<ExceptionGroupRow>;
  occurrences: () => Array<ExceptionOccurrenceRow>;
  // When the check's window ended.
  until: Date;
  dashboardUrl: string;
  // Each service's name, by its id.
  serviceNames: Map<string, string>;
}): ExceptionReads {
  const reads: ExceptionReads = {
    counts: [],
    groupFinds: [],
    fingerprintLookups: [],
    nameLookups: [],
  };

  jest
    .spyOn(ExceptionInstanceService, "countPerFingerprint")
    .mockImplementation((async (data: {
      query: Record<string, unknown>;
      limit: number;
    }): Promise<Array<ExceptionFingerprintCount>> => {
      reads.counts.push({ query: data.query, limit: data.limit });

      const fingerprint: unknown = data.query["fingerprint"];
      const counts: Map<string, ExceptionFingerprintCount & { at: number }> =
        new Map();

      for (const row of input.occurrences()) {
        if (!sameProject(row, data.query["projectId"])) {
          continue;
        }

        if (
          fingerprint instanceof Includes &&
          !valuesOf(fingerprint).includes(row.fingerprint)
        ) {
          continue;
        }

        if (
          fingerprint instanceof IncludesNone &&
          valuesOf(fingerprint).includes(row.fingerprint)
        ) {
          continue;
        }

        const at: number = input.until.getTime() - row.minutesAgo * 60000;
        const count: ExceptionFingerprintCount & { at: number } = counts.get(
          row.fingerprint,
        ) || {
          fingerprint: row.fingerprint,
          count: 0,
          latestEnvironment: "",
          latestTime: "",
          at: -Infinity,
        };

        count.count++;

        if (at > count.at) {
          count.at = at;
          count.latestEnvironment = row.environment;
          // As ClickHouse writes a DateTime64(9): sorts as text.
          count.latestTime = `${new Date(at)
            .toISOString()
            .replace("T", " ")
            .replace("Z", "")}000000`;
        }

        counts.set(row.fingerprint, count);
      }

      return Array.from(counts.values())
        .sort(
          (
            a: ExceptionFingerprintCount,
            b: ExceptionFingerprintCount,
          ): number => {
            return (
              b.count - a.count || a.fingerprint.localeCompare(b.fingerprint)
            );
          },
        )
        .slice(0, data.limit)
        .map(
          (
            count: ExceptionFingerprintCount & { at: number },
          ): ExceptionFingerprintCount => {
            return {
              fingerprint: count.fingerprint,
              count: count.count,
              latestEnvironment: count.latestEnvironment,
              latestTime: count.latestTime,
            };
          },
        );
    }) as never);

  jest
    .spyOn(TelemetryExceptionService, "findByOccurrenceFingerprints")
    .mockImplementation((async (data: {
      projectId: ObjectID;
      fingerprints: Array<string>;
    }): Promise<Map<string, Array<TelemetryException>>> => {
      reads.fingerprintLookups.push({
        projectId: data.projectId,
        fingerprints: data.fingerprints,
      });

      const found: Map<string, Array<TelemetryException>> = new Map();

      for (const fingerprint of data.fingerprints) {
        const own: ExceptionGroupRow | undefined = input
          .groups()
          .find((row: ExceptionGroupRow): boolean => {
            return (
              sameProject(row, data.projectId) &&
              row.fingerprint === fingerprint
            );
          });

        if (!own) {
          continue;
        }

        const counted: ExceptionGroupRow | undefined = own.mergedInto
          ? input.groups().find((row: ExceptionGroupRow): boolean => {
              return row.id === own.mergedInto;
            })
          : own;

        if (counted) {
          found.set(fingerprint, [toModel(counted)]);
        }
      }

      return found;
    }) as never);

  jest
    .spyOn(TelemetryExceptionService, "getGroupFingerprints")
    .mockImplementation((async (data: {
      projectId: ObjectID;
      exceptions: Array<{ id: ObjectID | string; fingerprint: string }>;
    }): Promise<Map<string, Array<string>>> => {
      const found: Map<string, Array<string>> = new Map();

      for (const exception of data.exceptions) {
        const exceptionId: string = exception.id.toString().toLowerCase();

        found.set(exceptionId, [
          exception.fingerprint,
          ...input
            .groups()
            .filter((row: ExceptionGroupRow): boolean => {
              return (
                sameProject(row, data.projectId) &&
                row.mergedInto === exceptionId
              );
            })
            .map((row: ExceptionGroupRow): string => {
              return row.fingerprint;
            }),
        ]);
      }

      return found;
    }) as never);

  jest
    .spyOn(TelemetryExceptionService, "findBy")
    .mockImplementation((async (data: {
      query: Record<string, unknown>;
      limit: number;
    }): Promise<Array<TelemetryException>> => {
      reads.groupFinds.push(data.query);

      const query: Record<string, unknown> = data.query;
      let rows: Array<ExceptionGroupRow> = input
        .groups()
        .filter((row: ExceptionGroupRow): boolean => {
          return sameProject(row, query["projectId"]) && !row.mergedInto;
        });

      if (query["_id"]) {
        const ids: Array<string> = valuesOf(query["_id"]);
        rows = rows.filter((row: ExceptionGroupRow): boolean => {
          return ids.includes(row.id);
        });
      }

      if (query["primaryEntityId"]) {
        const services: Array<string> = valuesOf(query["primaryEntityId"]);
        rows = rows.filter((row: ExceptionGroupRow): boolean => {
          return services.includes(row.serviceId?.toString() || "");
        });
      }

      if (query["fingerprint"]) {
        const fingerprints: Array<string> = valuesOf(query["fingerprint"]);
        rows = rows.filter((row: ExceptionGroupRow): boolean => {
          return fingerprints.includes(row.fingerprint);
        });
      }

      if (query["firstSeenAt"]) {
        rows = rows
          .filter((row: ExceptionGroupRow): boolean => {
            return inWindow(row.firstSeenAt, query["firstSeenAt"]);
          })
          .sort((a: ExceptionGroupRow, b: ExceptionGroupRow): number => {
            return b.firstSeenAt!.getTime() - a.firstSeenAt!.getTime();
          });
      }

      if (query["regressedAt"]) {
        rows = rows
          .filter((row: ExceptionGroupRow): boolean => {
            return inWindow(row.regressedAt, query["regressedAt"]);
          })
          .sort((a: ExceptionGroupRow, b: ExceptionGroupRow): number => {
            return b.regressedAt!.getTime() - a.regressedAt!.getTime();
          });
      }

      if (query["isResolved"] === false) {
        rows = rows.filter((row: ExceptionGroupRow): boolean => {
          return !row.isResolved;
        });
      }

      return rows.slice(0, data.limit).map(toModel);
    }) as never);

  jest
    .spyOn(TelemetryUsageResourceNames, "resolve")
    .mockImplementation((async (data: {
      projectId: ObjectID;
      resources: Array<TelemetryUsageResourceRef>;
    }): Promise<Map<string, string>> => {
      reads.nameLookups.push(data);

      return new Map(input.serviceNames);
    }) as never);

  jest
    .spyOn(DatabaseConfig, "getDashboardUrl")
    .mockImplementation(async (): Promise<URL> => {
      return URL.fromString(input.dashboardUrl);
    });

  return reads;
}
