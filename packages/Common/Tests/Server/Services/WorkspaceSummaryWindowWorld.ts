import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import User from "../../../Models/DatabaseModels/User";
import DatabaseConfig from "../../../Server/DatabaseConfig";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateTimelineService from "../../../Server/Services/AlertStateTimelineService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateTimelineService from "../../../Server/Services/IncidentStateTimelineService";
import MonitorService from "../../../Server/Services/MonitorService";
import WorkspaceRecordOwners from "../../../Server/Utils/Workspace/WorkspaceRecordOwners";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  ALERT_STATE_IDS,
  INCIDENT_STATE_IDS,
  mockProjectStates,
} from "../TestingUtils/Services/ProjectStatesHelper";
import { jest } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * A PROJECT'S INCIDENTS, ALERTS AND EPISODES, AS A WORKSPACE SUMMARY READS
 * THEM (#12328).
 *
 * The records live in memory, each created at a microsecond - Postgres's
 * precision - and are handed back as the database hands them: createdAt
 * cut down to the millisecond, newest first (createdAt descending, then
 * _id), only those of the project and of the window asked for, a LIMIT
 * kept. The window is read either way a summary has read it: whole
 * (findAllBy) or a page at a time (findBy), so the same world answers the
 * summary as it was and as it is. The records' state timelines, monitors'
 * labels, owners and linked resources are read from it too.
 *
 * Every read is kept, for what a test asserts of them.
 */

export const PROJECT_ID: ObjectID = new ObjectID(
  "12328000-0000-4000-8000-000000000001",
);
export const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12328000-0000-4000-8000-000000000002",
);

// The window: from November 1st.
export const FROM_DATE: Date = new Date("2026-11-01T00:00:00.000Z");

export const DASHBOARD_URL: string = "https://oneuptime.example/dashboard";

export function idOf(n: number): string {
  return `12328000-0000-4000-8000-${String(n).padStart(12, "0")}`;
}

// Microseconds since the epoch of an ISO time, plus `extra` microseconds.
export function micros(iso: string, extra: number = 0): number {
  return new Date(iso).getTime() * 1000 + extra;
}

export interface Named {
  id: string;
  name: string;
}

export interface WorldRecord {
  id: string;
  projectId?: ObjectID | undefined;
  // When it was created, to the microsecond.
  createdAtMicros: number;
  title?: string | undefined;
  description?: string | undefined;
  number?: number | undefined;
  severity?: Named | undefined;
  stateId: ObjectID;
  declaredAt?: Date | undefined;
  resolvedAt?: Date | undefined;
  labelIds?: Array<string> | undefined;
  monitors?: Array<Named> | undefined;
  hosts?: Array<Named> | undefined;
  ownerIds?: Array<string> | undefined;
}

export interface WorldTimelineRow {
  recordId: string;
  stateId: ObjectID;
  at: Date;
  byName?: string | undefined;
  byEmail?: string | undefined;
}

export type RecordKind =
  | "incident"
  | "alert"
  | "incidentEpisode"
  | "alertEpisode";

// A read of a window: what it was asked, and how many records it handed back.
export interface WindowRead {
  kind: RecordKind;
  how: "findAllBy" | "findBy";
  limit: number | undefined;
  select: JSONObject;
  before: Date | undefined;
  returned: number;
}

// A read of the records' state timelines.
export interface TimelineRead {
  ids: Array<string>;
  // The condition on the record's id, as SQL.
  sql: string;
  // How many bind parameters it sends.
  parameters: number;
}

const STATE_NAMES: Map<string, string> = new Map<string, string>([
  [INCIDENT_STATE_IDS.created.toString(), "Created"],
  [INCIDENT_STATE_IDS.acknowledged.toString(), "Acknowledged"],
  [INCIDENT_STATE_IDS.resolved.toString(), "Resolved"],
  [INCIDENT_STATE_IDS.closed.toString(), "Closed"],
  [ALERT_STATE_IDS.created.toString(), "Created"],
  [ALERT_STATE_IDS.acknowledged.toString(), "Acknowledged"],
  [ALERT_STATE_IDS.resolved.toString(), "Resolved"],
  [ALERT_STATE_IDS.closed.toString(), "Closed"],
]);

function parametersOf(operator: unknown): JSONObject {
  return ((operator as FindOperator<unknown>).objectLiteralParameters ||
    {}) as JSONObject;
}

function sqlOf(operator: unknown): string {
  const getSql: ((alias: string) => string) | undefined = (
    operator as FindOperator<unknown>
  ).getSql;

  return getSql ? getSql("column") : "";
}

// Postgres takes at most 65,535 bind values in one statement.
export const MAX_BIND_VALUES: number = 65535;

/*
 * How many bind values a condition sends: QueryHelper.any spends one on
 * every id (`IN (:...ids)`), QueryHelper.anyOfIds one on them all.
 */
export function bindValuesOf(operator: unknown): number {
  const sql: string = sqlOf(operator);
  let count: number = 0;

  for (const [name, value] of Object.entries(parametersOf(operator))) {
    count +=
      sql.includes(`:...${name}`) && Array.isArray(value) ? value.length : 1;
  }

  return count;
}

/*
 * The ids a QueryHelper.any or QueryHelper.anyOfIds condition names -
 * refused, as Postgres refuses it, when it sends too many bind values.
 */
export function idsOfCondition(operator: unknown): Array<string> {
  const bindValues: number = bindValuesOf(operator);

  if (bindValues > MAX_BIND_VALUES) {
    throw new Error(
      `A statement may send at most ${MAX_BIND_VALUES} bind values, not ${bindValues}.`,
    );
  }

  const values: Array<unknown> = Object.values(parametersOf(operator)).flat();

  return values.map((value: unknown): string => {
    return String(value).toLowerCase();
  });
}

/*
 * The bounds of a window read's createdAt condition: on or after a date
 * (QueryHelper.greaterThanEqualTo), and before another
 * (QueryHelper.inBetween without its end). Any other condition is refused.
 */
export function boundsOf(operator: unknown): {
  from: Date;
  before: Date | undefined;
} {
  const sql: string = sqlOf(operator);
  const parameters: JSONObject = parametersOf(operator);
  const onOrAfter: RegExpMatchArray | null = sql.match(
    /^\(column >= :(\w+)\)$/,
  );

  if (onOrAfter) {
    return { from: parameters[onOrAfter[1]!] as Date, before: undefined };
  }

  const between: RegExpMatchArray | null = sql.match(
    /^\(column >= :(\w+) and column < :(\w+)\)$/,
  );

  if (between) {
    return {
      from: parameters[between[1]!] as Date,
      before: parameters[between[2]!] as Date,
    };
  }

  throw new Error(`A window is read by when its records were created: ${sql}`);
}

function isSameId(a: unknown, b: unknown): boolean {
  return String(a || "").toLowerCase() === String(b || "").toLowerCase();
}

// createdAt descending, to the microsecond, then _id: Postgres's order.
function compareNewestFirst(a: WorldRecord, b: WorldRecord): number {
  if (a.createdAtMicros !== b.createdAtMicros) {
    return b.createdAtMicros - a.createdAtMicros;
  }

  return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

export default class WorkspaceSummaryWindowWorld {
  public incidents: Array<WorldRecord> = [];
  public alerts: Array<WorldRecord> = [];
  public incidentEpisodes: Array<WorldRecord> = [];
  public alertEpisodes: Array<WorldRecord> = [];
  public incidentTimeline: Array<WorldTimelineRow> = [];
  public alertTimeline: Array<WorldTimelineRow> = [];
  public monitorLabelIds: Map<string, Array<string>> = new Map<
    string,
    Array<string>
  >();

  public windowReads: Array<WindowRead> = [];
  public timelineReads: Array<TimelineRead> = [];
  // The ids each read of the records' owners, linked resources or monitors named.
  public ownerReads: Array<Array<string>> = [];
  public resourceReads: Array<Array<string>> = [];
  public monitorLabelReads: Array<Array<string>> = [];

  // Built once for each list of records or timeline rows a test sets.
  private readonly newestFirstOf: WeakMap<
    Array<WorldRecord>,
    Array<WorldRecord>
  > = new WeakMap();
  private readonly byIdOf: WeakMap<
    Array<WorldRecord>,
    Map<string, WorldRecord>
  > = new WeakMap();
  private readonly byRecordOf: WeakMap<
    Array<WorldTimelineRow>,
    Map<string, Array<{ row: WorldTimelineRow; index: number }>>
  > = new WeakMap();

  public install(): void {
    mockProjectStates();

    jest
      .spyOn(DatabaseConfig, "getDashboardUrl")
      .mockResolvedValue(URL.fromString(DASHBOARD_URL) as never);

    this.fakeRecords("incident", IncidentService, () => {
      return this.incidents;
    });
    this.fakeRecords("alert", AlertService, () => {
      return this.alerts;
    });
    this.fakeRecords("incidentEpisode", IncidentEpisodeService, () => {
      return this.incidentEpisodes;
    });
    this.fakeRecords("alertEpisode", AlertEpisodeService, () => {
      return this.alertEpisodes;
    });

    jest
      .spyOn(IncidentStateTimelineService, "findAllBy")
      .mockImplementation((async (args: {
        query: JSONObject;
      }): Promise<Array<IncidentStateTimeline>> => {
        const ids: Array<string> = this.keepTimelineRead(
          args.query["incidentId"],
        );

        return this.timelineOf(this.incidentTimeline, ids).map(
          (row: WorldTimelineRow): IncidentStateTimeline => {
            const timeline: IncidentStateTimeline = new IncidentStateTimeline();
            timeline.incidentId = new ObjectID(row.recordId);
            timeline.incidentStateId = row.stateId;
            timeline.createdAt = row.at;
            this.setUser(timeline, row);
            return timeline;
          },
        );
      }) as never);

    jest
      .spyOn(AlertStateTimelineService, "findAllBy")
      .mockImplementation((async (args: {
        query: JSONObject;
      }): Promise<Array<AlertStateTimeline>> => {
        const ids: Array<string> = this.keepTimelineRead(args.query["alertId"]);

        return this.timelineOf(this.alertTimeline, ids).map(
          (row: WorldTimelineRow): AlertStateTimeline => {
            const timeline: AlertStateTimeline = new AlertStateTimeline();
            timeline.alertId = new ObjectID(row.recordId);
            timeline.alertStateId = row.stateId;
            timeline.createdAt = row.at;
            this.setUser(timeline, row);
            return timeline;
          },
        );
      }) as never);

    jest.spyOn(MonitorService, "findAllBy").mockImplementation((async (args: {
      query: JSONObject;
    }): Promise<Array<Monitor>> => {
      const ids: Array<string> = idsOfCondition(args.query["_id"]);
      this.monitorLabelReads.push(ids);

      return ids
        .filter((id: string): boolean => {
          return this.monitorLabelIds.has(id);
        })
        .map((id: string): Monitor => {
          const monitor: Monitor = new Monitor();
          monitor._id = id;
          monitor.labels = (this.monitorLabelIds.get(id) || []).map(
            (labelId: string): Label => {
              const label: Label = new Label();
              label._id = labelId;
              return label;
            },
          );
          return monitor;
        });
    }) as never);

    jest
      .spyOn(WorkspaceRecordOwners, "getOwnerIdsByRecord")
      .mockImplementation((async (args: {
        recordIds: Array<ObjectID>;
      }): Promise<Map<string, Array<string>>> => {
        const ids: Array<string> = args.recordIds.map(
          (id: ObjectID): string => {
            return id.toString().toLowerCase();
          },
        );
        this.ownerReads.push(ids);

        const owners: Map<string, Array<string>> = new Map<
          string,
          Array<string>
        >();

        for (const id of ids) {
          for (const records of [
            this.incidents,
            this.alerts,
            this.incidentEpisodes,
            this.alertEpisodes,
          ]) {
            const record: WorldRecord | undefined = this.byId(records).get(id);

            if (record?.ownerIds) {
              owners.set(id, record.ownerIds);
            }
          }
        }

        return owners;
      }) as never);
  }

  private keepTimelineRead(operator: unknown): Array<string> {
    const ids: Array<string> = idsOfCondition(operator);

    this.timelineReads.push({
      ids: ids,
      sql: sqlOf(operator),
      parameters: Object.keys(parametersOf(operator)).length,
    });

    return ids;
  }

  // Who moved the record into the state, when someone did.
  private setUser(
    timeline: IncidentStateTimeline | AlertStateTimeline,
    row: WorldTimelineRow,
  ): void {
    if (!row.byName && !row.byEmail) {
      return;
    }

    const user: User = new User();

    if (row.byName) {
      user.name = row.byName as never;
    }

    if (row.byEmail) {
      user.email = row.byEmail as never;
    }

    timeline.createdByUser = user;
  }

  // Oldest first, as a timeline is read for the first acknowledgement and resolve.
  private timelineOf(
    rows: Array<WorldTimelineRow>,
    ids: Array<string>,
  ): Array<WorldTimelineRow> {
    let byRecord:
      | Map<string, Array<{ row: WorldTimelineRow; index: number }>>
      | undefined = this.byRecordOf.get(rows);

    if (!byRecord) {
      byRecord = new Map();

      rows.forEach((row: WorldTimelineRow, index: number): void => {
        if (!byRecord!.has(row.recordId)) {
          byRecord!.set(row.recordId, []);
        }

        byRecord!.get(row.recordId)!.push({ row, index });
      });

      this.byRecordOf.set(rows, byRecord);
    }

    return ids
      .flatMap((id: string) => {
        return byRecord!.get(id) || [];
      })
      .sort(
        (
          a: { row: WorldTimelineRow; index: number },
          b: { row: WorldTimelineRow; index: number },
        ): number => {
          return a.row.at.getTime() - b.row.at.getTime() || a.index - b.index;
        },
      )
      .map((entry: { row: WorldTimelineRow; index: number }) => {
        return entry.row;
      });
  }

  private byId(records: Array<WorldRecord>): Map<string, WorldRecord> {
    let byId: Map<string, WorldRecord> | undefined = this.byIdOf.get(records);

    if (!byId) {
      byId = new Map(
        records.map((record: WorldRecord): [string, WorldRecord] => {
          return [record.id, record];
        }),
      );
      this.byIdOf.set(records, byId);
    }

    return byId;
  }

  private newestFirst(records: Array<WorldRecord>): Array<WorldRecord> {
    let sorted: Array<WorldRecord> | undefined =
      this.newestFirstOf.get(records);

    if (!sorted) {
      sorted = [...records].sort(compareNewestFirst);
      this.newestFirstOf.set(records, sorted);
    }

    return sorted;
  }

  // The project's records of the window, newest first, as Postgres reads them.
  public windowOf(data: {
    records: Array<WorldRecord>;
    projectId: unknown;
    createdAt: unknown;
    limit?: number | undefined;
  }): Array<WorldRecord> {
    const { from, before } = boundsOf(data.createdAt);
    const sorted: Array<WorldRecord> = this.newestFirst(data.records);
    const fromMicros: number = from.getTime() * 1000;
    const beforeMicros: number = before
      ? before.getTime() * 1000
      : Number.POSITIVE_INFINITY;

    // The first record created before `before`.
    let low: number = 0;
    let high: number = sorted.length;

    while (low < high) {
      const middle: number = Math.floor((low + high) / 2);

      if (sorted[middle]!.createdAtMicros >= beforeMicros) {
        low = middle + 1;
      } else {
        high = middle;
      }
    }

    const window: Array<WorldRecord> = [];

    for (let index: number = low; index < sorted.length; index++) {
      if (data.limit !== undefined && window.length >= data.limit) {
        break;
      }

      const record: WorldRecord = sorted[index]!;

      if (record.createdAtMicros < fromMicros) {
        break;
      }

      if (isSameId(record.projectId || PROJECT_ID, data.projectId)) {
        window.push(record);
      }
    }

    return window;
  }

  private fakeRecords(
    kind: RecordKind,
    service: unknown,
    records: () => Array<WorldRecord>,
  ): void {
    jest
      .spyOn(service as { findAllBy: () => unknown }, "findAllBy")
      .mockImplementation((async (args: {
        query: JSONObject;
        select: JSONObject;
      }): Promise<Array<BaseModel>> => {
        // A read of the resources linked to records named by id.
        if (args.query["_id"]) {
          const ids: Array<string> = idsOfCondition(args.query["_id"]);
          const byId: Map<string, WorldRecord> = this.byId(records());
          this.resourceReads.push(ids);

          return ids
            .map((id: string): WorldRecord | undefined => {
              return byId.get(id);
            })
            .filter((record: WorldRecord | undefined): boolean => {
              return Boolean(
                record &&
                  isSameId(
                    record.projectId || PROJECT_ID,
                    args.query["projectId"],
                  ),
              );
            })
            .map((record: WorldRecord | undefined): WorldRecord => {
              return record!;
            })
            .sort(compareNewestFirst)
            .map((record: WorldRecord): BaseModel => {
              return this.resourcesOf(kind, record, args.select);
            });
        }

        const window: Array<WorldRecord> = this.windowOf({
          records: records(),
          projectId: args.query["projectId"],
          createdAt: args.query["createdAt"],
        });

        this.windowReads.push({
          kind: kind,
          how: "findAllBy",
          limit: undefined,
          select: args.select,
          before: undefined,
          returned: window.length,
        });

        return window.map((record: WorldRecord): BaseModel => {
          return this.modelOf(kind, record);
        });
      }) as never);

    jest
      .spyOn(service as { findBy: () => unknown }, "findBy")
      .mockImplementation((async (args: {
        query: JSONObject;
        select: JSONObject;
        sort: JSONObject;
        skip: number;
        limit: number;
      }): Promise<Array<BaseModel>> => {
        // Only the order this world keeps, from the first row, is served.
        expect(args.sort).toEqual({ createdAt: "DESC", _id: "ASC" });
        expect(args.skip).toBe(0);

        const window: Array<WorldRecord> = this.windowOf({
          records: records(),
          projectId: args.query["projectId"],
          createdAt: args.query["createdAt"],
          limit: args.limit,
        });

        this.windowReads.push({
          kind: kind,
          how: "findBy",
          limit: args.limit,
          select: args.select,
          before: boundsOf(args.query["createdAt"]).before,
          returned: window.length,
        });

        return window.map((record: WorldRecord): BaseModel => {
          return this.modelOf(kind, record);
        });
      }) as never);
  }

  // A record as the database hands it back: createdAt to the millisecond.
  public modelOf(kind: RecordKind, record: WorldRecord): BaseModel {
    const createdAt: Date = new Date(Math.floor(record.createdAtMicros / 1000));
    const labels: Array<Label> = (record.labelIds || []).map(
      (labelId: string): Label => {
        const label: Label = new Label();
        label._id = labelId;
        label.name = `Label ${labelId.slice(-2)}`;
        return label;
      },
    );
    const stateName: string = STATE_NAMES.get(record.stateId.toString()) || "";

    if (kind === "incident" || kind === "incidentEpisode") {
      const severity: IncidentSeverity | undefined = record.severity
        ? new IncidentSeverity()
        : undefined;

      if (severity && record.severity) {
        severity._id = record.severity.id;
        severity.name = record.severity.name;
      }

      const state: IncidentState = new IncidentState();
      state._id = record.stateId.toString();
      state.name = stateName;

      const model: Incident | IncidentEpisode =
        kind === "incident" ? new Incident() : new IncidentEpisode();
      model._id = record.id;
      model.projectId = record.projectId || PROJECT_ID;
      model.title = record.title || "";
      model.description = record.description || "";
      if (severity) {
        model.incidentSeverity = severity;
      }

      model.currentIncidentState = state;
      model.currentIncidentStateId = record.stateId;
      model.labels = labels;
      model.createdAt = createdAt;

      if (model instanceof Incident) {
        if (record.number) {
          model.incidentNumber = record.number;
          model.incidentNumberWithPrefix = `INC-${record.number}`;
        }

        if (record.declaredAt) {
          model.declaredAt = record.declaredAt;
        }

        model.monitors = (record.monitors || []).map(
          (named: Named): Monitor => {
            const monitor: Monitor = new Monitor();
            monitor._id = named.id;
            monitor.name = named.name;
            return monitor;
          },
        );
      } else if (record.resolvedAt) {
        model.resolvedAt = record.resolvedAt;
      }

      return model;
    }

    const severity: AlertSeverity | undefined = record.severity
      ? new AlertSeverity()
      : undefined;

    if (severity && record.severity) {
      severity._id = record.severity.id;
      severity.name = record.severity.name;
    }

    const state: AlertState = new AlertState();
    state._id = record.stateId.toString();
    state.name = stateName;

    const model: Alert | AlertEpisode =
      kind === "alert" ? new Alert() : new AlertEpisode();
    model._id = record.id;
    model.projectId = record.projectId || PROJECT_ID;
    model.title = record.title || "";
    model.description = record.description || "";
    if (severity) {
      model.alertSeverity = severity;
    }

    model.currentAlertState = state;
    model.currentAlertStateId = record.stateId;
    model.labels = labels;
    model.createdAt = createdAt;

    if (model instanceof Alert) {
      if (record.number) {
        model.alertNumber = record.number;
        model.alertNumberWithPrefix = `ALR-${record.number}`;
      }

      const named: Named | undefined = (record.monitors || [])[0];

      if (named) {
        const monitor: Monitor = new Monitor();
        monitor._id = named.id;
        monitor.name = named.name;
        model.monitor = monitor;
      }
    } else if (record.resolvedAt) {
      model.resolvedAt = record.resolvedAt;
    }

    return model;
  }

  /*
   * The linked resources a read of one relation selects, as the database
   * hands them: the record's id and project, and the relation's rows. A
   * plain row, as LinkedAffectedResources.collect reads a model and a
   * plain row alike - a summary of 100,000 alerts reads them a page and a
   * relation at a time.
   */
  private resourcesOf(
    _kind: RecordKind,
    record: WorldRecord,
    select: JSONObject,
  ): BaseModel {
    const projectId: ObjectID = record.projectId || PROJECT_ID;
    const row: JSONObject = {
      _id: record.id,
      projectId: projectId,
    } as unknown as JSONObject;

    const named: (data: Named) => JSONObject = (data: Named): JSONObject => {
      return {
        _id: data.id,
        name: data.name,
        projectId: projectId,
      } as unknown as JSONObject;
    };

    if (select["monitors"]) {
      row["monitors"] = (record.monitors || []).map(named);
    }

    if (select["monitor"] && record.monitors?.[0]) {
      row["monitor"] = named(record.monitors[0]);
    }

    if (select["hosts"]) {
      row["hosts"] = (record.hosts || []).map(named);
    }

    return row as unknown as BaseModel;
  }
}
