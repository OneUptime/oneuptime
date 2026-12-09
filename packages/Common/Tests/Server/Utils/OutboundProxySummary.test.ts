import OutboundProxySummary, {
  OutboundProxySummaryResult,
  THIS_MACHINE_ENTRIES,
} from "../../../Server/Utils/OutboundProxySummary";
import { describe, expect, test } from "@jest/globals";

/*
 * THE SUPPORT BUNDLE NAMES THE OUTBOUND PROXY, NEVER ITS PASSWORD, AND WHAT
 * GOES DIRECTLY (#12973).
 *
 * Whoever reads a support bundle sees which proxy each scheme's requests go
 * through, as host:port, whether its URL holds a user name or password -
 * never them - NO_PROXY's entries, and what goes directly whatever NO_PROXY
 * says: OneUptime's own services, and this machine when the proxy runs on
 * another.
 */

const PASSWORD: string = "p%40ss-w0rd";
const USER: string = "ops-team";

// Docker Compose's own settings.
const COMPOSE: NodeJS.ProcessEnv = {
  SERVER_APP_HOSTNAME: "app",
  SERVER_HOME_HOSTNAME: "home",
  DATABASE_HOST: "postgres",
  CLICKHOUSE_HOST: "clickhouse",
  VALKEY_HOST: "valkey",
};

describe("OutboundProxySummary.read", () => {
  test("with no proxy set, says so, and that nothing needs to go around one", () => {
    const summary: OutboundProxySummaryResult = OutboundProxySummary.read({
      ...COMPOSE,
      NO_PROXY: ".corp.example",
    });

    expect(summary.isSet).toBe(false);
    expect(summary.schemes).toEqual([
      {
        scheme: "https",
        setIn: null,
        proxy: null,
        hasCredentials: false,
        problem: null,
      },
      {
        scheme: "http",
        setIn: null,
        proxy: null,
        hasCredentials: false,
        problem: null,
      },
    ]);
    expect(summary.noProxy).toEqual([".corp.example"]);
    expect(summary.directWhateverNoProxySays).toEqual([]);
  });

  test("names each proxy by host and port, and never its user name or password", () => {
    const summary: OutboundProxySummaryResult = OutboundProxySummary.read({
      ...COMPOSE,
      HTTPS_PROXY: `http://${USER}:${PASSWORD}@proxy.corp.example:3128`,
      HTTP_PROXY: `http://${USER}:${PASSWORD}@proxy.corp.example`,
      NO_PROXY: ".corp.example, 10.0.0.0/8 registry.corp.example:5000",
    });

    expect(summary.isSet).toBe(true);
    expect(summary.schemes).toEqual([
      {
        scheme: "https",
        setIn: "HTTPS_PROXY",
        proxy: "proxy.corp.example:3128",
        hasCredentials: true,
        problem: null,
      },
      {
        scheme: "http",
        setIn: "HTTP_PROXY",
        proxy: "proxy.corp.example:80",
        hasCredentials: true,
        problem: null,
      },
    ]);
    expect(summary.noProxy).toEqual([
      ".corp.example",
      "10.0.0.0/8",
      "registry.corp.example:5000",
    ]);

    const written: string = JSON.stringify(summary);

    expect(written).not.toContain(USER);
    expect(written).not.toContain(PASSWORD);
    expect(written).not.toContain("p@ss");
  });

  test("reads the variables as the server does: lower case first, then ALL_PROXY, a URL without its scheme too", () => {
    const summary: OutboundProxySummaryResult = OutboundProxySummary.read({
      https_proxy: "https://lower.corp.example:8443",
      HTTPS_PROXY: "http://upper.corp.example:3128",
      ALL_PROXY: "fallback.corp.example:3128",
    });

    expect(summary.schemes[0]).toMatchObject({
      setIn: "https_proxy",
      proxy: "lower.corp.example:8443",
    });
    expect(summary.schemes[1]).toMatchObject({
      setIn: "ALL_PROXY",
      proxy: "fallback.corp.example:3128",
      problem: null,
    });
  });

  test("says why a proxy cannot be used, and shows nothing of a value that is not a URL", () => {
    const summary: OutboundProxySummaryResult = OutboundProxySummary.read({
      HTTPS_PROXY: `socks5://${USER}:${PASSWORD}@proxy.corp.example:1080`,
      HTTP_PROXY: `http://${USER}:${PASSWORD} @proxy corp`,
    });

    expect(summary.schemes[0]).toEqual({
      scheme: "https",
      setIn: "HTTPS_PROXY",
      proxy: "proxy.corp.example:1080",
      hasCredentials: true,
      problem: "It is not an http or https proxy.",
    });
    expect(summary.schemes[1]).toEqual({
      scheme: "http",
      setIn: "HTTP_PROXY",
      proxy: null,
      hasCredentials: false,
      problem: "It is not a URL.",
    });
    expect(JSON.stringify(summary)).not.toContain(USER);
  });

  test("names OneUptime's own services, Kubernetes' Service names, and this machine as going directly", () => {
    const summary: OutboundProxySummaryResult = OutboundProxySummary.read({
      ...COMPOSE,
      TELEMETRY_WRITER_URL: "http://telemetry-writer:3403",
      HTTPS_PROXY: "http://proxy.corp.example:3128",
    });

    expect(summary.directWhateverNoProxySays).toEqual([
      "app",
      "home",
      "postgres",
      "clickhouse",
      "valkey",
      "telemetry-writer",
      "*.svc",
      "*.svc.cluster.local",
      ...THIS_MACHINE_ENTRIES,
    ]);
  });

  test("leaves this machine to NO_PROXY when the proxy runs on it too", () => {
    const summary: OutboundProxySummaryResult = OutboundProxySummary.read({
      HTTP_PROXY: "http://127.0.0.1:3128",
    });

    expect(summary.directWhateverNoProxySays).toEqual([
      "*.svc",
      "*.svc.cluster.local",
    ]);
  });
});
