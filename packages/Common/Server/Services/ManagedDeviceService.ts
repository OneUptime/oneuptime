import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/ManagedDevice";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import { JSONObject, JSONValue } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import Select from "../Types/Database/Select";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";

/*
 * Devices a device management connection imports (ManagedDevice). Written
 * only by the connection's reads (DeviceManagementReadRunner), as root:
 * the API serves them read-only.
 *
 * WHAT A READ CHANGES, IN A FEW STATEMENTS (#12359)
 *
 * Every read moves the check-in of each device that checked in since the
 * last one - on Esper, every Android device in service, since its agent
 * checks in all day - and with it the battery and memory its service last
 * heard. A read wrote each such device on its own, with the service's
 * update (a read of the row, then its UPDATE), one after the other: two
 * round trips a device, 40,000 for a fleet of 20,000, every 15 minutes.
 * updateColumnsOfDevicesWithoutHooks writes them DEVICE_WRITE_BATCH_SIZE
 * at a time instead, one UPDATE each, every device given only the columns
 * that changed on it.
 *
 * ONE WALK OF A CONNECTION'S DEVICES A READ (#12378)
 *
 * A read reads its connection's devices once (forEachDeviceOfConnection),
 * a page at a time along the connection's unique index, and hands them on
 * as it wrote them (toStoredDeviceColumns) to its apps, Inventory and
 * check-in stages. Each of those used to read the whole fleet again, four
 * of them paging by OFFSET, which reads every row before a page again.
 */

/*
 * How a column a read writes is read back out of the JSON its write
 * carries it in.
 */
export enum ManagedDeviceColumnKind {
  Text = "text",
  Integer = "integer",
  Boolean = "boolean",
  Time = "time",
  Json = "json",
}

/*
 * The columns a read of a connection writes to its devices from what the
 * service says (ManagedDeviceSync), and of what kind: nothing else is
 * written this way.
 */
export const READ_WRITTEN_DEVICE_COLUMNS: Readonly<
  Record<string, ManagedDeviceColumnKind>
> = {
  platform: ManagedDeviceColumnKind.Text,
  deviceName: ManagedDeviceColumnKind.Text,
  alias: ManagedDeviceColumnKind.Text,
  serialNumber: ManagedDeviceColumnKind.Text,
  imei: ManagedDeviceColumnKind.Text,
  manufacturer: ManagedDeviceColumnKind.Text,
  brand: ManagedDeviceColumnKind.Text,
  model: ManagedDeviceColumnKind.Text,
  osVersion: ManagedDeviceColumnKind.Text,
  buildNumber: ManagedDeviceColumnKind.Text,
  securityPatchLevel: ManagedDeviceColumnKind.Text,
  agentVersion: ManagedDeviceColumnKind.Text,
  providerState: ManagedDeviceColumnKind.Integer,
  lastCheckInAt: ManagedDeviceColumnKind.Time,
  groupId: ManagedDeviceColumnKind.Text,
  groupName: ManagedDeviceColumnKind.Text,
  groupPath: ManagedDeviceColumnKind.Text,
  isKioskMode: ManagedDeviceColumnKind.Boolean,
  batteryLevel: ManagedDeviceColumnKind.Integer,
  ipAddresses: ManagedDeviceColumnKind.Text,
  macAddress: ManagedDeviceColumnKind.Text,
  details: ManagedDeviceColumnKind.Json,
  provisionedAt: ManagedDeviceColumnKind.Time,
  removedAt: ManagedDeviceColumnKind.Time,
};

/*
 * Devices per statement: each statement binds their IDs and their changes
 * as two arrays, as CloudResourceReadings writes its readings.
 */
export const DEVICE_WRITE_BATCH_SIZE: number = 500;

// One device's changed columns, by name: a value, or null to clear one.
export interface ManagedDeviceColumnsWrite {
  id: string;
  columns: Record<string, unknown>;
}

/*
 * Half of a surrogate pair without its other half: JSON carries one
 * (JSON.stringify writes "\ud83d"), Postgres's JSON refuses it. A cut to a
 * column's width can leave one, from an emoji on the cut.
 */
const LONE_SURROGATE: RegExp =
  /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/g;

// The NUL character, which no Postgres text holds.
const NUL_CHARACTER: string = String.fromCharCode(0);

// What a Postgres integer column holds.
const INTEGER_COLUMN_MIN: number = -2147483648;
const INTEGER_COLUMN_MAX: number = 2147483647;

// Text as Postgres keeps it: no lone surrogate, which reads as U+FFFD, and no NUL.
export function toStorableText(text: string): string {
  return text.replace(LONE_SURROGATE, "�").split(NUL_CHARACTER).join("");
}

// JSON with every text in it storable (toStorableText), keys included.
function toStorableJson(value: unknown): JSONValue {
  if (typeof value === "string") {
    return toStorableText(value);
  }

  if (Array.isArray(value)) {
    return value.map((item: unknown): JSONValue => {
      return toStorableJson(item);
    }) as JSONValue;
  }

  if (value instanceof Date) {
    return value.toISOString();
  }

  if (value && typeof value === "object") {
    const json: JSONObject = {};

    for (const [key, item] of Object.entries(
      value as Record<string, unknown>,
    )) {
      if (item !== undefined) {
        json[toStorableText(key)] = toStorableJson(item);
      }
    }

    return json;
  }

  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }

  if (typeof value === "boolean") {
    return value;
  }

  return null;
}

/*
 * One column's value as its write carries it, in JSON: text as text
 * (empty text as none, as a read keeps it), a whole number, a switch, a
 * time as ISO 8601, an object as itself - or null, which clears the
 * column, for anything that is not of the column's kind. Pure.
 */
export function toDeviceColumnJson(
  kind: ManagedDeviceColumnKind,
  value: unknown,
): JSONValue {
  if (value === null || value === undefined) {
    return null;
  }

  switch (kind) {
    case ManagedDeviceColumnKind.Text: {
      if (typeof value !== "string" && typeof value !== "number") {
        return null;
      }

      const text: string = toStorableText(String(value));

      return text === "" ? null : text;
    }
    case ManagedDeviceColumnKind.Integer: {
      const number: number =
        typeof value === "number"
          ? value
          : typeof value === "string" && value.trim() !== ""
            ? Number(value)
            : NaN;
      const whole: number = Math.round(number);

      /*
       * A number the column cannot hold is none: one would fail the
       * statement, and with it the other devices of its batch.
       */
      return Number.isFinite(whole) &&
        whole >= INTEGER_COLUMN_MIN &&
        whole <= INTEGER_COLUMN_MAX
        ? whole
        : null;
    }
    case ManagedDeviceColumnKind.Boolean:
      return typeof value === "boolean" ? value : null;
    case ManagedDeviceColumnKind.Time: {
      const time: Date =
        value instanceof Date
          ? value
          : typeof value === "string"
            ? new Date(value)
            : new Date(NaN);

      return Number.isNaN(time.getTime()) ? null : time.toISOString();
    }
    case ManagedDeviceColumnKind.Json:
      return typeof value === "object" ? toStorableJson(value) : null;
  }
}

/*
 * What a column is set to from its write: its value when the write names
 * it, what the row holds when it does not.
 */
function getColumnValueSql(
  column: string,
  kind: ManagedDeviceColumnKind,
): string {
  const text: string = `change."columns" ->> '${column}'`;

  switch (kind) {
    case ManagedDeviceColumnKind.Text:
      return text;
    case ManagedDeviceColumnKind.Integer:
      return `(${text})::integer`;
    case ManagedDeviceColumnKind.Boolean:
      return `(${text})::boolean`;
    case ManagedDeviceColumnKind.Time:
      return `(${text})::timestamptz`;
    case ManagedDeviceColumnKind.Json:
      // A JSON null clears the column, as the other kinds' null does.
      return `NULLIF(change."columns" -> '${column}', 'null'::jsonb)`;
  }
}

/*
 * The UPDATE of a batch that writes these columns (of
 * READ_WRITTEN_DEVICE_COLUMNS, never a caller's): $1 the project, $2 the
 * connection, $3 the devices' IDs and $4 each one's changes as a JSON
 * object, in the same order. A column a device's changes do not name keeps
 * what the row holds. As a write through the service, it moves the row's
 * updatedAt and version on. Pure.
 */
export function getDeviceColumnsUpdateSql(columns: Array<string>): string {
  const assignments: Array<string> = columns.map((column: string): string => {
    const kind: ManagedDeviceColumnKind | undefined =
      READ_WRITTEN_DEVICE_COLUMNS[column];

    if (!kind) {
      throw new Error(`A read does not write a device's "${column}".`);
    }

    return `"${column}" = CASE WHEN change."columns" ? '${column}' THEN ${getColumnValueSql(
      column,
      kind,
    )} ELSE device."${column}" END`;
  });

  assignments.push(`"updatedAt" = now()`, `"version" = device."version" + 1`);

  return `UPDATE "ManagedDevice" AS device
    SET ${assignments.join(",\n      ")}
    FROM (
      SELECT entry."id", entry."columns"::jsonb AS "columns"
      FROM unnest($3::uuid[], $4::text[]) AS entry("id", "columns")
    ) AS change
    WHERE device."_id" = change."id"
      AND device."projectId" = $1
      AND device."connectionId" = $2
      AND device."deletedAt" IS NULL
    RETURNING device."_id"`;
}

// The rows an UPDATE ... RETURNING wrote, as TypeORM's query() answers it.
function countWrittenRows(result: unknown): number {
  if (!Array.isArray(result)) {
    return 0;
  }

  if (
    result.length === 2 &&
    Array.isArray(result[0]) &&
    typeof result[1] === "number"
  ) {
    return result[1];
  }

  return result.length;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * Writes what one read changed on its connection's devices: one UPDATE
   * per DEVICE_WRITE_BATCH_SIZE devices, so ceil(n / 500) statements for n
   * devices, each device given only the columns that changed on it (of
   * READ_WRITTEN_DEVICE_COLUMNS: anything else is refused). Two writes of
   * one device are one, the later's columns over the earlier's.
   *
   * Hook-free, as the read's own writes always were (ignoreHooks): no
   * hook, workflow, realtime event or audit log, none of which this table
   * has. Each text is cut to its column's width (as
   * updateColumnsByIdWithoutHooks cuts it), so no device's long name fails
   * the 499 beside it. Only rows of the connection, in its project, and not
   * deleted, are written. Returns how many were.
   */
  @CaptureSpan()
  public async updateColumnsOfDevicesWithoutHooks(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    writes: ReadonlyArray<ManagedDeviceColumnsWrite>;
  }): Promise<number> {
    const byId: Map<string, Record<string, unknown>> = new Map<
      string,
      Record<string, unknown>
    >();

    for (const write of data.writes) {
      const columns: Record<string, unknown> = Service.getWrittenColumns(
        write.columns,
      );

      if (Object.keys(columns).length === 0) {
        continue;
      }

      byId.set(write.id, { ...(byId.get(write.id) || {}), ...columns });
    }

    const writes: Array<[string, Record<string, unknown>]> = Array.from(
      byId.entries(),
    );
    let written: number = 0;

    for (
      let start: number = 0;
      start < writes.length;
      start += DEVICE_WRITE_BATCH_SIZE
    ) {
      const batch: Array<[string, Record<string, unknown>]> = writes.slice(
        start,
        start + DEVICE_WRITE_BATCH_SIZE,
      );
      const named: Set<string> = new Set<string>();
      const changes: Array<string> = [];

      for (const [, columns] of batch) {
        const json: JSONObject = this.toDeviceColumnsJson(columns);

        for (const column of Object.keys(json)) {
          named.add(column);
        }

        changes.push(JSON.stringify(json));
      }

      // In the table's order, so a batch's statement reads the same each time.
      const columns: Array<string> = Object.keys(
        READ_WRITTEN_DEVICE_COLUMNS,
      ).filter((column: string): boolean => {
        return named.has(column);
      });

      const result: unknown = await this.getRepository().manager.query(
        getDeviceColumnsUpdateSql(columns),
        [
          data.projectId.toString(),
          data.connectionId.toString(),
          batch.map((entry: [string, Record<string, unknown>]): string => {
            return entry[0];
          }),
          changes,
        ],
      );

      written += countWrittenRows(result);
    }

    return written;
  }

  /*
   * A read's columns as a read of the row gives them back (#12378): as
   * updateColumnsOfDevicesWithoutHooks stores them, and as a read inserts a
   * new device with them. Each text cut to its column's width and storable,
   * empty text as null, a whole number rounded, a time as a Date, an object
   * as its storable JSON, null as null; a column left undefined is left
   * out, as the write leaves it. So a read hands its later stages its
   * devices as it wrote them, without reading them again. Refuses a column
   * a read does not write.
   */
  public toStoredDeviceColumns(
    columns: Record<string, unknown>,
  ): Record<string, unknown> {
    const json: JSONObject = this.toDeviceColumnsJson(
      Service.getWrittenColumns(columns),
    );
    const stored: Record<string, unknown> = {};

    for (const [column, value] of Object.entries(json)) {
      stored[column] =
        READ_WRITTEN_DEVICE_COLUMNS[column] === ManagedDeviceColumnKind.Time &&
        typeof value === "string"
          ? new Date(value)
          : value;
    }

    return stored;
  }

  /*
   * Every device of a connection, removed ones too, a page at a time
   * (#12378): in order of the service's ID for each, each page read past
   * the last one's, along the connection's unique index ("connectionId",
   * "providerDeviceId"). A page reads its own rows and stops there, where
   * paging by OFFSET read every row before it again, and paging by _id
   * either walked the other connections' rows between or sorted all of
   * this one's again. Returns how many devices it read.
   */
  @CaptureSpan()
  public async forEachDeviceOfConnection(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    select: Select<Model>;
    pageSize: number;
    onPage: (devices: Array<Model>) => Promise<void> | void;
  }): Promise<number> {
    const pageSize: number = Math.max(1, Math.floor(data.pageSize));
    let after: string | null = null;
    let count: number = 0;

    for (;;) {
      const query: Query<Model> = {
        projectId: data.projectId,
        connectionId: data.connectionId,
      };

      if (after !== null) {
        query.providerDeviceId = QueryHelper.greaterThan(after);
      }

      const page: Array<Model> = await this.findBy({
        query,
        select: { ...data.select, providerDeviceId: true },
        sort: { providerDeviceId: SortOrder.Ascending },
        skip: 0,
        limit: pageSize,
        props: { isRoot: true },
      });

      if (page.length === 0) {
        break;
      }

      count += page.length;
      await data.onPage(page);

      const last: string | undefined = page[page.length - 1]!.providerDeviceId;

      if (page.length < pageSize || !last || last === after) {
        break;
      }

      after = last;
    }

    return count;
  }

  // A write's columns: each one a read writes (any other refused), none undefined.
  private static getWrittenColumns(
    columns: Record<string, unknown>,
  ): Record<string, unknown> {
    const written: Record<string, unknown> = {};

    for (const [column, value] of Object.entries(columns)) {
      if (!READ_WRITTEN_DEVICE_COLUMNS[column]) {
        throw new Error(`A read does not write a device's "${column}".`);
      }

      if (value !== undefined) {
        written[column] = value;
      }
    }

    return written;
  }

  // The JSON a write carries its columns in (toDeviceColumnJson).
  private toDeviceColumnsJson(columns: Record<string, unknown>): JSONObject {
    // Cut to each column's width before anything else reads the text.
    const clamped: Record<string, unknown> =
      this.truncateStringColumnsToMaxLength({ ...columns });
    const json: JSONObject = {};

    for (const [column, value] of Object.entries(clamped)) {
      json[column] = toDeviceColumnJson(
        READ_WRITTEN_DEVICE_COLUMNS[column]!,
        value,
      );
    }

    return json;
  }
}

export default new Service();
