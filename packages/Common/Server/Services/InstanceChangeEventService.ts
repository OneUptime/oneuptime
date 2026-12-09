import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/InstanceChangeEvent";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import {
  InstanceChangeEventToWrite,
  writeInstanceChangeEvent,
} from "../Utils/InstanceHealth/InstanceChangeEventWrites";
import {
  INSTANCE_CHANGE_MAX_PER_READ,
  INSTANCE_CHANGE_RETENTION_IN_DAYS,
  InstanceChangeKind,
} from "../../Types/InstallationHealth/InstanceChanges";
import { JSONObject } from "../../Types/JSON";

/*
 * The changes to this server (#12800): written by the server as they
 * happen (InstanceChangeRecorder), read for OneUptime Health's History and
 * the support bundle, pruned with the record of findings.
 */

// One change as it is read, before its words are put together.
export interface InstanceChangeEventRead {
  id: string;
  kind: string;
  occurredAt: Date;
  appVersion: string | null;
  actorUserId: string | null;
  summary: string;
  metadata: JSONObject;
}

// The version recorded last, and the change that recorded it.
export interface InstanceChangeVersionRead {
  eventId: string;
  appVersion: string;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  // Writes the change; returns whether it was (see writeInstanceChangeEvent).
  @CaptureSpan()
  public async recordEvent(
    event: InstanceChangeEventToWrite,
  ): Promise<boolean> {
    return await writeInstanceChangeEvent(this.getRepository().manager, event);
  }

  /*
   * The version the newest process start or version change ran, of those
   * with a known one: what a process that starts compares its own with.
   * Null before the first.
   */
  @CaptureSpan()
  public async readLastVersion(): Promise<InstanceChangeVersionRead | null> {
    const rows: Array<{ _id: string; appVersion: string | null }> =
      await this.getRepository().manager.query(
        `SELECT "_id", "appVersion" FROM "InstanceChangeEvent"
          WHERE "deletedAt" IS NULL
            AND "kind" IN ($1, $2)
            AND "appVersion" IS NOT NULL
            AND btrim("appVersion") <> ''
            AND lower(btrim("appVersion")) <> 'unknown'
          ORDER BY "occurredAt" DESC, "_id" DESC
          LIMIT 1`,
        [InstanceChangeKind.ProcessStarted, InstanceChangeKind.VersionChanged],
      );

    const row: { _id: string; appVersion: string | null } | undefined =
      rows?.[0];

    return row && row.appVersion
      ? { eventId: String(row._id), appVersion: row.appVersion }
      : null;
  }

  /*
   * The changes from `from` to `to`, newest first: at most the newest
   * INSTANCE_CHANGE_MAX_PER_READ of each kind.
   */
  @CaptureSpan()
  public async readEvents(data: {
    from: Date;
    to: Date;
  }): Promise<Array<InstanceChangeEventRead>> {
    const rows: Array<{
      _id: string;
      kind: string;
      occurredAt: Date | string;
      appVersion: string | null;
      actorUserId: string | null;
      summary: string | null;
      metadata: JSONObject | string | null;
    }> = await this.getRepository().manager.query(
      `SELECT "_id", "kind", "occurredAt", "appVersion", "actorUserId",
          "summary", "metadata"
        FROM (
          SELECT "_id", "kind", "occurredAt", "appVersion", "actorUserId",
            "summary", "metadata",
            ROW_NUMBER() OVER (
              PARTITION BY "kind" ORDER BY "occurredAt" DESC, "_id" DESC
            ) AS "rankInKind"
          FROM "InstanceChangeEvent"
          WHERE "deletedAt" IS NULL
            AND "occurredAt" >= $1 AND "occurredAt" <= $2
        ) AS "ranked"
        WHERE "rankInKind" <= $3
        ORDER BY "occurredAt" DESC, "_id" DESC`,
      [data.from, data.to, INSTANCE_CHANGE_MAX_PER_READ],
    );

    const events: Array<InstanceChangeEventRead> = [];

    for (const row of rows || []) {
      const occurredAt: Date =
        row.occurredAt instanceof Date
          ? row.occurredAt
          : new Date(row.occurredAt);

      if (!Number.isFinite(occurredAt.getTime())) {
        continue;
      }

      events.push({
        id: String(row._id),
        kind: String(row.kind),
        occurredAt: occurredAt,
        appVersion: row.appVersion || null,
        actorUserId: row.actorUserId ? String(row.actorUserId) : null,
        summary: row.summary || "",
        metadata: toMetadata(row.metadata),
      });
    }

    return events;
  }

  // Drops the changes older than the retention. Returns how many.
  @CaptureSpan()
  public async pruneOldEvents(): Promise<number> {
    const rows: Array<{ deletedCount: number | string }> =
      await this.getRepository().manager.query(
        `WITH "deleted" AS (
          DELETE FROM "InstanceChangeEvent"
          WHERE "occurredAt" < now() - make_interval(days => $1)
          RETURNING "_id"
        )
        SELECT COUNT(*)::int AS "deletedCount" FROM "deleted"`,
        [INSTANCE_CHANGE_RETENTION_IN_DAYS],
      );

    return Number(rows?.[0]?.deletedCount || 0);
  }
}

function toMetadata(value: JSONObject | string | null | undefined): JSONObject {
  if (!value) {
    return {};
  }

  if (typeof value === "string") {
    try {
      const parsed: unknown = JSON.parse(value);
      return typeof parsed === "object" &&
        parsed !== null &&
        !Array.isArray(parsed)
        ? (parsed as JSONObject)
        : {};
    } catch {
      return {};
    }
  }

  return value;
}

export default new Service();
