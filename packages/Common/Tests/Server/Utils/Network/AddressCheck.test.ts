import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import http from "http";
import http2 from "http2";
import https from "https";
import net from "net";
import AddressCheck, {
  AddressCheckOptions,
} from "../../../../Server/Utils/Network/AddressCheck";
import SelfSignedCertificate, {
  SelfSignedKeyPair,
} from "../../../../Server/Utils/SelfSignedCertificate";
import Protocol from "../../../../Types/API/Protocol";
import AddressCheckUtil, {
  ADDRESS_CHECK_BODY_PATH,
  ADDRESS_CHECK_GRPC_PATH,
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
  AddressCheckStepResult,
} from "../../../../Types/InstallationHealth/AddressCheck";
import AddressCheckFindings from "../../../../Types/InstallationHealth/AddressCheckFindings";
import {
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../../Types/InstallationHealth/InstallationHealth";

/*
 * THE ADDRESS CHECK, THROUGH A PROXY ON THIS MACHINE (#12976).
 *
 * A stand-in for OneUptime answers what the check asks the way OneUptime
 * does: the readiness proof with how the request arrived, live updates'
 * WebSocket (engine.io's 400, code 3, for a request without its Upgrade
 * header), the bodies, counted, and over HTTPS a gRPC call. In front of it,
 * stand-ins for Nginx as people set it up: without the Upgrade lines, with
 * client_max_body_size 1m, with the host name changed. The check opens the
 * proxy as a visitor would, and says what did not get through, with
 * Nginx's fix. Nothing leaves this machine.
 */

const PROOF: string = `0123456789abcdef0123456789abcdef.${"ab".repeat(32)}`;
const READINESS_PATH: string = `/status-page-api/custom-domain-readiness/${PROOF}`;

// Nginx's own error page for a body over client_max_body_size.
const NGINX_413_PAGE: string =
  "<html>\r\n<head><title>413 Request Entity Too Large</title></head>\r\n<body>\r\n<center><h1>413 Request Entity Too Large</h1></center>\r\n<hr><center>nginx/1.24.0</center>\r\n</body>\r\n</html>\r\n";

interface Seen {
  method: string;
  url: string;
  headers: http.IncomingHttpHeaders;
  // For a body: how many bytes arrived.
  received?: number | undefined;
}

interface Listening {
  port: number;
  seen: Array<Seen>;
  close: () => Promise<void>;
}

const listening: Array<Listening> = [];

const listen: (
  server: net.Server,
  seen: Array<Seen>,
) => Promise<Listening> = async (
  server: net.Server,
  seen: Array<Seen>,
): Promise<Listening> => {
  const sockets: Set<net.Socket> = new Set<net.Socket>();

  server.on("connection", (socket: net.Socket) => {
    sockets.add(socket);
    socket.on("close", () => {
      sockets.delete(socket);
    });
  });
  server.on("secureConnection", (socket: net.Socket) => {
    sockets.add(socket);
    socket.on("close", () => {
      sockets.delete(socket);
    });
  });

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  const started: Listening = {
    port: (server.address() as net.AddressInfo).port,
    seen: seen,
    close: async (): Promise<void> => {
      for (const socket of sockets) {
        socket.destroy();
      }

      await new Promise<void>((resolve: () => void) => {
        server.close(() => {
          resolve();
        });
      });
    },
  };

  listening.push(started);

  return started;
};

/*
 * What OneUptime answers, behind its own ingress: the host name without
 * its port, HTTPS as the connection or X-Forwarded-Proto says, and the
 * addresses X-Forwarded-For held once the ingress added the one it saw.
 * An HTTP/2 request comes as Node's compatibility API has it, which reads
 * the same.
 */
const answerAsOneUptime: (
  req: http.IncomingMessage,
  res: http.ServerResponse,
  seen: Array<Seen>,
  isTls: boolean,
) => void = (
  req: http.IncomingMessage,
  res: http.ServerResponse,
  seen: Array<Seen>,
  isTls: boolean,
): void => {
  const entry: Seen = {
    method: String(req.method),
    url: String(req.url),
    headers: req.headers,
  };
  const send: (
    status: number,
    headers: Record<string, string>,
    body: string,
  ) => void = (
    status: number,
    headers: Record<string, string>,
    body: string,
  ): void => {
    res.writeHead(status, {
      server: "nginx",
      ...headers,
    });
    res.end(body);
  };

  seen.push(entry);

  if (entry.url === ADDRESS_CHECK_GRPC_PATH) {
    res.writeHead(200, {
      "content-type": "application/grpc",
    });
    res.addTrailers({ "grpc-status": "16" });
    res.end();
    return;
  }

  if (entry.method === "GET" && entry.url === READINESS_PATH) {
    const host: string = String(
      req.headers["host"] || req.headers[":authority"] || "",
    ).replace(/:\d+$/, "");
    const forwarded: string = String(req.headers["x-forwarded-for"] || "");

    send(
      200,
      { "content-type": "application/json" },
      JSON.stringify({
        proof: PROOF,
        request: {
          host: host,
          isHttps: isTls || req.headers["x-forwarded-proto"] === "https",
          forwardedFor: AddressCheckUtil.countForwardedFor(forwarded) + 1,
          proxyHeaders: [],
          via: null,
        },
      }),
    );
    return;
  }

  if (
    entry.method === "POST" &&
    entry.url === `${ADDRESS_CHECK_BODY_PATH}${PROOF}`
  ) {
    let received: number = 0;

    req.on("data", (chunk: Buffer) => {
      received += chunk.length;
    });
    req.on("end", () => {
      entry.received = received;
      send(
        200,
        { "content-type": "application/json" },
        JSON.stringify({ proof: PROOF, received: received }),
      );
    });
    return;
  }

  // Live updates' WebSocket request without its Upgrade header: engine.io's answer.
  if (entry.url.startsWith("/realtime/")) {
    send(
      400,
      { "content-type": "application/json" },
      JSON.stringify({ code: 3, message: "Bad request" }),
    );
    return;
  }

  send(404, {}, "Not Found");
};

// A WebSocket request that reached OneUptime with its Upgrade header: switched.
const switchProtocols: (socket: net.Socket) => void = (
  socket: net.Socket,
): void => {
  socket.write(
    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
  );
  socket.end();
};

const startOneUptime: () => Promise<Listening> =
  async (): Promise<Listening> => {
    const seen: Array<Seen> = [];
    const server: http.Server = http.createServer(
      (req: http.IncomingMessage, res: http.ServerResponse) => {
        answerAsOneUptime(req, res, seen, false);
      },
    );

    server.on("upgrade", (req: http.IncomingMessage, socket: net.Socket) => {
      seen.push({
        method: String(req.method),
        url: String(req.url),
        headers: req.headers,
      });
      switchProtocols(socket);
    });

    return await listen(server, seen);
  };

interface NginxSetUp {
  // proxy_set_header Upgrade $http_upgrade; and Connection "upgrade";
  passesUpgrade: boolean;
  // client_max_body_size, in bytes.
  maxBodyBytes: number;
  // proxy_set_header Host: another name than the one asked for.
  host?: string | undefined;
}

/*
 * Nginx in front of OneUptime, as set up: it names itself with its version,
 * adds the visitor's address to X-Forwarded-For, refuses a body over its
 * limit with its own 413 page, and without the Upgrade lines passes a
 * WebSocket request on as a plain one, as Nginx does.
 */
const startNginx: (
  oneuptime: Listening,
  setUp: NginxSetUp,
) => Promise<Listening> = async (
  oneuptime: Listening,
  setUp: NginxSetUp,
): Promise<Listening> => {
  const seen: Array<Seen> = [];
  const headersOn: (req: http.IncomingMessage) => http.OutgoingHttpHeaders = (
    req: http.IncomingMessage,
  ): http.OutgoingHttpHeaders => {
    const headers: http.OutgoingHttpHeaders = {
      ...req.headers,
      host: setUp.host || req.headers["host"],
      "x-forwarded-for": "203.0.113.7",
    };

    // Nginx passes neither on unless told to.
    delete headers["upgrade"];
    headers["connection"] = "close";

    return headers;
  };

  const server: http.Server = http.createServer(
    (req: http.IncomingMessage, res: http.ServerResponse) => {
      seen.push({
        method: String(req.method),
        url: String(req.url),
        headers: req.headers,
      });

      if (Number(req.headers["content-length"] || 0) > setUp.maxBodyBytes) {
        // Answered before the body is read; the rest is read and dropped.
        req.resume();
        res.writeHead(413, {
          server: "nginx/1.24.0",
          "content-type": "text/html",
        });
        res.end(NGINX_413_PAGE);
        return;
      }

      const upstream: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: oneuptime.port,
          method: req.method,
          path: req.url,
          headers: headersOn(req),
        },
        (answer: http.IncomingMessage) => {
          res.writeHead(answer.statusCode || 502, {
            ...answer.headers,
            server: "nginx/1.24.0",
          });
          answer.pipe(res);
        },
      );

      upstream.on("error", () => {
        res.writeHead(502, { server: "nginx/1.24.0" });
        res.end();
      });
      req.pipe(upstream);
    },
  );

  server.on(
    "upgrade",
    (req: http.IncomingMessage, socket: net.Socket, head: Buffer) => {
      seen.push({
        method: String(req.method),
        url: String(req.url),
        headers: req.headers,
      });

      if (setUp.passesUpgrade) {
        const upstream: net.Socket = net.connect(
          oneuptime.port,
          "127.0.0.1",
          () => {
            const lines: Array<string> = [`${req.method} ${req.url} HTTP/1.1`];

            for (
              let index: number = 0;
              index < req.rawHeaders.length;
              index += 2
            ) {
              lines.push(
                `${req.rawHeaders[index]}: ${req.rawHeaders[index + 1]}`,
              );
            }

            upstream.write(`${lines.join("\r\n")}\r\n\r\n`);
            upstream.write(head);
            upstream.pipe(socket);
            socket.pipe(upstream);
          },
        );

        upstream.on("error", () => {
          socket.destroy();
        });
        socket.on("error", () => {
          upstream.destroy();
        });
        return;
      }

      // Without the Upgrade lines: on as a plain request, and its answer back.
      http
        .request(
          {
            host: "127.0.0.1",
            port: oneuptime.port,
            method: req.method,
            path: req.url,
            headers: headersOn(req),
          },
          (answer: http.IncomingMessage) => {
            let body: string = "";

            answer.setEncoding("utf8");
            answer.on("data", (chunk: string) => {
              body += chunk;
            });
            answer.on("end", () => {
              socket.end(
                `HTTP/1.1 ${answer.statusCode} ${answer.statusMessage}\r\nServer: nginx/1.24.0\r\nContent-Type: application/json\r\nContent-Length: ${Buffer.byteLength(body)}\r\nConnection: close\r\n\r\n${body}`,
              );
            });
          },
        )
        .on("error", () => {
          socket.destroy();
        })
        .end();
    },
  );

  return await listen(server, seen);
};

const checkOf: (
  port: number,
  options?: Partial<AddressCheckOptions>,
) => Promise<AddressCheckResult> = async (
  port: number,
  options: Partial<AddressCheckOptions> = {},
): Promise<AddressCheckResult> => {
  return await AddressCheck.run({
    protocol: Protocol.HTTP,
    host: `127.0.0.1:${port}`,
    createProof: (): string => {
      return PROOF;
    },
    allowLoopback: true,
    stepTimeoutMs: 3000,
    bodyTimeoutMs: 15000,
    ...options,
  });
};

const stepOf: (
  result: AddressCheckResult,
  step: AddressCheckStep,
) => AddressCheckStepResult = (
  result: AddressCheckResult,
  step: AddressCheckStep,
): AddressCheckStepResult => {
  const found: AddressCheckStepResult | null = AddressCheckUtil.getStep(
    result,
    step,
  );

  expect({ step, found: Boolean(found) }).toEqual({ step, found: true });

  return found!;
};

const findingOf: (
  result: AddressCheckResult,
  id: InstallationHealthFindingId,
) => InstallationHealthFinding | undefined = (
  result: AddressCheckResult,
  id: InstallationHealthFindingId,
): InstallationHealthFinding | undefined => {
  return AddressCheckFindings.getFindings(result).find(
    (finding: InstallationHealthFinding): boolean => {
      return finding.id === id;
    },
  );
};

afterEach(async () => {
  for (const server of listening.splice(0)) {
    await server.close();
  }
});

describe("the address check, through what stands in front of OneUptime", () => {
  test("straight to OneUptime: the host name, a WebSocket, and bodies of 5 and 50 MB all get through", async () => {
    const oneuptime: Listening = await startOneUptime();
    const result: AddressCheckResult = await checkOf(oneuptime.port);

    expect(result.address).toBe(`http://127.0.0.1:${oneuptime.port}`);
    expect(result.proxy).toBeNull();
    expect(
      result.steps.map((step: AddressCheckStepResult): [string, string] => {
        return [step.step, step.outcome];
      }),
    ).toEqual([
      [AddressCheckStep.Dns, AddressCheckOutcome.Ok],
      [AddressCheckStep.Reach, AddressCheckOutcome.Ok],
      [AddressCheckStep.Host, AddressCheckOutcome.Ok],
      // Over HTTP: nothing to say of HTTPS, gRPC over TLS or HSTS.
      [AddressCheckStep.ForwardedProto, AddressCheckOutcome.NotChecked],
      [AddressCheckStep.WebSocket, AddressCheckOutcome.Ok],
      [AddressCheckStep.RequestSize, AddressCheckOutcome.Ok],
      [AddressCheckStep.Grpc, AddressCheckOutcome.NotChecked],
      [AddressCheckStep.Hsts, AddressCheckOutcome.NotChecked],
    ]);
    expect(stepOf(result, AddressCheckStep.RequestSize).bytes).toBe(50000000);
    // OneUptime read each body whole, and kept none.
    expect(
      oneuptime.seen
        .filter((seen: Seen): boolean => {
          return seen.method === "POST";
        })
        .map((seen: Seen): number | undefined => {
          return seen.received;
        }),
    ).toEqual([5000000, 50000000]);
    expect(AddressCheckFindings.getFindings(result)).toEqual([]);
  }, 30000);

  test("Nginx without the Upgrade lines: WebSockets do not get through, and the fix is the two lines to add", async () => {
    const oneuptime: Listening = await startOneUptime();
    const nginx: Listening = await startNginx(oneuptime, {
      passesUpgrade: false,
      maxBodyBytes: 50 * 1024 * 1024,
    });
    const result: AddressCheckResult = await checkOf(nginx.port);

    expect(result.proxy).toBe(AddressCheckProxy.Nginx);
    expect(result.server).toBe("nginx/1.24.0");
    expect(result.forwardedForCount).toBe(2);
    expect(stepOf(result, AddressCheckStep.WebSocket)).toMatchObject({
      outcome: AddressCheckOutcome.Failed,
      reason: AddressCheckReason.UpgradeDropped,
      status: 400,
    });
    expect(stepOf(result, AddressCheckStep.RequestSize).outcome).toBe(
      AddressCheckOutcome.Ok,
    );

    const finding: InstallationHealthFinding | undefined = findingOf(
      result,
      InstallationHealthFindingId.ProxyBlocksWebSocket,
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Warn);
    expect(finding?.sentence).toBe(
      `A proxy in front of OneUptime does not pass WebSocket connections on: a WebSocket request for /realtime/ at http://127.0.0.1:${nginx.port} reached OneUptime without its Upgrade header. Live updates fall back to long-polling, which is slower and needs each page's requests to reach the same App server.`,
    );
    expect(finding?.fixSentence).toBe(
      'In Nginx, add proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection "upgrade"; with proxy_http_version 1.1; where it passes requests on to OneUptime, then reload Nginx.',
    );
    expect(AddressCheckFindings.getFindings(result)).toHaveLength(1);
  }, 30000);

  test("Nginx with client_max_body_size 1m: the 5 MB it refused, and client_max_body_size 50M - without sending 50 MB", async () => {
    const oneuptime: Listening = await startOneUptime();
    const nginx: Listening = await startNginx(oneuptime, {
      passesUpgrade: true,
      maxBodyBytes: 1024 * 1024,
    });
    const result: AddressCheckResult = await checkOf(nginx.port);

    expect(result.proxy).toBe(AddressCheckProxy.Nginx);
    expect(stepOf(result, AddressCheckStep.WebSocket).outcome).toBe(
      AddressCheckOutcome.Ok,
    );
    expect(stepOf(result, AddressCheckStep.RequestSize)).toMatchObject({
      outcome: AddressCheckOutcome.Failed,
      reason: AddressCheckReason.TooLarge,
      status: 413,
      bytes: 5000000,
    });

    const finding: InstallationHealthFinding | undefined = findingOf(
      result,
      InstallationHealthFindingId.ProxyLimitsRequestSize,
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(finding?.sentence).toBe(
      `A proxy in front of OneUptime refused a request of 5\u00A0MB to http://127.0.0.1:${nginx.port} (HTTP 413). OneUptime takes requests of up to 50 MB, so larger attachments, probes' screenshots and telemetry batches fail.`,
    );
    expect(finding?.fixSentence).toBe(
      "In Nginx, set client_max_body_size 50M; in the server block that passes requests on to OneUptime, then reload Nginx.",
    );
    // The body it refused never reached OneUptime, and the larger one was not sent.
    expect(
      oneuptime.seen.filter((seen: Seen): boolean => {
        return seen.method === "POST";
      }),
    ).toEqual([]);
    expect(
      nginx.seen.filter((seen: Seen): boolean => {
        return seen.method === "POST";
      }),
    ).toHaveLength(1);
  }, 30000);

  test("a proxy that changes the host name: said, and nothing more asked of it, since OneUptime routes that name elsewhere", async () => {
    const oneuptime: Listening = await startOneUptime();
    const nginx: Listening = await startNginx(oneuptime, {
      passesUpgrade: true,
      maxBodyBytes: 50 * 1024 * 1024,
      host: "backend.internal",
    });
    const result: AddressCheckResult = await checkOf(nginx.port);

    expect(stepOf(result, AddressCheckStep.Host)).toMatchObject({
      outcome: AddressCheckOutcome.Failed,
      value: "backend.internal",
    });

    for (const step of [
      AddressCheckStep.WebSocket,
      AddressCheckStep.RequestSize,
      AddressCheckStep.Grpc,
    ]) {
      expect(stepOf(result, step)).toMatchObject({
        outcome: AddressCheckOutcome.NotChecked,
        reason: AddressCheckReason.HostRewritten,
      });
    }

    expect(
      findingOf(result, InstallationHealthFindingId.ProxyRewritesHost),
    ).toMatchObject({
      level: InstallationHealthLevel.Fix,
      fixSentence:
        "In Nginx, add proxy_set_header Host $host; where it passes requests on to OneUptime, then reload Nginx.",
    });
    expect(
      nginx.seen.map((seen: Seen): string => {
        return seen.url;
      }),
    ).toEqual([READINESS_PATH]);
  }, 30000);

  test("an address that is not this OneUptime, or that nothing answers, is not checked, and nothing failed", async () => {
    const other: http.Server = http.createServer(
      (_req: http.IncomingMessage, res: http.ServerResponse) => {
        res.writeHead(404, { server: "nginx/1.24.0" });
        res.end("Not Found");
      },
    );
    const otherServer: Listening = await listen(other, []);
    const notThisOne: AddressCheckResult = await checkOf(otherServer.port);

    expect(stepOf(notThisOne, AddressCheckStep.Reach)).toMatchObject({
      outcome: AddressCheckOutcome.Failed,
      reason: AddressCheckReason.NotPassedOn,
      status: 404,
    });
    expect(stepOf(notThisOne, AddressCheckStep.WebSocket)).toMatchObject({
      outcome: AddressCheckOutcome.NotChecked,
      reason: AddressCheckReason.Unreachable,
    });
    expect(AddressCheckFindings.getFindings(notThisOne)).toEqual([]);

    await otherServer.close();
    listening.splice(listening.indexOf(otherServer), 1);

    const nobody: AddressCheckResult = await checkOf(otherServer.port);

    expect(stepOf(nobody, AddressCheckStep.Reach)).toMatchObject({
      outcome: AddressCheckOutcome.NotChecked,
      reason: AddressCheckReason.NoAnswer,
      error: "ECONNREFUSED",
    });
    expect(AddressCheckFindings.getFindings(nobody)).toEqual([]);
  }, 30000);

  test("a HOST of this server's own is never asked", async () => {
    const result: AddressCheckResult = await AddressCheck.run({
      protocol: Protocol.HTTP,
      host: "localhost",
      createProof: (): string => {
        return PROOF;
      },
    });

    expect(result.address).toBe("http://localhost");
    expect(result.steps).toHaveLength(Object.values(AddressCheckStep).length);

    for (const step of result.steps) {
      expect(step).toMatchObject({
        outcome: AddressCheckOutcome.NotChecked,
        reason: AddressCheckReason.LoopbackHost,
      });
    }
  });
});

describe("OTLP over gRPC, over HTTPS", () => {
  let keys: SelfSignedKeyPair;

  beforeAll(async () => {
    keys = await SelfSignedCertificate.create({
      commonName: "localhost",
      validForDays: 1,
    });
  });

  test("an address that speaks HTTP/2 and passes gRPC on gets OneUptime's gRPC answer", async () => {
    const seen: Array<Seen> = [];
    const server: http2.Http2SecureServer = http2.createSecureServer(
      { key: keys.privateKey, cert: keys.certificate, allowHTTP1: true },
      (req: http2.Http2ServerRequest, res: http2.Http2ServerResponse) => {
        answerAsOneUptime(
          req as unknown as http.IncomingMessage,
          res as unknown as http.ServerResponse,
          seen,
          true,
        );
      },
    );
    const oneuptime: Listening = await listen(server, seen);
    const result: AddressCheckResult = await checkOf(oneuptime.port, {
      protocol: Protocol.HTTPS,
      bodySizes: [1000],
    });

    expect(stepOf(result, AddressCheckStep.ForwardedProto).outcome).toBe(
      AddressCheckOutcome.Ok,
    );
    expect(stepOf(result, AddressCheckStep.Grpc)).toMatchObject({
      outcome: AddressCheckOutcome.Ok,
      status: 200,
    });
    // No Strict-Transport-Security: worth knowing, never a failure.
    expect(stepOf(result, AddressCheckStep.Hsts).outcome).toBe(
      AddressCheckOutcome.Info,
    );
    expect(
      findingOf(result, InstallationHealthFindingId.ProxyBlocksGrpc),
    ).toBeUndefined();
  }, 30000);

  test("an address that speaks no HTTP/2 carries no OTLP over gRPC: said, never as something to fix", async () => {
    const seen: Array<Seen> = [];
    const server: https.Server = https.createServer(
      { key: keys.privateKey, cert: keys.certificate },
      (req: http.IncomingMessage, res: http.ServerResponse) => {
        answerAsOneUptime(req, res, seen, true);
      },
    );
    const oneuptime: Listening = await listen(server, seen);
    const result: AddressCheckResult = await checkOf(oneuptime.port, {
      protocol: Protocol.HTTPS,
      bodySizes: [1000],
    });

    expect(stepOf(result, AddressCheckStep.Grpc)).toMatchObject({
      outcome: AddressCheckOutcome.Info,
      reason: AddressCheckReason.NoHttp2,
    });
    expect(
      findingOf(result, InstallationHealthFindingId.ProxyBlocksGrpc),
    ).toMatchObject({
      level: InstallationHealthLevel.Info,
      sentence: `https://127.0.0.1:${oneuptime.port} does not speak HTTP/2, so OpenTelemetry exporters cannot send OTLP over gRPC there. OTLP over HTTP at /otlp works.`,
    });
    // The gRPC call itself was never made: the handshake said enough.
    expect(
      seen.filter((entry: Seen): boolean => {
        return entry.url === ADDRESS_CHECK_GRPC_PATH;
      }),
    ).toEqual([]);
  }, 30000);
});
