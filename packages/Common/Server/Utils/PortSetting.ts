/*
 * HOW A PORT SETTING IS READ (#12961, #1720)
 *
 * For every Service in a namespace, Kubernetes gives each pod there a few
 * variables named after the Service, unless the pod sets
 * enableServiceLinks: false. A Service called redis gives REDIS_SERVICE_HOST,
 * REDIS_SERVICE_PORT and REDIS_PORT=tcp://10.96.12.7:6379 (a "service
 * link"). REDIS_PORT is also the name of OneUptime's setting for the cache's
 * port, as DATABASE_PORT, CLICKHOUSE_PORT, APP_PORT and the others are for
 * theirs. The server's settings are read when the module that holds them is
 * loaded, by every probe as well as by the server, so a probe or a server in
 * a namespace with a Service called redis, valkey, database or clickhouse
 * read an address where it expected a port and stopped at once with
 * "Invalid number: NaN", which named no setting.
 *
 * A service-link value is not a port anyone chose. It describes whichever
 * Service has that name, which is often not the one OneUptime connects to,
 * and only the first of its ports: a ClickHouse Service's 9000 before its
 * 8123. So it is ignored, as if the variable were not set, and a warning
 * names the variable and the Service. Anything else that is not a port is
 * ignored the same way. A value Port always read keeps the port it was
 * read as: Number.parseInt's leading whole number, from 1 to 65535.
 *
 * Pure: EnvironmentConfig records and logs the warnings (parsePortEnvVar).
 */

export const MIN_PORT_SETTING: number = 1;
export const MAX_PORT_SETTING: number = 65535;

/*
 * <protocol>://<cluster IP>:<port>, as Kubernetes writes <SERVICE>_PORT,
 * with an IPv6 cluster IP in brackets.
 */
const SERVICE_LINK_VALUE: RegExp =
  /^(?:tcp|udp|sctp):\/\/(?:\[[0-9a-f:.]+\]|[^\s/:[\]]+):\d{1,5}$/i;

// One variable that was set but held no port, as EnvironmentConfig keeps it.
export interface PortSettingWarning {
  envVar: string;
  rawValue: string;
  // The port used instead, or null when the setting is left unset.
  fallbackValue: number | null;
  reason: string;
  message: string;
}

export interface PortSettingReading<T extends number | undefined> {
  // The port to use: the first variable's that holds one, else the default.
  port: number | T;
  // Each variable before it that was set but held no port.
  warnings: Array<PortSettingWarning>;
}

// A variable's value, as the environment holds it: undefined when unset.
export interface PortSettingValue {
  envVar: string;
  rawValue: string | undefined;
}

export interface ReadPortSettingOptions<T extends number | undefined> {
  /*
   * The variables a setting is read from, the preferred first (VALKEY_PORT,
   * then REDIS_PORT). The caller reads them, by name, so that a search of
   * the server's code for what it reads finds each one where it is read.
   */
  values: ReadonlyArray<PortSettingValue>;
  defaultValue: T;
  /*
   * What the warning calls the default, when "the default <n>" would not
   * say it: "the cache's port" for a queue that has no port of its own.
   */
  defaultDescription?: string | undefined;
}

export default class PortSetting {
  /*
   * The port a value names, as Port has always read one, or null: a
   * service-link value, a word, 0, or a number past 65535.
   */
  public static readPort(value: string): number | null {
    const port: number = Number.parseInt(value.trim(), 10);

    if (
      !Number.isInteger(port) ||
      port < MIN_PORT_SETTING ||
      port > MAX_PORT_SETTING
    ) {
      return null;
    }

    return port;
  }

  // Whether a value is one Kubernetes writes for a Service (a service link).
  public static isServiceLinkValue(value: string): boolean {
    return SERVICE_LINK_VALUE.test(value.trim());
  }

  /*
   * The Service a <SERVICE>_PORT variable is named after: Kubernetes writes
   * the name in capitals with "_" for "-", so DATABASE_READ_REPLICA_PORT
   * comes from a Service called database-read-replica.
   */
  public static getServiceName(envVar: string): string {
    return envVar
      .replace(/_PORT$/, "")
      .toLowerCase()
      .replace(/_/g, "-");
  }

  public static read<T extends number | undefined>(
    options: ReadPortSettingOptions<T>,
  ): PortSettingReading<T> {
    const ignored: Array<{ envVar: string; rawValue: string }> = [];
    let found: { envVar: string; port: number } | null = null;

    for (const { envVar, rawValue } of options.values) {
      if (rawValue === undefined || rawValue.trim() === "") {
        continue;
      }

      const port: number | null = PortSetting.readPort(rawValue);

      if (port !== null) {
        found = { envVar, port };
        break;
      }

      ignored.push({ envVar, rawValue });
    }

    const fallbackValue: number | null = found
      ? found.port
      : options.defaultValue === undefined
        ? null
        : options.defaultValue;

    const fallbackText: string = found
      ? `${found.envVar}=${found.port}`
      : options.defaultDescription ||
        (options.defaultValue === undefined
          ? "the setting's default"
          : `the default ${options.defaultValue}`);

    return {
      port: found ? found.port : options.defaultValue,
      warnings: ignored.map(
        (entry: { envVar: string; rawValue: string }): PortSettingWarning => {
          return PortSetting.getWarning({
            ...entry,
            fallbackValue,
            fallbackText,
          });
        },
      ),
    };
  }

  private static getWarning(data: {
    envVar: string;
    rawValue: string;
    fallbackValue: number | null;
    fallbackText: string;
  }): PortSettingWarning {
    if (PortSetting.isServiceLinkValue(data.rawValue)) {
      const serviceName: string = PortSetting.getServiceName(data.envVar);

      return {
        envVar: data.envVar,
        rawValue: data.rawValue,
        fallbackValue: data.fallbackValue,
        reason: `a Kubernetes service-link value for a Service named ${serviceName}, not a port`,
        message: `Ignoring ${data.envVar}="${data.rawValue}": it is not a port but the address of a Service named ${serviceName}, which Kubernetes gives every pod in its namespace (a service link). Using ${data.fallbackText}. Set enableServiceLinks: false on the pod so Kubernetes does not set it, or set ${data.envVar} to a port number.`,
      };
    }

    const reason: string = `expected a port number from ${MIN_PORT_SETTING} to ${MAX_PORT_SETTING}`;

    return {
      envVar: data.envVar,
      rawValue: data.rawValue,
      fallbackValue: data.fallbackValue,
      reason,
      message: `Invalid environment variable ${data.envVar}="${data.rawValue}" (${reason}). Using ${data.fallbackText} instead.`,
    };
  }
}
