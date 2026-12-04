import net from "net";

/*
 * ONEUPTIME'S OWN SERVICES ARE REACHED DIRECTLY, WHATEVER NO_PROXY SAYS
 * (#12973).
 *
 * Behind an outbound proxy every request of the server goes through it,
 * apart from the hosts NO_PROXY names (OutboundProxy.getProxyFor, as axios
 * decides). OneUptime's calls to its own services are requests too, plain
 * http with the cluster key: a record's create, update or delete event
 * posted to the app for workflows (DatabaseService), an email a worker hands
 * the app's notification API with a project's SMTP password in its body
 * (MailService), telemetry handed to the telemetry writer
 * (TelemetryWriterClient). With HTTP_PROXY set and NO_PROXY not naming them,
 * they went to the proxy: they failed, logged and said nowhere else, as a
 * proxy cannot reach "app"; or, through a proxy that could, they handed it
 * the cluster key in clear text.
 *
 * So these go directly, whatever the proxy settings say (isOwnService):
 *
 *   - the hosts OneUptime's settings name for its own services:
 *     SERVER_APP_HOSTNAME and SERVER_HOME_HOSTNAME (the app and home every
 *     role posts to), TELEMETRY_WRITER_URL's, and PostgreSQL's,
 *     ClickHouse's and Valkey's;
 *   - a Kubernetes Service, by the names Kubernetes gives it: one ending in
 *     .svc, or in .svc.<cluster domain>. The cluster domain is cluster.local,
 *     or the one the chart's own names end in (global.clusterDomain: the
 *     chart sets SERVER_APP_HOSTNAME to <release>-app.<namespace>.svc.<it>).
 *     Neither .svc nor .local is a domain on the internet.
 *
 * And this machine - localhost and the names under .localhost, 127.0.0.0/8,
 * ::1, 0.0.0.0 and ::, an IPv4 address written as IPv6 too - goes directly
 * unless the proxy runs on this machine as well (isThisMachineBeyond): a
 * proxy on another machine that is asked for "localhost" reaches its own
 * machine, never this one. A proxy on this one, a sidecar in the same pod
 * among them, reaches the same machine, and is still asked as NO_PROXY says.
 *
 * OutboundProxyAgents.getProxyFor asks both, so every route the server
 * decides - the shared API client's, axios's, fetch's, the egress guard's -
 * keeps them off the proxy. OutboundProxy itself still answers exactly as
 * axios does (OutboundProxyParity.test.ts).
 */

// The settings that name a host of OneUptime's own, as "host" or "host:port".
export const OWN_SERVICE_HOST_SETTINGS: ReadonlyArray<string> = [
  "SERVER_APP_HOSTNAME",
  "SERVER_HOME_HOSTNAME",
  "DATABASE_HOST",
  "DATABASE_READ_REPLICA_HOST",
  "CLICKHOUSE_HOST",
  "CLICKHOUSE_READ_HOST",
  "VALKEY_HOST",
  "REDIS_HOST",
  "VALKEY_QUEUE_HOST",
  "REDIS_QUEUE_HOST",
];

// The settings that name one of OneUptime's own services by its URL.
export const OWN_SERVICE_URL_SETTINGS: ReadonlyArray<string> = [
  "TELEMETRY_WRITER_URL",
];

// Kubernetes' own cluster domain, unless the cluster was set up with another.
export const DEFAULT_CLUSTER_DOMAIN: string = "cluster.local";

// A Kubernetes Service's DNS name: <name>.<namespace>.svc.<cluster domain>.
const KUBERNETES_SERVICE_NAME: RegExp = /^[^.]+\.[^.]+\.svc\.(.+)$/;

// This machine, by address (an IPv4 address written as IPv6 included).
const THIS_MACHINE: net.BlockList = new net.BlockList();
THIS_MACHINE.addSubnet("127.0.0.0", 8, "ipv4");
THIS_MACHINE.addAddress("0.0.0.0", "ipv4");
THIS_MACHINE.addAddress("::1", "ipv6");
THIS_MACHINE.addAddress("::", "ipv6");

export interface OwnServiceHostList {
  // Host names and addresses, each reached directly.
  hosts: Array<string>;
  // Every name ending in one of these ("." first) is reached directly too.
  suffixes: Array<string>;
}

// A host as a URL's hostname has it: lower case, no brackets, no final dot.
const normalizeHost: (host: string) => string = (host: string): string => {
  let value: string = host.trim().toLowerCase();

  if (value.startsWith("[") && value.endsWith("]")) {
    value = value.slice(1, -1);
  }

  while (value.endsWith(".")) {
    value = value.slice(0, -1);
  }

  return value;
};

/*
 * The hosts one setting's value names: "app", "app:3002", "[fd00::5]:6379",
 * or a list of them ("sentinel-0.valkey:26379,sentinel-1.valkey:26379").
 */
const hostsOfSetting: (value: string) => Array<string> = (
  value: string,
): Array<string> => {
  return value
    .split(",")
    .map((entry: string): string => {
      const trimmed: string = entry.trim();
      const bracketed: RegExpMatchArray | null = trimmed.match(
        /^\[([^\]]+)\](?::\d+)?$/,
      );

      if (bracketed) {
        return normalizeHost(bracketed[1]!);
      }

      // A port after a name or an IPv4 address; an IPv6 address has more colons.
      return normalizeHost(
        (trimmed.match(/:/g) || []).length === 1
          ? trimmed.replace(/:\d*$/, "")
          : trimmed,
      );
    })
    .filter((host: string): boolean => {
      return host.length > 0;
    });
};

// The host of a setting that holds a URL, or null for one that is not a URL.
const hostOfUrlSetting: (value: string) => string | null = (
  value: string,
): string | null => {
  try {
    const host: string = normalizeHost(new URL(value.trim()).hostname);

    return host || null;
  } catch {
    return null;
  }
};

export default class OwnServiceHosts {
  /*
   * OneUptime's own hosts on this server, read from its settings each time
   * (`env` stands in for the process's, for tests).
   */
  public static read(env: NodeJS.ProcessEnv = process.env): OwnServiceHostList {
    const hosts: Array<string> = [];

    for (const setting of OWN_SERVICE_HOST_SETTINGS) {
      for (const host of hostsOfSetting(env[setting] || "")) {
        hosts.push(host);
      }
    }

    for (const setting of OWN_SERVICE_URL_SETTINGS) {
      const host: string | null = hostOfUrlSetting(env[setting] || "");

      if (host) {
        hosts.push(host);
      }
    }

    const clusterDomains: Array<string> = [DEFAULT_CLUSTER_DOMAIN];

    for (const host of hosts) {
      const domain: string | undefined = host.match(
        KUBERNETES_SERVICE_NAME,
      )?.[1];

      if (domain) {
        clusterDomains.push(domain);
      }
    }

    return {
      hosts: [...new Set(hosts)],
      suffixes: [
        ".svc",
        ...[...new Set(clusterDomains)].map((domain: string): string => {
          return `.svc.${domain}`;
        }),
      ],
    };
  }

  /*
   * Whether a request to `url` goes to one of OneUptime's own services, and
   * so goes directly whatever NO_PROXY says.
   */
  public static isOwnService(
    url: URL,
    env: NodeJS.ProcessEnv = process.env,
  ): boolean {
    const host: string = normalizeHost(url.hostname);

    if (!host) {
      return false;
    }

    const own: OwnServiceHostList = OwnServiceHosts.read(env);

    return (
      own.hosts.includes(host) ||
      own.suffixes.some((suffix: string): boolean => {
        return host.endsWith(suffix);
      })
    );
  }

  // Whether `host` (a URL's hostname) is this machine, by name or address.
  public static isThisMachine(host: string): boolean {
    const value: string = normalizeHost(host);

    if (value === "localhost" || value.endsWith(".localhost")) {
      return true;
    }

    if (net.isIPv4(value)) {
      return THIS_MACHINE.check(value, "ipv4");
    }

    if (net.isIPv6(value)) {
      return THIS_MACHINE.check(value, "ipv6");
    }

    return false;
  }

  /*
   * Whether a request to `url` is for this machine while `proxy` runs on
   * another, which would reach its own machine instead: it goes directly.
   */
  public static isThisMachineBeyond(url: URL, proxy: URL): boolean {
    return (
      OwnServiceHosts.isThisMachine(url.hostname) &&
      !OwnServiceHosts.isThisMachine(proxy.hostname)
    );
  }
}
