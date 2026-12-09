import {
  SETTING_GROUPS,
  getSettingDefinition,
  getSettingGroup,
} from "./Settings";
import { EnvironmentValues, getEffectiveSettings } from "./EffectiveSettings";
import { describeSettingValues } from "./SettingFiles";
import {
  EffectiveSetting,
  SecretState,
  SettingSource,
  SettingValueState,
} from "./SettingValues";
import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingOwner,
  SettingType,
  getSettingHelmValues,
  getSettingOwner,
  getSettingRestart,
  isSecretSetting,
} from "../../Types/Configuration/Setting";
import {
  ConfigurationAnswer,
  ConfigurationRoleValue,
  ConfigurationRow,
} from "../../Types/Configuration/ConfigurationAnswer";

/*
 * Admin Dashboard > Settings > Configuration (#12880), worked out: every
 * setting of OneUptime's own with the value it runs with, where that comes
 * from, whether OneUptime could read it, what a change needs, the exact
 * line that changes it on this server, and its value in each role where
 * OneUptime's processes do not all run with the same one. A secret is only
 * set, a placeholder or unset; no secret's value is in any part of it.
 */

// What one process runs with, as its view in ProcessRegistry says it.
export interface ProcessSettingsView {
  role: string;
  hostname: string;
  // null from a process from before #12880, which did not say.
  settings: Record<string, string> | null;
}

export interface ConfigurationInput {
  env: EnvironmentValues;
  installKind: string;
  views: Array<ProcessSettingsView>;
}

const KUBERNETES: string = "kubernetes";

// A number YAML reads as one: digits, a minus sign and a decimal point.
const PLAIN_NUMBER: RegExp = /^-?\d+(\.\d+)?$/;

// A value as YAML writes it: a switch or a number as itself, any other text in quotes.
const yamlValueOf: (definition: SettingDefinition, value: string) => string = (
  definition: SettingDefinition,
  value: string,
): string => {
  const isPlain: boolean =
    (definition.type === SettingType.Boolean &&
      (value === "true" || value === "false")) ||
    ((definition.type === SettingType.Integer ||
      definition.type === SettingType.Number ||
      definition.type === SettingType.Duration) &&
      PLAIN_NUMBER.test(value));

  return isPlain ? value : JSON.stringify(value);
};

// The exact line that changes it on this server.
const changeOf: (
  definition: SettingDefinition,
  value: string | null,
  installKind: string,
) => string = (
  definition: SettingDefinition,
  value: string | null,
  installKind: string,
): string => {
  if (definition.startingValueOf) {
    return `On its page, ${definition.startingValueOf}: ${definition.name} in config.env or the Helm chart is only the value a new server starts with.`;
  }

  const shown: string =
    value === null || isSecretSetting(definition) ? "<new value>" : value;

  if (installKind === KUBERNETES) {
    const helmValue: string | undefined = getSettingHelmValues(definition)[0];

    return helmValue
      ? `${helmValue}: ${shown === "<new value>" ? shown : yamlValueOf(definition, shown)} in values.yaml, then helm upgrade`
      : `extraEnv: [{ name: ${definition.name}, value: ${JSON.stringify(shown)} }] in values.yaml, then helm upgrade`;
  }

  return `${definition.name}=${shown} in config.env, then npm start`;
};

// Why a value is worth a look: one OneUptime cannot read, or a secret still at its placeholder.
const warningOf: (
  definition: SettingDefinition,
  setting: EffectiveSetting,
  env: EnvironmentValues,
) => string | null = (
  definition: SettingDefinition,
  setting: EffectiveSetting,
  env: EnvironmentValues,
): string | null => {
  if (setting.state === SettingValueState.Invalid) {
    const raw: string = (env[setting.readFrom || definition.name] || "").trim();
    const shown: string = setting.isSecret
      ? definition.name
      : `${definition.name}=${raw}`;

    return `${shown} is not a value OneUptime reads (${setting.reason}), so it runs with ${setting.value === null ? "none" : setting.value} instead.`;
  }

  if (setting.isSecret && setting.secretState === SecretState.Placeholder) {
    return `${definition.name} is still the placeholder config.example.env ships, which everybody knows.`;
  }

  return null;
};

/*
 * Its value in each role, where OneUptime's processes do not all run with
 * the same one: [] while they agree, or did not say. A process says only
 * the settings it runs with at another value than their default.
 */
const rolesOf: (
  definition: SettingDefinition,
  views: Array<ProcessSettingsView>,
) => Array<ConfigurationRoleValue> = (
  definition: SettingDefinition,
  views: Array<ProcessSettingsView>,
): Array<ConfigurationRoleValue> => {
  const defaultValue: string | null =
    definition.defaultValue === undefined || definition.defaultValue === ""
      ? null
      : definition.defaultValue;
  const byRoleAndValue: Map<string, ConfigurationRoleValue> = new Map<
    string,
    ConfigurationRoleValue
  >();
  const values: Set<string> = new Set<string>();

  for (const view of views) {
    if (view.settings === null) {
      continue;
    }

    const value: string | null =
      view.settings[definition.name] !== undefined
        ? (view.settings[definition.name] as string)
        : defaultValue;
    const key: string = `${view.role}\n${value === null ? "" : value}`;

    values.add(value === null ? "" : value);

    if (!byRoleAndValue.has(key)) {
      byRoleAndValue.set(key, { role: view.role, value: value, hosts: [] });
    }

    byRoleAndValue.get(key)!.hosts.push(view.hostname);
  }

  if (values.size < 2) {
    return [];
  }

  return Array.from(byRoleAndValue.values()).sort(
    (a: ConfigurationRoleValue, b: ConfigurationRoleValue): number => {
      return a.role.localeCompare(b.role);
    },
  );
};

// The rows a copy holds: OneUptime's own settings set to another value than their default, no secret.
const isChanged: (row: ConfigurationRow) => boolean = (
  row: ConfigurationRow,
): boolean => {
  return (
    !row.isSecret &&
    row.source === SettingSource.Environment &&
    row.value !== null &&
    row.value !== (row.defaultValue === null ? "" : row.defaultValue)
  );
};

// values.yaml for the changed settings: each at its chart value, the rest as extraEnv.
const valuesYamlOf: (rows: Array<ConfigurationRow>) => string = (
  rows: Array<ConfigurationRow>,
): string => {
  const tree: Record<string, unknown> = {};
  const extraEnv: Array<string> = [];

  for (const row of rows) {
    const definition: SettingDefinition | undefined = getSettingDefinition(
      row.name,
    );
    const helmValue: string | undefined = definition
      ? getSettingHelmValues(definition)[0]
      : undefined;

    if (!definition || !helmValue) {
      extraEnv.push(
        `  - name: ${row.name}\n    value: ${JSON.stringify(row.value)}`,
      );
      continue;
    }

    const keys: Array<string> = helmValue.split(".");
    let at: Record<string, unknown> = tree;

    for (const key of keys.slice(0, -1)) {
      if (typeof at[key] !== "object" || at[key] === null) {
        at[key] = {};
      }

      at = at[key] as Record<string, unknown>;
    }

    at[keys[keys.length - 1] as string] = yamlValueOf(
      definition,
      row.value as string,
    );
  }

  const lines: Array<string> = [];
  const write: (node: Record<string, unknown>, indent: string) => void = (
    node: Record<string, unknown>,
    indent: string,
  ): void => {
    for (const key of Object.keys(node)) {
      const value: unknown = node[key];

      if (typeof value === "object" && value !== null) {
        lines.push(`${indent}${key}:`);
        write(value as Record<string, unknown>, `${indent}  `);
      } else {
        lines.push(`${indent}${key}: ${value as string}`);
      }
    }
  };

  write(tree, "");

  if (extraEnv.length > 0) {
    lines.push("extraEnv:");
    lines.push(...extraEnv);
  }

  return lines.length > 0 ? `${lines.join("\n")}\n` : "";
};

export const getConfigurationAnswer: (
  input: ConfigurationInput,
) => ConfigurationAnswer = (input: ConfigurationInput): ConfigurationAnswer => {
  const rows: Array<ConfigurationRow> = [];

  for (const setting of getEffectiveSettings(input.env)) {
    const definition: SettingDefinition | undefined = getSettingDefinition(
      setting.name,
    );
    const group: SettingGroupDefinition | undefined = getSettingGroup(
      setting.name,
    );

    // The system's own names, and those OneUptime sets for each container, are no one's to change.
    if (
      !definition ||
      !group ||
      getSettingOwner(definition) !== SettingOwner.OneUptime
    ) {
      continue;
    }

    const defaultValue: string | null =
      setting.isSecret ||
      definition.defaultValue === undefined ||
      definition.defaultValue === ""
        ? null
        : definition.defaultValue;

    rows.push({
      name: setting.name,
      group: group.id,
      description: definition.description || null,
      takes: describeSettingValues(definition),
      isSecret: setting.isSecret,
      value: setting.isSecret ? null : setting.value,
      secretState: setting.isSecret ? setting.secretState : null,
      defaultValue: defaultValue,
      source: setting.source,
      readFrom: setting.readFrom,
      warning: warningOf(definition, setting, input.env),
      restart: getSettingRestart(definition),
      guide: definition.guide || null,
      page: definition.startingValueOf || definition.overridesPage || null,
      change: changeOf(
        definition,
        setting.isSecret ? null : setting.value,
        input.installKind,
      ),
      roles: setting.isSecret ? [] : rolesOf(definition, input.views),
    });
  }

  const listedGroups: Set<string> = new Set<string>(
    rows.map((row: ConfigurationRow): string => {
      return row.group;
    }),
  );
  const changed: Array<ConfigurationRow> = rows.filter(isChanged);

  return {
    installKind: input.installKind,
    groups: SETTING_GROUPS.filter((group: SettingGroupDefinition): boolean => {
      return listedGroups.has(group.id);
    }).map((group: SettingGroupDefinition): { id: string; title: string } => {
      return { id: group.id, title: group.title };
    }),
    settings: rows,
    copyAsConfigEnv: changed
      .map((row: ConfigurationRow): string => {
        return `${row.name}=${row.value}\n`;
      })
      .join(""),
    copyAsValuesYaml: valuesYamlOf(changed),
    hasRoles: input.views.some((view: ProcessSettingsView): boolean => {
      return view.settings !== null;
    }),
  };
};
