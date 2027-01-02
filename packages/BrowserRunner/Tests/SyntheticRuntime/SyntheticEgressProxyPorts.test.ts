import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import http, { IncomingMessage } from "http";
import https from "https";
import net, { AddressInfo } from "net";
import tls from "tls";
import ResettingSocket from "../../src/SyntheticRuntime/ResettingSocket";
import SyntheticEgressProxy, {
  MAX_CONNECTIONS_CLOSED_FIRST,
} from "../../src/SyntheticRuntime/SyntheticEgressProxy";
import { approveOnLoopback } from "./Fixtures/OutboundProxyFixture";
import TestCertificateAuthority from "./Fixtures/TestCertificateAuthority";

/*
 * Every project's monitors on a machine share its ports towards an address,
 * and the end that closes a connection first keeps its port for a minute. A
 * synthetic check holds a limited number of them, open and closed.
 */

jest.setTimeout(60_000);

const MAX_OPEN_SOCKETS: number = 1_024;
const SITE: string = "site.example.test";

// How a connection ended for the far end: closed, or reset.
type Ending = "closed" | "reset";

/*
 * A far end that answers what it is sent with `reply` and leaves closing to
 * the other side.
 */
class FarEnd {
  public port: number = 0;
  public connections: number = 0;
  public received: string = "";
  public readonly endings: Array<Ending> = [];
  public reply: string | Buffer = "";
  // Called with each new connection, before it has sent anything.
  public onConnection: (socket: net.Socket) => void = (): void => {};
  private readonly open: Set<net.Socket> = new Set<net.Socket>();
  private readonly server: net.Server;

  public constructor() {
    this.server = net.createServer((socket: net.Socket): void => {
      this.accept(socket);
    });
  }

  public accept(socket: net.Socket): void {
    this.connections += 1;
    this.open.add(socket);
    socket.on("data", (chunk: Buffer): void => {
      this.received += chunk.toString("latin1");
      if (this.reply.length > 0) {
        socket.write(this.reply);
      }
    });
    socket.once("end", (): void => {
      this.endings.push("closed");
    });
    socket.once("error", (): void => {
      this.endings.push("reset");
    });
    socket.once("close", (): void => {
      this.open.delete(socket);
    });
    this.onConnection(socket);
  }

  public count(ending: Ending): number {
    return this.endings.filter((seen: Ending) => {
      return seen === ending;
    }).length;
  }

  public async start(): Promise<void> {
    await new Promise<void>((resolve: () => void): void => {
      this.server.listen(
        { port: 0, host: "127.0.0.1", backlog: 2_048 },
        resolve,
      );
    });
    this.port = (this.server.address() as AddressInfo).port;
  }

  public async stop(): Promise<void> {
    for (const socket of this.open) {
      socket.destroy();
    }
    await new Promise<void>((resolve: () => void): void => {
      this.server.close((): void => {
        resolve();
      });
    });
  }
}

const KEPT_OPEN: string =
  "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nhi";

// Waits until `isTrue`, long enough for a busy machine.
async function until(isTrue: () => boolean): Promise<void> {
  const giveUpAt: number = Date.now() + 20_000;

  while (!isTrue()) {
    if (Date.now() > giveUpAt) {
      throw new Error(`Never came true: ${isTrue.toString()}`);
    }
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 5);
    });
  }
}

// A client's connection to the proxy, what it was answered, and whether it is open.
interface Client {
  socket: net.Socket;
  answer: () => string;
  isOpen: () => boolean;
}

async function connectClient(proxy: SyntheticEgressProxy): Promise<Client> {
  return await new Promise<Client>(
    (resolve: (client: Client) => void): void => {
      const socket: net.Socket = net.connect(proxy.getPort(), "127.0.0.1");
      let received: string = "";
      let isOpen: boolean = true;
      socket.on("data", (chunk: Buffer): void => {
        received += chunk.toString("latin1");
      });
      socket.on("error", (): void => {
        // The proxy turned it away.
      });
      socket.once("close", (): void => {
        isOpen = false;
      });
      socket.once("connect", (): void => {
        resolve({
          socket,
          answer: (): string => {
            return received;
          },
          isOpen: (): boolean => {
            return isOpen;
          },
        });
      });
    },
  );
}

// The whole answer to one http request sent through the proxy.
async function request(
  proxy: SyntheticEgressProxy,
  url: string,
  method: string = "POST",
): Promise<{ status: number; body: string }> {
  return await new Promise<{ status: number; body: string }>(
    (
      resolve: (answer: { status: number; body: string }) => void,
      reject: (error: Error) => void,
    ): void => {
      const outgoing: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: proxy.getPort(),
          method,
          path: url,
          headers: { Host: new URL(url).host },
          agent: false,
        },
        (response: IncomingMessage): void => {
          let body: string = "";
          response.on("data", (chunk: Buffer): void => {
            body += chunk.toString("latin1");
          });
          response.on("error", reject);
          response.on("end", (): void => {
            resolve({ status: response.statusCode || 0, body });
          });
        },
      );
      outgoing.on("error", reject);
      outgoing.end();
    },
  );
}

describe("the ports a synthetic check holds", () => {
  let site: FarEnd;
  const proxies: Array<SyntheticEgressProxy> = [];

  async function startProxy(upstream?: string): Promise<SyntheticEgressProxy> {
    const proxy: SyntheticEgressProxy = new SyntheticEgressProxy(
      upstream ? { upstreamProxy: { server: upstream } } : {},
    );
    await proxy.start();
    proxies.push(proxy);
    return proxy;
  }

  // A tunnel to the site, as a browser opens one for https.
  async function openTunnel(
    proxy: SyntheticEgressProxy,
    authority: string = `${SITE}:${site.port}`,
  ): Promise<Client> {
    const client: Client = await connectClient(proxy);
    client.socket.write(
      `CONNECT ${authority} HTTP/1.1\r\nHost: ${authority}\r\n\r\n`,
    );
    await until((): boolean => {
      return client.answer().includes("\r\n\r\n") || !client.isOpen();
    });
    return client;
  }

  // Opens and closes the connections a check closes as any client does.
  async function openTheFirst(
    proxy: SyntheticEgressProxy,
    authority?: string,
  ): Promise<void> {
    for (let index: number = 0; index < MAX_CONNECTIONS_CLOSED_FIRST; index++) {
      (await openTunnel(proxy, authority)).socket.destroy();
    }
  }

  beforeEach(async () => {
    approveOnLoopback({ [SITE]: ["127.0.0.1"] });
    site = new FarEnd();
    await site.start();
  });

  afterEach(async () => {
    jest.restoreAllMocks();
    while (proxies.length > 0) {
      await proxies.pop()!.close();
    }
    await site.stop();
  });

  test("counts a connection while it is being opened, and says so when it has too many", async () => {
    // An outbound proxy that takes connections and never answers.
    const proxy: SyntheticEgressProxy = await startProxy(
      `http://127.0.0.1:${site.port}`,
    );
    const clients: Array<Client> = [];
    for (let index: number = 0; index < 700; index++) {
      clients.push(await connectClient(proxy));
    }

    for (const client of clients) {
      client.socket.write(
        "CONNECT 93.184.215.14:443 HTTP/1.1\r\nHost: 93.184.215.14:443\r\n\r\n",
      );
    }
    const isSettled: () => boolean = (): boolean => {
      const turnedAway: number = clients.filter((client: Client) => {
        return !client.isOpen();
      }).length;
      return site.connections + turnedAway === clients.length;
    };
    await until(isSettled);

    expect(2 * site.connections).toBeLessThanOrEqual(MAX_OPEN_SOCKETS);
    const refused: Client = clients.find((client: Client) => {
      return client.answer() !== "";
    })!;
    expect(refused.answer()).toContain("503 Service Unavailable");
    expect(refused.answer()).toContain(
      `the check has as many connections open as it may have at once (${MAX_OPEN_SOCKETS})`,
    );
  });

  test("sends on one request of a connection, whatever follows it before the answer", async () => {
    const proxy: SyntheticEgressProxy = await startProxy();
    const client: Client = await connectClient(proxy);

    client.socket.write(
      `GET http://${SITE}:${site.port}/ HTTP/1.1\r\nHost: ${SITE}\r\n\r\n`.repeat(
        50,
      ),
    );
    await until((): boolean => {
      return !client.isOpen();
    });

    expect(site.connections).toBeLessThanOrEqual(1);
  });

  test("asks a site to close a request's connection", async () => {
    site.reply = KEPT_OPEN;
    const proxy: SyntheticEgressProxy = await startProxy();

    await request(proxy, `http://${SITE}:${site.port}/`);

    expect(site.received).toContain("Connection: close\r\n");
    expect(site.received).not.toContain("keep-alive");
  });

  test("closes the first connections as any client does, and resets those after", async () => {
    site.reply = KEPT_OPEN;
    const proxy: SyntheticEgressProxy = await startProxy();
    const more: number = 20;

    for (
      let index: number = 0;
      index < MAX_CONNECTIONS_CLOSED_FIRST + more;
      index++
    ) {
      const answer: { status: number; body: string } = await request(
        proxy,
        `http://${SITE}:${site.port}/`,
      );
      expect(answer).toEqual({ status: 200, body: "hi" });
    }
    await until((): boolean => {
      return site.endings.length === MAX_CONNECTIONS_CLOSED_FIRST + more;
    });

    expect(site.count("closed")).toBe(MAX_CONNECTIONS_CLOSED_FIRST);
    expect(site.count("reset")).toBe(more);
  });

  test.each([
    {
      label: "its client ends",
      end: (client: Client): void => {
        client.socket.end("the last bytes");
      },
    },
    {
      label: "its client is gone",
      end: (client: Client): void => {
        client.socket.write("the last bytes", (): void => {
          client.socket.resetAndDestroy();
        });
      },
    },
    {
      label: "the check is over",
      end: (client: Client): void => {
        client.socket.write("the last bytes");
        void until((): boolean => {
          return site.received.endsWith("the last bytes");
        }).then(async (): Promise<void> => {
          await proxies.pop()!.close();
        });
      },
    },
  ])(
    "resets a later tunnel the site left open, when $label",
    async ({ end }: { label: string; end: (client: Client) => void }) => {
      const proxy: SyntheticEgressProxy = await startProxy();
      await openTheFirst(proxy);
      await until((): boolean => {
        return site.endings.length === MAX_CONNECTIONS_CLOSED_FIRST;
      });

      end(await openTunnel(proxy));
      await until((): boolean => {
        return site.endings.length > MAX_CONNECTIONS_CLOSED_FIRST;
      });

      expect(site.endings.at(-1)).toBe("reset");
      expect(site.count("reset")).toBe(1);
      expect(site.received).toBe("the last bytes");
    },
  );

  test("closes a later tunnel as the site did, when the site closed it", async () => {
    const proxy: SyntheticEgressProxy = await startProxy();
    await openTheFirst(proxy);
    await until((): boolean => {
      return site.endings.length === MAX_CONNECTIONS_CLOSED_FIRST;
    });
    site.onConnection = (socket: net.Socket): void => {
      socket.end("good bye");
    };

    const client: Client = await openTunnel(proxy);
    await until((): boolean => {
      return (
        !client.isOpen() && site.endings.length > MAX_CONNECTIONS_CLOSED_FIRST
      );
    });

    expect(client.answer()).toContain("good bye");
    expect(site.count("reset")).toBe(0);
  });

  describe("towards an outbound proxy reached over https", () => {
    let authority: TestCertificateAuthority;
    let distrust: () => void;
    let upstream: https.Server;
    let endings: Array<Ending>;
    let url: string;
    const TARGET: string = "93.184.215.14";
    const PAGE: string = "x".repeat(3_000_000);

    beforeAll(() => {
      authority = TestCertificateAuthority.create();
      distrust = authority.trustInThisProcess();
    });

    afterAll(() => {
      distrust();
      authority.remove();
    });

    // Sends back what comes through a tunnel, and leaves closing to the other side.
    beforeEach(async () => {
      endings = [];
      upstream = https.createServer(
        {
          ...authority.issue({ addresses: ["127.0.0.1"] }),
          keepAliveTimeout: 0,
        },
        (_request: IncomingMessage, response: http.ServerResponse): void => {
          response.writeHead(200, {
            "Content-Length": PAGE.length,
            Connection: "keep-alive",
          });
          response.end(PAGE);
        },
      );
      upstream.on("secureConnection", (socket: tls.TLSSocket): void => {
        socket.once("end", (): void => {
          endings.push("closed");
        });
        socket.once("error", (): void => {
          endings.push("reset");
        });
      });
      upstream.on(
        "connect",
        (_request: IncomingMessage, socket: net.Socket): void => {
          socket.write("HTTP/1.1 200 Connection Established\r\n\r\n");
          socket.pipe(socket);
        },
      );
      await new Promise<void>((resolve: () => void): void => {
        upstream.listen(0, "127.0.0.1", resolve);
      });
      url = `https://127.0.0.1:${(upstream.address() as AddressInfo).port}`;
    });

    afterEach(async () => {
      upstream.closeAllConnections();
      await new Promise<void>((resolve: () => void): void => {
        upstream.close((): void => {
          resolve();
        });
      });
    });

    test("relays later tunnels and requests whole, and resets their connections", async () => {
      const proxy: SyntheticEgressProxy = await startProxy(url);
      await openTheFirst(proxy, `${TARGET}:443`);
      await until((): boolean => {
        return endings.length === MAX_CONNECTIONS_CLOSED_FIRST;
      });
      expect(endings).not.toContain("reset");

      const client: Client = await openTunnel(proxy, `${TARGET}:443`);
      client.socket.write("there and back");
      await until((): boolean => {
        return client.answer().endsWith("there and back");
      });
      client.socket.end();
      const answer: { status: number; body: string } = await request(
        proxy,
        `http://${TARGET}/`,
      );

      expect(answer.status).toBe(200);
      expect(answer.body).toBe(PAGE);
      await until((): boolean => {
        return endings.length === MAX_CONNECTIONS_CLOSED_FIRST + 2;
      });
      expect(endings.slice(-2)).toEqual(["reset", "reset"]);
    });
  });
});

describe("ResettingSocket", () => {
  let farEnd: FarEnd;

  beforeEach(async () => {
    farEnd = new FarEnd();
    await farEnd.start();
  });

  afterEach(async () => {
    await farEnd.stop();
  });

  test("tells whoever listens why it was let go", async () => {
    const socket: net.Socket = new ResettingSocket().connect(
      farEnd.port,
      "127.0.0.1",
    );
    const reason: Error = new Error("not needed any more");
    const told: Promise<Error> = new Promise<Error>(
      (resolve: (error: Error) => void): void => {
        socket.once("error", resolve);
      },
    );
    socket.once("connect", (): void => {
      socket.destroy(reason);
    });

    expect(await told).toBe(reason);
    await until((): boolean => {
      return farEnd.endings.length === 1;
    });
    expect(farEnd.endings).toEqual(["reset"]);
  });

  test("resets an address Node gave up on, which had connected while the process was busy", async () => {
    const socket: net.Socket = new ResettingSocket();
    socket.on("error", (): void => {
      // The second address does not answer on this port.
    });
    socket.once("connectionAttempt", (): void => {
      process.nextTick((): void => {
        // Busy past the first address's turn, while it connects.
        Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50);
      });
    });
    // From an immediate: timers, and so the end of its turn, come next.
    setImmediate((): void => {
      socket.connect({
        host: SITE,
        port: farEnd.port,
        autoSelectFamily: true,
        autoSelectFamilyAttemptTimeout: 10,
        lookup: ((
          _hostname: string,
          _options: unknown,
          callback: (
            error: null,
            addresses: Array<{ address: string; family: number }>,
          ) => void,
        ): void => {
          callback(null, [
            { address: "127.0.0.1", family: 4 },
            { address: "127.0.0.2", family: 4 },
          ]);
        }) as unknown as net.LookupFunction,
      });
    });

    await until((): boolean => {
      return farEnd.endings.length === 1;
    });
    expect(farEnd.endings).toEqual(["reset"]);
  });
});
