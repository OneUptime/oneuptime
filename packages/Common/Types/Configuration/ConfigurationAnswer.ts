/*
 * What GET /api/admin/configuration answers (#12880): every setting of the
 * list (packages/Common/Server/Config/Settings.ts) with the value OneUptime
 * runs with, for Admin Dashboard > Settings > Configuration. A secret is
 * only set, a placeholder or unset: its value is never in the answer.
 */

export const CONFIGURATION_ROUTE: string = "/admin/configuration";

// Where a setting's value comes from.
export type ConfigurationSource = "default" | "environment" | "admin-dashboard";

// What a change to a setting needs: live, a restart (npm start or helm upgrade), or more.
export type ConfigurationRestart = "live" | "process" | "recreate";

// The value one role's processes run a setting with, where they do not all agree.
export interface ConfigurationRoleValue {
  // APP_ROLE: all, ingest, telemetry-writer, status-page or worker.
  role: string;
  // Its value there; null for unset.
  value: string | null;
  // The pods (Kubernetes) or containers (Docker Compose) that run with it.
  hosts: Array<string>;
}

export interface ConfigurationRow {
  name: string;
  // The id of its group in `groups`.
  group: string;
  description: string | null;
  // What it takes, in words: "true or false", "a whole number, 1 or more".
  takes: string;
  isSecret: boolean;
  // Not a secret: the value it runs with; null for none. A secret: always null.
  value: string | null;
  // A secret: set, placeholder or unset. Not a secret: null.
  secretState: "set" | "placeholder" | "unset" | null;
  // Its default, not a secret's; null for none.
  defaultValue: string | null;
  source: ConfigurationSource;
  // The older name or NAME_FILE the value was read from, when not its own.
  readFrom: string | null;
  // A value OneUptime cannot read, so it runs with its default: why, and what it takes.
  warning: string | null;
  restart: ConfigurationRestart;
  // The guide a change to it needs, when a restart is not enough.
  guide: string | null;
  // The Admin Dashboard page that holds its value, or that it overrides.
  page: string | null;
  // Only a new server reads it, once: `page` holds the value from then on.
  isReadOnce: boolean;
  // The exact line to write to change it on this server: in config.env, or in values.yaml.
  change: string;
  // Its value in each role, when OneUptime's processes do not all run with the same one.
  roles: Array<ConfigurationRoleValue>;
}

export interface ConfigurationGroup {
  id: string;
  title: string;
}

export interface ConfigurationAnswer {
  // docker-compose, docker-compose-quickstart, kubernetes or unknown.
  installKind: string;
  groups: Array<ConfigurationGroup>;
  settings: Array<ConfigurationRow>;
  /*
   * The settings set to another value than their default, secrets left out,
   * as lines of config.env, and as the Helm chart's values.yaml.
   */
  copyAsConfigEnv: string;
  copyAsValuesYaml: string;
  // Whether OneUptime's processes said what they run with: false before they all report.
  hasRoles: boolean;
}
