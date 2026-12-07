enum ConfigLogLevel {
  INFO = "INFO",
  WARN = "WARN",
  ERROR = "ERROR",
  DEBUG = "DEBUG",
  OFF = "OFF",
}

/*
 * Every level LOG_LEVEL may name, from the one that logs the most to OFF,
 * which logs nothing. This is the order config.example.env and the Helm
 * chart's values.yaml list them in.
 */
export const CONFIG_LOG_LEVELS: ReadonlyArray<ConfigLogLevel> = [
  ConfigLogLevel.DEBUG,
  ConfigLogLevel.INFO,
  ConfigLogLevel.WARN,
  ConfigLogLevel.ERROR,
  ConfigLogLevel.OFF,
];

/*
 * How much a level logs: a line is logged when its own level's rank is at
 * least the configured level's. DEBUG logs everything; OFF nothing.
 */
const RANK: Readonly<Record<ConfigLogLevel, number>> = {
  [ConfigLogLevel.DEBUG]: 0,
  [ConfigLogLevel.INFO]: 1,
  [ConfigLogLevel.WARN]: 2,
  [ConfigLogLevel.ERROR]: 3,
  [ConfigLogLevel.OFF]: 4,
};

// Whether a value is one of the levels, exactly as the enum spells it.
export const isConfigLogLevel: (value: unknown) => value is ConfigLogLevel = (
  value: unknown,
): value is ConfigLogLevel => {
  return (
    typeof value === "string" &&
    Object.prototype.hasOwnProperty.call(RANK, value)
  );
};

/*
 * A LOG_LEVEL as people write it (#12873): in any case, with any space
 * around it, and "warning" for WARN, as most tools accept. `debug`, `Info`
 * and ` WARN ` are DEBUG, INFO and WARN. Null for anything else: a value
 * that names no level (`verbose`, `trace`), and an empty one. The caller
 * decides what that logs at, and never OFF: OFF only when it is asked for.
 */
export const parseConfigLogLevel: (
  value: string | null | undefined,
) => ConfigLogLevel | null = (
  value: string | null | undefined,
): ConfigLogLevel | null => {
  if (typeof value !== "string") {
    return null;
  }

  const normalized: string = value.trim().toUpperCase();

  if (normalized === "WARNING") {
    return ConfigLogLevel.WARN;
  }

  return isConfigLogLevel(normalized) ? normalized : null;
};

/*
 * Whether a line logged at `level` is written while the process logs at
 * `configured`. Nothing is written at OFF, and an OFF line is never
 * written.
 */
export const isConfigLogLevelEnabled: (
  configured: ConfigLogLevel,
  level: ConfigLogLevel,
) => boolean = (configured: ConfigLogLevel, level: ConfigLogLevel): boolean => {
  if (
    configured === ConfigLogLevel.OFF ||
    level === ConfigLogLevel.OFF ||
    !isConfigLogLevel(configured) ||
    !isConfigLogLevel(level)
  ) {
    return false;
  }

  return RANK[level] >= RANK[configured];
};

// The level of the two that logs more: DEBUG over INFO, INFO over ERROR.
export const moreVerboseConfigLogLevel: (
  first: ConfigLogLevel,
  second: ConfigLogLevel,
) => ConfigLogLevel = (
  first: ConfigLogLevel,
  second: ConfigLogLevel,
): ConfigLogLevel => {
  return RANK[second] < RANK[first] ? second : first;
};

export default ConfigLogLevel;
