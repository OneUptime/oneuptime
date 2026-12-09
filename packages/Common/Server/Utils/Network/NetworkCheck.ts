import dns from "dns";
import fs from "fs";
import net from "net";
import tls from "tls";
import OutboundProxyAgents from "../OutboundProxyAgents";
import NetworkCheckUtil, {
  NETWORK_CHECK_STEP_TIMEOUT_MS,
  NetworkCheckHostResult,
  NetworkCheckOutcome,
  NetworkCheckResult,
  NetworkCheckTarget,
} from "../../../Types/InstallationHealth/NetworkCheck";

/*
 * THE NETWORK CHECK: CAN THIS SERVER RESOLVE AND REACH EACH HOST ITS
 * SETTINGS USE (#12778).
 *
 * For each host (NetworkCheckTargets says which), at once, each step within
 * NETWORK_CHECK_STEP_TIMEOUT_MS:
 *
 *   - directly - SMTP always, and an HTTP API when no outbound proxy
 *     carries it: the name is looked up as Node looks it up (dns.lookup,
 *     so /etc/hosts and the resolvers in /etc/resolv.conf), a TCP
 *     connection opened to what it resolved to, and for a TLS service a
 *     handshake made;
 *   - through the outbound proxy OneUptime's own requests to it take
 *     (OutboundProxyAgents.getProxyFor, or the rule a caller hands in):
 *     the proxy is asked for a tunnel (CONNECT), with its user name and
 *     password, and the handshake is made inside it. The proxy looks the
 *     name up. A plain http host through a proxy is not checked: OneUptime
 *     hands the proxy the whole request, with no tunnel to ask for.
 *
 * Nothing is sent but the handshake: no request, no credential, no
 * message. The handshake trusts what Node trusts (its CAs and
 * NODE_EXTRA_CA_CERTS), as every request of the server does, and checks
 * the certificate's name; a certificate it does not trust is reported with
 * its issuer, which names the proxy that intercepts TLS, when one does.
 *
 * Run only when an admin asks (NetworkCheckStore): never on a page load,
 * never on a schedule.
 */

export interface NetworkCheckAddress {
  address: string;
  family: number;
}

export interface NetworkCheckOptions {
  // How long each step may take. NETWORK_CHECK_STEP_TIMEOUT_MS by default.
  stepTimeoutMs?: number | undefined;
  // Every address a name resolves to, as Node resolves it (dns.lookup).
  lookup?: ((host: string) => Promise<Array<NetworkCheckAddress>>) | undefined;
  /*
   * The outbound proxy a request to `url` goes through, or null to go
   * directly; throws for a proxy setting that is not usable. The one every
   * request of the server takes (OutboundProxyAgents.getProxyFor) by
   * default.
   */
  getProxyFor?:
    | ((url: URL, target: NetworkCheckTarget) => URL | null)
    | undefined;
  /*
   * The certificate authorities a TLS host's certificate is checked
   * against in place of Node's, for a client that uses its own
   * (TWILIO_CA_BUNDLE); undefined for Node's.
   */
  getCa?:
    | ((target: NetworkCheckTarget) => string | Buffer | undefined)
    | undefined;
  // The name servers the containers ask.
  readResolvers?: (() => Array<string>) | undefined;
  now?: (() => number) | undefined;
}

interface StepError extends Error {
  code?: string | undefined;
}

// What a proxy may answer a CONNECT with, at most: its status line and headers.
const MAX_PROXY_ANSWER_BYTES: number = 16 * 1024;

const RESOLV_CONF: string = "/etc/resolv.conf";

// "nameserver 10.0.0.2"
const NAMESERVER_LINE: RegExp = /^\s*nameserver\s+(\S+)/;

// The status line a proxy answers a CONNECT with: "HTTP/1.1 200 Connection established".
const STATUS_LINE: RegExp = /^HTTP\/\d(?:\.\d)?\s+(\d{3})(?:\s[^\r\n]*)?$/;

const stepError: (code: string, message?: string) => StepError = (
  code: string,
  message?: string,
): StepError => {
  const error: StepError = new Error(message || code);
  error.code = code;
  return error;
};

/*
 * What went wrong, as a code: Node's ("ECONNREFUSED"), the first one of
 * several addresses that said why - a refusal first, as something
 * answered - or the error's name.
 */
export const getErrorCode: (error: unknown) => string = (
  error: unknown,
): string => {
  const value: { code?: unknown; errors?: unknown; name?: unknown } =
    error && typeof error === "object"
      ? (error as { code?: unknown; errors?: unknown; name?: unknown })
      : {};
  const codes: Array<string> = (Array.isArray(value.errors) ? value.errors : [])
    .map((each: unknown): string => {
      const code: unknown =
        each && typeof each === "object"
          ? (each as { code?: unknown }).code
          : undefined;
      return typeof code === "string" ? code : "";
    })
    .filter((code: string): boolean => {
      return Boolean(code);
    });

  if (codes.includes("ECONNREFUSED")) {
    return "ECONNREFUSED";
  }

  if (typeof value.code === "string" && value.code) {
    return value.code;
  }

  if (codes.length > 0) {
    return codes[0]!;
  }

  return typeof value.name === "string" && value.name ? value.name : "Error";
};

const withTimeout: <T>(
  promise: Promise<T>,
  timeoutMs: number,
  code: string,
) => Promise<T> = <T>(
  promise: Promise<T>,
  timeoutMs: number,
  code: string,
): Promise<T> => {
  return new Promise<T>(
    (resolve: (value: T) => void, reject: (error: unknown) => void) => {
      const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
        reject(stepError(code));
      }, timeoutMs);

      promise.then(
        (value: T): void => {
          clearTimeout(timer);
          resolve(value);
        },
        (error: unknown): void => {
          clearTimeout(timer);
          reject(error);
        },
      );
    },
  );
};

const lookupWithNode: (
  host: string,
) => Promise<Array<NetworkCheckAddress>> = async (
  host: string,
): Promise<Array<NetworkCheckAddress>> => {
  return await dns.promises.lookup(host, { all: true });
};

/*
 * The name servers /etc/resolv.conf names - whom the containers ask -
 * or, when it cannot be read, the ones Node was started with.
 */
export const readResolvers: () => Array<string> = (): Array<string> => {
  try {
    const servers: Array<string> = fs
      .readFileSync(RESOLV_CONF, "utf8")
      .split("\n")
      .map((line: string): string => {
        return NAMESERVER_LINE.exec(line)?.[1] || "";
      })
      .filter((server: string): boolean => {
        return Boolean(server);
      });

    if (servers.length > 0) {
      return servers.slice(0, 10);
    }
  } catch {
    // Not there (Windows, a test): Node's own.
  }

  try {
    return dns.getServers().slice(0, 10);
  } catch {
    return [];
  }
};

// A host as a URL writes it: an IPv6 address in brackets.
const toUrlHost: (host: string) => string = (host: string): string => {
  return net.isIPv6(host) ? `[${host}]` : host;
};

// A proxy as the result shows it: its host and port, never its user name or password.
const describeProxy: (proxy: URL) => string = (proxy: URL): string => {
  return `${proxy.hostname}:${proxy.port || (proxy.protocol === "https:" ? "443" : "80")}`;
};

// Who issued a certificate, as people read it: "Corp Inspection CA (Corp Ltd)".
const describeIssuer: (
  certificate: tls.PeerCertificate | null,
) => string | null = (
  certificate: tls.PeerCertificate | null,
): string | null => {
  const issuer: Record<string, unknown> | undefined =
    certificate && typeof certificate === "object"
      ? (certificate.issuer as unknown as Record<string, unknown> | undefined)
      : undefined;

  if (!issuer) {
    return null;
  }

  const first: (value: unknown) => string = (value: unknown): string => {
    const text: unknown = Array.isArray(value) ? value[0] : value;
    return typeof text === "string" ? text.trim() : "";
  };
  const commonName: string = first(issuer["CN"]);
  const organization: string = first(issuer["O"]);

  if (commonName && organization && commonName !== organization) {
    return `${commonName} (${organization})`;
  }

  return commonName || organization || null;
};

export default class NetworkCheck {
  // Every host, at once.
  public static async run(
    targets: Array<NetworkCheckTarget>,
    options: NetworkCheckOptions = {},
  ): Promise<NetworkCheckResult> {
    const now: () => number =
      options.now ||
      ((): number => {
        return Date.now();
      });
    const hosts: Array<NetworkCheckHostResult> = await Promise.all(
      NetworkCheckUtil.withoutRepeats(targets).map(
        (target: NetworkCheckTarget): Promise<NetworkCheckHostResult> => {
          return NetworkCheck.checkHost(target, options);
        },
      ),
    );

    return {
      checkedAt: new Date(now()).toISOString(),
      resolvers: (options.readResolvers || readResolvers)(),
      hosts: hosts,
    };
  }

  // One host. Never throws: what went wrong is its outcome.
  public static async checkHost(
    target: NetworkCheckTarget,
    options: NetworkCheckOptions = {},
  ): Promise<NetworkCheckHostResult> {
    const blank: NetworkCheckHostResult = {
      ...target,
      outcome: NetworkCheckOutcome.Failed,
      via: null,
      latencyMs: null,
      addresses: [],
      issuer: null,
      error: null,
    };

    try {
      let proxy: URL | null = null;

      if (target.usesProxy) {
        try {
          proxy = (options.getProxyFor || OutboundProxyAgents.getProxyFor)(
            new URL(
              `${target.isTls ? "https" : "http"}://${toUrlHost(target.host)}:${target.port}`,
            ),
            target,
          );
        } catch (err) {
          // A proxy setting that is not usable fails every request it would carry.
          return {
            ...blank,
            outcome: NetworkCheckOutcome.ProxyFailed,
            error: err instanceof Error ? err.message : getErrorCode(err),
          };
        }
      }

      if (proxy) {
        if (!target.isTls) {
          return {
            ...blank,
            outcome: NetworkCheckOutcome.NotChecked,
            via: describeProxy(proxy),
          };
        }

        return await NetworkCheck.checkThroughProxy(target, proxy, options);
      }

      return await NetworkCheck.checkDirectly(target, options);
    } catch (err) {
      return { ...blank, error: getErrorCode(err) };
    }
  }

  private static async checkDirectly(
    target: NetworkCheckTarget,
    options: NetworkCheckOptions,
  ): Promise<NetworkCheckHostResult> {
    const timeoutMs: number =
      options.stepTimeoutMs ?? NETWORK_CHECK_STEP_TIMEOUT_MS;
    const now: () => number =
      options.now ||
      ((): number => {
        return Date.now();
      });
    const result: NetworkCheckHostResult = {
      ...target,
      outcome: NetworkCheckOutcome.Failed,
      via: null,
      latencyMs: null,
      addresses: [],
      issuer: null,
      error: null,
    };

    // 1. The name: an address is its own.
    let addresses: Array<NetworkCheckAddress>;

    if (net.isIP(target.host)) {
      addresses = [{ address: target.host, family: net.isIP(target.host) }];
    } else {
      try {
        addresses = await withTimeout(
          (options.lookup || lookupWithNode)(target.host),
          timeoutMs,
          "ETIMEOUT",
        );
      } catch (err) {
        const code: string = getErrorCode(err);

        return {
          ...result,
          outcome:
            NetworkCheckUtil.getOutcomeOfError(code) ===
            NetworkCheckOutcome.DnsFailed
              ? NetworkCheckOutcome.DnsFailed
              : NetworkCheckOutcome.Failed,
          error: code,
        };
      }

      if (addresses.length === 0) {
        return {
          ...result,
          outcome: NetworkCheckOutcome.DnsFailed,
          error: "ENOTFOUND",
        };
      }
    }

    result.addresses = addresses
      .map((each: NetworkCheckAddress): string => {
        return each.address;
      })
      .slice(0, 10);

    // 2. The connection.
    const startedAt: number = now();
    let socket: net.Socket;

    try {
      socket = await NetworkCheck.connect({
        host: target.host,
        port: target.port,
        addresses: addresses,
        timeoutMs: timeoutMs,
      });
    } catch (err) {
      const code: string = getErrorCode(err);

      return {
        ...result,
        outcome: NetworkCheck.getConnectOutcome(code),
        error: code,
      };
    }

    if (!target.isTls) {
      socket.destroy();

      return {
        ...result,
        outcome: NetworkCheckOutcome.Reachable,
        latencyMs: Math.max(0, now() - startedAt),
      };
    }

    // 3. The handshake.
    return {
      ...result,
      ...(await NetworkCheck.shakeHands({
        target: target,
        socket: socket,
        timeoutMs: timeoutMs,
        ca: options.getCa?.(target),
        startedAt: startedAt,
        now: now,
      })),
    };
  }

  private static async checkThroughProxy(
    target: NetworkCheckTarget,
    proxy: URL,
    options: NetworkCheckOptions,
  ): Promise<NetworkCheckHostResult> {
    const timeoutMs: number =
      options.stepTimeoutMs ?? NETWORK_CHECK_STEP_TIMEOUT_MS;
    const now: () => number =
      options.now ||
      ((): number => {
        return Date.now();
      });
    const via: string = describeProxy(proxy);
    const result: NetworkCheckHostResult = {
      ...target,
      outcome: NetworkCheckOutcome.ProxyFailed,
      via: via,
      latencyMs: null,
      addresses: [],
      issuer: null,
      error: null,
    };
    const proxyHost: string = proxy.hostname.replace(/^\[|\]$/g, "");
    const proxyPort: number = Number(
      proxy.port || (proxy.protocol === "https:" ? 443 : 80),
    );
    const startedAt: number = now();
    let socket: net.Socket;

    // 1. The proxy: its name, a connection to it, and TLS to an https:// one.
    try {
      const addresses: Array<NetworkCheckAddress> = net.isIP(proxyHost)
        ? [{ address: proxyHost, family: net.isIP(proxyHost) }]
        : await withTimeout(
            (options.lookup || lookupWithNode)(proxyHost),
            timeoutMs,
            "ETIMEOUT",
          );

      if (addresses.length === 0) {
        throw stepError("ENOTFOUND");
      }

      socket = await NetworkCheck.connect({
        host: proxyHost,
        port: proxyPort,
        addresses: addresses,
        timeoutMs: timeoutMs,
      });

      if (proxy.protocol === "https:") {
        socket = await NetworkCheck.secure({
          socket: socket,
          servername: proxyHost,
          rejectUnauthorized: true,
          timeoutMs: timeoutMs,
        });
      }
    } catch (err) {
      return { ...result, error: getErrorCode(err) };
    }

    // 2. The tunnel.
    try {
      await NetworkCheck.openTunnel({
        socket: socket,
        destination: `${toUrlHost(target.host)}:${target.port}`,
        credentials: OutboundProxyAgents.getProxyCredentials(proxy),
        timeoutMs: timeoutMs,
      });
    } catch (err) {
      socket.destroy();

      return {
        ...result,
        error:
          err instanceof Error && !("code" in err)
            ? err.message
            : getErrorCode(err),
      };
    }

    // 3. The handshake with the host, inside it.
    return {
      ...result,
      ...(await NetworkCheck.shakeHands({
        target: target,
        socket: socket,
        timeoutMs: timeoutMs,
        ca: options.getCa?.(target),
        startedAt: startedAt,
        now: now,
      })),
    };
  }

  // A refused, dropped or unroutable connection, by its code.
  private static getConnectOutcome(code: string): NetworkCheckOutcome {
    const outcome: NetworkCheckOutcome =
      NetworkCheckUtil.getOutcomeOfError(code);

    return outcome === NetworkCheckOutcome.Refused ||
      outcome === NetworkCheckOutcome.TimedOut ||
      outcome === NetworkCheckOutcome.NoRoute
      ? outcome
      : NetworkCheckOutcome.Failed;
  }

  /*
   * A TCP connection to `host` at the addresses it resolved to, each family
   * tried as Node's own requests try them (autoSelectFamily).
   */
  private static connect(data: {
    host: string;
    port: number;
    addresses: Array<NetworkCheckAddress>;
    timeoutMs: number;
  }): Promise<net.Socket> {
    return new Promise<net.Socket>(
      (
        resolve: (socket: net.Socket) => void,
        reject: (error: unknown) => void,
      ) => {
        const first: NetworkCheckAddress = data.addresses[0]!;
        const socket: net.Socket = net.connect({
          host: data.host,
          port: data.port,
          autoSelectFamily: true,
          lookup: (
            _hostname: string,
            lookupOptions: dns.LookupOptions,
            callback: (
              error: NodeJS.ErrnoException | null,
              address: string | Array<dns.LookupAddress>,
              family?: number,
            ) => void,
          ): void => {
            if (lookupOptions.all) {
              callback(null, data.addresses);
              return;
            }

            callback(null, first.address, first.family);
          },
        });
        const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
          socket.destroy();
          reject(stepError("ETIMEDOUT"));
        }, data.timeoutMs);

        socket.once("connect", (): void => {
          clearTimeout(timer);
          socket.removeAllListeners("error");
          // A late error after this one is the next step's to hear.
          socket.on("error", (): void => {});
          resolve(socket);
        });

        socket.once("error", (error: Error): void => {
          clearTimeout(timer);
          socket.destroy();
          reject(error);
        });
      },
    );
  }

  // TLS on a connection: to an https:// proxy, which must be trusted.
  private static secure(data: {
    socket: net.Socket;
    servername: string;
    rejectUnauthorized: boolean;
    timeoutMs: number;
  }): Promise<tls.TLSSocket> {
    return new Promise<tls.TLSSocket>(
      (
        resolve: (socket: tls.TLSSocket) => void,
        reject: (error: unknown) => void,
      ) => {
        const secured: tls.TLSSocket = tls.connect({
          socket: data.socket,
          rejectUnauthorized: data.rejectUnauthorized,
          ...(net.isIP(data.servername) ? {} : { servername: data.servername }),
        });
        const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
          secured.destroy();
          reject(stepError("ETIMEDOUT"));
        }, data.timeoutMs);

        secured.once("secureConnect", (): void => {
          clearTimeout(timer);
          secured.removeAllListeners("error");
          secured.on("error", (): void => {});
          resolve(secured);
        });

        secured.once("error", (error: Error): void => {
          clearTimeout(timer);
          secured.destroy();
          reject(error);
        });
      },
    );
  }

  /*
   * Asks the proxy for a tunnel to `destination` ("host:port"). Resolves
   * once it answers 2xx; rejects with what it answered otherwise
   * ("HTTP/1.1 403 Forbidden"), or why it said nothing.
   */
  private static openTunnel(data: {
    socket: net.Socket;
    destination: string;
    credentials: string | null;
    timeoutMs: number;
  }): Promise<void> {
    return new Promise<void>(
      (resolve: () => void, reject: (error: unknown) => void) => {
        let answer: Buffer = Buffer.alloc(0);
        let isDone: boolean = false;

        const finish: (error: unknown | null) => void = (
          error: unknown | null,
        ): void => {
          if (isDone) {
            return;
          }

          isDone = true;
          clearTimeout(timer);
          data.socket.removeListener("data", onData);
          data.socket.removeListener("error", onError);
          data.socket.removeListener("close", onClose);

          if (error) {
            reject(error);
            return;
          }

          resolve();
        };

        const onData: (chunk: Buffer) => void = (chunk: Buffer): void => {
          answer = Buffer.concat([answer, chunk]);

          const end: number = answer.indexOf("\r\n\r\n");

          if (end < 0) {
            if (answer.length > MAX_PROXY_ANSWER_BYTES) {
              finish(stepError("ERR_PROXY_ANSWER_TOO_LONG"));
            }

            return;
          }

          const statusLine: string = answer
            .subarray(0, end)
            .toString("latin1")
            .split("\r\n")[0]!
            .trim();
          const status: string | undefined = STATUS_LINE.exec(statusLine)?.[1];

          if (status && status.startsWith("2")) {
            finish(null);
            return;
          }

          // What the proxy answered, as it said it: an Error with no code.
          finish(new Error(statusLine.slice(0, 200) || "ERR_PROXY_TUNNEL"));
        };

        const onError: (error: Error) => void = (error: Error): void => {
          finish(error);
        };

        const onClose: () => void = (): void => {
          finish(stepError("ECONNRESET"));
        };

        const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
          finish(stepError("ETIMEDOUT"));
        }, data.timeoutMs);

        data.socket.on("data", onData);
        data.socket.on("error", onError);
        data.socket.on("close", onClose);
        data.socket.write(
          `CONNECT ${data.destination} HTTP/1.1\r\nHost: ${data.destination}\r\n${
            data.credentials
              ? `Proxy-Authorization: Basic ${Buffer.from(data.credentials, "utf8").toString("base64")}\r\n`
              : ""
          }\r\n`,
        );
      },
    );
  }

  /*
   * The TLS handshake with a host, on its connection: reachable when its
   * certificate is one Node trusts, for its name; TLS failed, with the
   * certificate's issuer, when it is not; the handshake's own error when
   * there was none. The connection is closed either way.
   */
  private static shakeHands(data: {
    target: NetworkCheckTarget;
    socket: net.Socket;
    timeoutMs: number;
    ca: string | Buffer | undefined;
    startedAt: number;
    now: () => number;
  }): Promise<
    Pick<NetworkCheckHostResult, "outcome" | "latencyMs" | "issuer" | "error">
  > {
    return new Promise<
      Pick<NetworkCheckHostResult, "outcome" | "latencyMs" | "issuer" | "error">
    >(
      (
        resolve: (
          value: Pick<
            NetworkCheckHostResult,
            "outcome" | "latencyMs" | "issuer" | "error"
          >,
        ) => void,
      ) => {
        let isDone: boolean = false;
        const secured: tls.TLSSocket = tls.connect({
          socket: data.socket,
          /*
           * The name the certificate is checked for: the host's, through a
           * proxy's tunnel too, whose connection is to the proxy.
           */
          host: data.target.host,
          // Read, not refused: whether Node trusts it is what is reported.
          rejectUnauthorized: false,
          ...(net.isIP(data.target.host)
            ? {}
            : { servername: data.target.host }),
          ...(data.ca ? { ca: data.ca } : {}),
        });

        const finish: (
          value: Pick<
            NetworkCheckHostResult,
            "outcome" | "latencyMs" | "issuer" | "error"
          >,
        ) => void = (
          value: Pick<
            NetworkCheckHostResult,
            "outcome" | "latencyMs" | "issuer" | "error"
          >,
        ): void => {
          if (isDone) {
            return;
          }

          isDone = true;
          clearTimeout(timer);
          secured.destroy();
          data.socket.destroy();
          resolve(value);
        };

        const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
          finish({
            outcome: NetworkCheckOutcome.TlsFailed,
            latencyMs: null,
            issuer: null,
            error: "ETIMEDOUT",
          });
        }, data.timeoutMs);

        secured.once("secureConnect", (): void => {
          let certificate: tls.PeerCertificate | null = null;

          try {
            certificate = secured.getPeerCertificate();
          } catch {
            certificate = null;
          }

          const issuer: string | null = describeIssuer(certificate);

          /*
           * Node checked the chain against what it trusts, and the name
           * (checkServerIdentity): `authorized`, or why not.
           */
          if (secured.authorized) {
            finish({
              outcome: NetworkCheckOutcome.Reachable,
              latencyMs: Math.max(0, data.now() - data.startedAt),
              issuer: issuer,
              error: null,
            });
            return;
          }

          const problem: unknown = secured.authorizationError;

          finish({
            outcome: NetworkCheckOutcome.TlsFailed,
            latencyMs: null,
            issuer: issuer,
            error:
              typeof problem === "string" && problem
                ? problem
                : getErrorCode(problem),
          });
        });

        secured.once("error", (error: Error): void => {
          finish({
            outcome: NetworkCheckOutcome.TlsFailed,
            latencyMs: null,
            issuer: null,
            error: getErrorCode(error),
          });
        });
      },
    );
  }
}
