/*
 * A NEW SERVER'S CLICKHOUSE CAPACITY SETTINGS, FROM ITS CONFIGURATION
 * (#12783).
 *
 * The ClickHouse page of OneUptime Health holds them: whether ClickHouse's
 * disk tells the master admins it is filling and from what share, and
 * whether OneUptime deletes the oldest telemetry to make room. A team that
 * installs from GitOps sets them in the Helm chart (clickhouseCapacity.*)
 * or in config.env (CLICKHOUSE_CAPACITY_*, CLICKHOUSE_DATA_PRUNING_*)
 * rather than on the page after each install.
 *
 * They are read once, when the server is new: the data migration that
 * fills a new server's settings from its configuration
 * (UpdateGlobalConfigFromEnv) writes them. From then on the page holds
 * them, and a value changed in the configuration later is not applied.
 *
 * Each value is checked as the page checks it: true or false for a switch,
 * a whole percent from 1 to 100 for a share, and a pruning target below
 * the pruning trigger. A value that would be refused is left out with a
 * reason the server's log gives, and the others are used. Empty leaves a
 * setting on its default: notifications on from 80%, pruning off, from 90%
 * down to 80% once turned on.
 */

// What the page shows before anything is set (GlobalConfig's defaults).
export const CLICKHOUSE_CAPACITY_DEFAULTS: Readonly<ClickhouseCapacitySettingsSeed> =
  {
    clickhouseCapacityNotificationEnabled: true,
    clickhouseCapacityNotificationThresholdPercent: 80,
    clickhouseDataPruningEnabled: false,
    clickhouseDataPruningThresholdPercent: 90,
    clickhouseDataPruningTargetPercent: 80,
  };

// The settings, by their GlobalConfig column.
export interface ClickhouseCapacitySettingsSeed {
  clickhouseCapacityNotificationEnabled: boolean;
  clickhouseCapacityNotificationThresholdPercent: number;
  clickhouseDataPruningEnabled: boolean;
  clickhouseDataPruningThresholdPercent: number;
  clickhouseDataPruningTargetPercent: number;
}

export type ClickhouseCapacitySetting = keyof ClickhouseCapacitySettingsSeed;

// The environment variable that sets each one.
export const CLICKHOUSE_CAPACITY_SEED_VARIABLES: Readonly<
  Record<ClickhouseCapacitySetting, string>
> = {
  clickhouseCapacityNotificationEnabled:
    "CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED",
  clickhouseCapacityNotificationThresholdPercent:
    "CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT",
  clickhouseDataPruningEnabled: "CLICKHOUSE_DATA_PRUNING_ENABLED",
  clickhouseDataPruningThresholdPercent:
    "CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT",
  clickhouseDataPruningTargetPercent: "CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT",
};

// The Helm value that sets each variable.
export const CLICKHOUSE_CAPACITY_SEED_HELM_VALUES: Readonly<
  Record<ClickhouseCapacitySetting, string>
> = {
  clickhouseCapacityNotificationEnabled:
    "clickhouseCapacity.notifications.enabled",
  clickhouseCapacityNotificationThresholdPercent:
    "clickhouseCapacity.notifications.thresholdPercent",
  clickhouseDataPruningEnabled: "clickhouseCapacity.pruning.enabled",
  clickhouseDataPruningThresholdPercent:
    "clickhouseCapacity.pruning.thresholdPercent",
  clickhouseDataPruningTargetPercent:
    "clickhouseCapacity.pruning.targetPercent",
};

const SWITCHES: ReadonlyArray<ClickhouseCapacitySetting> = [
  "clickhouseCapacityNotificationEnabled",
  "clickhouseDataPruningEnabled",
];

const PERCENTS: ReadonlyArray<ClickhouseCapacitySetting> = [
  "clickhouseCapacityNotificationThresholdPercent",
  "clickhouseDataPruningThresholdPercent",
  "clickhouseDataPruningTargetPercent",
];

const WHOLE_NUMBER: RegExp = /^\d+$/;

// A value that was set and is not used, and why, for the server's log.
export interface ClickhouseCapacitySeedProblem {
  variable: string;
  value: string;
  problem: string;
}

export interface ClickhouseCapacitySeed {
  // The settings configured, each checked; the rest keep their defaults.
  values: Partial<ClickhouseCapacitySettingsSeed>;
  problems: Array<ClickhouseCapacitySeedProblem>;
}

const readSwitch: (text: string) => boolean | null = (
  text: string,
): boolean | null => {
  const value: string = text.toLowerCase();

  if (value === "true") {
    return true;
  }

  if (value === "false") {
    return false;
  }

  return null;
};

const readPercent: (text: string) => number | null = (
  text: string,
): number | null => {
  if (!WHOLE_NUMBER.test(text)) {
    return null;
  }

  const percent: number = Number(text);

  return percent >= 1 && percent <= 100 ? percent : null;
};

export const readClickhouseCapacitySeed: (
  env: Readonly<Record<string, string | undefined>>,
) => ClickhouseCapacitySeed = (
  env: Readonly<Record<string, string | undefined>>,
): ClickhouseCapacitySeed => {
  const values: Partial<ClickhouseCapacitySettingsSeed> = {};
  const problems: Array<ClickhouseCapacitySeedProblem> = [];
  const textOf: (setting: ClickhouseCapacitySetting) => string = (
    setting: ClickhouseCapacitySetting,
  ): string => {
    return (env[CLICKHOUSE_CAPACITY_SEED_VARIABLES[setting]] || "").trim();
  };

  for (const setting of SWITCHES) {
    const text: string = textOf(setting);

    if (!text) {
      continue;
    }

    const value: boolean | null = readSwitch(text);

    if (value === null) {
      problems.push({
        variable: CLICKHOUSE_CAPACITY_SEED_VARIABLES[setting],
        value: text,
        problem: "it must be true or false.",
      });
      continue;
    }

    (values as Record<string, boolean>)[setting] = value;
  }

  for (const setting of PERCENTS) {
    const text: string = textOf(setting);

    if (!text) {
      continue;
    }

    const value: number | null = readPercent(text);

    if (value === null) {
      problems.push({
        variable: CLICKHOUSE_CAPACITY_SEED_VARIABLES[setting],
        value: text,
        problem: "it must be a whole percent from 1 to 100.",
      });
      continue;
    }

    (values as Record<string, number>)[setting] = value;
  }

  /*
   * Pruning deletes down to its target once a disk reaches its trigger, so
   * a target at or above the trigger would delete nothing, or everything it
   * may: the page refuses it, and so does this. Both are left out, and the
   * defaults (from 90% down to 80%) hold.
   */
  const trigger: number =
    values.clickhouseDataPruningThresholdPercent ??
    CLICKHOUSE_CAPACITY_DEFAULTS.clickhouseDataPruningThresholdPercent;
  const target: number =
    values.clickhouseDataPruningTargetPercent ??
    CLICKHOUSE_CAPACITY_DEFAULTS.clickhouseDataPruningTargetPercent;

  if (target >= trigger) {
    for (const setting of [
      "clickhouseDataPruningThresholdPercent",
      "clickhouseDataPruningTargetPercent",
    ] as Array<ClickhouseCapacitySetting>) {
      if (values[setting] === undefined) {
        continue;
      }

      delete values[setting];
      problems.push({
        variable: CLICKHOUSE_CAPACITY_SEED_VARIABLES[setting],
        value: textOf(setting),
        problem: `the pruning target (${target}%) must be lower than the pruning trigger (${trigger}%).`,
      });
    }
  }

  return { values, problems };
};

// The settings configured, by the variables that set them, for the log.
export const getClickhouseCapacitySeedVariables: (
  seed: ClickhouseCapacitySeed,
) => Array<string> = (seed: ClickhouseCapacitySeed): Array<string> => {
  return (Object.keys(seed.values) as Array<ClickhouseCapacitySetting>).map(
    (setting: ClickhouseCapacitySetting): string => {
      return CLICKHOUSE_CAPACITY_SEED_VARIABLES[setting];
    },
  );
};
