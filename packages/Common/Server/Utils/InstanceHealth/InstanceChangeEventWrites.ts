import ColumnLength from "../../../Types/Database/ColumnLength";
import { InstanceChangeKind } from "../../../Types/InstallationHealth/InstanceChanges";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * WRITING ONE CHANGE TO THIS SERVER (#12800), by SQL of its own: through
 * InstanceChangeEventService once the server is connected, and through the
 * connection that applied the schema migrations before it is
 * (SchemaMigrationsRanChange), when no service can be used yet.
 */

export interface InstanceChangeEventToWrite {
  kind: InstanceChangeKind;
  occurredAt: Date;
  appVersion: string | null;
  actorUserId: string | null;
  summary: string;
  metadata: JSONObject | null;
  // A change that more than one process may write is written once per key.
  dedupeKey: string | null;
}

// What can run a query: a DataSource, an EntityManager, a QueryRunner.
export interface InstanceChangeQueryable {
  query: (query: string, parameters?: Array<unknown>) => Promise<unknown>;
}

// A text kept by its start, as long as its column takes.
const fitShort: (value: string | null) => string | null = (
  value: string | null,
): string | null => {
  return value === null ? null : value.slice(0, ColumnLength.ShortText);
};

const fitLong: (value: string) => string = (value: string): string => {
  return value.slice(0, ColumnLength.LongText);
};

/*
 * Writes the change; one whose dedupe key another row has is not written.
 * Returns whether it was. Throws when the database does: callers that must
 * not fail - all of them - catch it (InstanceChangeRecorder).
 */
export async function writeInstanceChangeEvent(
  queryable: InstanceChangeQueryable,
  event: InstanceChangeEventToWrite,
): Promise<boolean> {
  const rows: unknown = await queryable.query(
    `INSERT INTO "InstanceChangeEvent" ("_id", "kind", "occurredAt",
        "appVersion", "actorUserId", "summary", "metadata", "dedupeKey",
        "version")
      VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8, 1)
      ON CONFLICT ("dedupeKey") WHERE "dedupeKey" IS NOT NULL
        DO NOTHING
      RETURNING "_id"`,
    [
      ObjectID.generateTimeOrdered().toString(),
      event.kind,
      event.occurredAt,
      fitShort(event.appVersion),
      event.actorUserId,
      fitLong(event.summary),
      event.metadata ? JSON.stringify(event.metadata) : null,
      event.dedupeKey === null ? null : fitLong(event.dedupeKey),
    ],
  );

  return Array.isArray(rows) && rows.length > 0;
}
