import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import { JSONObject } from "../../../Types/JSON";
import { CheckOn } from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteria from "../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorStepsColumnTransformer from "../../../Types/Monitor/MonitorStepsColumnTransformer";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import { ValueTransformer } from "typeorm/decorator/options/ValueTransformer";

/*
 * THE MONITOR A PROBE IS HANDED, READ BY THE CLAIM'S OWN STATEMENT (#11120).
 *
 * A probe's /monitor/list claimed its due monitor probes in one statement
 * (MonitorProbeService.claimMonitorProbesForProbing), then read them again
 * with their monitor (MonitorProbeService.findBy by _id) to build its
 * answer: two round trips to Postgres for every request, each holding the
 * request's probe scheduling slot. On a busy database a round trip is most
 * of what a request costs. The claim already reads each claimed row's
 * monitor (its interval, its pause flags), so it now hands back the
 * monitor's columns the answer is made of too, and the answer is built from
 * them: one round trip.
 *
 * These are exactly the columns the read used to select, and each is read
 * as TypeORM reads it from a monitor joined through MonitorProbe.monitor:
 * through the column's own transformer, a NULL as null. So the probe is
 * handed the same JSON it always was (MonitorProbeClaimedMonitorsPostgres
 * compares the two on Postgres). A column added to the probe's answer goes
 * here and into COLUMNS together.
 *
 * The steps are read as the probe is handed them where the monitor has them
 * ready (Monitor.probeMonitorSteps, made by deriveProbeMonitorSteps, #12302):
 * the criteria already out, which the route takes out anyway
 * (stripCriteriaForProbe), and the flags it would work out from them
 * already in. The probe's answer is the same to the byte.
 */

/*
 * Which way a monitor's steps as a probe is handed them are made
 * (ClaimedMonitor.deriveProbeMonitorSteps), kept beside each monitor's
 * (Monitor.probeMonitorStepsVersion, #12302).
 *
 * Count it up in the change that changes what a probe is handed of a step -
 * stripCriteriaForProbe, a flag it works out, deriveProbeMonitorSteps. A
 * release reads only steps made its own way: older ones it makes again and
 * writes over, newer ones (a server still on the older release while a
 * newer one rolls out, or after going back to it) it leaves, and hands out
 * the monitor's whole steps instead, as it always did.
 */
export const PROBE_MONITOR_STEPS_VERSION: number = 1;

// The monitor's columns, as the claim's statement names them.
export interface ClaimedMonitorRow {
  monitorId?: string | null;
  monitorProjectId?: string | null;
  monitorType?: string | null;
  monitoringInterval?: string | null;
  monitorSteps?: unknown;
}

const OBJECT_ID_TRANSFORMER: ValueTransformer =
  ObjectID.getDatabaseTransformer();

export default class ClaimedMonitor {
  /*
   * What the claim's read of the due rows selects of each one's monitor
   * (`m`), besides the interval it schedules by - which it already selects,
   * as "monitoringInterval".
   */
  public static readonly COLUMNS: ReadonlyArray<string> = [
    `m."_id" AS "monitorId"`,
    `m."projectId" AS "monitorProjectId"`,
    `m."monitorType"`,
    `m."monitorSteps"`,
  ];

  // The same columns, as the claimed rows hand them on (a CTE's `c`).
  public static readonly COLUMNS_OF_CLAIMED: ReadonlyArray<string> = [
    `c."monitorId"`,
    `c."monitorProjectId"`,
    `c."monitorType"`,
    `c."monitorSteps"`,
  ];

  /*
   * The monitor of a claimed row, as the probe is handed it: its id,
   * project, type, interval and steps. A row with no monitor id (never
   * one the claim's inner join hands back) gives a monitor without one,
   * which the route leaves out as it always did.
   */
  public static fromRow(row: ClaimedMonitorRow): Monitor {
    const monitor: Monitor = new Monitor();

    if (row.monitorId) {
      monitor._id = String(row.monitorId);
    }

    /*
     * As TypeORM hydrates each column: a value the statement did not hand
     * back stays unset, a NULL goes through the column's transformer too,
     * and a text column is node-postgres's string, a NULL as null.
     */
    if (row.monitorProjectId !== undefined) {
      monitor.projectId = OBJECT_ID_TRANSFORMER.from(
        row.monitorProjectId,
      ) as ObjectID;
    }

    if (row.monitorType !== undefined) {
      monitor.monitorType = row.monitorType as MonitorType;
    }

    if (row.monitoringInterval !== undefined) {
      monitor.monitoringInterval = row.monitoringInterval as string;
    }

    if (row.monitorSteps !== undefined) {
      monitor.monitorSteps = MonitorStepsColumnTransformer.from(
        row.monitorSteps,
      ) as MonitorSteps;
    }

    return monitor;
  }

  /*
   * Computes whether a Website monitor step can safely use HTTP HEAD instead
   * of GET before its monitorCriteria are stripped for wire transfer (#11745).
   */
  public static computeUseHeadRequest(monitorStep: MonitorStep): boolean {
    if (monitorStep.data?.requestType !== HTTPMethod.GET) {
      return false;
    }

    const instances: Array<MonitorCriteriaInstance> =
      monitorStep.data?.monitorCriteria?.data?.monitorCriteriaInstanceArray ||
      [];

    for (const instance of instances) {
      for (const filter of instance.data?.filters || []) {
        if (
          filter.checkOn === CheckOn.ResponseBody ||
          filter.checkOn === CheckOn.JavaScriptExpression
        ) {
          return false;
        }
      }
    }

    return true;
  }

  /*
   * Computes whether a DNS monitor step needs `dig +dnssec` validation before
   * its monitorCriteria are stripped for wire transfer (#11745).
   */
  public static computeCheckDnssec(monitorStep: MonitorStep): boolean {
    const instances: Array<MonitorCriteriaInstance> =
      monitorStep.data?.monitorCriteria?.data?.monitorCriteriaInstanceArray ||
      [];

    for (const instance of instances) {
      for (const filter of instance.data?.filters || []) {
        if (filter.checkOn === CheckOn.DnssecIsValid) {
          return true;
        }
      }
    }

    return false;
  }

  /*
   * Strips monitorCriteria (incident/alert templates, descriptions, filters)
   * from each MonitorStep before sending a /monitor/list response to a probe,
   * replacing it with an empty MonitorCriteria while preserving the compact
   * boolean flags probes actually need (`useHeadRequest` for Website monitors
   * and `checkDnssec` for DNS monitors). Probes never evaluate monitorCriteria
   * (the server worker evaluates them from Postgres), so omitting them cuts
   * /monitor/list JSON payload sizes by 60-85% (#11745).
   *
   * Monitors keep their steps stripped this way (deriveProbeMonitorSteps,
   * #12302): a change to what this hands a probe counts up
   * PROBE_MONITOR_STEPS_VERSION, or probes go on being handed steps
   * stripped the older way.
   */
  public static stripCriteriaForProbe(monitor: Monitor): Monitor {
    const steps: Array<MonitorStep> =
      monitor.monitorSteps?.data?.monitorStepsInstanceArray || [];

    for (const step of steps) {
      if (!step?.data) {
        continue;
      }

      if (
        monitor.monitorType === MonitorType.Website &&
        typeof step.data.useHeadRequest !== "boolean"
      ) {
        step.data.useHeadRequest = ClaimedMonitor.computeUseHeadRequest(step);
      }

      if (
        monitor.monitorType === MonitorType.DNS &&
        typeof step.data.checkDnssec !== "boolean"
      ) {
        step.data.checkDnssec = ClaimedMonitor.computeCheckDnssec(step);
      }

      step.data.monitorCriteria = ClaimedMonitor.emptyCriteria();
    }

    return monitor;
  }

  /*
   * A monitor's steps as a probe is handed them, made from its steps as
   * they are stored (the column's JSON): what the claim keeps in
   * Monitor.probeMonitorSteps and reads in place of the whole steps
   * (#12302). Each step as stored, with its criteria emptied and the flags
   * stripCriteriaForProbe works out from them written in, as it would.
   *
   * Made on the JSON itself, not read into classes and written out again,
   * so whatever of a step this release does not read - a field a newer
   * release writes while it rolls out - is kept for the release that does.
   * And kept only when handing them out answers the probe exactly as
   * handing out the whole steps does, worked out here for both. Anything
   * else gives null, and the claim hands out the whole steps as it always
   * did: no steps, steps that are not steps, steps a release reads back
   * differently each time (steps that do not read become a fresh empty
   * step, with a new id each time).
   */
  public static deriveProbeMonitorSteps(data: {
    monitorSteps: unknown;
    monitorType: string | null | undefined;
  }): JSONObject | null {
    const stored: unknown = data.monitorSteps;

    if (!ClaimedMonitor.isObject(stored)) {
      return null;
    }

    const value: unknown = stored["value"];

    if (!ClaimedMonitor.isObject(value)) {
      return null;
    }

    const steps: unknown = value["monitorStepsInstanceArray"];

    if (!Array.isArray(steps)) {
      return null;
    }

    let read: MonitorSteps;

    try {
      read = MonitorSteps.fromJSON(stored);
    } catch {
      return null;
    }

    const readSteps: Array<MonitorStep> =
      read.data?.monitorStepsInstanceArray || [];

    if (readSteps.length !== steps.length) {
      return null;
    }

    const derivedSteps: Array<JSONObject> = [];

    for (let index: number = 0; index < steps.length; index++) {
      const step: unknown = steps[index];
      const storedValue: unknown = ClaimedMonitor.isObject(step)
        ? step["value"]
        : undefined;
      const readStep: MonitorStep | undefined = readSteps[index];

      if (
        !ClaimedMonitor.isObject(step) ||
        !ClaimedMonitor.isObject(storedValue) ||
        !readStep?.data
      ) {
        return null;
      }

      const stepValue: JSONObject = {
        ...storedValue,
        monitorCriteria: ClaimedMonitor.emptyCriteria().toJSON(),
      };

      if (
        data.monitorType === MonitorType.Website &&
        typeof readStep.data.useHeadRequest !== "boolean"
      ) {
        stepValue["useHeadRequest"] =
          ClaimedMonitor.computeUseHeadRequest(readStep);
      }

      if (
        data.monitorType === MonitorType.DNS &&
        typeof readStep.data.checkDnssec !== "boolean"
      ) {
        stepValue["checkDnssec"] = ClaimedMonitor.computeCheckDnssec(readStep);
      }

      derivedSteps.push({ ...step, value: stepValue });
    }

    const derived: JSONObject = {
      ...stored,
      value: { ...value, monitorStepsInstanceArray: derivedSteps },
    };

    if (
      ClaimedMonitor.probeAnswerOf(derived, data.monitorType) !==
      ClaimedMonitor.probeAnswerOf(stored, data.monitorType)
    ) {
      return null;
    }

    return derived;
  }

  /*
   * What a probe is handed of steps stored as `monitorSteps`, as the
   * claim's route answers it: read as the claim reads them (fromRow), the
   * criteria stripped, written as the answer writes a monitor.
   */
  private static probeAnswerOf(
    monitorSteps: JSONObject,
    monitorType: string | null | undefined,
  ): string {
    const monitor: Monitor = ClaimedMonitor.fromRow({
      monitorSteps: monitorSteps,
      // A type the row did not hand back stays unset, as fromRow leaves it.
      ...(monitorType === undefined ? {} : { monitorType: monitorType }),
    });

    ClaimedMonitor.stripCriteriaForProbe(monitor);

    return JSON.stringify(BaseModel.toJSON(monitor, Monitor));
  }

  // The criteria a step is handed to a probe with: none.
  private static emptyCriteria(): MonitorCriteria {
    const emptyCriteria: MonitorCriteria = new MonitorCriteria();

    emptyCriteria.data = {
      monitorCriteriaInstanceArray: [],
    };

    return emptyCriteria;
  }

  private static isObject(value: unknown): value is JSONObject {
    return typeof value === "object" && value !== null && !Array.isArray(value);
  }
}
