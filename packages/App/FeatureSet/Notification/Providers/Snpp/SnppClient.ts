import net from "net";
import tls from "tls";
import BadDataException from "Common/Types/Exception/BadDataException";
import SSRFProtection, {
  ValidatedWebhookTarget,
} from "Common/Server/Utils/SSRFProtection";
import ProviderHttpClient from "../../Utils/ProviderHttpClient";

/*
 * PURE-NODE RFC 1861 SNPP (Simple Network Paging Protocol) CLIENT.
 *
 * Used by hospitals, utilities, nuclear/SCADA facilities, and emergency
 * services running on-prem paging gateways (Spok, PageGate, Amcom, HylaFAX)
 * over TCP or TLS (default port 444).
 *
 * Dialogue (RFC 1861 Level 1 & Level 2):
 *   S: 220 SNPP Gateway Ready
 *   C: LOGI <loginId> [password]      (optional)
 *   S: 250 Login Accepted
 *   C: PAGE <pagerId>
 *   S: 250 Pager ID Accepted
 *   C: MESS <single-line text>        (or DATA -> 354 -> dot-stuffed lines -> .)
 *   S: 250 Message OK
 *   C: SEND
 *   S: 250 Message Sent Successfully
 *   C: QUIT
 *   S: 221 OK, Goodbye
 */

export const DEFAULT_SNPP_PORT: number = 444;
const DEFAULT_SNPP_TIMEOUT_MS: number = 15_000;
const MAX_SNPP_ATTEMPTS: number = 2;
const MAX_SNPP_LINE_BYTES: number = 4096;
const MAX_SNPP_QUEUED_LINES: number = 64;
const RESPONSE_LINE_PATTERN: RegExp = /^(\d{3})(?:\s+(.*))?$/;
const CRLF_SPLIT_PATTERN: RegExp = /\r\n|\r|\n/;
const SINGLE_LINE_UNSAFE_PATTERN: RegExp = /[\r\n\0]+/g;

export interface SnppSendOptions {
  host: string;
  port?: number | undefined;
  useTls?: boolean | undefined;
  loginId?: string | undefined;
  password?: string | undefined;
  pagerId: string;
  message: string;
  useMultiLineData?: boolean | undefined;
  timeoutMs?: number | undefined;
  customCaPem?: string | undefined;
  rejectUnauthorized?: boolean | undefined;
}

export interface SnppSendResult {
  code: number;
  responseText: string;
  usedDataCommand: boolean;
}

export interface SnppResponse {
  code: number;
  text: string;
  rawLine: string;
}

export class SnppProtocolError extends BadDataException {
  public readonly snppCode?: number | undefined;
  public readonly isRetryable: boolean;

  public constructor(
    message: string,
    options?: {
      snppCode?: number | undefined;
      isRetryable?: boolean | undefined;
    },
  ) {
    super(message);
    this.asUserError();
    this.snppCode = options?.snppCode;
    this.isRetryable = Boolean(options?.isRetryable);
  }
}

export function sanitizeSingleLine(value: string): string {
  return (value || "").replace(SINGLE_LINE_UNSAFE_PATTERN, " ").trim();
}

export function encodeSnppDataBlock(message: string): string {
  const lines: Array<string> = (message || "")
    .replace(/\0/g, "")
    .split(CRLF_SPLIT_PATTERN);

  const stuffed: Array<string> = lines.map((line: string): string => {
    // RFC 1861 / RFC 5321 dot-stuffing: a leading period is doubled.
    return line.startsWith(".") ? `.${line}` : line;
  });

  return `${stuffed.join("\r\n")}\r\n.\r\n`;
}

export function parseSnppResponseLine(line: string): SnppResponse {
  const trimmed: string = line.replace(/\r$/, "").trim();
  const match: RegExpExecArray | null = RESPONSE_LINE_PATTERN.exec(trimmed);

  if (!match) {
    /*
     * Do not echo arbitrary raw non-SNPP banners back to callers so an
     * internal TCP endpoint cannot be fingerprinted via error messages.
     */
    throw new SnppProtocolError("SNPP: Malformed server response.", {
      isRetryable: false,
    });
  }

  return {
    code: Number(match[1]!),
    text: (match[2] || "").trim(),
    rawLine: trimmed,
  };
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

class SnppLineReader {
  private buffer: string = "";
  private queuedLines: Array<string> = [];
  private waiter: {
    resolve: (line: string) => void;
    reject: (err: Error) => void;
    timer: ReturnType<typeof setTimeout>;
  } | null = null;
  private closedError: Error | null = null;

  public constructor(socket: net.Socket | tls.TLSSocket) {
    const onClose: (err: Error) => void = (err: Error): void => {
      if (!this.closedError) {
        this.closedError = err;
      }

      if (this.waiter) {
        const w: {
          resolve: (line: string) => void;
          reject: (err: Error) => void;
          timer: ReturnType<typeof setTimeout>;
        } = this.waiter;
        this.waiter = null;
        clearTimeout(w.timer);
        w.reject(this.closedError);
      }
    };

    socket.on("data", (chunk: Buffer) => {
      if (this.closedError) {
        return;
      }

      this.buffer += chunk.toString("utf8");

      if (this.buffer.length > MAX_SNPP_LINE_BYTES) {
        const overflowErr: SnppProtocolError = new SnppProtocolError(
          "SNPP: Server response exceeded maximum line length.",
          { isRetryable: false },
        );
        socket.destroy(overflowErr);
        onClose(overflowErr);
        return;
      }

      let newlineIdx: number = this.buffer.indexOf("\n");

      while (newlineIdx !== -1) {
        const line: string = this.buffer
          .slice(0, newlineIdx)
          .replace(/\r$/, "");
        this.buffer = this.buffer.slice(newlineIdx + 1);

        if (this.waiter) {
          const w: {
            resolve: (line: string) => void;
            reject: (err: Error) => void;
            timer: ReturnType<typeof setTimeout>;
          } = this.waiter;
          this.waiter = null;
          clearTimeout(w.timer);
          w.resolve(line);
        } else {
          if (this.queuedLines.length >= MAX_SNPP_QUEUED_LINES) {
            const overflowErr: SnppProtocolError = new SnppProtocolError(
              "SNPP: Server sent too many unsolicited response lines.",
              { isRetryable: false },
            );
            socket.destroy(overflowErr);
            onClose(overflowErr);
            return;
          }
          this.queuedLines.push(line);
        }

        newlineIdx = this.buffer.indexOf("\n");
      }
    });

    socket.on("error", (err: Error) => {
      onClose(err);
    });

    socket.on("close", () => {
      onClose(new Error("SNPP connection closed unexpectedly."));
    });
  }

  public readLine(timeoutMs: number): Promise<string> {
    if (this.queuedLines.length > 0) {
      return Promise.resolve(this.queuedLines.shift()!);
    }

    if (this.closedError) {
      return Promise.reject(this.closedError);
    }

    return new Promise(
      (resolve: (line: string) => void, reject: (err: Error) => void) => {
        const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
          this.waiter = null;
          reject(
            new SnppProtocolError(
              `SNPP: Timed out after ${timeoutMs}ms waiting for server response.`,
              { isRetryable: true },
            ),
          );
        }, timeoutMs);
        timer.unref?.();

        this.waiter = { resolve, reject, timer };
      },
    );
  }
}

export default class SnppClient {
  public static async sendPage(
    options: SnppSendOptions,
  ): Promise<SnppSendResult> {
    const secrets: Array<string> = [options.password || ""].filter(Boolean);
    let lastError: Error | null = null;

    for (let attempt: number = 1; attempt <= MAX_SNPP_ATTEMPTS; attempt++) {
      try {
        return await SnppClient.sendPageOnce(options, secrets);
      } catch (err: unknown) {
        const snppErr: SnppProtocolError =
          err instanceof SnppProtocolError
            ? err
            : new SnppProtocolError(
                `SNPP: ${ProviderHttpClient.scrub(err instanceof Error ? err.message : String(err), secrets)}`,
                { isRetryable: true },
              );

        lastError = snppErr;

        if (snppErr.isRetryable && attempt < MAX_SNPP_ATTEMPTS) {
          await sleep(250 * attempt);
          continue;
        }

        throw snppErr;
      }
    }

    throw lastError || new SnppProtocolError("SNPP: Failed to deliver page.");
  }

  private static async sendPageOnce(
    options: SnppSendOptions,
    secrets: Array<string>,
  ): Promise<SnppSendResult> {
    const port: number = options.port ?? DEFAULT_SNPP_PORT;
    const timeoutMs: number = options.timeoutMs ?? DEFAULT_SNPP_TIMEOUT_MS;
    const pagerId: string = sanitizeSingleLine(options.pagerId);

    if (!pagerId) {
      throw new SnppProtocolError("SNPP: Pager ID cannot be empty.", {
        isRetryable: false,
      });
    }

    const socket: net.Socket | tls.TLSSocket = await SnppClient.openSocket(
      options,
      port,
      timeoutMs,
      secrets,
    );
    const reader: SnppLineReader = new SnppLineReader(socket);

    const writeRaw: (data: string) => Promise<void> = (
      data: string,
    ): Promise<void> => {
      return new Promise(
        (resolve: () => void, reject: (err: Error) => void) => {
          if (socket.destroyed) {
            reject(
              new SnppProtocolError("SNPP: Socket closed before write.", {
                isRetryable: true,
              }),
            );
            return;
          }
          socket.write(data, "utf8", (writeErr?: Error | null) => {
            if (writeErr) {
              reject(
                new SnppProtocolError(
                  `SNPP: Socket write failed (${ProviderHttpClient.scrub(writeErr.message, secrets)}).`,
                  { isRetryable: true },
                ),
              );
              return;
            }
            resolve();
          });
        },
      );
    };

    const readResponse: (stepName: string) => Promise<SnppResponse> = async (
      stepName: string,
    ): Promise<SnppResponse> => {
      try {
        const line: string = await reader.readLine(timeoutMs);
        return parseSnppResponseLine(line);
      } catch (err: unknown) {
        if (err instanceof SnppProtocolError) {
          throw err;
        }
        const msg: string = err instanceof Error ? err.message : String(err);
        throw new SnppProtocolError(
          `SNPP ${stepName} failed (${ProviderHttpClient.scrub(msg, secrets)}).`,
          { isRetryable: true },
        );
      }
    };

    const assertCode: (
      resp: SnppResponse,
      expectedMin: number,
      expectedMax: number,
      stepName: string,
    ) => void = (
      resp: SnppResponse,
      expectedMin: number,
      expectedMax: number,
      stepName: string,
    ): void => {
      if (resp.code >= expectedMin && resp.code <= expectedMax) {
        return;
      }

      const isTransient: boolean = resp.code >= 400 && resp.code <= 499;
      const scrubbedLine: string = ProviderHttpClient.scrub(
        resp.rawLine,
        secrets,
      );
      throw new SnppProtocolError(
        `SNPP ${stepName} rejected: ${scrubbedLine}`,
        {
          snppCode: resp.code,
          isRetryable: isTransient,
        },
      );
    };

    try {
      // 1. Server greeting (220)
      const greeting: SnppResponse = await readResponse("greeting");
      assertCode(greeting, 200, 299, "greeting");

      // 2. Optional LOGI authentication
      if (options.loginId && options.loginId.trim()) {
        const cleanLogin: string = sanitizeSingleLine(options.loginId);
        const cleanPass: string = options.password
          ? sanitizeSingleLine(options.password)
          : "";
        const logiCmd: string = cleanPass
          ? `LOGI ${cleanLogin} ${cleanPass}\r\n`
          : `LOGI ${cleanLogin}\r\n`;
        await writeRaw(logiCmd);
        const loginResp: SnppResponse = await readResponse("LOGI");
        assertCode(loginResp, 200, 299, "LOGI");
      }

      // 3. PAGE <pagerId>
      await writeRaw(`PAGE ${pagerId}\r\n`);
      const pageResp: SnppResponse = await readResponse("PAGE");
      assertCode(pageResp, 200, 299, "PAGE");

      // 4. DATA (multi-line with dot-stuffing) or MESS (single-line)
      const hasNewline: boolean =
        options.message.includes("\n") || options.message.includes("\r");
      const wantMultiLine: boolean =
        Boolean(options.useMultiLineData) || hasNewline;
      let usedDataCommand: boolean = false;

      if (wantMultiLine) {
        await writeRaw("DATA\r\n");
        const dataPrompt: SnppResponse = await readResponse("DATA");

        if (dataPrompt.code === 354) {
          const payload: string = encodeSnppDataBlock(options.message);
          await writeRaw(payload);
          const dataDone: SnppResponse = await readResponse("DATA body");
          assertCode(dataDone, 200, 299, "DATA body");
          usedDataCommand = true;
        } else if (dataPrompt.code === 500 && !options.useMultiLineData) {
          // Level-1-only SNPP server without DATA support: gracefully fall back to MESS.
          const singleLine: string = sanitizeSingleLine(options.message);
          await writeRaw(`MESS ${singleLine}\r\n`);
          const messResp: SnppResponse = await readResponse("MESS");
          assertCode(messResp, 200, 299, "MESS");
        } else {
          assertCode(dataPrompt, 354, 354, "DATA");
        }
      } else {
        const singleLine: string = sanitizeSingleLine(options.message);
        await writeRaw(`MESS ${singleLine}\r\n`);
        const messResp: SnppResponse = await readResponse("MESS");
        assertCode(messResp, 200, 299, "MESS");
      }

      // 5. SEND
      await writeRaw("SEND\r\n");
      const sendResp: SnppResponse = await readResponse("SEND");
      assertCode(sendResp, 200, 299, "SEND");

      // 6. QUIT (best-effort)
      try {
        await writeRaw("QUIT\r\n");
        await readResponse("QUIT");
      } catch {
        // Page already accepted by SEND 250; ignore QUIT close race.
      }

      return {
        code: sendResp.code,
        responseText: sendResp.text || sendResp.rawLine,
        usedDataCommand,
      };
    } finally {
      socket.removeAllListeners();
      socket.destroy();
    }
  }

  private static async openSocket(
    options: SnppSendOptions,
    port: number,
    timeoutMs: number,
    secrets: Array<string>,
  ): Promise<net.Socket | tls.TLSSocket> {
    const cleanHost: string = options.host.replace(/^\[|\]$/g, "").trim();
    const formattedHost: string = cleanHost.includes(":")
      ? `[${cleanHost}]`
      : cleanHost;
    const resolved: ValidatedWebhookTarget =
      await SSRFProtection.validateAndResolveWebhookTarget(
        `https://${formattedHost}:${port}`,
        {
          allowPrivateNetworkTargets: true,
          targetLabel: "SNPP server",
        },
      );
    const pinnedHost: string | undefined = resolved.addresses[0]?.address;
    if (!pinnedHost) {
      throw new BadDataException("SNPP server could not be resolved safely.");
    }

    return new Promise(
      (
        resolve: (sock: net.Socket | tls.TLSSocket) => void,
        reject: (err: Error) => void,
      ) => {
        let settled: boolean = false;

        const fail: (rawErr: unknown) => void = (rawErr: unknown): void => {
          if (settled) {
            return;
          }
          settled = true;
          clearTimeout(connectTimer);
          const msg: string =
            rawErr instanceof Error ? rawErr.message : String(rawErr);
          const scrubbed: string = ProviderHttpClient.scrub(msg, secrets);
          const isCertError: boolean =
            msg.toLowerCase().includes("certificate") ||
            msg.toLowerCase().includes("cert") ||
            msg.toLowerCase().includes("tls");
          reject(
            new SnppProtocolError(
              `SNPP connection to ${options.host}:${port} failed (${scrubbed}).`,
              { isRetryable: !isCertError },
            ),
          );
        };

        let sock: net.Socket | tls.TLSSocket;

        if (options.useTls) {
          const tlsOptions: tls.ConnectionOptions = {
            host: pinnedHost,
            port,
            rejectUnauthorized: options.rejectUnauthorized !== false,
          };

          if (net.isIP(cleanHost) === 0) {
            tlsOptions.servername = cleanHost;
          }

          if (options.customCaPem) {
            tlsOptions.ca = options.customCaPem;
          }

          sock = tls.connect(tlsOptions, () => {
            if (settled) {
              return;
            }
            settled = true;
            clearTimeout(connectTimer);
            resolve(sock);
          });
        } else {
          sock = net.connect({ host: pinnedHost, port }, () => {
            if (settled) {
              return;
            }
            settled = true;
            clearTimeout(connectTimer);
            resolve(sock);
          });
        }

        const connectTimer: ReturnType<typeof setTimeout> = setTimeout(() => {
          sock.destroy();
          fail(new Error(`Connection timed out after ${timeoutMs}ms`));
        }, timeoutMs);
        connectTimer.unref?.();

        sock.once("error", (err: Error) => {
          fail(err);
        });
      },
    );
  }
}
