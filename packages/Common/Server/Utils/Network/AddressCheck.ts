import { Host, HttpProtocol } from "../../EnvironmentConfig";
import CustomDomainServerReadiness from "../CustomDomain/CustomDomainServerReadiness";
import logger from "../Logger";
import Protocol from "../../../Types/API/Protocol";
import AddressCheckUtil, {
  ADDRESS_CHECK_BODY_PATH,
  ADDRESS_CHECK_BODY_SIZES,
  ADDRESS_CHECK_BODY_TIMEOUT_MS,
  ADDRESS_CHECK_GRPC_PATH,
  ADDRESS_CHECK_INGRESS_OWN_NAMES,
  ADDRESS_CHECK_STEP_TIMEOUT_MS,
  ADDRESS_CHECK_WEBSOCKET_PATH,
  AddressCheckAnswer,
  AddressCheckOutcome,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
  AddressCheckStepResult,
} from "../../../Types/InstallationHealth/AddressCheck";
import HostAddressUtil from "../../../Utils/HostAddressUtil";
import crypto from "crypto";
import dns from "dns";
import http from "http";
import http2 from "http2";
import https from "https";
import net from "net";
import tls from "tls";

/*
 * THE ADDRESS CHECK: HTTP_PROTOCOL://HOST, ASKED AS A VISITOR ASKS IT (#12976).
 *
 * From the server, through whatever stands in front of OneUptime - its own
 * ingress, a reverse proxy, a load balancer, a CDN - with a proof only this
 * installation answers (CustomDomainServerReadiness), step by step
 * (Types/InstallationHealth/AddressCheck):
 *
 *   1. HOST's name resolves;
 *   2. GET <address>/status-page-api/custom-domain-readiness/<proof>
 *      reaches this OneUptime, which says the host name and scheme it
 *      arrived with, the addresses X-Forwarded-For held, and the proxies'
 *      headers - and the answer says whether HSTS is sent;
 *   3. a WebSocket request for live updates (/realtime/) is switched;
 *   4. a body of 5 MB, then of 50 MB, gets through to OneUptime, which
 *      counts it and keeps none (ADDRESS_CHECK_BODY_PATH);
 *   5. over HTTPS, an HTTP/2 gRPC call - the one every OTLP exporter makes,
 *      without a key - gets a gRPC answer.
 *
 * 3 to 5 run at once, and only once 2 reached this OneUptime with HOST's
 * name, or a name of the ingress's own: any other is routed as a custom
 * domain, and what failed there would be said of the wrong thing. Each
 * request is a connection of its own, made directly - never through the
 * outbound proxy, which visitors do not use - and takes whatever
 * certificate it is shown: the certificate check says what is wrong with
 * that (ServedCertificate). Nothing fails the check: a step that could not
 * be made says why, and never counts as a failure. A HOST of this server's
 * own - localhost, a loopback address - is not asked at all.
 */

export interface AddressCheckOptions {
  protocol: Protocol;
  // HOST: a name or an address, and a port when it is not the scheme's.
  host: string;
  createProof: () => string;
  // Ask a loopback HOST too: for tests, which serve it themselves.
  allowLoopback: boolean;
  stepTimeoutMs: number;
  bodyTimeoutMs: number;
  bodySizes: ReadonlyArray<number>;
  now: () => Date;
}

interface AddressCheckTarget {
  address: string;
  hostname: string;
  port: number;
  isHttps: boolean;
}

// What the readiness proof's answer says of how the request arrived.
interface ArrivedAs {
  host: string | null;
  isHttps: boolean | null;
  forwardedFor: number | null;
  proxyHeaders: Array<string>;
  via: string | null;
}

// The most of an answer's body read: enough for an error page, or a small JSON.
const ANSWER_BODY_LIMIT: number = 4 * 1024;

// What the bodies are sent in: zeros, a piece at a time.
const BODY_CHUNK: Buffer = Buffer.alloc(64 * 1024);

// An empty gRPC message: no compression, length zero.
const EMPTY_GRPC_MESSAGE: Buffer = Buffer.from([0, 0, 0, 0, 0]);

// What no host name holds: a space, a path, a query, a fragment or a user name.
const NOT_IN_A_HOST_NAME: RegExp = /[\s/?#@]/;

const isLoopbackName: (hostname: string) => boolean = (
  hostname: string,
): boolean => {
  const name: string = hostname.toLowerCase();

  if (
    name === "localhost" ||
    name.endsWith(".localhost") ||
    name === "0.0.0.0" ||
    name === "::" ||
    name === "::1"
  ) {
    return true;
  }

  return net.isIPv4(name) && name.startsWith("127.");
};

const comparableHostname: (hostname: string | null) => string = (
  hostname: string | null,
): string => {
  const text: string = HostAddressUtil.stripBrackets(
    String(hostname || "")
      .trim()
      .toLowerCase(),
  );

  return text.endsWith(".") ? text.slice(0, -1) : text;
};

const headersOf: (
  headers: http.IncomingHttpHeaders | http2.IncomingHttpHeaders,
) => Record<string, string> = (
  headers: http.IncomingHttpHeaders | http2.IncomingHttpHeaders,
): Record<string, string> => {
  const result: Record<string, string> = {};

  for (const [name, value] of Object.entries(headers || {})) {
    if (value === undefined || name.startsWith(":")) {
      continue;
    }

    result[name.toLowerCase()] = Array.isArray(value)
      ? value.join(", ")
      : String(value);
  }

  return result;
};

const codeOf: (error: unknown) => string = (error: unknown): string => {
  const code: unknown = (error as { code?: unknown } | null)?.code;

  return typeof code === "string" && code ? code : "ERROR";
};

const noAnswer: (error: string) => AddressCheckAnswer = (
  error: string,
): AddressCheckAnswer => {
  return { status: null, headers: {}, body: "", error: error };
};

export default class AddressCheck {
  public static defaultOptions(): AddressCheckOptions {
    return {
      protocol: HttpProtocol,
      host: Host,
      createProof: (): string => {
        return CustomDomainServerReadiness.createProof();
      },
      allowLoopback: false,
      stepTimeoutMs: ADDRESS_CHECK_STEP_TIMEOUT_MS,
      bodyTimeoutMs: ADDRESS_CHECK_BODY_TIMEOUT_MS,
      bodySizes: ADDRESS_CHECK_BODY_SIZES,
      now: (): Date => {
        return new Date();
      },
    };
  }

  // HOST as the check opens it; null for a HOST that is no address.
  public static targetOf(data: {
    protocol: Protocol;
    host: string;
  }): AddressCheckTarget | null {
    const host: string = (data.host || "").trim().toLowerCase();
    const bare: string = HostAddressUtil.stripPort(host);
    const hostname: string = HostAddressUtil.stripBrackets(bare).trim();

    if (!hostname || NOT_IN_A_HOST_NAME.test(host)) {
      return null;
    }

    const isHttps: boolean = data.protocol === Protocol.HTTPS;
    const portMatch: RegExpMatchArray | null = host
      .slice(bare.length)
      .match(/^:(\d{1,5})$/);
    const port: number = portMatch ? Number(portMatch[1]) : isHttps ? 443 : 80;

    if (port < 1 || port > 65535) {
      return null;
    }

    return {
      address: `${isHttps ? "https" : "http"}://${host}`,
      hostname: hostname,
      port: port,
      isHttps: isHttps,
    };
  }

  public static async run(
    given?: Partial<AddressCheckOptions>,
  ): Promise<AddressCheckResult> {
    const options: AddressCheckOptions = {
      ...AddressCheck.defaultOptions(),
      ...(given || {}),
    };
    const target: AddressCheckTarget | null = AddressCheck.targetOf({
      protocol: options.protocol,
      host: options.host,
    });
    const result: AddressCheckResult = {
      checkedAt: options.now().toISOString(),
      address:
        target?.address ||
        `${options.protocol === Protocol.HTTPS ? "https" : "http"}://${(options.host || "").trim()}`,
      proxy: null,
      server: null,
      proxyHeaders: [],
      forwardedForCount: null,
      steps: [],
    };

    if (
      !target ||
      (isLoopbackName(target.hostname) && !options.allowLoopback)
    ) {
      return AddressCheck.withTheRest(result, AddressCheckReason.LoopbackHost);
    }

    try {
      return await AddressCheck.runSteps(result, target, options);
    } catch (err) {
      // Every step settles on its own; this is a backstop.
      logger.debug("The address check stopped early.");
      logger.debug(err);

      return AddressCheck.withTheRest(result, AddressCheckReason.NoAnswer);
    }
  }

  // The steps not made yet, each not checked, for the reason given.
  private static withTheRest(
    result: AddressCheckResult,
    reason: AddressCheckReason,
  ): AddressCheckResult {
    for (const step of Object.values(AddressCheckStep)) {
      if (!AddressCheckUtil.getStep(result, step)) {
        result.steps.push(AddressCheckUtil.notChecked(step, reason));
      }
    }

    return result;
  }

  private static async runSteps(
    result: AddressCheckResult,
    target: AddressCheckTarget,
    options: AddressCheckOptions,
  ): Promise<AddressCheckResult> {
    // 1. The name.
    const resolved: AddressCheckStepResult = await AddressCheck.resolve(
      target.hostname,
      options.stepTimeoutMs,
    );

    result.steps.push(resolved);

    if (resolved.outcome !== AddressCheckOutcome.Ok) {
      return AddressCheck.withTheRest(result, AddressCheckReason.Unreachable);
    }

    // 2. This OneUptime, and how the request reached it.
    const proof: string = options.createProof();
    const reach: AddressCheckAnswer = await AddressCheck.send({
      target: target,
      method: "GET",
      path: `${CustomDomainServerReadiness.PROOF_PATH}${proof}`,
      timeoutMs: options.stepTimeoutMs,
    });
    const arrived: ArrivedAs | null = AddressCheck.arrivedAs(reach, proof);

    result.server = reach.headers["server"] || null;

    if (!arrived) {
      result.steps.push(
        reach.status === null
          ? AddressCheckUtil.notChecked(
              AddressCheckStep.Reach,
              AddressCheckUtil.reasonOfError(reach.error),
              reach.error,
            )
          : AddressCheckUtil.stepOf({
              step: AddressCheckStep.Reach,
              outcome: AddressCheckOutcome.Failed,
              reason: AddressCheckReason.NotPassedOn,
              status: reach.status,
            }),
      );
      result.proxy = AddressCheckUtil.getProxy({
        answers: [reach],
        proxyHeaders: [],
        via: null,
        forwardedForCount: null,
      });

      return AddressCheck.withTheRest(result, AddressCheckReason.Unreachable);
    }

    result.steps.push(
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.Reach,
        outcome: AddressCheckOutcome.Ok,
        status: reach.status,
      }),
    );
    result.forwardedForCount = arrived.forwardedFor;
    result.proxyHeaders = arrived.proxyHeaders;

    const seen: string = comparableHostname(arrived.host);
    const isHostRight: boolean = seen === comparableHostname(target.hostname);

    result.steps.push(
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.Host,
        outcome: isHostRight
          ? AddressCheckOutcome.Ok
          : AddressCheckOutcome.Failed,
        value: seen,
      }),
    );

    if (!target.isHttps) {
      result.steps.push(
        AddressCheckUtil.notChecked(
          AddressCheckStep.ForwardedProto,
          AddressCheckReason.NotHttps,
        ),
      );
    } else if (arrived.isHttps === null) {
      result.steps.push(
        AddressCheckUtil.notChecked(
          AddressCheckStep.ForwardedProto,
          AddressCheckReason.NoAnswer,
        ),
      );
    } else {
      result.steps.push(
        AddressCheckUtil.stepOf({
          step: AddressCheckStep.ForwardedProto,
          outcome: arrived.isHttps
            ? AddressCheckOutcome.Ok
            : AddressCheckOutcome.Failed,
        }),
      );
    }

    // Routed as a custom domain: what fails there would be said of the wrong thing.
    if (!isHostRight && !ADDRESS_CHECK_INGRESS_OWN_NAMES.includes(seen)) {
      result.proxy = AddressCheckUtil.getProxy({
        answers: [reach],
        proxyHeaders: arrived.proxyHeaders,
        via: arrived.via,
        forwardedForCount: arrived.forwardedFor,
      });
      AddressCheck.addHsts(result, target, reach);

      return AddressCheck.withTheRest(result, AddressCheckReason.HostRewritten);
    }

    // 3 to 5, at once.
    const [webSocket, bodies, grpc] = await Promise.all([
      AddressCheck.askWebSocket(target, options.stepTimeoutMs),
      AddressCheck.sendBodies(target, proof, options),
      target.isHttps
        ? AddressCheck.askGrpc(target, options.stepTimeoutMs)
        : Promise.resolve(null),
    ]);

    result.steps.push(AddressCheckUtil.getWebSocketStep(webSocket));

    const size: AddressCheckStepResult =
      AddressCheckUtil.getRequestSizeStep(bodies);

    result.steps.push(size);
    result.steps.push(
      grpc
        ? AddressCheckUtil.getGrpcStep(grpc)
        : AddressCheckUtil.notChecked(
            AddressCheckStep.Grpc,
            AddressCheckReason.NotHttps,
          ),
    );
    AddressCheck.addHsts(result, target, reach);

    // The proxy, by every answer that may name it: a refusal's error page above all.
    const refused: AddressCheckAnswer | null =
      bodies.find(
        (body: {
          answer: AddressCheckAnswer;
          read: number | null;
        }): boolean => {
          return body.answer.status !== null && body.answer.status !== 200;
        },
      )?.answer || null;

    result.proxy = AddressCheckUtil.getProxy({
      answers: [
        reach,
        refused,
        webSocket.status !== null && webSocket.status !== 101
          ? webSocket
          : null,
      ],
      proxyHeaders: arrived.proxyHeaders,
      via: arrived.via,
      forwardedForCount: arrived.forwardedFor,
    });

    return result;
  }

  // Whether HSTS is sent over HTTPS: worth knowing, never a failure.
  private static addHsts(
    result: AddressCheckResult,
    target: AddressCheckTarget,
    reach: AddressCheckAnswer,
  ): void {
    if (!target.isHttps) {
      result.steps.push(
        AddressCheckUtil.notChecked(
          AddressCheckStep.Hsts,
          AddressCheckReason.NotHttps,
        ),
      );
      return;
    }

    const hsts: string | undefined = reach.headers["strict-transport-security"];

    result.steps.push(
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.Hsts,
        outcome: hsts ? AddressCheckOutcome.Ok : AddressCheckOutcome.Info,
        value: hsts ? hsts.slice(0, 200) : null,
      }),
    );
  }

  // The name's addresses, as this server's resolver gives them.
  private static async resolve(
    hostname: string,
    timeoutMs: number,
  ): Promise<AddressCheckStepResult> {
    if (net.isIP(hostname)) {
      return AddressCheckUtil.stepOf({
        step: AddressCheckStep.Dns,
        outcome: AddressCheckOutcome.Ok,
        value: hostname,
      });
    }

    let timer: ReturnType<typeof setTimeout> | null = null;

    try {
      const addresses: Array<dns.LookupAddress> = await Promise.race([
        dns.promises.lookup(hostname, { all: true }),
        new Promise<never>(
          (
            _resolve: (value: never) => void,
            reject: (error: Error) => void,
          ) => {
            timer = setTimeout(() => {
              reject(
                Object.assign(new Error("timed out"), { code: "ETIMEDOUT" }),
              );
            }, timeoutMs);
          },
        ),
      ]);

      return AddressCheckUtil.stepOf({
        step: AddressCheckStep.Dns,
        outcome:
          addresses.length > 0
            ? AddressCheckOutcome.Ok
            : AddressCheckOutcome.Failed,
        value: addresses
          .slice(0, 4)
          .map((entry: dns.LookupAddress): string => {
            return entry.address;
          })
          .join(", "),
      });
    } catch (err) {
      const code: string = codeOf(err);

      // A name that does not exist is wrong; a resolver that did not answer says nothing.
      return ["ENOTFOUND", "ENODATA", "EAI_NONAME"].includes(code)
        ? AddressCheckUtil.stepOf({
            step: AddressCheckStep.Dns,
            outcome: AddressCheckOutcome.Failed,
            error: code,
          })
        : AddressCheckUtil.notChecked(
            AddressCheckStep.Dns,
            AddressCheckUtil.reasonOfError(code),
            code,
          );
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }

  // What the readiness proof's answer says of how the request arrived; null when it was not this OneUptime's.
  private static arrivedAs(
    answer: AddressCheckAnswer,
    proof: string,
  ): ArrivedAs | null {
    if (answer.status !== 200) {
      return null;
    }

    let json: unknown = null;

    try {
      json = JSON.parse(answer.body);
    } catch {
      return null;
    }

    const answered: Record<string, unknown> =
      json && typeof json === "object" ? (json as Record<string, unknown>) : {};

    if (answered["proof"] !== proof) {
      return null;
    }

    const request: Record<string, unknown> =
      answered["request"] && typeof answered["request"] === "object"
        ? (answered["request"] as Record<string, unknown>)
        : {};

    return {
      host: typeof request["host"] === "string" ? request["host"] : null,
      isHttps:
        typeof request["isHttps"] === "boolean" ? request["isHttps"] : null,
      forwardedFor:
        typeof request["forwardedFor"] === "number" &&
        Number.isFinite(request["forwardedFor"])
          ? request["forwardedFor"]
          : null,
      proxyHeaders: Array.isArray(request["proxyHeaders"])
        ? request["proxyHeaders"].filter((name: unknown): name is string => {
            return typeof name === "string";
          })
        : [],
      via: typeof request["via"] === "string" ? request["via"] : null,
    };
  }

  /*
   * One request on a connection of its own, its answer's first few
   * kilobytes read. With a body, `bodyBytes` of zeros are sent; an answer
   * that comes before they are all sent - a 413 - stops the sending.
   */
  public static async send(data: {
    target: AddressCheckTarget;
    method: string;
    path: string;
    timeoutMs: number;
    headers?: Record<string, string> | undefined;
    bodyBytes?: number | undefined;
    upgrade?: boolean | undefined;
  }): Promise<AddressCheckAnswer> {
    return await new Promise<AddressCheckAnswer>(
      (resolve: (answer: AddressCheckAnswer) => void) => {
        let settled: boolean = false;
        let request: http.ClientRequest | null = null;
        // The answer as far as it came, for a connection that breaks after it began.
        let answered: AddressCheckAnswer | null = null;

        const finish: (answer: AddressCheckAnswer) => void = (
          answer: AddressCheckAnswer,
        ): void => {
          if (settled) {
            return;
          }

          settled = true;
          clearTimeout(timer);
          request?.destroy();
          resolve(answer);
        };

        const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
          finish(noAnswer("ETIMEDOUT"));
        }, data.timeoutMs);

        try {
          const client: typeof http | typeof https = data.target.isHttps
            ? https
            : http;
          const headers: Record<string, string> = {
            "User-Agent": "OneUptime-Address-Check",
            ...(data.headers || {}),
          };

          if (data.bodyBytes !== undefined) {
            headers["Content-Type"] = "application/octet-stream";
            headers["Content-Length"] = String(data.bodyBytes);
          }

          request = client.request(`${data.target.address}${data.path}`, {
            method: data.method,
            headers: headers,
            agent: false,
            rejectUnauthorized: false,
            servername: net.isIP(data.target.hostname)
              ? undefined
              : data.target.hostname,
          } as https.RequestOptions);

          request.on(
            "upgrade",
            (response: http.IncomingMessage, socket: net.Socket) => {
              socket.destroy();
              finish({
                status: response.statusCode || 101,
                headers: headersOf(response.headers),
                body: "",
                error: null,
              });
            },
          );

          request.on("response", (response: http.IncomingMessage) => {
            const current: AddressCheckAnswer = {
              status: response.statusCode || null,
              headers: headersOf(response.headers),
              body: "",
              error: null,
            };

            answered = current;
            response.setEncoding("utf8");
            response.on("data", (chunk: string) => {
              if (current.body.length < ANSWER_BODY_LIMIT) {
                current.body = `${current.body}${chunk}`.slice(
                  0,
                  ANSWER_BODY_LIMIT,
                );
              }
            });

            const done: () => void = (): void => {
              finish(current);
            };

            response.once("end", done);
            response.once("close", done);
            response.once("error", done);
          });

          /*
           * A proxy that answers a body it refuses (413) may close the
           * connection while the body is still being sent: the answer
           * that began counts, not the broken connection.
           */
          request.on("error", (error: unknown) => {
            finish(answered || noAnswer(codeOf(error)));
          });

          if (data.bodyBytes === undefined) {
            request.end();
            return;
          }

          AddressCheck.writeZeros(request, data.bodyBytes, () => {
            return settled;
          });
        } catch (err) {
          finish(noAnswer(codeOf(err)));
        }
      },
    );
  }

  // Writes `bytes` zeros, as the connection takes them, until done or stopped.
  private static writeZeros(
    request: http.ClientRequest,
    bytes: number,
    isStopped: () => boolean,
  ): void {
    let left: number = bytes;

    const writeMore: () => void = (): void => {
      while (left > 0 && !isStopped()) {
        const piece: Buffer =
          left >= BODY_CHUNK.length ? BODY_CHUNK : BODY_CHUNK.subarray(0, left);

        left -= piece.length;

        if (!request.write(piece)) {
          request.once("drain", writeMore);
          return;
        }
      }

      if (left <= 0 && !isStopped()) {
        request.end();
      }
    };

    writeMore();
  }

  // A WebSocket request for live updates, as a browser's.
  private static async askWebSocket(
    target: AddressCheckTarget,
    timeoutMs: number,
  ): Promise<AddressCheckAnswer> {
    return await AddressCheck.send({
      target: target,
      method: "GET",
      path: ADDRESS_CHECK_WEBSOCKET_PATH,
      timeoutMs: timeoutMs,
      headers: {
        Connection: "Upgrade",
        Upgrade: "websocket",
        "Sec-WebSocket-Version": "13",
        "Sec-WebSocket-Key": crypto.randomBytes(16).toString("base64"),
      },
    });
  }

  /*
   * The bodies, the larger only once the smaller got through, all within
   * bodyTimeoutMs: a slower link is not checked, rather than taken for a
   * limit.
   */
  private static async sendBodies(
    target: AddressCheckTarget,
    proof: string,
    options: AddressCheckOptions,
  ): Promise<
    Array<{ bytes: number; answer: AddressCheckAnswer; read: number | null }>
  > {
    const sent: Array<{
      bytes: number;
      answer: AddressCheckAnswer;
      read: number | null;
    }> = [];
    const deadline: number = Date.now() + options.bodyTimeoutMs;

    for (const bytes of options.bodySizes) {
      const left: number = deadline - Date.now();

      if (left <= 0) {
        sent.push({ bytes, answer: noAnswer("ETIMEDOUT"), read: null });
        break;
      }

      const answer: AddressCheckAnswer = await AddressCheck.send({
        target: target,
        method: "POST",
        path: `${ADDRESS_CHECK_BODY_PATH}${proof}`,
        timeoutMs: left,
        bodyBytes: bytes,
      });
      let read: number | null = null;

      try {
        const json: unknown =
          answer.status === 200 ? JSON.parse(answer.body) : null;
        const received: unknown = (json as { received?: unknown } | null)
          ?.received;

        read = typeof received === "number" ? received : null;
      } catch {
        read = null;
      }

      sent.push({ bytes, answer, read });

      if (answer.status !== 200 || read !== bytes) {
        break;
      }
    }

    return sent;
  }

  /*
   * An OTLP gRPC call over HTTPS: TLS with ALPN first, so a proxy that
   * speaks no HTTP/2 is told apart from one that does not pass gRPC on.
   */
  private static async askGrpc(
    target: AddressCheckTarget,
    timeoutMs: number,
  ): Promise<AddressCheckAnswer> {
    return await new Promise<AddressCheckAnswer>(
      (resolve: (answer: AddressCheckAnswer) => void) => {
        let settled: boolean = false;
        let socket: tls.TLSSocket | null = null;
        let session: http2.ClientHttp2Session | null = null;

        const finish: (answer: AddressCheckAnswer) => void = (
          answer: AddressCheckAnswer,
        ): void => {
          if (settled) {
            return;
          }

          settled = true;
          clearTimeout(timer);

          try {
            session?.destroy();
            socket?.destroy();
          } catch {
            // Closing what is closed already.
          }

          resolve(answer);
        };

        const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
          finish(noAnswer("ETIMEDOUT"));
        }, timeoutMs);

        try {
          socket = tls.connect({
            host: target.hostname,
            port: target.port,
            servername: net.isIP(target.hostname) ? undefined : target.hostname,
            ALPNProtocols: ["h2", "http/1.1"],
            rejectUnauthorized: false,
          });

          socket.once("error", (error: unknown) => {
            finish(noAnswer(codeOf(error)));
          });

          socket.once("secureConnect", () => {
            const alpn: string =
              String(socket?.alpnProtocol || "") || "http/1.1";

            if (alpn !== "h2") {
              finish({
                status: null,
                headers: {},
                body: "",
                error: null,
                alpn: alpn,
              });
              return;
            }

            session = http2.connect(target.address, {
              createConnection: (): tls.TLSSocket => {
                return socket as tls.TLSSocket;
              },
            });
            session.once("error", (error: unknown) => {
              finish({ ...noAnswer(codeOf(error)), alpn: alpn });
            });

            const call: http2.ClientHttp2Stream = session.request({
              ":method": "POST",
              ":path": ADDRESS_CHECK_GRPC_PATH,
              "content-type": "application/grpc",
              te: "trailers",
            });
            let headers: Record<string, string> = {};
            let status: number | null = null;

            call.on("response", (answer: http2.IncomingHttpHeaders) => {
              status = Number(answer[":status"]) || null;
              headers = headersOf(answer);
            });
            call.on("trailers", (trailers: http2.IncomingHttpHeaders) => {
              headers = { ...headers, ...headersOf(trailers) };
            });
            call.on("data", () => {
              // Read and dropped: the answer's status is all that counts.
            });
            call.once("error", (error: unknown) => {
              finish({ ...noAnswer(codeOf(error)), alpn: alpn });
            });
            call.once("close", () => {
              finish(
                status === null
                  ? { ...noAnswer("ERR_HTTP2_STREAM_CANCEL"), alpn: alpn }
                  : {
                      status: status,
                      headers: headers,
                      body: "",
                      error: null,
                      alpn: alpn,
                    },
              );
            });
            call.end(EMPTY_GRPC_MESSAGE);
          });
        } catch (err) {
          finish(noAnswer(codeOf(err)));
        }
      },
    );
  }
}
