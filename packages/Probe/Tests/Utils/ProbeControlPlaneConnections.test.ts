// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.test";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import {
  LocalHttpServer,
  clearOutboundProxyEnvironmentForEachTest,
  useLocalHttpServers,
} from "Common/Tests/Server/TestingUtils/OutboundProxyFixture";
import {
  TestCertificate,
  TestCertificates,
  TunnelEnd,
  TunnellingProxy,
  generateTestCertificates,
  removeTestCertificates,
  trustAsDefaultCa,
  useDefaultCaRestored,
  useSelfSignedHttps,
} from "Common/Tests/Server/TestingUtils/SelfSignedHttpsFixture";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import API, { RequestOptions } from "Common/Utils/API";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import http from "http";
import https from "https";
import net, { AddressInfo } from "net";
import ControlPlaneAgents, {
  CONTROL_PLANE_IDLE_TIMEOUT_IN_MS,
} from "../../Utils/ControlPlaneAgents";
import type ProbeAPIRequestClass from "../../Utils/ProbeAPIRequest";
import type ProxyConfigClass from "../../Utils/ProxyConfig";

/*
 * THE PROBE KEEPS ITS CONNECTIONS TO ONEUPTIME OPEN BETWEEN REQUESTS (issue
 * #12312).
 *
 * Real requests, through ProbeAPIRequest as every control-plane request is
 * sent, to a real HTTPS server that keeps an idle connection as OneUptime's
 * own does (75 seconds), directly and through a real proxy that tunnels
 * them. They count the tunnels the proxy opened and the connections
 * OneUptime was sent on:
 *
 *   - through the probe's proxy, 100 requests in a row share one tunnel,
 *     where each opened its own before;
 *   - directly, they share one connection, which outlives a gap longer than
 *     the five seconds Node's own agent kept one;
 *   - an idle connection is closed by the probe after 55 seconds, before
 *     OneUptime's ingress (65) or a load balancer (60) closes it, and the
 *     next request opens another without failing;
 *   - a monitor's requests through the proxy still open their own tunnels.
 */

const ONEUPTIME_HOST: string = "oneuptime.example.test";

// How long OneUptime's own server keeps an idle connection (Express.ts).
const ONEUPTIME_KEEP_ALIVE_TIMEOUT_IN_MS: number = 75 * 1000;

let certificates: TestCertificates | undefined;

beforeAll(() => {
  certificates = generateTestCertificates(ONEUPTIME_HOST);
});

afterAll(() => {
  removeTestCertificates(certificates);
});

clearOutboundProxyEnvironmentForEachTest();
useDefaultCaRestored();

const selfSigned: ReturnType<typeof useSelfSignedHttps> = useSelfSignedHttps();

const serveHttp: (options?: {
  host?: string | undefined;
  port?: number | undefined;
  name?: string | undefined;
}) => Promise<LocalHttpServer> = useLocalHttpServers();

/*
 * OneUptime's API as a probe reaches it: HTTPS, an idle connection kept 75
 * seconds as OneUptime's server keeps one, and every connection it was sent
 * on counted.
 */
class OneUptimeServer {
  public port: number = 0;
  public requests: number = 0;
  public connectionsOpened: number = 0;
  public connectionsClosed: number = 0;

  private readonly server: https.Server;
  private readonly sockets: Set<net.Socket> = new Set<net.Socket>();

  public constructor(certificate: TestCertificate) {
    this.server = https.createServer(
      { cert: certificate.certificate, key: certificate.key },
      (request: http.IncomingMessage, response: http.ServerResponse) => {
        request.resume();
        request.on("end", () => {
          this.requests++;
          response.writeHead(200, { "Content-Type": "application/json" });
          response.end("{}");
        });
      },
    );
    this.server.keepAliveTimeout = ONEUPTIME_KEEP_ALIVE_TIMEOUT_IN_MS;
    this.server.headersTimeout = ONEUPTIME_KEEP_ALIVE_TIMEOUT_IN_MS + 1000;
    this.server.on("secureConnection", (socket: net.Socket) => {
      this.connectionsOpened++;
      this.sockets.add(socket);
      socket.on("close", () => {
        this.connectionsClosed++;
        this.sockets.delete(socket);
      });
    });
  }

  public async listen(): Promise<void> {
    await new Promise<void>((resolve: () => void) => {
      this.server.listen(0, "127.0.0.1", () => {
        resolve();
      });
    });

    this.port = (this.server.address() as AddressInfo).port;
  }

  public async stop(): Promise<void> {
    for (const socket of this.sockets) {
      socket.destroy();
    }

    this.server.closeAllConnections();

    await new Promise<void>((resolve: () => void) => {
      this.server.close(() => {
        resolve();
      });
    });
  }
}

interface Probe {
  ProxyConfig: typeof ProxyConfigClass;
  ProbeAPIRequest: typeof ProbeAPIRequestClass;
}

const servers: Array<OneUptimeServer> = [];
const probes: Array<Probe> = [];
const agentsToDestroy: Array<http.Agent> = [];

afterEach(async () => {
  while (probes.length > 0) {
    probes.pop()!.ProxyConfig.destroyControlPlaneAgents();
  }

  while (agentsToDestroy.length > 0) {
    agentsToDestroy.pop()!.destroy();
  }

  while (servers.length > 0) {
    await servers.pop()!.stop();
  }
});

async function startOneUptime(
  certificate: TestCertificate,
): Promise<OneUptimeServer> {
  const server: OneUptimeServer = new OneUptimeServer(certificate);

  await server.listen();
  servers.push(server);

  return server;
}

/*
 * The probe's own modules, as it starts with the proxy settings given
 * (HTTP_PROXY_URL, HTTPS_PROXY_URL, NO_PROXY), which Config reads as it
 * loads. Its control-plane agents are destroyed after the test.
 */
function startProbe(settings: {
  httpProxyUrl?: string | undefined;
  httpsProxyUrl?: string | undefined;
  noProxy?: Array<string> | undefined;
}): Probe {
  let probe: Probe | null = null;

  jest.isolateModules(() => {
    jest.doMock("../../Config", () => {
      const actual: Record<string, unknown> = jest.requireActual(
        "../../Config",
      ) as Record<string, unknown>;
      return {
        ...actual,
        HTTP_PROXY_URL: settings.httpProxyUrl || null,
        HTTPS_PROXY_URL: settings.httpsProxyUrl || null,
        NO_PROXY: settings.noProxy || [],
      };
    });

    /*
     * A synchronous require is the only way to pick up the mocked Config
     * inside isolateModules: a static import is hoisted above jest.doMock.
     */
    probe = {
      /* eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
      ProxyConfig: require("../../Utils/ProxyConfig").default,
      /* eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
      ProbeAPIRequest: require("../../Utils/ProbeAPIRequest").default,
    };
  });

  const loaded: Probe = probe!;

  loaded.ProxyConfig.configure();
  probes.push(loaded);

  return loaded;
}

// A control-plane request: what the probe's heartbeat sends.
async function send(
  probe: Probe,
  url: URL,
): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> {
  return await API.post<JSONObject>({
    url: url,
    data: {},
    options: probe.ProbeAPIRequest.getDefaultRequestOptions(url),
  });
}

async function sendInARow(
  count: number,
  sendOne: () => Promise<HTTPResponse<JSONObject> | HTTPErrorResponse>,
): Promise<void> {
  for (let sent: number = 0; sent < count; sent++) {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await sendOne();

    expect(response.statusCode).toBe(200);
  }
}

// The connections an agent keeps open, idle, for the next request.
function idleConnectionsOf(agent: http.Agent | undefined): Array<net.Socket> {
  return Object.values(agent?.freeSockets || {}).flatMap(
    (sockets: Array<net.Socket> | undefined) => {
      return sockets || [];
    },
  );
}

// Waits (up to a second) until `condition` holds.
async function waitUntil(condition: () => boolean): Promise<void> {
  for (let waited: number = 0; waited < 100 && !condition(); waited++) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 10);
    });
  }

  expect(condition()).toBe(true);
}

async function wait(ms: number): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

function oneUptimeUrl(): URL {
  return URL.fromString(`https://${ONEUPTIME_HOST}/probe-ingest/alive`);
}

// A proxy that tunnels every CONNECT to OneUptime's name to `oneuptime`.
async function startProxyTo(
  oneuptime: OneUptimeServer,
): Promise<TunnellingProxy> {
  return await selfSigned.proxy({
    route: (authority: string): TunnelEnd | null => {
      return authority === `${ONEUPTIME_HOST}:443`
        ? { host: "127.0.0.1", port: oneuptime.port }
        : null;
    },
  });
}

describe("a probe's requests to OneUptime through its proxy (#12312)", () => {
  test("100 in a row share one CONNECT tunnel, where each opened its own", async () => {
    trustAsDefaultCa(certificates!.caCertificate);
    const oneuptime: OneUptimeServer = await startOneUptime(
      certificates!.caSigned,
    );
    const proxy: TunnellingProxy = await startProxyTo(oneuptime);
    const probe: Probe = startProbe({ httpsProxyUrl: proxy.url });

    await sendInARow(100, () => {
      return send(probe, oneUptimeUrl());
    });

    expect(oneuptime.requests).toBe(100);
    expect(proxy.connects).toEqual([`${ONEUPTIME_HOST}:443`]);
    expect(oneuptime.connectionsOpened).toBe(1);
  });

  test("a monitor's request through the same proxy still opens a tunnel of its own, as every request did before", async () => {
    trustAsDefaultCa(certificates!.caCertificate);
    const oneuptime: OneUptimeServer = await startOneUptime(
      certificates!.caSigned,
    );
    const proxy: TunnellingProxy = await startProxyTo(oneuptime);
    const probe: Probe = startProbe({ httpsProxyUrl: proxy.url });
    const url: URL = oneUptimeUrl();

    await sendInARow(10, () => {
      return API.post<JSONObject>({
        url: url,
        data: {},
        options: {
          ...probe.ProxyConfig.getRequestProxyAgents(url),
          timeout: 5000,
        },
      });
    });

    expect(proxy.connects).toHaveLength(10);
    expect(oneuptime.connectionsOpened).toBe(10);
  });

  test("an idle tunnel is closed by the probe after 55 seconds, before OneUptime's ingress closes it", async () => {
    trustAsDefaultCa(certificates!.caCertificate);
    const oneuptime: OneUptimeServer = await startOneUptime(
      certificates!.caSigned,
    );
    const proxy: TunnellingProxy = await startProxyTo(oneuptime);
    const probe: Probe = startProbe({ httpsProxyUrl: proxy.url });
    const url: URL = oneUptimeUrl();
    const agent: http.Agent | undefined =
      probe.ProxyConfig.getControlPlaneAgents(url).httpsAgent;

    await sendInARow(1, () => {
      return send(probe, url);
    });
    await waitUntil(() => {
      return idleConnectionsOf(agent).length === 1;
    });

    expect(CONTROL_PLANE_IDLE_TIMEOUT_IN_MS).toBe(55 * 1000);
    expect(idleConnectionsOf(agent)[0]!.timeout).toBe(
      CONTROL_PLANE_IDLE_TIMEOUT_IN_MS,
    );
  });

  test("once idle for its timeout, a tunnel is closed, and the next request opens another without failing", async () => {
    trustAsDefaultCa(certificates!.caCertificate);
    const oneuptime: OneUptimeServer = await startOneUptime(
      certificates!.caSigned,
    );
    const proxy: TunnellingProxy = await startProxyTo(oneuptime);
    // The probe's agent, with an idle timeout a test can wait for.
    const agent: http.Agent = ControlPlaneAgents.createHttpsProxyAgent(
      proxy.url,
      200,
    );
    agentsToDestroy.push(agent);
    const sendOne: () => Promise<
      HTTPResponse<JSONObject> | HTTPErrorResponse
    > = () => {
      return API.post<JSONObject>({
        url: oneUptimeUrl(),
        data: {},
        options: { httpsAgent: agent as https.Agent, timeout: 5000 },
      });
    };

    await sendInARow(1, sendOne);
    await waitUntil(() => {
      return oneuptime.connectionsClosed === 1;
    });
    expect(idleConnectionsOf(agent)).toHaveLength(0);

    await sendInARow(1, sendOne);

    expect(proxy.connects).toHaveLength(2);
    expect(oneuptime.requests).toBe(2);
  });

  test("over http, 100 in a row share one connection to the proxy", async () => {
    const proxy: LocalHttpServer = await serveHttp({ name: "probe proxy" });
    const connections: Set<number> = new Set<number>();
    proxy.handler = (
      request: http.IncomingMessage,
      response: http.ServerResponse,
    ): void => {
      connections.add(request.socket.remotePort!);
      response.writeHead(200, { "Content-Type": "application/json" });
      response.end("{}");
    };
    const probe: Probe = startProbe({
      httpProxyUrl: `http://127.0.0.1:${proxy.port}`,
    });
    const url: URL = URL.fromString(
      `http://${ONEUPTIME_HOST}/probe-ingest/alive`,
    );

    await sendInARow(100, () => {
      return send(probe, url);
    });

    expect(proxy.requests).toHaveLength(100);
    expect(proxy.requests[0]!.url).toBe(
      `http://${ONEUPTIME_HOST}/probe-ingest/alive`,
    );
    expect(connections.size).toBe(1);
  });
});

describe("a probe's requests to OneUptime with no proxy (#12312)", () => {
  function directUrl(oneuptime: OneUptimeServer): URL {
    return URL.fromString(
      `https://127.0.0.1:${oneuptime.port}/probe-ingest/alive`,
    );
  }

  test("100 in a row share one connection", async () => {
    trustAsDefaultCa(certificates!.proxy.certificate);
    const oneuptime: OneUptimeServer = await startOneUptime(
      certificates!.proxy,
    );
    const probe: Probe = startProbe({});

    await sendInARow(100, () => {
      return send(probe, directUrl(oneuptime));
    });

    expect(oneuptime.requests).toBe(100);
    expect(oneuptime.connectionsOpened).toBe(1);
  });

  test("a connection outlives a gap longer than the five seconds Node's own agent kept one", async () => {
    trustAsDefaultCa(certificates!.proxy.certificate);
    const probe: Probe = startProbe({});
    // The probe now, and the probe before: on Node's own agent.
    const now: OneUptimeServer = await startOneUptime(certificates!.proxy);
    const before: OneUptimeServer = await startOneUptime(certificates!.proxy);
    const sendBefore: () => Promise<
      HTTPResponse<JSONObject> | HTTPErrorResponse
    > = () => {
      return API.post<JSONObject>({
        url: directUrl(before),
        data: {},
        options: { timeout: 5000 },
      });
    };

    await sendInARow(1, () => {
      return send(probe, directUrl(now));
    });
    await sendInARow(1, sendBefore);
    await wait(6000);
    await sendInARow(1, () => {
      return send(probe, directUrl(now));
    });
    await sendInARow(1, sendBefore);

    expect(now.connectionsOpened).toBe(1);
    expect(before.connectionsOpened).toBe(2);
  }, 30000);

  test("an idle connection is closed by the probe after 55 seconds, before OneUptime's ingress closes it", async () => {
    trustAsDefaultCa(certificates!.proxy.certificate);
    const oneuptime: OneUptimeServer = await startOneUptime(
      certificates!.proxy,
    );
    const probe: Probe = startProbe({});
    const url: URL = directUrl(oneuptime);
    const agent: http.Agent | undefined =
      probe.ProxyConfig.getControlPlaneAgents(url).httpsAgent;

    await sendInARow(1, () => {
      return send(probe, url);
    });
    await waitUntil(() => {
      return idleConnectionsOf(agent).length === 1;
    });

    expect(idleConnectionsOf(agent)[0]!.timeout).toBe(
      CONTROL_PLANE_IDLE_TIMEOUT_IN_MS,
    );
  });

  test("a burst keeps at most four idle connections open after it", async () => {
    trustAsDefaultCa(certificates!.proxy.certificate);
    const oneuptime: OneUptimeServer = await startOneUptime(
      certificates!.proxy,
    );
    const probe: Probe = startProbe({});
    const url: URL = directUrl(oneuptime);
    const agent: http.Agent | undefined =
      probe.ProxyConfig.getControlPlaneAgents(url).httpsAgent;

    const responses: Array<HTTPResponse<JSONObject> | HTTPErrorResponse> =
      await Promise.all(
        Array.from({ length: 12 }, () => {
          return send(probe, url);
        }),
      );

    expect(
      responses.map(
        (response: HTTPResponse<JSONObject> | HTTPErrorResponse) => {
          return response.statusCode;
        },
      ),
    ).toEqual(
      Array.from({ length: 12 }, () => {
        return 200;
      }),
    );
    expect(oneuptime.connectionsOpened).toBe(12);
    await waitUntil(() => {
      return oneuptime.connectionsClosed === 8;
    });
    expect(idleConnectionsOf(agent)).toHaveLength(4);
  });

  test("every request goes out on the same agents", () => {
    const probe: Probe = startProbe({});
    const url: URL = oneUptimeUrl();
    const first: RequestOptions =
      probe.ProbeAPIRequest.getDefaultRequestOptions(url);
    const second: RequestOptions =
      probe.ProbeAPIRequest.getDefaultRequestOptions(
        URL.fromString(`https://${ONEUPTIME_HOST}/monitor/list`),
        { timeout: 30000 },
      );

    expect(first.httpsAgent).toBeInstanceOf(https.Agent);
    expect(first.httpAgent).toBeInstanceOf(http.Agent);
    expect(second.httpsAgent).toBe(first.httpsAgent);
    expect(second.httpAgent).toBe(first.httpAgent);
  });

  test("OneUptime named in NO_PROXY is reached directly, on the same kept connection, and the proxy is not asked", async () => {
    trustAsDefaultCa(certificates!.proxy.certificate);
    const oneuptime: OneUptimeServer = await startOneUptime(
      certificates!.proxy,
    );
    const proxy: TunnellingProxy = await startProxyTo(oneuptime);
    const probe: Probe = startProbe({
      httpsProxyUrl: proxy.url,
      noProxy: ["127.0.0.1"],
    });

    await sendInARow(10, () => {
      return send(probe, directUrl(oneuptime));
    });

    expect(proxy.connects).toEqual([]);
    expect(oneuptime.requests).toBe(10);
    expect(oneuptime.connectionsOpened).toBe(1);
  });
});
