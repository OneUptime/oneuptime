import MonitorProbeService from "../../Services/MonitorProbeService";
import SelectPermission from "../../Types/Database/Permissions/SelectPermission";
import CaptureSpan from "../Telemetry/CaptureSpan";
import MonitorProbe from "../../../Models/DatabaseModels/MonitorProbe";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../Types/BaseDatabase/Includes";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import { JSONValue } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import {
  MonitorProbeTelemetryRow,
  MonitorRowTelemetry,
} from "../../../Types/Monitor/MonitorListTelemetry";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import MonitorListTelemetryUtil from "../../../Utils/Monitor/MonitorListTelemetryUtil";
import { getLastCheckTimesOfLogSql } from "./MonitorProbeLastCheckTimes";

/*
 * THE MONITOR LIST'S "LAST CHECKED" AND "RESPONSE TIME", READ WITHOUT THE
 * CHECKS' RESPONSES (#12427).
 *
 * The list read the probe rows of a page's monitors with lastMonitoringLog:
 * every step's last check whole - response headers and body (up to 512 KB
 * a step) - which the server then redacted for the reader (MonitorProbeService
 * .onFindSuccess, reading each monitor's steps to do it) and sent, megabytes
 * a page, to use two fields of each step. This reads the same rows and the
 * same two fields, and returns two values a monitor:
 *
 *   1. The rows are read as the list read them: with the caller's props,
 *      the same query, the same order (newest first) and the same limit, so
 *      the same rows come back - a monitor the caller cannot see, none.
 *      lastMonitoringLog is left out of that read, so it is neither read
 *      whole nor redacted; it is checked as a column the caller may read
 *      instead, which the list's read refused without. Its readers are
 *      lastPingAt's (MonitorListTelemetryQuery.test.ts holds the two
 *      together), so a row with one has the other.
 *   2. Of those rows, each step's monitoredAt and responseTimeInMs, and
 *      nothing else, are read with a query (getLastChecksSql): from the
 *      row's lastCheckTimes, which holds those two fields of each step
 *      beside the log and is written with it (MonitorProbeLastCheckTimes,
 *      #12493), so the log is not read at all. A row written before that
 *      column, or since its log was cleared, has none: its two fields are
 *      taken out of its log, as they were before, and nothing else of the
 *      log leaves the database. A Synthetic monitor's checks are not read
 *      at all: the list read its rows without them, so its screenshots
 *      never came. Redaction does not change these two fields, so the
 *      values are the ones the list worked out.
 *   3. Each monitor's values are worked out from its rows as the list did
 *      (MonitorListTelemetryUtil.getProbeTelemetry), in the same order. Each
 *      check is deserialized as the browser deserialized it.
 */

// One row's checks, as getLastChecksSql reads them.
interface LastChecksRow {
  monitorProbeId: string;
  lastChecks: JSONValue | null;
}

export default class MonitorListTelemetryQuery {
  /*
   * $1 the rows (their ids), $2 the project, $3 the Synthetic monitor type.
   * A step's check that is not an object counted for nothing in the list,
   * so it is left out here. A field a check does not have is read as null,
   * and counts as a missing one did. A row's lastCheckTimes holds the same
   * two fields of the same steps as its log (MonitorProbeLastCheckTimes);
   * the log is read only for a row without it, and Postgres evaluates a
   * CASE's branches in order, so a row with it never has its log
   * decompressed.
   */
  public static getLastChecksSql(): string {
    return `SELECT mp."_id" AS "monitorProbeId",
           CASE
             WHEN m."monitorType" = $3 THEN NULL
             WHEN jsonb_typeof(mp."lastCheckTimes") = 'object' THEN mp."lastCheckTimes"
             ELSE ${getLastCheckTimesOfLogSql('mp."lastMonitoringLog"')}
           END AS "lastChecks"
      FROM "MonitorProbe" mp
      LEFT JOIN "Monitor" m ON m."_id" = mp."monitorId"
     WHERE mp."_id" = ANY($1::uuid[])
       AND mp."projectId" = $2`;
  }

  // Each asked monitor's two values, by monitor id: one for each with a row the caller reads.
  @CaptureSpan()
  public static async getTelemetry(data: {
    projectId: ObjectID;
    monitorIds: Array<ObjectID>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Map<string, MonitorRowTelemetry>> {
    const telemetry: Map<string, MonitorRowTelemetry> = new Map<
      string,
      MonitorRowTelemetry
    >();

    if (data.monitorIds.length === 0) {
      return telemetry;
    }

    // The column the list's read selected, which refused a caller who may not read it.
    if (!data.props.isRoot && !data.props.isMasterAdmin) {
      SelectPermission.checkSelectPermission<MonitorProbe>(
        MonitorProbe,
        { lastMonitoringLog: true },
        data.props,
      );
    }

    const rows: Array<MonitorProbe> = await MonitorProbeService.findBy({
      query: {
        projectId: data.projectId,
        monitorId: new Includes(data.monitorIds),
      },
      select: {
        _id: true,
        monitorId: true,
        isEnabled: true,
        lastPingAt: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: data.props,
    });

    const rowIds: Array<string> = [];

    for (const row of rows) {
      if (row.id) {
        rowIds.push(row.id.toString());
      }
    }

    if (rowIds.length === 0) {
      return telemetry;
    }

    const lastChecksOfRow: Map<string, JSONValue> =
      await MonitorListTelemetryQuery.readLastChecks({
        projectId: data.projectId,
        rowIds: rowIds,
      });

    const rowsOfMonitor: Map<string, Array<MonitorProbeTelemetryRow>> = new Map<
      string,
      Array<MonitorProbeTelemetryRow>
    >();

    for (const row of rows) {
      const monitorId: string | undefined = row.monitorId?.toString();
      const rowId: string | undefined = row.id?.toString().toLowerCase();

      if (!monitorId || !rowId) {
        continue;
      }

      const monitorRows: Array<MonitorProbeTelemetryRow> =
        rowsOfMonitor.get(monitorId) || [];

      monitorRows.push({
        isEnabled: row.isEnabled,
        lastPingAt: row.lastPingAt,
        lastMonitoringLog: lastChecksOfRow.get(rowId),
      });

      rowsOfMonitor.set(monitorId, monitorRows);
    }

    for (const [monitorId, monitorRows] of rowsOfMonitor) {
      telemetry.set(
        monitorId,
        MonitorListTelemetryUtil.getProbeTelemetry(monitorRows),
      );
    }

    return telemetry;
  }

  // Each row's steps' monitoredAt and responseTimeInMs, by row id.
  private static async readLastChecks(data: {
    projectId: ObjectID;
    rowIds: Array<string>;
  }): Promise<Map<string, JSONValue>> {
    const rows: Array<LastChecksRow> =
      (await MonitorProbeService.getRepository().manager.query(
        MonitorListTelemetryQuery.getLastChecksSql(),
        [data.rowIds, data.projectId.toString(), MonitorType.SyntheticMonitor],
      )) as Array<LastChecksRow>;

    const lastChecksOfRow: Map<string, JSONValue> = new Map<
      string,
      JSONValue
    >();

    for (const row of rows) {
      if (!row.lastChecks || typeof row.lastChecks !== "object") {
        continue;
      }

      // As the browser read the column: a value OneUptime typed is its type again.
      lastChecksOfRow.set(
        String(row.monitorProbeId).toLowerCase(),
        JSONFunctions.deserializeValue(row.lastChecks),
      );
    }

    return lastChecksOfRow;
  }
}
