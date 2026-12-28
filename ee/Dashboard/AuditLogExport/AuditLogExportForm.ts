import { AuditLogExportCopy, AuditLogExportHealth } from "./AuditLogExportCopy";
import AuditLogExport from "Common/Models/DatabaseModels/AuditLogExport";
import AuditLogExportDestinationType from "Common/Types/AuditLog/Export/AuditLogExportDestinationType";
import {
  AUDIT_LOG_EXPORT_FIRST_SCHEMA_VERSION,
  AUDIT_LOG_EXPORT_SCHEMA_VERSION,
  AUDIT_LOG_EXPORT_SCHEMA_VERSIONS,
  AuditLogExportSchemaVersion,
  isAuditLogExportSchemaVersion,
  readAuditLogExportSchemaVersion,
} from "Common/Types/AuditLog/Export/AuditLogExportRecord";
import {
  AUDIT_LOG_EXPORT_DEFAULT_FOLDER,
  AuditLogExportDestinationDefinition,
  AuditLogExportDestinationField,
  AuditLogExportDestinationKind,
  getAuditLogExportDestinationDefinition,
  getAuditLogExportFieldDefault,
  isAuditLogExportFieldShown,
  readAuditLogExportConfigValue,
} from "Common/Types/AuditLog/Export/AuditLogExportDestinationCatalog";
import { Gray500, Green, Red, Yellow } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import { formatDurationUnit } from "Common/Types/DateLanguage";
import HashedString from "Common/Types/HashedString";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import {
  RelativeTimeUnit,
  TimeAgoDistance,
  getFeedLocale,
  getFeedTimeAgoDistance,
} from "Common/UI/Components/Feed/FeedTime";
import { NO_BREAK_SPACE } from "Common/Types/NoBreakSpaces";
import SavedCredentials, {
  removeStoredFieldName,
} from "Common/Utils/SavedCredentials";

/*
 * The audit log export form and table, without React: what the form's
 * values mean, what is sent to save and to test them, what the table says
 * about an export. Shared by the project's page and the instance's, and
 * pinned in ee/Tests/UI/AuditLogExport.
 */

/*
 * Each destination's fields are named apart in the one form, so a value
 * never carries over to another destination's field of the same key (S3's
 * bucket and Google Cloud Storage's).
 */
export function exportConfigFieldName(
  type: AuditLogExportDestinationType | string,
  key: string,
): string {
  return `${type}__config__${key}`;
}

export function exportSecretFieldName(
  type: AuditLogExportDestinationType | string,
  key: string,
): string {
  return `${type}__secret__${key}`;
}

/*
 * What the form saves. Not whether the export is on: that is the row's Turn
 * on and Turn off, so an edit never writes back a switch someone flipped
 * while the form was open.
 */
export interface AuditLogExportFormSubmission {
  destinationType: AuditLogExportDestinationType;
  name: string;
  config: JSONObject;
  /*
   * Only what was typed: a blank credential keeps the stored one. Null for
   * one that is removed.
   */
  secrets: JSONObject;
  // Only when one was picked: empty on create means from now on.
  startsAt: Date | null;
  /*
   * The record version picked: null when the field holds none, which on
   * create means the newest and on edit keeps the saved one.
   */
  schemaVersion: AuditLogExportSchemaVersion | null;
}

function readText(value: JSONValue | undefined): string {
  if (value === null || value === undefined) {
    return "";
  }

  // The form hands a password over as a HashedString.
  if (value instanceof HashedString) {
    return value.toString().trim();
  }

  // A dropdown value not unwrapped yet ({ label, value }).
  if (typeof value === "object" && !Array.isArray(value) && "value" in value) {
    return readText((value as JSONObject)["value"]);
  }

  return typeof value === "string" ? value.trim() : String(value).trim();
}

/*
 * A pasted service account key or certificate is kept as it was pasted -
 * never trimmed inside, newlines included - so it reaches the server byte
 * for byte. Whitespace alone is blank.
 */
function readVerbatimText(value: JSONValue | undefined): string {
  if (value === null || value === undefined) {
    return "";
  }

  if (value instanceof HashedString) {
    return readVerbatimText(value.toString());
  }

  if (typeof value === "string") {
    return value.trim() === "" ? "" : value;
  }

  return JSON.stringify(value);
}

function readFieldValue(
  field: AuditLogExportDestinationField,
  value: JSONValue | undefined,
): string {
  return field.type === "json" || field.isMultiline
    ? readVerbatimText(value)
    : readText(value);
}

// A port as the form holds it: digits only.
const WHOLE_NUMBER: RegExp = /^\d+$/;

function readStartsAt(value: JSONValue | undefined): Date | null {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  const date: Date =
    value instanceof Date ? value : new Date(readText(value) || "");

  return Number.isNaN(date.getTime()) ? null : date;
}

/*
 * The record versions the form offers, newest first, each by its name:
 * the newest, which a new export starts on, the original, and each one
 * between, so an export saved on any of them shows what it sends. A
 * version with no name has none to show, and is not offered.
 */
export function getAuditLogExportSchemaVersionOptions(): Array<{
  label: string;
  value: string;
}> {
  const labels: Partial<Record<AuditLogExportSchemaVersion, string>> = {
    2: AuditLogExportCopy.schemaVersionSecondOption,
    [AUDIT_LOG_EXPORT_SCHEMA_VERSION]:
      AuditLogExportCopy.schemaVersionNewestOption,
    [AUDIT_LOG_EXPORT_FIRST_SCHEMA_VERSION]:
      AuditLogExportCopy.schemaVersionFirstOption,
  };

  return [...AUDIT_LOG_EXPORT_SCHEMA_VERSIONS]
    .reverse()
    .filter((version: AuditLogExportSchemaVersion): boolean => {
      return Boolean(labels[version]);
    })
    .map((version: AuditLogExportSchemaVersion) => {
      return { label: labels[version]!, value: String(version) };
    });
}

// The record version the form holds (a dropdown's value, or its text), or none.
function readSchemaVersion(
  value: JSONValue | undefined,
): AuditLogExportSchemaVersion | null {
  const version: number = Number(readText(value) || NaN);

  return isAuditLogExportSchemaVersion(version) ? version : null;
}

/*
 * The fields whose default follows a choice of this config field (syslog's
 * port follows its protocol): what a form moves along when it changes.
 */
export function getAuditLogExportFollowingFields(
  definition: AuditLogExportDestinationDefinition,
  key: string,
): Array<AuditLogExportDestinationField> {
  return definition.configFields.filter(
    (field: AuditLogExportDestinationField): boolean => {
      return field.defaultFollows?.key === key;
    },
  );
}

/*
 * The form's values once a config field takes a new choice: each field
 * whose default follows that choice, and that holds nobody's value -
 * nothing, or the default of a choice - takes the new choice's default, so
 * picking UDP moves a port of 6514 to 514 and picking TLS moves it back. A
 * port someone typed stays. Null when nothing moves.
 */
export function followAuditLogExportDefaults(data: {
  definition: AuditLogExportDestinationDefinition;
  key: string;
  choice: JSONValue | undefined;
  values: JSONObject;
}): JSONObject | null {
  let moved: JSONObject | null = null;

  for (const field of getAuditLogExportFollowingFields(
    data.definition,
    data.key,
  )) {
    const fieldName: string = exportConfigFieldName(
      data.definition.type,
      field.key,
    );
    const held: string = readText(
      data.values[fieldName] as JSONValue | undefined,
    );
    const untouched: Array<string> = [
      "",
      ...(field.defaultValue === undefined ? [] : [String(field.defaultValue)]),
      ...Object.values(field.defaultFollows?.values || {}).map(
        (value: string | number): string => {
          return String(value);
        },
      ),
    ];

    if (!untouched.includes(held)) {
      continue;
    }

    const followed: JSONValue | undefined = getAuditLogExportFieldDefault(
      { [data.key]: readText(data.choice) },
      field,
    );
    const next: string =
      followed === undefined || followed === null ? "" : String(followed);

    if (next !== held) {
      moved = { ...(moved || data.values), [fieldName]: next };
    }
  }

  return moved;
}

// The destination the form is for: the one an edit keeps, or the one picked.
export function readExportDestinationType(
  values: JSONObject,
  lockedType?: AuditLogExportDestinationType | undefined,
): AuditLogExportDestinationType | undefined {
  const type: string = lockedType || readText(values["destinationType"]);

  return getAuditLogExportDestinationDefinition(type)?.type;
}

// The config as the form holds it, by the catalog's keys, defaults included.
function readConfig(
  definition: AuditLogExportDestinationDefinition,
  values: JSONObject,
): JSONObject {
  const config: JSONObject = {};

  for (const field of definition.configFields) {
    const value: string = readFieldValue(
      field,
      values[exportConfigFieldName(definition.type, field.key)] as
        | JSONValue
        | undefined,
    );

    if (value === "") {
      continue;
    }

    config[field.key] =
      field.type === "number" && WHOLE_NUMBER.test(value)
        ? Number(value)
        : value;
  }

  // A field another field turns off is not sent (Azure's key with a SAS token).
  for (const field of definition.configFields) {
    if (!isAuditLogExportFieldShown({ definition, field, config })) {
      delete config[field.key];
    }
  }

  return config;
}

function readSecrets(
  definition: AuditLogExportDestinationDefinition,
  values: JSONObject,
  config: JSONObject,
): JSONObject {
  const secrets: JSONObject = {};

  for (const field of definition.secretFields) {
    if (!isAuditLogExportFieldShown({ definition, field, config })) {
      continue;
    }

    const value: string = readFieldValue(
      field,
      values[exportSecretFieldName(definition.type, field.key)] as
        | JSONValue
        | undefined,
    );

    if (value !== "") {
      secrets[field.key] = value;
    }
  }

  return secrets;
}

/*
 * Whether the form exports to another address than the saved export does: its
 * credentials are asked for again there.
 */
export function isAuditLogExportMoved(data: {
  values: JSONObject;
  auditLogExport?: AuditLogExport | undefined;
}): boolean {
  const definition: AuditLogExportDestinationDefinition | undefined =
    getAuditLogExportDestinationDefinition(
      data.auditLogExport?.destinationType,
    );

  if (!data.auditLogExport?.id || !definition) {
    return false;
  }

  return SavedCredentials.isMoved({
    tableName: "AuditLogExport",
    saved: data.auditLogExport.config || {},
    changed: readConfig(definition, data.values),
  });
}

/*
 * The stored credentials the switch beside a blank field removes, for an
 * address that needs none. The form has it only at another address.
 */
function readRemovedSecrets(
  definition: AuditLogExportDestinationDefinition,
  values: JSONObject,
): JSONObject {
  const removed: JSONObject = {};

  for (const field of definition.secretFields) {
    const fieldName: string = exportSecretFieldName(definition.type, field.key);

    if (values[removeStoredFieldName(fieldName)] === true) {
      removed[field.key] = null;
    }
  }

  return removed;
}

export function readAuditLogExportForm(
  values: JSONObject,
  lockedType?: AuditLogExportDestinationType | undefined,
  // Set to edit; left out to add one.
  auditLogExport?: AuditLogExport | undefined,
): AuditLogExportFormSubmission {
  const definition: AuditLogExportDestinationDefinition | undefined =
    getAuditLogExportDestinationDefinition(
      readExportDestinationType(values, lockedType),
    );

  if (!definition) {
    throw new Error(AuditLogExportCopy.testChooseDestinationFirst);
  }

  const config: JSONObject = readConfig(definition, values);

  return {
    destinationType: definition.type,
    name: readText(values["name"]) || definition.title,
    config,
    secrets: {
      ...(isAuditLogExportMoved({ values, auditLogExport })
        ? readRemovedSecrets(definition, values)
        : {}),
      ...readSecrets(definition, values, config),
    },
    startsAt: readStartsAt(values["startsAt"] as JSONValue | undefined),
    schemaVersion: readSchemaVersion(
      values["schemaVersion"] as JSONValue | undefined,
    ),
  };
}

/*
 * What the form tests: the settings as typed, never saved. On edit, the
 * saved export's id with the edits over it - a blank credential is tested
 * with the stored one, which the server reads and never returns.
 */
export function auditLogExportTestBody(data: {
  values: JSONObject;
  auditLogExport?: AuditLogExport | undefined;
}): JSONObject {
  const submission: AuditLogExportFormSubmission = readAuditLogExportForm(
    data.values,
    data.auditLogExport?.destinationType,
    data.auditLogExport,
  );

  /*
   * The test arrives in the version picked, else the saved export's - and
   * an edit whose saved version the form could not read leaves it to the
   * server, rather than test in the field's default.
   */
  const isSavedVersionUnread: boolean = Boolean(
    data.auditLogExport?.id &&
      (data.auditLogExport.schemaVersion === undefined ||
        data.auditLogExport.schemaVersion === null),
  );
  const version: JSONObject =
    submission.schemaVersion !== null && !isSavedVersionUnread
      ? { schemaVersion: submission.schemaVersion }
      : {};

  if (data.auditLogExport?.id) {
    return {
      exportId: data.auditLogExport.id.toString(),
      config: submission.config,
      secrets: submission.secrets,
      ...version,
    };
  }

  return {
    destinationType: submission.destinationType,
    config: submission.config,
    secrets: submission.secrets,
    ...version,
  };
}

/*
 * The edit: a blank credential keeps the stored one, so it is left out, and
 * Export From is sent only when it moved - sending it starts the export
 * again from there. The record version is sent only when it changed, and
 * only for an export whose saved version the form read: one it could not
 * show is never written over with the field's default.
 */
export function auditLogExportUpdatePayload(data: {
  submission: AuditLogExportFormSubmission;
  auditLogExport: AuditLogExport;
}): JSONObject {
  const stored: Date | null = data.auditLogExport.startsAt
    ? new Date(data.auditLogExport.startsAt)
    : null;
  // To the second: the date and time field shows no more than that.
  const toSecond: (date: Date) => number = (date: Date): number => {
    return Math.floor(date.getTime() / 1000);
  };
  const startsAtMoved: boolean = Boolean(
    data.submission.startsAt &&
      (!stored || toSecond(stored) !== toSecond(data.submission.startsAt)),
  );
  const isVersionKnown: boolean =
    data.auditLogExport.schemaVersion !== undefined &&
    data.auditLogExport.schemaVersion !== null;
  const versionChanged: boolean =
    isVersionKnown &&
    data.submission.schemaVersion !== null &&
    data.submission.schemaVersion !==
      readAuditLogExportSchemaVersion(data.auditLogExport.schemaVersion);

  return {
    name: data.submission.name,
    config: data.submission.config,
    ...(Object.keys(data.submission.secrets).length > 0
      ? { secrets: JSON.stringify(data.submission.secrets) }
      : {}),
    ...(startsAtMoved && data.submission.startsAt
      ? { startsAt: data.submission.startsAt.toISOString() }
      : {}),
    ...(versionChanged ? { schemaVersion: data.submission.schemaVersion } : {}),
  };
}

/*
 * Why the form's test cannot run yet: a new export has no stored credential
 * to fall back on, and neither has one that sends to another address, so a
 * required one has to be pasted first.
 */
export function auditLogExportTestDisabledReason(data: {
  values: JSONObject;
  auditLogExport?: AuditLogExport | undefined;
}): string | undefined {
  const definition: AuditLogExportDestinationDefinition | undefined =
    getAuditLogExportDestinationDefinition(
      readExportDestinationType(
        data.values,
        data.auditLogExport?.destinationType,
      ),
    );

  if (!definition) {
    return AuditLogExportCopy.testChooseDestinationFirst;
  }

  const config: JSONObject = readConfig(definition, data.values);

  const isMissing: (
    field: AuditLogExportDestinationField,
    fieldName: string,
  ) => boolean = (
    field: AuditLogExportDestinationField,
    fieldName: string,
  ): boolean => {
    return (
      field.required &&
      isAuditLogExportFieldShown({ definition, field, config }) &&
      readFieldValue(field, data.values[fieldName] as JSONValue | undefined) ===
        "" &&
      readAuditLogExportConfigValue({}, field) === undefined
    );
  };

  if (
    definition.configFields.some(
      (field: AuditLogExportDestinationField): boolean => {
        return isMissing(
          field,
          exportConfigFieldName(definition.type, field.key),
        );
      },
    )
  ) {
    return AuditLogExportCopy.testFillSettingsFirst;
  }

  if (data.auditLogExport?.id && !isAuditLogExportMoved(data)) {
    return undefined;
  }

  return definition.secretFields.some(
    (field: AuditLogExportDestinationField): boolean => {
      return isMissing(
        field,
        exportSecretFieldName(definition.type, field.key),
      );
    },
  )
    ? AuditLogExportCopy.testPasteCredentialsFirst
    : undefined;
}

// The form's values for a saved export: its config, never its credentials.
export function getAuditLogExportInitialValues(
  auditLogExport: AuditLogExport | undefined,
  lockedType: AuditLogExportDestinationType | undefined,
): JSONObject {
  const definition: AuditLogExportDestinationDefinition | undefined =
    getAuditLogExportDestinationDefinition(lockedType);

  const values: JSONObject = {
    name: auditLogExport?.name || definition?.title || "",
  };

  if (lockedType) {
    values["destinationType"] = lockedType;
  }

  if (auditLogExport?.startsAt) {
    values["startsAt"] = new Date(auditLogExport.startsAt).toISOString();
  }

  /*
   * The version the export sends - 1 for one saved before there was a
   * choice. A new export starts on the field's default, the newest.
   */
  if (
    auditLogExport &&
    auditLogExport.schemaVersion !== undefined &&
    auditLogExport.schemaVersion !== null
  ) {
    values["schemaVersion"] = String(
      readAuditLogExportSchemaVersion(auditLogExport.schemaVersion),
    );
  }

  if (auditLogExport && definition) {
    const config: JSONObject = auditLogExport.config || {};

    for (const field of definition.configFields) {
      const value: JSONValue | undefined = config[field.key] as
        | JSONValue
        | undefined;

      if (value !== undefined && value !== null && value !== "") {
        values[exportConfigFieldName(definition.type, field.key)] =
          typeof value === "number" ? String(value) : value;
        continue;
      }

      /*
       * A default that follows a choice is the one the export sends with -
       * 514 for a UDP export saved without a port - not the field's own,
       * which a save would then write over it.
       */
      const followed: JSONValue | undefined = field.defaultFollows
        ? getAuditLogExportFieldDefault(config, field)
        : undefined;

      if (followed !== undefined && followed !== null) {
        values[exportConfigFieldName(definition.type, field.key)] =
          String(followed);
      }
    }
  }

  return values;
}

// Two or more slashes in a row, where a folder's own slashes meet the path's.
const REPEATED_SLASHES: RegExp = /\/+/g;

/*
 * The host (and port) of an address the form holds - a webhook's URL, an
 * S3-compatible endpoint - or the address as typed when it is not a URL.
 */
function readHost(address: string): string {
  if (!address) {
    return "";
  }

  try {
    return new URL(address).host || address;
  } catch {
    return address;
  }
}

/*
 * Where an export sends, in one short line under its name: a bucket and
 * its folder (on its endpoint's host, for S3-compatible storage), a storage
 * account and its container, a webhook's host, a syslog receiver. Never a
 * credential.
 */
export function describeAuditLogExportTarget(
  auditLogExport: Pick<AuditLogExport, "destinationType" | "config">,
): string {
  const definition: AuditLogExportDestinationDefinition | undefined =
    getAuditLogExportDestinationDefinition(auditLogExport.destinationType);
  const config: JSONObject = auditLogExport.config || {};
  const text: (key: string) => string = (key: string): string => {
    return readText(config[key] as JSONValue | undefined);
  };

  if (!definition) {
    return "";
  }

  if (definition.kind === AuditLogExportDestinationKind.Files) {
    const folder: string = text("folder") || AUDIT_LOG_EXPORT_DEFAULT_FOLDER;

    /*
     * As a path-style address reads it: minio.acme.internal:9000/audit/...
     * Without its host, every S3-compatible export read like any other
     * bucket, whichever storage it wrote to.
     */
    const place: Array<string> =
      definition.type === AuditLogExportDestinationType.AzureBlobStorage
        ? [text("accountName"), text("container"), folder]
        : definition.type === AuditLogExportDestinationType.S3Compatible
          ? [readHost(text("endpoint")), text("bucket"), folder]
          : [text("bucket"), folder];

    return place.filter(Boolean).join("/").replace(REPEATED_SLASHES, "/");
  }

  if (definition.type === AuditLogExportDestinationType.Webhook) {
    return readHost(text("url"));
  }

  const port: string = text("port");

  return port ? `${text("host")}:${port}` : text("host");
}

const ENGLISH_DURATION_UNITS: Record<RelativeTimeUnit, [string, string]> = {
  second: ["second", "seconds"],
  minute: ["minute", "minutes"],
  hour: ["hour", "hours"],
  day: ["day", "days"],
  month: ["month", "months"],
  year: ["year", "years"],
};

/*
 * How long something has lasted, in the reader's language - "2 hours",
 * "2 Stunden", "2 時間" - for "Failing for {{duration}}". Rounded as the
 * table's "Last exported 3 minutes ago" is (getFeedTimeAgoDistance), never
 * under a minute. English when the browser cannot word the unit; empty for
 * a date that is not one.
 */
export function formatAuditLogExportDuration(data: {
  since: Date;
  now: Date;
  language: string;
}): string {
  const seconds: number = (data.now.getTime() - data.since.getTime()) / 1000;

  if (Number.isNaN(seconds)) {
    return "";
  }

  const distance: TimeAgoDistance = getFeedTimeAgoDistance(seconds);
  // The number held to its unit: "2\u00A0Stunden" (#8456).
  const written: string | null = formatDurationUnit({
    part: { count: distance.count, unit: distance.unit },
    locale: getFeedLocale(data.language),
    unitDisplay: "long",
  });

  if (written) {
    return written;
  }

  const names: [string, string] = ENGLISH_DURATION_UNITS[distance.unit];

  return `${distance.count}${NO_BREAK_SPACE}${distance.count === 1 ? names[0] : names[1]}`;
}

export function getAuditLogExportHealth(
  auditLogExport: Pick<
    AuditLogExport,
    "isEnabled" | "lastError" | "lastExportedAt" | "lastAttemptAt"
  >,
): AuditLogExportHealth {
  if (auditLogExport.isEnabled === false) {
    return AuditLogExportHealth.Paused;
  }

  if (auditLogExport.lastError) {
    return AuditLogExportHealth.Failing;
  }

  if (auditLogExport.lastExportedAt) {
    return AuditLogExportHealth.Exporting;
  }

  if (auditLogExport.lastAttemptAt) {
    return AuditLogExportHealth.Waiting;
  }

  return AuditLogExportHealth.Starting;
}

export function getAuditLogExportHealthColor(
  health: AuditLogExportHealth,
): Color {
  switch (health) {
    case AuditLogExportHealth.Failing:
      return Red;
    case AuditLogExportHealth.Exporting:
      return Green;
    case AuditLogExportHealth.Paused:
      return Yellow;
    default:
      return Gray500;
  }
}
