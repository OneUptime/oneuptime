import OutboundProxy from "../../../Server/Utils/OutboundProxy";
import OutboundProxyAgents from "../../../Server/Utils/OutboundProxyAgents";
import OwnServiceHosts, {
  OwnServiceHostList,
} from "../../../Server/Utils/OwnServiceHosts";
import { clearOutboundProxyEnvironmentForEachTest } from "../TestingUtils/OutboundProxyFixture";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * ONEUPTIME'S CALLS TO ITS OWN SERVICES STAY OFF THE OUTBOUND PROXY
 * (#12973).
 *
 * With HTTP_PROXY set and NO_PROXY naming nothing, a record's workflow event
 * posted to the app, an email a worker hands the app's notification API and
 * telemetry handed to the telemetry writer went to the proxy, which cannot
 * reach "app": they failed and said so only in a log. OutboundProxyAgents
 * now sends every request to one of OneUptime's own services directly,
 * whatever NO_PROXY says, and one to this machine too unless the proxy runs
 * on it as well. OutboundProxy still answers as axios does
 * (OutboundProxyParity.test.ts).
 */

clearOutboundProxyEnvironmentForEachTest();

const OWN_SETTINGS: ReadonlyArray<string> = [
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
  "TELEMETRY_WRITER_URL",
];

const saved: Record<string, string | undefined> = {};

beforeEach(() => {
  for (const name of OWN_SETTINGS) {
    saved[name] = process.env[name];
    delete process.env[name];
  }
});

afterEach(() => {
  for (const name of OWN_SETTINGS) {
    if (saved[name] === undefined) {
      delete process.env[name];
    } else {
      process.env[name] = saved[name];
    }
  }
});

// Docker Compose's settings (config.env and docker-compose.base.yml).
const COMPOSE: NodeJS.ProcessEnv = {
  SERVER_APP_HOSTNAME: "app",
  SERVER_HOME_HOSTNAME: "home",
  DATABASE_HOST: "postgres",
  CLICKHOUSE_HOST: "clickhouse",
  VALKEY_HOST: "valkey",
  REDIS_HOST: "redis",
  TELEMETRY_WRITER_URL: "http://telemetry-writer:3403",
};

// The Helm chart's, on a cluster whose domain is not cluster.local.
const HELM_ON_ANOTHER_CLUSTER_DOMAIN: NodeJS.ProcessEnv = {
  SERVER_APP_HOSTNAME: "oneuptime-app.monitoring.svc.k8s.corp.example",
  SERVER_HOME_HOSTNAME: "oneuptime-home.monitoring.svc.k8s.corp.example",
  DATABASE_HOST: "oneuptime-postgresql.monitoring.svc.k8s.corp.example",
};

function own(url: string, env: NodeJS.ProcessEnv = {}): boolean {
  return OwnServiceHosts.isOwnService(new URL(url), env);
}

describe("OwnServiceHosts.read", () => {
  test("reads the hosts of OneUptime's own services from their settings", () => {
    const list: OwnServiceHostList = OwnServiceHosts.read({
      ...COMPOSE,
      SERVER_APP_HOSTNAME: "App.",
      VALKEY_HOST: "sentinel-0.valkey:26379, sentinel-1.valkey:26379",
      DATABASE_READ_REPLICA_HOST: "[fd00::5]:5432",
      CLICKHOUSE_READ_HOST: "10.20.0.7:8123",
    });

    expect(list.hosts).toEqual(
      expect.arrayContaining([
        "app",
        "home",
        "postgres",
        "clickhouse",
        "redis",
        "sentinel-0.valkey",
        "sentinel-1.valkey",
        "fd00::5",
        "10.20.0.7",
        "telemetry-writer",
      ]),
    );
  });

  test("ignores an empty setting and a URL setting that is not a URL", () => {
    expect(
      OwnServiceHosts.read({
        SERVER_APP_HOSTNAME: "  ",
        TELEMETRY_WRITER_URL: "not a url",
      }).hosts,
    ).toEqual([]);
  });

  test("takes the cluster domain from the chart's own names, cluster.local too", () => {
    expect(OwnServiceHosts.read({}).suffixes).toEqual([
      ".svc",
      ".svc.cluster.local",
    ]);
    expect(
      OwnServiceHosts.read(HELM_ON_ANOTHER_CLUSTER_DOMAIN).suffixes,
    ).toEqual([".svc", ".svc.cluster.local", ".svc.k8s.corp.example"]);
  });
});

describe("OwnServiceHosts.isOwnService", () => {
  test("Docker Compose's own services, by the names config.env gives them", () => {
    expect(
      own(
        "http://app:3002/api/workflow/model/6ba7b810/incident/on-create",
        COMPOSE,
      ),
    ).toBe(true);
    expect(own("http://app:3002/api/notification/email/send", COMPOSE)).toBe(
      true,
    );
    expect(own("http://home:1444/", COMPOSE)).toBe(true);
    expect(own("http://telemetry-writer:3403/logs", COMPOSE)).toBe(true);
    expect(own("http://clickhouse:8123/ping", COMPOSE)).toBe(true);
    expect(own("http://[fd00::5]:5432/", { DATABASE_HOST: "fd00::5" })).toBe(
      true,
    );
  });

  test("a Kubernetes Service, by the names Kubernetes gives it", () => {
    expect(own("http://oneuptime-app.default.svc.cluster.local:3002/")).toBe(
      true,
    );
    expect(own("http://oneuptime-app.default.svc:3002/")).toBe(true);
    expect(own("https://kubernetes.default.svc/api")).toBe(true);
    expect(
      own(
        "http://oneuptime-telemetry-writer.monitoring.svc.k8s.corp.example:3403/",
        HELM_ON_ANOTHER_CLUSTER_DOMAIN,
      ),
    ).toBe(true);
  });

  test("a host outside: a name a setting only ends in, or the cluster domain's other names", () => {
    expect(own("https://app.example.com/", COMPOSE)).toBe(false);
    expect(own("https://hooks.slack.com/services/T000/B000/XXX", COMPOSE)).toBe(
      false,
    );
    expect(own("https://api.openai.com/v1/chat/completions", COMPOSE)).toBe(
      false,
    );
    expect(
      own("https://status.k8s.corp.example/", HELM_ON_ANOTHER_CLUSTER_DOMAIN),
    ).toBe(false);
    expect(own("https://svc.example.com/")).toBe(false);
  });

  test("this machine is not one of them unless a setting names it", () => {
    expect(own("http://localhost:3002/")).toBe(false);
    expect(
      own("http://localhost:3002/", { SERVER_APP_HOSTNAME: "localhost" }),
    ).toBe(true);
  });

  test("reads the process's settings when it is handed none", () => {
    const url: URL = new URL("http://oneuptime-app-internal:3002/");

    expect(OwnServiceHosts.isOwnService(url)).toBe(false);

    process.env["SERVER_APP_HOSTNAME"] = "oneuptime-app-internal";

    expect(OwnServiceHosts.isOwnService(url)).toBe(true);
  });
});

describe("OwnServiceHosts.isThisMachine", () => {
  test.each([
    "localhost",
    "LOCALHOST.",
    "app.localhost",
    "127.0.0.1",
    "127.0.0.2",
    "127.255.255.254",
    "0.0.0.0",
    "::1",
    "[::1]",
    "::",
    "::ffff:7f00:1",
  ])("%s is this machine", (host: string) => {
    expect(OwnServiceHosts.isThisMachine(host)).toBe(true);
  });

  test.each([
    "10.0.0.5",
    "192.168.1.10",
    "128.0.0.1",
    "::ffff:a00:1",
    "fd00::5",
    "example.com",
    "localhost.example.com",
    "127.0.0.1.nip.io",
    "",
  ])("%s is not", (host: string) => {
    expect(OwnServiceHosts.isThisMachine(host)).toBe(false);
  });

  test("an address a URL writes another way is read as the URL reads it", () => {
    for (const url of [
      "http://127.1:3002/",
      "http://2130706433/",
      "http://[::ffff:127.0.0.1]/",
    ]) {
      expect(OwnServiceHosts.isThisMachine(new URL(url).hostname)).toBe(true);
    }
  });
});

describe("the route OutboundProxyAgents gives a request", () => {
  beforeEach(() => {
    process.env["HTTP_PROXY"] = "http://proxy.corp.example:3128";
    process.env["HTTPS_PROXY"] = "http://proxy.corp.example:3128";
    process.env["SERVER_APP_HOSTNAME"] = "app";
    process.env["TELEMETRY_WRITER_URL"] = "http://telemetry-writer:3403";
  });

  test("a request to one of OneUptime's own services goes directly, with NO_PROXY empty", () => {
    expect(
      OutboundProxyAgents.getProxyFor(
        new URL("http://app:3002/api/workflow/model/1/incident/on-create"),
      ),
    ).toBeNull();
    expect(
      OutboundProxyAgents.getProxyFor(
        new URL("http://telemetry-writer:3403/logs"),
      ),
    ).toBeNull();
    expect(
      OutboundProxyAgents.getProxyFor(
        new URL("http://oneuptime-home.default.svc.cluster.local:1444/"),
      ),
    ).toBeNull();
    expect(
      OutboundProxyAgents.getProxyEnvFor(new URL("http://app:3002/status")),
    ).toEqual({});
  });

  test("a request to a host outside still goes through the proxy", () => {
    expect(
      OutboundProxyAgents.getProxyFor(
        new URL("https://hooks.example.test/incident"),
      )?.href,
    ).toBe("http://proxy.corp.example:3128/");
    expect(
      OutboundProxyAgents.getProxyEnvFor(new URL("http://hooks.example.test/")),
    ).toEqual({ http_proxy: "http://proxy.corp.example:3128/" });
  });

  test("a request to this machine goes directly when the proxy runs on another", () => {
    expect(
      OutboundProxyAgents.getProxyFor(new URL("http://localhost:3002/")),
    ).toBeNull();
    expect(
      OutboundProxyAgents.getProxyFor(new URL("http://127.0.0.1:8080/")),
    ).toBeNull();
    expect(
      OutboundProxyAgents.getProxyFor(new URL("http://[::1]:8080/")),
    ).toBeNull();
  });

  test("a request to this machine goes through a proxy on this machine, as NO_PROXY says", () => {
    process.env["HTTP_PROXY"] = "http://127.0.0.1:3128";

    expect(
      OutboundProxyAgents.getProxyFor(new URL("http://localhost:3002/"))?.href,
    ).toBe("http://127.0.0.1:3128/");

    process.env["NO_PROXY"] = "localhost";

    expect(
      OutboundProxyAgents.getProxyFor(new URL("http://localhost:3002/")),
    ).toBeNull();
  });

  test("a proxy setting that is not a URL fails no call to OneUptime's own services", () => {
    process.env["HTTP_PROXY"] = "proxy.corp.example 3128";

    expect(
      OutboundProxyAgents.getProxyFor(new URL("http://app:3002/status")),
    ).toBeNull();
    expect(() => {
      OutboundProxyAgents.getProxyFor(new URL("http://hooks.example.test/"));
    }).toThrow("is not a URL");
  });

  test("a proxy this server cannot use fails no request to this machine it is not asked for", () => {
    process.env["HTTP_PROXY"] = "socks5://proxy.corp.example:1080";

    expect(
      OutboundProxyAgents.getProxyFor(new URL("http://127.0.0.1:8080/")),
    ).toBeNull();
    expect(() => {
      OutboundProxyAgents.getProxyFor(new URL("http://hooks.example.test/"));
    }).toThrow("is not an http or https proxy");
  });

  test("OutboundProxy itself still answers as axios does", () => {
    expect(
      OutboundProxy.getProxyFor(new URL("http://app:3002/status"))?.href,
    ).toBe("http://proxy.corp.example:3128/");
    expect(
      OutboundProxy.getProxyFor(new URL("http://localhost:3002/"))?.href,
    ).toBe("http://proxy.corp.example:3128/");
  });
});
