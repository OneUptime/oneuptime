import OwnServiceHosts, { OwnServiceHostList } from "./OwnServiceHosts";

/*
 * THE OUTBOUND PROXY THE SERVER SENDS THROUGH, AS THE SUPPORT BUNDLE SAYS
 * IT (#12973).
 *
 * Which proxy each scheme's requests go through, read as OutboundProxy reads
 * it - https_proxy, then HTTPS_PROXY, then all_proxy and ALL_PROXY - shown
 * as host:port alone: its URL may hold a user name and password, which this
 * never shows, only that it holds them. NO_PROXY's entries, which name hosts
 * and addresses. And what goes directly whatever NO_PROXY says
 * (OwnServiceHosts): OneUptime's own services, and this machine when the
 * proxy runs on another.
 */

export interface OutboundProxyOfScheme {
  // The requests it carries: https:// URLs, or http:// ones.
  scheme: "https" | "http";
  // The variable it was read from, as written ("HTTPS_PROXY"), or null when none is set.
  setIn: string | null;
  // The proxy as host:port, or null when none is set or it is not a URL.
  proxy: string | null;
  // Whether its URL holds a user name or password: they are never shown.
  hasCredentials: boolean;
  // Why the server cannot send through it, or null.
  problem: string | null;
}

export interface OutboundProxySummaryResult {
  // Whether any request goes through a proxy at all.
  isSet: boolean;
  schemes: Array<OutboundProxyOfScheme>;
  // NO_PROXY's entries, as written.
  noProxy: Array<string>;
  /*
   * What goes directly whatever NO_PROXY says: OneUptime's own services, by
   * name, "*.svc"-style suffixes, and this machine when the proxy runs on
   * another. Empty when no proxy is set.
   */
  directWhateverNoProxySays: Array<string>;
}

// This machine, as the summary names it.
export const THIS_MACHINE_ENTRIES: ReadonlyArray<string> = [
  "localhost",
  "*.localhost",
  "127.0.0.0/8",
  "::1",
];

const NO_PROXY_SEPARATORS: RegExp = /[\s,]+/;

// A variable as OutboundProxy reads it: lower case first.
const readVariable: (
  env: NodeJS.ProcessEnv,
  name: string,
) => { setIn: string; value: string } | null = (
  env: NodeJS.ProcessEnv,
  name: string,
): { setIn: string; value: string } | null => {
  for (const written of [name.toLowerCase(), name.toUpperCase()]) {
    const value: string = (env[written] || "").trim();

    if (value) {
      return { setIn: written, value: value };
    }
  }

  return null;
};

const readScheme: (
  env: NodeJS.ProcessEnv,
  scheme: "https" | "http",
) => OutboundProxyOfScheme = (
  env: NodeJS.ProcessEnv,
  scheme: "https" | "http",
): OutboundProxyOfScheme => {
  const read: { setIn: string; value: string } | null =
    readVariable(env, `${scheme}_proxy`) || readVariable(env, "all_proxy");

  if (!read) {
    return {
      scheme: scheme,
      setIn: null,
      proxy: null,
      hasCredentials: false,
      problem: null,
    };
  }

  let proxy: URL;

  try {
    proxy = new URL(
      read.value.includes("://") ? read.value : `${scheme}://${read.value}`,
    );
  } catch {
    return {
      scheme: scheme,
      setIn: read.setIn,
      proxy: null,
      // Not a URL: whatever it holds is not shown.
      hasCredentials: false,
      problem: "It is not a URL.",
    };
  }

  const defaultPort: string =
    proxy.protocol === "https:"
      ? "443"
      : proxy.protocol === "http:"
        ? "80"
        : "";
  const port: string = proxy.port || defaultPort;

  return {
    scheme: scheme,
    setIn: read.setIn,
    proxy: port ? `${proxy.hostname}:${port}` : proxy.hostname,
    hasCredentials: Boolean(proxy.username || proxy.password),
    problem:
      proxy.protocol === "http:" || proxy.protocol === "https:"
        ? null
        : "It is not an http or https proxy.",
  };
};

// The host of a proxy as summarized: "proxy.corp:3128" or "[::1]:3128".
const hostOf: (proxy: string) => string = (proxy: string): string => {
  const bracketed: RegExpMatchArray | null = proxy.match(/^\[([^\]]+)\]/);

  if (bracketed) {
    return bracketed[1]!;
  }

  return proxy.replace(/:\d*$/, "");
};

export default class OutboundProxySummary {
  // What the server's settings say now (`env` stands in for the process's, for tests).
  public static read(
    env: NodeJS.ProcessEnv = process.env,
  ): OutboundProxySummaryResult {
    const schemes: Array<OutboundProxyOfScheme> = [
      readScheme(env, "https"),
      readScheme(env, "http"),
    ];
    const isSet: boolean = schemes.some(
      (scheme: OutboundProxyOfScheme): boolean => {
        return scheme.setIn !== null;
      },
    );
    const noProxyVariable: { setIn: string; value: string } | null =
      readVariable(env, "no_proxy");
    const noProxy: Array<string> = noProxyVariable
      ? noProxyVariable.value
          .split(NO_PROXY_SEPARATORS)
          .filter((entry: string): boolean => {
            return entry.length > 0;
          })
      : [];

    if (!isSet) {
      return {
        isSet: false,
        schemes: schemes,
        noProxy: noProxy,
        directWhateverNoProxySays: [],
      };
    }

    const own: OwnServiceHostList = OwnServiceHosts.read(env);
    const isAnyProxyElsewhere: boolean = schemes.some(
      (scheme: OutboundProxyOfScheme): boolean => {
        return (
          scheme.proxy !== null &&
          !OwnServiceHosts.isThisMachine(hostOf(scheme.proxy))
        );
      },
    );

    return {
      isSet: true,
      schemes: schemes,
      noProxy: noProxy,
      directWhateverNoProxySays: [
        ...own.hosts,
        ...own.suffixes.map((suffix: string): string => {
          return `*${suffix}`;
        }),
        ...(isAnyProxyElsewhere ? THIS_MACHINE_ENTRIES : []),
      ],
    };
  }
}
