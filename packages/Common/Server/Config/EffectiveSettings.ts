import { SETTINGS, getSettingDefinition } from "./Settings";
import {
  EffectiveSetting,
  SettingSource,
  SettingValueState,
  getEffectiveSetting,
} from "./SettingValues";
import {
  SettingDefinition,
  SettingOwner,
  getSettingOwner,
} from "../../Types/Configuration/Setting";

/*
 * Every setting of the list as this process runs with it (#12879,
 * #12880): what the support bundle lists, what each process tells the
 * others it runs with (ProcessRegistry), and what Admin Dashboard >
 * Settings > Configuration shows. A secret's value is never here: only
 * whether it is set, a placeholder or unset.
 */

// The older names each setting replaced, by the setting that replaced them: REDIS_HOST for VALKEY_HOST.
const OLDER_NAMES: ReadonlyMap<string, ReadonlyArray<string>> = SETTINGS.reduce(
  (
    olderNames: Map<string, Array<string>>,
    setting: SettingDefinition,
  ): Map<string, Array<string>> => {
    if (setting.replacedBy) {
      olderNames.set(
        setting.replacedBy,
        (olderNames.get(setting.replacedBy) || []).concat(setting.name),
      );
    }

    return olderNames;
  },
  new Map<string, Array<string>>(),
);

export type EnvironmentValues = Readonly<Record<string, string | undefined>>;

/*
 * Each setting of the list, in its order, with the value it runs with and
 * where that comes from. `saved` holds what a page of the Admin Dashboard
 * saved for the settings that are only its starting value
 * (startingValueOf), by name.
 */
export const getEffectiveSettings: (
  env?: EnvironmentValues | undefined,
  saved?: Readonly<Record<string, string | null | undefined>> | undefined,
) => Array<EffectiveSetting> = (
  env?: EnvironmentValues | undefined,
  saved?: Readonly<Record<string, string | null | undefined>> | undefined,
): Array<EffectiveSetting> => {
  const values: EnvironmentValues = env || process.env;

  return SETTINGS.map((definition: SettingDefinition): EffectiveSetting => {
    return getEffectiveSetting(definition, values, {
      saved: saved ? saved[definition.name] : undefined,
      olderNames: OLDER_NAMES.get(definition.name),
    });
  });
};

/*
 * The support bundle's list of settings: each of the list, as
 * { name, value, source }, where source is default, environment or
 * admin-dashboard. A secret is { name, secret: set | placeholder | unset,
 * source }; a value OneUptime could not read says why (invalid); one read
 * under another name says it (readFrom).
 */
export const getSupportBundleSettings: (
  env?: EnvironmentValues | undefined,
) => Array<Record<string, string | null>> = (
  env?: EnvironmentValues | undefined,
): Array<Record<string, string | null>> => {
  return getEffectiveSettings(env).map(
    (setting: EffectiveSetting): Record<string, string | null> => {
      const entry: Record<string, string | null> = { name: setting.name };

      if (setting.isSecret) {
        entry["secret"] = setting.secretState;
      } else {
        entry["value"] = setting.value;
      }

      entry["source"] = setting.source;

      if (setting.state === SettingValueState.Invalid) {
        entry["invalid"] = setting.reason;
      }

      if (setting.readFrom) {
        entry["readFrom"] = setting.readFrom;
      }

      return entry;
    },
  );
};

// The most values a process tells the others it runs with, and the longest it tells of one.
export const PROCESS_SETTINGS_KEPT: number = 400;
export const PROCESS_SETTING_VALUE_LENGTH: number = 300;

/*
 * The settings of OneUptime's own (not the system's, nor a secret) this
 * process runs with at another value than their default, by name: what it
 * tells the other processes (ProcessRegistry's view), so the Configuration
 * page can show a setting whose value differs between roles or pods.
 */
export const getProcessSettings: (
  env?: EnvironmentValues | undefined,
) => Record<string, string> = (
  env?: EnvironmentValues | undefined,
): Record<string, string> => {
  const settings: Record<string, string> = {};
  let kept: number = 0;

  for (const setting of getEffectiveSettings(env)) {
    const definition: SettingDefinition | undefined = getSettingDefinition(
      setting.name,
    );

    if (
      kept >= PROCESS_SETTINGS_KEPT ||
      !definition ||
      setting.isSecret ||
      setting.source !== SettingSource.Environment ||
      setting.value === null ||
      setting.value === (definition.defaultValue ?? "") ||
      getSettingOwner(definition) === SettingOwner.Platform
    ) {
      continue;
    }

    settings[setting.name] = setting.value.slice(
      0,
      PROCESS_SETTING_VALUE_LENGTH,
    );
    kept++;
  }

  return settings;
};
