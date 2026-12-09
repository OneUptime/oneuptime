import { AppVersion } from "../../EnvironmentConfig";
import InstanceChangeEventService, {
  InstanceChangeVersionRead,
} from "../../Services/InstanceChangeEventService";
import Select from "../../Types/Database/Select";
import logger from "../Logger";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import OneUptimeDate from "../../../Types/Date";
import {
  getInstanceChangeNames,
  getInstanceChangeSummary,
  InstanceChangeField,
  InstanceChangeKind,
  isKnownAppVersion,
} from "../../../Types/InstallationHealth/InstanceChanges";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import crypto from "crypto";
import os from "os";

/*
 * RECORDING WHAT CHANGED ON THIS SERVER (#12800).
 *
 *   - Each App process, once it has started (App/Index.ts): that it
 *     started, its role and host and the version it runs; and, when that
 *     version is not the one recorded last, that the version changed.
 *   - Each save of server settings by a master admin, or by the master API
 *     key acting as one (GlobalConfigService): the names of the fields whose
 *     values the save changed, and who saved them. The values are read as
 *     the server stores them before the save and after it - a secret
 *     decrypted, a value as the server kept it - and compared by their
 *     SHA-256, in memory, for the length of the save: no value is kept. A
 *     save that changed nothing - a form sends every field it shows - is
 *     not recorded, nor is a write by the server itself, which has no
 *     person.
 *
 * Never throws, and holds nothing up: a change that cannot be written is
 * logged and left out. The record is for the reader; the start, the save,
 * go on.
 */

// Columns every record has: no setting.
const NOT_SETTINGS: ReadonlySet<string> = new Set<string>([
  "_id",
  "id",
  "createdAt",
  "updatedAt",
  "deletedAt",
  "version",
  "createdByUserId",
  "createdByActorType",
  "createdByActorId",
  "lastModifiedAt",
  "lastModifiedByUserId",
  "lastModifiedByActorType",
  "lastModifiedByActorId",
  "deletedByUserId",
]);

// What a settings save names, read and compared by these.
export interface InstanceSettingsSave {
  data: unknown;
  props: {
    userId?: ObjectID | undefined;
    apiKeyName?: string | undefined;
  };
}

// Reads the server's settings `select` names, as stored: null with no row.
export type InstanceSettingsRead = (
  select: Select<GlobalConfig>,
) => Promise<GlobalConfig | null>;

// The settings a save writes, each by the SHA-256 of its value before it.
const settingsBefore: WeakMap<
  InstanceSettingsSave,
  Map<string, string>
> = new WeakMap<InstanceSettingsSave, Map<string, string>>();

const getErrorText: (error: unknown) => string = (error: unknown): string => {
  return error instanceof Error ? error.message : String(error);
};

/*
 * A value as compared: the SHA-256 of its text, so two values that are the
 * same compare the same, and a secret's is never held in the clear.
 */
const toComparable: (value: unknown) => string = (value: unknown): string => {
  let text: string;

  if (value === undefined || value === null) {
    text = "null";
  } else if (value instanceof ObjectID) {
    text = `id:${value.toString()}`;
  } else {
    try {
      text = JSON.stringify(value) ?? String(value);
    } catch {
      text = String(value);
    }
  }

  return crypto.createHash("sha256").update(text).digest("hex");
};

/*
 * The settings a save writes: the fields of GlobalConfig it gives a value,
 * every record's own columns left out.
 */
export function getSettingsWritten(data: unknown): Array<string> {
  if (typeof data !== "object" || data === null) {
    return [];
  }

  const model: GlobalConfig = new GlobalConfig();

  return Object.keys(data as Record<string, unknown>).filter(
    (name: string): boolean => {
      return (
        (data as Record<string, unknown>)[name] !== undefined &&
        !NOT_SETTINGS.has(name) &&
        model.hasColumn(name)
      );
    },
  );
}

// A field's title, as the server's settings name it; its name otherwise.
const toField: (name: string) => InstanceChangeField = (
  name: string,
): InstanceChangeField => {
  let title: string = name;

  try {
    title = new GlobalConfig().getTableColumnMetadata(name)?.title || name;
  } catch {
    title = name;
  }

  return { name: name, title: title };
};

// A save someone made: one with a person behind it.
const isSavedByPerson: (save: InstanceSettingsSave) => boolean = (
  save: InstanceSettingsSave,
): boolean => {
  return Boolean(save.props.userId);
};

/*
 * The settings named, as stored, each by the SHA-256 of its value: null
 * when there is no row to read.
 */
const readComparable: (data: {
  read: InstanceSettingsRead;
  fieldNames: Array<string>;
}) => Promise<Map<string, string> | null> = async (data: {
  read: InstanceSettingsRead;
  fieldNames: Array<string>;
}): Promise<Map<string, string> | null> => {
  const select: Record<string, boolean> = {};

  for (const name of data.fieldNames) {
    select[name] = true;
  }

  const row: GlobalConfig | null = await data.read(
    select as Select<GlobalConfig>,
  );

  if (!row) {
    return null;
  }

  const values: Record<string, unknown> = row as unknown as Record<
    string,
    unknown
  >;

  return new Map<string, string>(
    data.fieldNames.map((name: string): [string, string] => {
      return [name, toComparable(values[name])];
    }),
  );
};

export default class InstanceChangeRecorder {
  /*
   * That this process started, and that the version changed when it runs
   * another than the one recorded last. Several processes of a new version
   * that start at once write one version change: it is keyed by the change
   * it follows.
   */
  public static async recordProcessStarted(data: {
    role: string;
    appVersion?: string | undefined;
    hostname?: string | undefined;
    now?: Date | undefined;
  }): Promise<void> {
    const appVersion: string = data.appVersion ?? AppVersion;
    const hostname: string = data.hostname ?? os.hostname();
    const now: Date = data.now ?? OneUptimeDate.getCurrentDate();

    try {
      // Read first: what this process compares its version with.
      const last: InstanceChangeVersionRead | null =
        await InstanceChangeEventService.readLastVersion();

      await InstanceChangeEventService.recordEvent({
        kind: InstanceChangeKind.ProcessStarted,
        occurredAt: now,
        appVersion: appVersion,
        actorUserId: null,
        summary: getInstanceChangeSummary({
          kind: InstanceChangeKind.ProcessStarted,
          appVersion: appVersion,
          role: data.role,
          hostname: hostname,
        }),
        metadata: { role: data.role, hostname: hostname },
        dedupeKey: null,
      });

      if (
        !last ||
        !isKnownAppVersion(appVersion) ||
        last.appVersion === appVersion
      ) {
        return;
      }

      await InstanceChangeEventService.recordEvent({
        kind: InstanceChangeKind.VersionChanged,
        occurredAt: now,
        appVersion: appVersion,
        actorUserId: null,
        summary: getInstanceChangeSummary({
          kind: InstanceChangeKind.VersionChanged,
          appVersion: appVersion,
          fromVersion: last.appVersion,
        }),
        metadata: {
          fromVersion: last.appVersion,
          role: data.role,
          hostname: hostname,
        },
        dedupeKey: `version-changed:${last.eventId}:${appVersion}`,
      });
    } catch (error) {
      logger.warn(
        `OneUptime Health could not record that this process started: ${getErrorText(error)}`,
      );
    }
  }

  /*
   * Once a save of server settings may be written (onUpdatePermitted): the
   * settings it writes, as they are, read by `read` - the rows the save
   * writes, as GlobalConfigService holds it to them. Only for a save
   * someone made.
   */
  public static async rememberSettingsBefore(data: {
    save: InstanceSettingsSave;
    read: InstanceSettingsRead;
  }): Promise<void> {
    try {
      if (!isSavedByPerson(data.save)) {
        return;
      }

      const written: Array<string> = getSettingsWritten(data.save.data);

      if (written.length === 0) {
        return;
      }

      const before: Map<string, string> | null = await readComparable({
        read: data.read,
        fieldNames: written,
      });

      if (before) {
        settingsBefore.set(data.save, before);
      }
    } catch (error) {
      logger.warn(
        `OneUptime Health could not read the server settings before a save: ${getErrorText(error)}`,
      );
    }
  }

  /*
   * Once a save of server settings is written (onUpdateSuccess): the names
   * of the fields it changed, and who saved them - never a value. Their
   * values now are read by `read`, from the row written, as those before it
   * were. Should either read have failed, every setting the save wrote is
   * named: it was saved, whether or not its value changed.
   */
  public static async recordSettingsSaved(data: {
    save: InstanceSettingsSave;
    writtenRowIds: ReadonlyArray<ObjectID>;
    read: (
      rowId: ObjectID,
      select: Select<GlobalConfig>,
    ) => Promise<GlobalConfig | null>;
    now?: Date | undefined;
  }): Promise<void> {
    const before: Map<string, string> | undefined = settingsBefore.get(
      data.save,
    );

    settingsBefore.delete(data.save);

    try {
      const rowId: ObjectID | undefined = data.writtenRowIds[0];

      // Nobody behind it, or nothing written.
      if (!isSavedByPerson(data.save) || !rowId) {
        return;
      }

      const written: Array<string> = getSettingsWritten(data.save.data);

      if (written.length === 0) {
        return;
      }

      let after: Map<string, string> | null = null;

      if (before) {
        try {
          after = await readComparable({
            read: (
              select: Select<GlobalConfig>,
            ): Promise<GlobalConfig | null> => {
              return data.read(rowId, select);
            },
            fieldNames: written,
          });
        } catch (error) {
          logger.warn(
            `OneUptime Health could not read the server settings after a save: ${getErrorText(error)}`,
          );
        }
      }

      const changed: Array<string> = getInstanceChangeNames(
        written.filter((name: string): boolean => {
          if (!before || !after) {
            return true;
          }

          return before.get(name) !== after.get(name);
        }),
      );

      if (changed.length === 0) {
        return;
      }

      const metadata: JSONObject = {
        fields: changed.map((name: string): JSONObject => {
          return { ...toField(name) };
        }),
      };

      if (data.save.props.apiKeyName) {
        metadata["credential"] = data.save.props.apiKeyName;
      }

      await InstanceChangeEventService.recordEvent({
        kind: InstanceChangeKind.SettingsChanged,
        occurredAt: data.now ?? OneUptimeDate.getCurrentDate(),
        appVersion: AppVersion,
        actorUserId: data.save.props.userId?.toString() || null,
        summary: getInstanceChangeSummary({
          kind: InstanceChangeKind.SettingsChanged,
          fieldNames: changed,
        }),
        metadata: metadata,
        dedupeKey: null,
      });
    } catch (error) {
      logger.warn(
        `OneUptime Health could not record a save of the server settings: ${getErrorText(error)}`,
      );
    }
  }
}
