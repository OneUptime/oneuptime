import { ProbeConnectionStatus } from "../../../Models/DatabaseModels/Probe";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ProbeMonitorResponse from "../../../Types/Probe/ProbeMonitorResponse";
import GlobalCache from "../../Infrastructure/GlobalCache";
import Redis from "../../Infrastructure/Redis";
import MonitorProbeService from "../../Services/MonitorProbeService";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import { getLastCheckTimesAssignmentSql } from "./MonitorProbeLastCheckTimes";
import { createHash } from "crypto";

/*
 * How often identical steady-state ProbeMonitorResponse payloads rewrite
 * MonitorProbe.lastMonitoringLog in Postgres when Redis verdict caching is
 * active (#11746). Any status/outcome/verdict change busts the fence
 * immediately via GlobalCache.setStringIfChanged; steady-state checks skip
 * redundant 50-512 KB TOAST JSONB rewrites while ClickHouse MonitorLog and
 * Redis MonitorProbeVerdictStore remain up to date on every check.
 */
const DEFAULT_LAST_LOG_PERSIST_INTERVAL_SECONDS: number = 180;
const LAST_LOG_PERSIST_FENCE_NAMESPACE: string =
  "monitor-probe-last-log-persist-fence";

function getLastLogPersistIntervalSeconds(): number {
  const raw: string | undefined =
    process.env["MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS"];

  if (raw !== undefined) {
    const parsed: number = Number(raw);

    if (Number.isFinite(parsed) && parsed >= 0) {
      return Math.floor(parsed);
    }
  }

  return DEFAULT_LAST_LOG_PERSIST_INTERVAL_SECONDS;
}

/*
 * A monitor's probes as a probe's check result needs them, and that result
 * stored as the probe's last for its step (MonitorProbe.lastMonitoringLog) -
 * in one statement.
 *
 * lastMonitoringLog holds each probe's last result of every step of the
 * monitor: response bodies, headers, a Synthetic monitor's screenshots. A
 * result used to read every probe's whole column, add its own step on the
 * server and write the whole column back. It needs far less:
 *
 *   - its own entry is merged in by Postgres
 *     (COALESCE("lastMonitoringLog", '{}') || jsonb_build_object(step, result)),
 *     so the probe's column is never read out to be written back, and the
 *     entries of its other steps stay as they were;
 *   - of the others, only the step being judged, and only where probe
 *     agreement judges it - an enabled probe that is connected. A disabled or
 *     disconnected probe's column, and the reporting probe's own, are not
 *     read at all; a monitor checked by one probe reads none.
 *
 * The write touches lastMonitoringLog, lastCheckTimes (the two fields of
 * each step the Monitors list reads, kept beside the log:
 * MonitorProbeLastCheckTimes, #12493) and updatedAt only - no indexed
 * column - so Postgres can make it a HOT update, given room on the page
 * (the table's fillfactor leaves it).
 *
 * The statement is run as OneUptime, without hooks: MonitorProbe's writes
 * of a check result have none (see MonitorResource), and nobody may set
 * lastMonitoringLog through the API.
 */

export interface MonitorProbeOfResult {
  monitorProbeId: ObjectID;
  probeId: ObjectID;
  isEnabled: boolean;
  probeName: string | undefined;
  probeConnectionStatus: ProbeConnectionStatus | undefined;
  /*
   * The probe's last result for the step being judged, read where probe
   * agreement reads it: an enabled, connected probe other than the one
   * reporting - and the reporting probe too when the step judged is not the
   * step it reported (a step deleted since the probe was handed the check).
   * Undefined everywhere else, and where the probe has no result for it.
   */
  resultForJudgedStep: ProbeMonitorResponse | undefined;
  /*
   * Populated when `skipReadOtherLogs` is true (zero-detoast fast path):
   * indicates via the Postgres NULL bitmap whether the probe has ever stored
   * any lastMonitoringLog, so checkProbeAgreement knows whether a Redis
   * verdict cache miss needs a fallback read from Postgres.
   */
  hasAnyMonitoringLog?: boolean | undefined;
}

export interface MonitorProbesOfResult {
  probes: Array<MonitorProbeOfResult>;
  // Whether the reporting probe's result was stored under its row.
  isResultStored: boolean;
  // True when an identical steady-state TOAST JSONB write was skipped by the Redis fence.
  wasWriteThrottled?: boolean | undefined;
}

interface MonitorProbeRow {
  monitorProbeId: string;
  probeId: string;
  isEnabled: boolean | null;
  probeName: string | null;
  probeConnectionStatus: string | null;
  resultForJudgedStep: JSONObject | null;
  hasAnyMonitoringLog?: boolean | null;
  storedCount?: number | string | null;
}

export default class MonitorProbeLastResults {
  /*
   * Compact outcome fingerprint of a probe check response used to throttle
   * identical steady-state TOAST JSONB rewrites on MonitorProbe.lastMonitoringLog
   * (#11746). Any change in online/timeout/status-code/failure/SSL/DNS/script
   * outcome produces a new fingerprint and immediately persists to Postgres.
   */
  public static computeStateFingerprint(
    result: ProbeMonitorResponse | JSONObject,
  ): string {
    const r: Record<string, unknown> = result as unknown as Record<
      string,
      unknown
    >;

    const ssl: Record<string, unknown> | undefined =
      r["sslResponse"] && typeof r["sslResponse"] === "object"
        ? (r["sslResponse"] as Record<string, unknown>)
        : undefined;

    const dns: Record<string, unknown> | undefined =
      r["dnsResponse"] && typeof r["dnsResponse"] === "object"
        ? (r["dnsResponse"] as Record<string, unknown>)
        : undefined;

    const customCode: Record<string, unknown> | undefined =
      r["customCodeMonitorResponse"] &&
      typeof r["customCodeMonitorResponse"] === "object"
        ? (r["customCodeMonitorResponse"] as Record<string, unknown>)
        : undefined;

    const synthetic: unknown = r["syntheticMonitorResponse"];
    const syntheticSummary: Array<unknown> | undefined = Array.isArray(
      synthetic,
    )
      ? synthetic.map((entry: unknown) => {
          if (!entry || typeof entry !== "object") {
            return null;
          }
          const e: Record<string, unknown> = entry as Record<string, unknown>;
          return [e["browserType"], e["screenSizeType"], e["scriptError"]];
        })
      : undefined;

    const payload: unknown = {
      isOnline: r["isOnline"] ?? null,
      isTimeout: r["isTimeout"] ?? null,
      responseCode: r["responseCode"] ?? null,
      failureCause: r["failureCause"] ?? null,
      sslOnline: ssl ? ssl["isOnline"] ?? null : null,
      sslSelfSigned: ssl ? ssl["isSelfSigned"] ?? null : null,
      sslExpiresAt: ssl ? ssl["expiresAt"] ?? null : null,
      dnsOnline: dns ? dns["isOnline"] ?? null : null,
      dnsFailure: dns ? dns["failureCause"] ?? null : null,
      customCodeError: customCode ? customCode["scriptError"] ?? null : null,
      syntheticSummary: syntheticSummary ?? null,
    };

    return createHash("sha256")
      .update(JSON.stringify(payload))
      .digest("hex")
      .slice(0, 24);
  }

  /*
   * Decides whether a Postgres lastMonitoringLog TOAST write should run now
   * for (monitorId, probeId, reportedStepId), using an atomic compare-and-claim
   * fence in Redis. Returns true on first write, on any state fingerprint
   * change, after the throttle interval expires, or whenever Redis is
   * unavailable (fail-open).
   */
  public static async shouldPersistLastMonitoringLog(input: {
    monitorId: ObjectID;
    probeId: ObjectID;
    reportedStepId: string;
    stateFingerprint: string;
  }): Promise<boolean> {
    const intervalSeconds: number = getLastLogPersistIntervalSeconds();

    if (intervalSeconds <= 0 || !Redis.isConnected()) {
      return true;
    }

    const fenceKey: string = `${input.monitorId.toString().toLowerCase()}:${input.probeId.toString().toLowerCase()}:${input.reportedStepId.toLowerCase()}`;

    try {
      return await GlobalCache.setStringIfChanged(
        LAST_LOG_PERSIST_FENCE_NAMESPACE,
        fenceKey,
        input.stateFingerprint,
        {
          expiresInSeconds: GlobalCache.withJitter(intervalSeconds),
        },
      );
    } catch (err) {
      logger.debug(
        "Could not evaluate MonitorProbe.lastMonitoringLog write fence; persisting to Postgres.",
      );
      logger.debug(err);
      return true;
    }
  }

  /*
   * Persists a single reporting probe's step result to MonitorProbe.lastMonitoringLog
   * without reading peer probes. Used when a throttled check turns out to have
   * changed the probe's evaluated verdict (e.g. response body change at HTTP 200)
   * so Postgres always reflects verdict-changing checks immediately.
   */
  @CaptureSpan()
  public static async persistResult(input: {
    monitorId: ObjectID;
    reportingProbeId: ObjectID;
    reportedStepId: string;
    result: JSONObject;
    stateFingerprint?: string | undefined;
  }): Promise<boolean> {
    const sql: string = `UPDATE "MonitorProbe"
       SET "lastMonitoringLog" = COALESCE("lastMonitoringLog", '{}'::jsonb) || jsonb_build_object($3::text, $4::jsonb),
           ${getLastCheckTimesAssignmentSql({ step: "$3", result: "$4" })},
           "updatedAt" = CURRENT_TIMESTAMP
     WHERE "monitorId" = $1 AND "probeId" = $2 AND "deletedAt" IS NULL
     RETURNING 1`;

    const rows: Array<unknown> =
      (await MonitorProbeService.getRepository().manager.query(sql, [
        input.monitorId.toString(),
        input.reportingProbeId.toString(),
        input.reportedStepId,
        JSON.stringify(input.result),
      ])) as Array<unknown>;

    if (input.stateFingerprint && Redis.isConnected()) {
      const intervalSeconds: number = getLastLogPersistIntervalSeconds();
      if (intervalSeconds > 0) {
        const fenceKey: string = `${input.monitorId.toString().toLowerCase()}:${input.reportingProbeId.toString().toLowerCase()}:${input.reportedStepId.toLowerCase()}`;
        try {
          await GlobalCache.setString(
            LAST_LOG_PERSIST_FENCE_NAMESPACE,
            fenceKey,
            input.stateFingerprint,
            {
              expiresInSeconds: GlobalCache.withJitter(intervalSeconds),
            },
          );
        } catch {
          // Best-effort fence refresh.
        }
      }
    }

    return Array.isArray(rows) && rows.length > 0;
  }

  /*
   * Stores `result` as the reporting probe's last result of
   * `reportedStepId`, if the probe is one of the monitor's, and reads the
   * monitor's probes. The write is the UPDATE of a data-modifying CTE: the
   * rows read are the ones from before it, so the reporting probe's own
   * column is never part of the answer.
   *
   * With no `result` (an SNMP trap, which is not a check of its own), the
   * probes are only read. With no `judgedStepId` (nothing will be judged),
   * no probe's result is read.
   *
   * When `skipReadOtherLogs` is true (Redis compact verdicts enabled), the
   * SELECT skips detoasting peer probes' `lastMonitoringLog` JSONB columns and
   * returns only the NULL-bitmap boolean `hasAnyMonitoringLog`.
   *
   * When `throttleStateFingerprint` is supplied and Redis is connected, an
   * unchanged steady-state write within the persist interval skips the TOAST
   * UPDATE and marks `wasWriteThrottled: true`.
   */
  @CaptureSpan()
  public static async storeResultAndReadProbes(input: {
    monitorId: ObjectID;
    reportingProbeId: ObjectID;
    reportedStepId: string;
    judgedStepId: string | undefined;
    // The storable copy of the result, as the column keeps it.
    result: JSONObject | undefined;
    skipReadOtherLogs?: boolean | undefined;
    throttleStateFingerprint?: string | undefined;
  }): Promise<MonitorProbesOfResult> {
    let shouldWriteResult: boolean = input.result !== undefined;
    let wasWriteThrottled: boolean = false;

    if (shouldWriteResult && input.throttleStateFingerprint) {
      const shouldPersist: boolean = await this.shouldPersistLastMonitoringLog({
        monitorId: input.monitorId,
        probeId: input.reportingProbeId,
        reportedStepId: input.reportedStepId,
        stateFingerprint: input.throttleStateFingerprint,
      });

      if (!shouldPersist) {
        shouldWriteResult = false;
        wasWriteThrottled = true;
      }
    }

    const skipReadOtherLogs: boolean = Boolean(input.skipReadOtherLogs);
    let sql: string;
    let params: Array<unknown>;

    if (skipReadOtherLogs) {
      if (shouldWriteResult) {
        params = [
          input.monitorId.toString(),
          input.reportingProbeId.toString(),
          input.reportedStepId,
          JSON.stringify(input.result),
          LIMIT_PER_PROJECT,
        ];
        sql = `WITH "stored" AS (
          UPDATE "MonitorProbe"
             SET "lastMonitoringLog" = COALESCE("lastMonitoringLog", '{}'::jsonb) || jsonb_build_object($3::text, $4::jsonb),
                 ${getLastCheckTimesAssignmentSql({ step: "$3", result: "$4" })},
                 "updatedAt" = CURRENT_TIMESTAMP
           WHERE "monitorId" = $1 AND "probeId" = $2 AND "deletedAt" IS NULL
           RETURNING 1
        ) ${this.getLightweightProbesSelect({
          withStoredCount: true,
          limitParam: "$5",
        })}`;
      } else {
        params = [input.monitorId.toString(), LIMIT_PER_PROJECT];
        sql = this.getLightweightProbesSelect({
          withStoredCount: false,
          limitParam: "$2",
        });
      }
    } else {
      params = [
        input.monitorId.toString(),
        input.reportingProbeId.toString(),
        input.judgedStepId || null,
        input.reportedStepId,
        ProbeConnectionStatus.Connected,
        LIMIT_PER_PROJECT,
      ];

      sql = this.getProbesSelect({ withStoredCount: false });

      if (shouldWriteResult) {
        params.push(JSON.stringify(input.result));
        sql = `WITH "stored" AS (
          UPDATE "MonitorProbe"
             SET "lastMonitoringLog" = COALESCE("lastMonitoringLog", '{}'::jsonb) || jsonb_build_object($4::text, $7::jsonb),
                 ${getLastCheckTimesAssignmentSql({ step: "$4", result: "$7" })},
                 "updatedAt" = CURRENT_TIMESTAMP
           WHERE "monitorId" = $1 AND "probeId" = $2 AND "deletedAt" IS NULL
           RETURNING 1
        ) ${this.getProbesSelect({ withStoredCount: true })}`;
      }
    }

    const rows: Array<MonitorProbeRow> =
      (await MonitorProbeService.getRepository().manager.query(
        sql,
        params,
      )) as Array<MonitorProbeRow>;

    return {
      probes: rows.map((row: MonitorProbeRow) => {
        return this.toProbe(row);
      }),
      isResultStored:
        shouldWriteResult &&
        rows.length > 0 &&
        Number(rows[0]!.storedCount || 0) > 0,
      ...(wasWriteThrottled ? { wasWriteThrottled: true } : {}),
    };
  }

  /*
   * The monitor's probes and, of those agreement reads, their last result
   * of `judgedStepId` - for a result that names no reporting probe of its
   * own to store.
   */
  @CaptureSpan()
  public static async readProbes(input: {
    monitorId: ObjectID;
    judgedStepId: string;
  }): Promise<Array<MonitorProbeOfResult>> {
    const rows: Array<MonitorProbeRow> =
      (await MonitorProbeService.getRepository().manager.query(
        this.getProbesSelect({ withStoredCount: false }),
        [
          input.monitorId.toString(),
          null,
          input.judgedStepId,
          input.judgedStepId,
          ProbeConnectionStatus.Connected,
          LIMIT_PER_PROJECT,
        ],
      )) as Array<MonitorProbeRow>;

    return rows.map((row: MonitorProbeRow) => {
      return this.toProbe(row);
    });
  }

  /*
   * Lightweight probe metadata read that never detoasts `lastMonitoringLog`:
   * checks only `mp."lastMonitoringLog" IS NOT NULL` (tuple header NULL bitmap).
   */
  private static getLightweightProbesSelect(data: {
    withStoredCount: boolean;
    limitParam: string;
  }): string {
    return `SELECT mp."_id" AS "monitorProbeId",
           mp."probeId" AS "probeId",
           mp."isEnabled" AS "isEnabled",
           p."name" AS "probeName",
           p."connectionStatus" AS "probeConnectionStatus",
           NULL::jsonb AS "resultForJudgedStep",
           (mp."lastMonitoringLog" IS NOT NULL) AS "hasAnyMonitoringLog"${
             data.withStoredCount
               ? `,
           (SELECT count(*) FROM "stored")::int AS "storedCount"`
               : ""
           }
      FROM "MonitorProbe" mp
      LEFT JOIN "Probe" p ON p."_id" = mp."probeId" AND p."deletedAt" IS NULL
     WHERE mp."monitorId" = $1 AND mp."deletedAt" IS NULL
     ORDER BY mp."createdAt" DESC, mp."_id"
     LIMIT ${data.limitParam}`;
  }

  /*
   * $1 the monitor, $2 the reporting probe (null: none), $3 the step judged
   * (null: none), $4 the step reported, $5 the connected status, $6 the
   * limit. A probe's step is extracted only where agreement reads it, so
   * Postgres detoasts no other column. The probe join keeps a deleted
   * probe's name and status out, as the ORM's relation read did, and the
   * order is the ORM's default read order (newest first): probe agreement
   * breaks a tie by the order it meets the probes in.
   */
  private static getProbesSelect(data: { withStoredCount: boolean }): string {
    return `SELECT mp."_id" AS "monitorProbeId",
           mp."probeId" AS "probeId",
           mp."isEnabled" AS "isEnabled",
           p."name" AS "probeName",
           p."connectionStatus" AS "probeConnectionStatus",
           CASE
             WHEN $3::text IS NULL THEN NULL
             WHEN ($2::uuid IS NULL OR mp."probeId" <> $2::uuid)
                  AND mp."isEnabled" = true
                  AND p."connectionStatus" = $5::text
               THEN mp."lastMonitoringLog" -> $3::text
             WHEN mp."probeId" = $2::uuid AND $3::text <> $4::text
               THEN mp."lastMonitoringLog" -> $3::text
             ELSE NULL
           END AS "resultForJudgedStep"${
             data.withStoredCount
               ? `,
           (SELECT count(*) FROM "stored")::int AS "storedCount"`
               : ""
           }
      FROM "MonitorProbe" mp
      LEFT JOIN "Probe" p ON p."_id" = mp."probeId" AND p."deletedAt" IS NULL
     WHERE mp."monitorId" = $1 AND mp."deletedAt" IS NULL
     ORDER BY mp."createdAt" DESC, mp."_id"
     LIMIT $6`;
  }

  private static toProbe(row: MonitorProbeRow): MonitorProbeOfResult {
    const probe: MonitorProbeOfResult = {
      monitorProbeId: new ObjectID(row.monitorProbeId),
      probeId: new ObjectID(row.probeId),
      isEnabled: row.isEnabled === true,
      probeName: row.probeName || undefined,
      probeConnectionStatus:
        (row.probeConnectionStatus as ProbeConnectionStatus | null) ||
        undefined,
      resultForJudgedStep:
        (row.resultForJudgedStep as unknown as ProbeMonitorResponse | null) ||
        undefined,
    };

    if (
      row.hasAnyMonitoringLog !== undefined &&
      row.hasAnyMonitoringLog !== null
    ) {
      probe.hasAnyMonitoringLog = row.hasAnyMonitoringLog === true;
    }

    return probe;
  }
}
