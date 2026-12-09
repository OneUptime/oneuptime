import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import net from "net";
import tls from "tls";
import NetworkCheck, {
  getErrorCode,
  NetworkCheckAddress,
  NetworkCheckOptions,
  readResolvers,
} from "../../../../Server/Utils/Network/NetworkCheck";
import SelfSignedCertificate, {
  SelfSignedKeyPair,
} from "../../../../Server/Utils/SelfSignedCertificate";
import {
  NetworkCheckHostResult,
  NetworkCheckOutcome,
  NetworkCheckResult,
  NetworkCheckService,
  NetworkCheckTarget,
} from "../../../../Types/InstallationHealth/NetworkCheck";
import BadDataException from "../../../../Types/Exception/BadDataException";

/*
 * THE NETWORK CHECK, AGAINST SERVERS ON THIS MACHINE (#12778).
 *
 * Each host is looked up, connected to and, for a TLS service, shaken
 * hands with - directly, or inside a tunnel the outbound proxy opens - and
 * what went wrong is said by step: a name that does not resolve, a
 * connection refused, a certificate Node does not trust (with who issued
 * it: the proxy that intercepts TLS), a proxy that refuses the tunnel.
 * Nothing is sent but the handshake. Names are looked up through a
 * stand-in resolver that answers 127.0.0.1, so nothing leaves this machine.
 */

interface Listening {
  server: net.Server;
  port: number;
  received: Array<Buffer>;
}

interface ProxyRequest {
  destination: string;
  authorization: string | null;
}

let inspectingKeys: SelfSignedKeyPair;
let localhostKeys: SelfSignedKeyPair;
let tcpServer: Listening;
let inspectingTlsServer: Listening;
let localhostTlsServer: Listening;
let closedPort: number;
const servers: Array<net.Server> = [];
const sockets: Array<net.Socket> = [];

const listen: (server: net.Server) => Promise<number> = (
  server: net.Server,
): Promise<number> => {
  servers.push(server);

  server.on("connection", (socket: net.Socket): void => {
    sockets.push(socket);
  });

  return new Promise<number>((resolve: (port: number) => void) => {
    server.listen(0, "127.0.0.1", (): void => {
      resolve((server.address() as net.AddressInfo).port);
    });
  });
};

const startTcpServer: () => Promise<Listening> =
  async (): Promise<Listening> => {
    const received: Array<Buffer> = [];
    const server: net.Server = net.createServer((socket: net.Socket): void => {
      socket.on("data", (chunk: Buffer): void => {
        received.push(chunk);
      });
      socket.on("error", (): void => {});
    });

    return { server, port: await listen(server), received };
  };

const startTlsServer: (keys: SelfSignedKeyPair) => Promise<Listening> = async (
  keys: SelfSignedKeyPair,
): Promise<Listening> => {
  const received: Array<Buffer> = [];
  const server: tls.Server = tls.createServer(
    { key: keys.privateKey, cert: keys.certificate },
    (socket: tls.TLSSocket): void => {
      socket.on("data", (chunk: Buffer): void => {
        received.push(chunk);
      });
      socket.on("error", (): void => {});
    },
  );

  server.on("tlsClientError", (): void => {});

  return { server, port: await listen(server), received };
};

/*
 * A CONNECT proxy: answers `answer` to every request, and on a 200 opens
 * the tunnel to `connectTo` - whatever it was asked for.
 */
const startProxy: (data: {
  answer: string;
  connectTo: number;
  requests: Array<ProxyRequest>;
}) => Promise<number> = async (data: {
  answer: string;
  connectTo: number;
  requests: Array<ProxyRequest>;
}): Promise<number> => {
  const server: net.Server = net.createServer((client: net.Socket): void => {
    let head: Buffer = Buffer.alloc(0);

    client.on("error", (): void => {});

    const onData: (chunk: Buffer) => void = (chunk: Buffer): void => {
      head = Buffer.concat([head, chunk]);

      const end: number = head.indexOf("\r\n\r\n");

      if (end < 0) {
        return;
      }

      client.removeListener("data", onData);

      const lines: Array<string> = head
        .subarray(0, end)
        .toString("latin1")
        .split("\r\n");
      const authorization: string | undefined = lines.find(
        (line: string): boolean => {
          return line.toLowerCase().startsWith("proxy-authorization:");
        },
      );

      data.requests.push({
        destination: (lines[0] || "").split(" ")[1] || "",
        authorization: authorization
          ? authorization.slice(authorization.indexOf(":") + 1).trim()
          : null,
      });

      client.write(`${data.answer}\r\n\r\n`);

      if (!data.answer.includes(" 200 ")) {
        client.end();
        return;
      }

      const upstream: net.Socket = net.connect(data.connectTo, "127.0.0.1");

      sockets.push(upstream);
      upstream.on("error", (): void => {
        client.destroy();
      });
      client.pipe(upstream);
      upstream.pipe(client);
    };

    client.on("data", onData);
  });

  return await listen(server);
};

// Every name is this machine.
const lookupLocal: (
  host: string,
) => Promise<Array<NetworkCheckAddress>> = async (): Promise<
  Array<NetworkCheckAddress>
> => {
  return [{ address: "127.0.0.1", family: 4 }];
};

const target: (data: Partial<NetworkCheckTarget>) => NetworkCheckTarget = (
  data: Partial<NetworkCheckTarget>,
): NetworkCheckTarget => {
  return {
    service: NetworkCheckService.SmsAndCalls,
    host: "api.twilio.com",
    port: 443,
    isTls: true,
    usesProxy: true,
    ...data,
  };
};

const direct: NetworkCheckOptions = {
  lookup: lookupLocal,
  getProxyFor: (): null => {
    return null;
  },
  stepTimeoutMs: 2000,
};

beforeAll(async () => {
  inspectingKeys = await SelfSignedCertificate.create({
    commonName: "Corp Inspection CA",
    validForDays: 1,
  });
  localhostKeys = await SelfSignedCertificate.create({
    commonName: "localhost",
    validForDays: 1,
  });
  tcpServer = await startTcpServer();
  inspectingTlsServer = await startTlsServer(inspectingKeys);
  localhostTlsServer = await startTlsServer(localhostKeys);

  const closed: net.Server = net.createServer();
  closedPort = await new Promise<number>((resolve: (port: number) => void) => {
    closed.listen(0, "127.0.0.1", (): void => {
      resolve((closed.address() as net.AddressInfo).port);
    });
  });
  await new Promise<void>((resolve: () => void) => {
    closed.close((): void => {
      resolve();
    });
  });
}, 60000);

afterAll(async () => {
  for (const socket of sockets) {
    socket.destroy();
  }

  await Promise.all(
    servers.map((server: net.Server): Promise<void> => {
      return new Promise<void>((resolve: () => void) => {
        server.close((): void => {
          resolve();
        });
      });
    }),
  );
});

describe("directly", () => {
  test("a TCP service that answers is reachable, with how long it took, and is sent nothing", async () => {
    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({
        service: NetworkCheckService.Email,
        host: "smtp.example.com",
        port: tcpServer.port,
        isTls: false,
        usesProxy: false,
      }),
      direct,
    );

    expect(result.outcome).toBe(NetworkCheckOutcome.Reachable);
    expect(result.addresses).toEqual(["127.0.0.1"]);
    expect(result.latencyMs).toEqual(expect.any(Number));
    expect(result.via).toBeNull();
    expect(result.error).toBeNull();
    expect(Buffer.concat(tcpServer.received).length).toBe(0);
  });

  test("a port nothing listens on is refused", async () => {
    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({ host: "smtp.example.com", port: closedPort, isTls: false }),
      direct,
    );

    expect(result.outcome).toBe(NetworkCheckOutcome.Refused);
    expect(result.error).toBe("ECONNREFUSED");
    expect(result.latencyMs).toBeNull();
  });

  test("a name that does not resolve is said so, and nothing is connected to", async () => {
    const lookup: Mock<(host: string) => Promise<never>> = jest.fn(
      async (_host: string): Promise<never> => {
        const error: Error & { code?: string } = new Error(
          "getaddrinfo ENOTFOUND api.twilio.com",
        );
        error.code = "ENOTFOUND";
        throw error;
      },
    );

    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({}),
      { ...direct, lookup: lookup },
    );

    expect(lookup).toHaveBeenCalledWith("api.twilio.com");
    expect(result.outcome).toBe(NetworkCheckOutcome.DnsFailed);
    expect(result.error).toBe("ENOTFOUND");
    expect(result.addresses).toEqual([]);
  });

  test("a resolver that does not answer in time is a name that does not resolve", async () => {
    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({}),
      {
        ...direct,
        stepTimeoutMs: 50,
        lookup: (): Promise<Array<NetworkCheckAddress>> => {
          return new Promise<Array<NetworkCheckAddress>>(() => {});
        },
      },
    );

    expect(result.outcome).toBe(NetworkCheckOutcome.DnsFailed);
    expect(result.error).toBe("ETIMEOUT");
  });

  test("an address is not looked up", async () => {
    const lookup: Mock<(host: string) => Promise<Array<NetworkCheckAddress>>> =
      jest.fn(lookupLocal);

    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({ host: "127.0.0.1", port: tcpServer.port, isTls: false }),
      { ...direct, lookup: lookup },
    );

    expect(lookup).not.toHaveBeenCalled();
    expect(result.outcome).toBe(NetworkCheckOutcome.Reachable);
    expect(result.addresses).toEqual(["127.0.0.1"]);
  });

  test("a certificate Node does not trust is a TLS failure, with who issued it", async () => {
    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({ port: inspectingTlsServer.port }),
      direct,
    );

    expect(result.outcome).toBe(NetworkCheckOutcome.TlsFailed);
    expect(result.issuer).toBe("Corp Inspection CA");
    expect(result.error).toBe("DEPTH_ZERO_SELF_SIGNED_CERT");
    expect(result.latencyMs).toBeNull();
    // The handshake, and nothing after it.
    expect(Buffer.concat(inspectingTlsServer.received).length).toBe(0);
  });

  test("a trusted certificate for the host's name is reachable", async () => {
    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({ host: "localhost", port: localhostTlsServer.port }),
      {
        ...direct,
        getCa: (): string => {
          return localhostKeys.certificate;
        },
      },
    );

    expect(result.outcome).toBe(NetworkCheckOutcome.Reachable);
    expect(result.issuer).toBe("localhost");
    expect(result.latencyMs).toEqual(expect.any(Number));
  });

  test("a trusted certificate for another name is a TLS failure", async () => {
    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({ host: "api.twilio.com", port: localhostTlsServer.port }),
      {
        ...direct,
        getCa: (): string => {
          return localhostKeys.certificate;
        },
      },
    );

    expect(result.outcome).toBe(NetworkCheckOutcome.TlsFailed);
    expect(result.error).toBe("ERR_TLS_CERT_ALTNAME_INVALID");
  });

  test("a server that does not speak TLS is a TLS failure", async () => {
    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({ port: tcpServer.port }),
      { ...direct, stepTimeoutMs: 300 },
    );

    expect(result.outcome).toBe(NetworkCheckOutcome.TlsFailed);
    expect(result.issuer).toBeNull();
    expect(result.error).toEqual(expect.any(String));
  });

  test("SMTP never asks for the outbound proxy", async () => {
    const getProxyFor: Mock<() => URL> = jest.fn((): URL => {
      return new URL("http://127.0.0.1:1");
    });

    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({
        service: NetworkCheckService.Email,
        host: "smtp.example.com",
        port: tcpServer.port,
        isTls: false,
        usesProxy: false,
      }),
      { ...direct, getProxyFor: getProxyFor },
    );

    expect(getProxyFor).not.toHaveBeenCalled();
    expect(result.outcome).toBe(NetworkCheckOutcome.Reachable);
  });
});

describe("through the outbound proxy", () => {
  test("the tunnel is asked for the host, with the proxy's user name and password decoded, and the handshake made inside it", async () => {
    const requests: Array<ProxyRequest> = [];
    const proxyPort: number = await startProxy({
      answer: "HTTP/1.1 200 Connection established",
      connectTo: inspectingTlsServer.port,
      requests: requests,
    });
    const getProxyFor: Mock<(url: URL) => URL> = jest.fn((_url: URL): URL => {
      return new URL(`http://user:p%40ss@127.0.0.1:${proxyPort}`);
    });
    const lookup: Mock<(host: string) => Promise<Array<NetworkCheckAddress>>> =
      jest.fn(lookupLocal);

    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({}),
      { ...direct, lookup: lookup, getProxyFor: getProxyFor },
    );

    expect(getProxyFor.mock.calls[0]![0].toString()).toBe(
      "https://api.twilio.com/",
    );
    expect(requests).toEqual([
      {
        destination: "api.twilio.com:443",
        authorization: `Basic ${Buffer.from("user:p@ss").toString("base64")}`,
      },
    ]);
    // The proxy looks the host up: OneUptime does not.
    expect(lookup).not.toHaveBeenCalled();
    expect(result.via).toBe(`127.0.0.1:${proxyPort}`);
    expect(result.addresses).toEqual([]);
    // The intercepting certificate, seen through the tunnel.
    expect(result.outcome).toBe(NetworkCheckOutcome.TlsFailed);
    expect(result.issuer).toBe("Corp Inspection CA");
  });

  test("a tunnel to a trusted host is reachable", async () => {
    const proxyPort: number = await startProxy({
      answer: "HTTP/1.1 200 Connection established",
      connectTo: localhostTlsServer.port,
      requests: [],
    });

    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({ host: "localhost" }),
      {
        ...direct,
        getProxyFor: (): URL => {
          return new URL(`http://127.0.0.1:${proxyPort}`);
        },
        getCa: (): string => {
          return localhostKeys.certificate;
        },
      },
    );

    expect(result.outcome).toBe(NetworkCheckOutcome.Reachable);
    expect(result.via).toBe(`127.0.0.1:${proxyPort}`);
  });

  test("a tunnel the proxy refuses is said with what it answered", async () => {
    const requests: Array<ProxyRequest> = [];
    const proxyPort: number = await startProxy({
      answer: "HTTP/1.1 403 Forbidden",
      connectTo: inspectingTlsServer.port,
      requests: requests,
    });

    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({}),
      {
        ...direct,
        getProxyFor: (): URL => {
          return new URL(`http://127.0.0.1:${proxyPort}`);
        },
      },
    );

    expect(requests[0]?.authorization).toBeNull();
    expect(result.outcome).toBe(NetworkCheckOutcome.ProxyFailed);
    expect(result.error).toBe("HTTP/1.1 403 Forbidden");
    expect(result.via).toBe(`127.0.0.1:${proxyPort}`);
  });

  test("a proxy that cannot be reached is a proxy failure, never the host's", async () => {
    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({}),
      {
        ...direct,
        getProxyFor: (): URL => {
          return new URL(`http://user:secret@127.0.0.1:${closedPort}`);
        },
      },
    );

    expect(result.outcome).toBe(NetworkCheckOutcome.ProxyFailed);
    expect(result.error).toBe("ECONNREFUSED");
    // Its address, never its user name or password.
    expect(result.via).toBe(`127.0.0.1:${closedPort}`);
    expect(JSON.stringify(result)).not.toContain("secret");
  });

  test("a proxy setting that is not usable is a proxy failure, in its words", async () => {
    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({}),
      {
        ...direct,
        getProxyFor: (): never => {
          throw new BadDataException(
            "The outbound proxy set in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY is not a URL.",
          );
        },
      },
    );

    expect(result.outcome).toBe(NetworkCheckOutcome.ProxyFailed);
    expect(result.error).toBe(
      "The outbound proxy set in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY is not a URL.",
    );
    expect(result.via).toBeNull();
  });

  test("a plain http host through a proxy is not checked: the proxy is handed the whole request", async () => {
    const result: NetworkCheckHostResult = await NetworkCheck.checkHost(
      target({
        service: NetworkCheckService.Ai,
        host: "ollama",
        port: 11434,
        isTls: false,
      }),
      {
        ...direct,
        getProxyFor: (): URL => {
          return new URL("http://proxy.internal:3128");
        },
      },
    );

    expect(result.outcome).toBe(NetworkCheckOutcome.NotChecked);
    expect(result.via).toBe("proxy.internal:3128");
  });
});

describe("every host at once", () => {
  test("says when it checked, whom the containers ask, and each host", async () => {
    const result: NetworkCheckResult = await NetworkCheck.run(
      [
        target({
          service: NetworkCheckService.Email,
          host: "smtp.example.com",
          port: tcpServer.port,
          isTls: false,
          usesProxy: false,
        }),
        target({ port: closedPort, isTls: false }),
        target({ port: closedPort, isTls: false }),
      ],
      {
        ...direct,
        now: (): number => {
          return Date.parse("2026-12-04T10:00:00.000Z");
        },
        readResolvers: (): Array<string> => {
          return ["127.0.0.11"];
        },
      },
    );

    expect(result.checkedAt).toBe("2026-12-04T10:00:00.000Z");
    expect(result.resolvers).toEqual(["127.0.0.11"]);
    expect(
      result.hosts.map((host: NetworkCheckHostResult): string => {
        return `${host.host}:${host.outcome}`;
      }),
    ).toEqual(["smtp.example.com:reachable", "api.twilio.com:refused"]);
  });

  test("the name servers are read as a list of addresses", () => {
    const resolvers: Array<string> = readResolvers();

    expect(Array.isArray(resolvers)).toBe(true);
    for (const resolver of resolvers) {
      expect(typeof resolver).toBe("string");
      expect(resolver.length).toBeGreaterThan(0);
    }
  });
});

describe("what went wrong, as a code", () => {
  test("of several addresses, a refusal first: something answered", () => {
    // As Node's happy eyeballs fails: an AggregateError, its code the first's.
    const error: Error & { code: string; errors: Array<Error> } = Object.assign(
      new Error(""),
      {
        code: "ENETUNREACH",
        errors: [
          Object.assign(new Error("a"), { code: "ENETUNREACH" }),
          Object.assign(new Error("b"), { code: "ECONNREFUSED" }),
        ],
      },
    );

    expect(getErrorCode(error)).toBe("ECONNREFUSED");
  });

  test("Node's code, else the first of several, else the error's name", () => {
    expect(
      getErrorCode(Object.assign(new Error("x"), { code: "ETIMEDOUT" })),
    ).toBe("ETIMEDOUT");
    expect(
      getErrorCode(
        Object.assign(new Error(""), {
          errors: [Object.assign(new Error("a"), { code: "EHOSTUNREACH" })],
        }),
      ),
    ).toBe("EHOSTUNREACH");
    expect(getErrorCode(new TypeError("x"))).toBe("TypeError");
    expect(getErrorCode(null)).toBe("Error");
  });
});
