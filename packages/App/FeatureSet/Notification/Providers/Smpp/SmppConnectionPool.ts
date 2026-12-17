import crypto from "crypto";
import net from "net";
import tls from "tls";
import { SmppBindMode } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import DataSourceEgressGuard from "Common/Server/Utils/DataSource/EgressGuard";
import GracefulShutdown, {
  ShutdownPriority,
} from "Common/Server/Utils/GracefulShutdown";
import SSRFProtection, {
  ValidatedWebhookTarget,
} from "Common/Server/Utils/SSRFProtection";
import ProviderHttpClient from "../../Utils/ProviderHttpClient";
import {
  decodeBindResp,
  decodeDeliverSm,
  decodeSubmitSmResp,
  describeSmppStatus,
  encodeBindPdu,
  encodeDeliverSmResp,
  encodeEnquireLink,
  encodeEnquireLinkResp,
  encodeGenericNack,
  encodeSubmitSmPdu,
  encodeUnbind,
  encodeUnbindResp,
  extractFramesFromBuffer,
  isRetryableSmppStatus,
  SmppCommandId,
  SmppCommandStatus,
  SmppDeliverSm,
  SmppRawPdu,
  SmppSubmitSmParams,
} from "./SmppPdu";

export interface SmppSessionConfig {
  host: string;
  port: number;
  useTls: boolean;
  systemId: string;
  password: string;
  systemType?: string | undefined;
  bindMode: SmppBindMode;
  enquireLinkIntervalMs?: number | undefined;
  responseTimeoutMs?: number | undefined;
  customCaPem?: string | undefined;
  rejectUnauthorized?: boolean | undefined;
  onDeliverSm?:
    | ((deliverSm: SmppDeliverSm) => Promise<void> | void)
    | undefined;
}

interface PendingRequest {
  expectedCommandId: number;
  resolve: (pdu: SmppRawPdu) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

const DEFAULT_ENQUIRE_LINK_INTERVAL_MS: number = 30_000;
const DEFAULT_RESPONSE_TIMEOUT_MS: number = 15_000;
const UNBIND_TIMEOUT_MS: number = 2_000;
const MAX_SUBMIT_ATTEMPTS: number = 3;
const MAX_POOLED_SESSIONS: number = 50;

function sleep(ms: number): Promise<void> {
  return new Promise((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

export class SmppSession {
  public readonly config: SmppSessionConfig;
  private socket: net.Socket | tls.TLSSocket | null = null;
  private recvBuffer: Buffer = Buffer.alloc(0);
  private sequenceCounter: number = 0;
  private pending: Map<number, PendingRequest> = new Map();
  private enquireTimer: ReturnType<typeof setInterval> | null = null;
  private isBound: boolean = false;
  private isClosed: boolean = false;
  private connectPromise: Promise<void> | null = null;
  private onCloseCallback?: (() => void) | undefined;
  public lastUsedAt: number = Date.now();

  public constructor(config: SmppSessionConfig, onClose?: () => void) {
    this.config = config;
    this.onCloseCallback = onClose;
  }

  public isAlive(): boolean {
    return (
      !this.isClosed &&
      this.isBound &&
      this.socket !== null &&
      !this.socket.destroyed
    );
  }

  private nextSequence(): number {
    this.sequenceCounter = (this.sequenceCounter % 0x7ffffffe) + 1;
    return this.sequenceCounter;
  }

  public async connectAndBind(): Promise<void> {
    if (this.isAlive()) {
      return;
    }

    if (this.connectPromise) {
      return await this.connectPromise;
    }

    this.connectPromise = this.doConnectAndBind().finally(() => {
      this.connectPromise = null;
    });

    return await this.connectPromise;
  }

  private async doConnectAndBind(): Promise<void> {
    this.isClosed = false;
    this.isBound = false;
    this.recvBuffer = Buffer.alloc(0);

    const timeoutMs: number =
      this.config.responseTimeoutMs ?? DEFAULT_RESPONSE_TIMEOUT_MS;

    const socket: net.Socket | tls.TLSSocket = await this.openSocket(timeoutMs);
    this.socket = socket;

    socket.on("data", (chunk: Buffer) => {
      this.handleIncomingData(chunk);
    });

    socket.on("error", (err: Error) => {
      this.handleTransportFailure(err);
    });

    socket.on("close", () => {
      this.handleTransportFailure(new Error("SMPP TCP connection closed."));
    });

    const bindCommandId:
      | SmppCommandId.BindTransceiver
      | SmppCommandId.BindTransmitter =
      this.config.bindMode === "transmitter"
        ? SmppCommandId.BindTransmitter
        : SmppCommandId.BindTransceiver;

    const expectedRespId: number =
      bindCommandId === SmppCommandId.BindTransmitter
        ? SmppCommandId.BindTransmitterResp
        : SmppCommandId.BindTransceiverResp;

    const seq: number = this.nextSequence();
    const bindPdu: Buffer = encodeBindPdu({
      commandId: bindCommandId,
      sequenceNumber: seq,
      systemId: this.config.systemId,
      password: this.config.password,
      systemType: this.config.systemType,
    });

    try {
      const resp: SmppRawPdu = await this.sendAndAwait(
        seq,
        expectedRespId,
        bindPdu,
        timeoutMs,
      );

      if (resp.commandStatus !== SmppCommandStatus.ESME_ROK) {
        const statusDesc: string = describeSmppStatus(resp.commandStatus);
        throw new BadDataException(
          `SMPP bind failed: ${statusDesc}.`,
        ).asUserError();
      }

      decodeBindResp(resp.body);
      this.isBound = true;
      this.lastUsedAt = Date.now();
      this.startEnquireLinkLoop();
    } catch (err: unknown) {
      this.destroySocket(err instanceof Error ? err : new Error(String(err)));
      throw err;
    }
  }

  private async openSocket(
    timeoutMs: number,
  ): Promise<net.Socket | tls.TLSSocket> {
    let validatedTarget: ValidatedWebhookTarget;

    try {
      validatedTarget = await SSRFProtection.validateAndResolveWebhookTarget(
        SSRFProtection.formatTcpTargetUrl(this.config.host, this.config.port),
        {
          allowPrivateNetworkTargets: true,
          allowedProtocols: ["tcp"],
          targetLabel: "SMPP server",
        },
      );
    } catch (err: unknown) {
      if (err instanceof BadDataException) {
        throw err.asUserError();
      }
      throw err;
    }

    const pinnedLookup: ReturnType<
      typeof DataSourceEgressGuard.createPinnedLookup
    > = DataSourceEgressGuard.createPinnedLookup(validatedTarget.addresses);
    const canonicalHost: string = validatedTarget.url.hostname.replace(
      /^\[|\]$/g,
      "",
    );

    return await new Promise(
      (
        resolve: (sock: net.Socket | tls.TLSSocket) => void,
        reject: (err: Error) => void,
      ) => {
        let settled: boolean = false;
        const secrets: Array<string> = [this.config.password].filter(Boolean);

        const fail: (rawErr: unknown) => void = (rawErr: unknown): void => {
          if (settled) {
            return;
          }
          settled = true;
          clearTimeout(connectTimer);
          const msg: string =
            rawErr instanceof Error ? rawErr.message : String(rawErr);
          const scrubbed: string = ProviderHttpClient.scrub(msg, secrets);
          reject(
            new BadDataException(
              `SMPP connection to ${this.config.host}:${this.config.port} failed (${scrubbed}).`,
            ).asUserError(),
          );
        };

        let sock: net.Socket | tls.TLSSocket;

        if (this.config.useTls) {
          const tlsOptions: tls.ConnectionOptions = {
            host: canonicalHost,
            port: this.config.port,
            lookup: pinnedLookup as never,
            autoSelectFamily: true,
            rejectUnauthorized: this.config.rejectUnauthorized !== false,
          };

          if (net.isIP(canonicalHost) === 0) {
            tlsOptions.servername = canonicalHost;
          }

          if (this.config.customCaPem) {
            tlsOptions.ca = this.config.customCaPem;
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
          sock = net.connect(
            {
              host: canonicalHost,
              port: this.config.port,
              lookup: pinnedLookup as never,
              autoSelectFamily: true,
            },
            () => {
              if (settled) {
                return;
              }
              settled = true;
              clearTimeout(connectTimer);
              resolve(sock);
            },
          );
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

  private startEnquireLinkLoop(): void {
    this.stopEnquireLinkLoop();
    const intervalMs: number = Math.max(
      1_000,
      this.config.enquireLinkIntervalMs ?? DEFAULT_ENQUIRE_LINK_INTERVAL_MS,
    );

    this.enquireTimer = setInterval(() => {
      if (!this.isAlive()) {
        this.stopEnquireLinkLoop();
        return;
      }

      void this.sendEnquireLink().catch(() => {
        this.destroySocket(new Error("SMPP enquire_link keepalive failed."));
      });
    }, intervalMs);
    this.enquireTimer.unref?.();
  }

  private stopEnquireLinkLoop(): void {
    if (this.enquireTimer) {
      clearInterval(this.enquireTimer);
      this.enquireTimer = null;
    }
  }

  public async sendEnquireLink(): Promise<void> {
    if (!this.isAlive()) {
      throw new Error("SMPP session is not bound.");
    }

    const seq: number = this.nextSequence();
    const timeoutMs: number =
      this.config.responseTimeoutMs ?? DEFAULT_RESPONSE_TIMEOUT_MS;
    const pdu: Buffer = encodeEnquireLink(seq);
    await this.sendAndAwait(seq, SmppCommandId.EnquireLinkResp, pdu, timeoutMs);
  }

  public async submitSm(
    params: Omit<SmppSubmitSmParams, "sequenceNumber">,
  ): Promise<{ messageId: string }> {
    const timeoutMs: number =
      this.config.responseTimeoutMs ?? DEFAULT_RESPONSE_TIMEOUT_MS;

    let lastError: Error | null = null;

    for (let attempt: number = 1; attempt <= MAX_SUBMIT_ATTEMPTS; attempt++) {
      if (!this.isAlive()) {
        await this.connectAndBind();
      }

      const seq: number = this.nextSequence();
      const pdu: Buffer = encodeSubmitSmPdu({
        ...params,
        sequenceNumber: seq,
      });

      const resp: SmppRawPdu = await this.sendAndAwait(
        seq,
        SmppCommandId.SubmitSmResp,
        pdu,
        timeoutMs,
      );

      this.lastUsedAt = Date.now();

      if (resp.commandStatus === SmppCommandStatus.ESME_ROK) {
        return decodeSubmitSmResp(resp.body);
      }

      const statusDesc: string = describeSmppStatus(resp.commandStatus);
      lastError = new BadDataException(
        `SMPP submit_sm rejected: ${statusDesc}.`,
      ).asUserError();

      if (
        isRetryableSmppStatus(resp.commandStatus) &&
        attempt < MAX_SUBMIT_ATTEMPTS
      ) {
        await sleep(Math.min(200 * Math.pow(2, attempt - 1), 2_000));
        continue;
      }

      throw lastError;
    }

    throw (
      lastError || new BadDataException("SMPP submit_sm failed.").asUserError()
    );
  }

  private sendAndAwait(
    sequenceNumber: number,
    expectedCommandId: number,
    pdu: Buffer,
    timeoutMs: number,
  ): Promise<SmppRawPdu> {
    return new Promise(
      (resolve: (pdu: SmppRawPdu) => void, reject: (err: Error) => void) => {
        if (!this.socket || this.socket.destroyed) {
          reject(
            new BadDataException("SMPP socket is not connected.").asUserError(),
          );
          return;
        }

        const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
          this.pending.delete(sequenceNumber);
          reject(
            new BadDataException(
              `SMPP request timed out after ${timeoutMs}ms (seq ${sequenceNumber}).`,
            ).asUserError(),
          );
        }, timeoutMs);
        timer.unref?.();

        this.pending.set(sequenceNumber, {
          expectedCommandId,
          resolve,
          reject,
          timer,
        });

        this.socket.write(pdu, (writeErr?: Error | null) => {
          if (writeErr) {
            const entry: PendingRequest | undefined =
              this.pending.get(sequenceNumber);
            if (entry) {
              clearTimeout(entry.timer);
              this.pending.delete(sequenceNumber);
            }
            reject(
              new BadDataException(
                `OneUptime could not write to its connection to the SMPP server (${writeErr.message}). Check that the SMPP server is reachable and accepts connections.`,
              ).asUserError(),
            );
          }
        });
      },
    );
  }

  private handleIncomingData(chunk: Buffer): void {
    this.recvBuffer =
      this.recvBuffer.length === 0
        ? chunk
        : Buffer.concat([this.recvBuffer, chunk]);

    let extracted: { frames: Array<SmppRawPdu>; remainder: Buffer };

    try {
      extracted = extractFramesFromBuffer(this.recvBuffer);
    } catch (err: unknown) {
      this.destroySocket(err instanceof Error ? err : new Error(String(err)));
      return;
    }

    this.recvBuffer = extracted.remainder;

    for (const frame of extracted.frames) {
      this.dispatchFrame(frame);
    }
  }

  private dispatchFrame(frame: SmppRawPdu): void {
    const commandId: number = frame.commandId;

    // Server-initiated requests
    if (commandId === SmppCommandId.EnquireLink) {
      this.writeRaw(encodeEnquireLinkResp(frame.sequenceNumber));
      return;
    }

    if (commandId === SmppCommandId.DeliverSm) {
      // Immediately ACK deliver_sm per SMPP v3.4 so the SMSC does not redeliver.
      this.writeRaw(
        encodeDeliverSmResp(frame.sequenceNumber, SmppCommandStatus.ESME_ROK),
      );

      if (this.config.onDeliverSm) {
        try {
          const decoded: SmppDeliverSm = decodeDeliverSm(frame.body);
          void Promise.resolve(this.config.onDeliverSm(decoded)).catch(() => {
            // Delivery receipt processing errors are logged by the handler.
          });
        } catch {
          // Malformed deliver_sm body; already ACKed or ignored.
        }
      }
      return;
    }

    if (commandId === SmppCommandId.Unbind) {
      this.writeRaw(encodeUnbindResp(frame.sequenceNumber));
      this.destroySocket(new Error("SMPP peer sent unbind."));
      return;
    }

    // Response PDUs (bit 31 set)
    const pending: PendingRequest | undefined = this.pending.get(
      frame.sequenceNumber,
    );

    if (pending) {
      clearTimeout(pending.timer);
      this.pending.delete(frame.sequenceNumber);

      if (
        commandId === SmppCommandId.GenericNack ||
        commandId === pending.expectedCommandId
      ) {
        pending.resolve(frame);
      } else {
        pending.reject(
          new BadDataException(
            `SMPP unexpected response command_id 0x${(commandId >>> 0).toString(16)}.`,
          ).asUserError(),
        );
      }
      return;
    }

    // Unknown server-initiated command: respond with generic_nack.
    if ((commandId & 0x80000000) === 0) {
      this.writeRaw(
        encodeGenericNack(
          frame.sequenceNumber,
          SmppCommandStatus.ESME_RINVCMDID,
        ),
      );
    }
  }

  private writeRaw(buf: Buffer): void {
    if (this.socket && !this.socket.destroyed) {
      this.socket.write(buf);
    }
  }

  private handleTransportFailure(err: Error): void {
    if (this.isClosed) {
      return;
    }

    this.destroySocket(err);
  }

  private destroySocket(reason: Error): void {
    if (this.isClosed) {
      return;
    }

    this.isClosed = true;
    this.isBound = false;
    this.stopEnquireLinkLoop();

    for (const [, entry] of this.pending) {
      clearTimeout(entry.timer);
      entry.reject(reason);
    }
    this.pending.clear();

    if (this.socket) {
      this.socket.removeAllListeners();
      this.socket.destroy();
      this.socket = null;
    }

    if (this.onCloseCallback) {
      const cb: () => void = this.onCloseCallback;
      this.onCloseCallback = undefined;
      cb();
    }
  }

  public async close(): Promise<void> {
    if (this.isClosed) {
      return;
    }

    this.stopEnquireLinkLoop();

    if (this.isBound && this.socket && !this.socket.destroyed) {
      try {
        const seq: number = this.nextSequence();
        await this.sendAndAwait(
          seq,
          SmppCommandId.UnbindResp,
          encodeUnbind(seq),
          UNBIND_TIMEOUT_MS,
        );
      } catch {
        // Best-effort unbind on shutdown.
      }
    }

    this.destroySocket(new Error("SMPP session closed."));
  }
}

export default class SmppConnectionPool {
  private static sessions: Map<string, SmppSession> = new Map();
  private static shutdownHookRegistered: boolean = false;

  private static ensureShutdownHookRegistered(): void {
    if (SmppConnectionPool.shutdownHookRegistered) {
      return;
    }

    SmppConnectionPool.shutdownHookRegistered = true;
    GracefulShutdown.registerHandler(
      "SmppConnectionPool",
      ShutdownPriority.DataStores,
      async (): Promise<void> => {
        await SmppConnectionPool.closeAll();
      },
    );
  }

  private static buildPoolKey(config: SmppSessionConfig): string {
    const hash: crypto.Hash = crypto.createHash("sha256");
    hash.update(
      JSON.stringify({
        host: config.host,
        port: config.port,
        useTls: config.useTls,
        systemId: config.systemId,
        passwordHash: crypto
          .createHash("sha256")
          .update(config.password)
          .digest("hex"),
        systemType: config.systemType || "",
        bindMode: config.bindMode,
        customCaPem: config.customCaPem || "",
        rejectUnauthorized: config.rejectUnauthorized !== false,
      }),
    );
    return hash.digest("hex");
  }

  public static async acquire(config: SmppSessionConfig): Promise<SmppSession> {
    SmppConnectionPool.ensureShutdownHookRegistered();
    const key: string = SmppConnectionPool.buildPoolKey(config);
    const existing: SmppSession | undefined =
      SmppConnectionPool.sessions.get(key);

    if (existing && existing.isAlive()) {
      existing.lastUsedAt = Date.now();
      return existing;
    }

    if (existing) {
      SmppConnectionPool.sessions.delete(key);
      await existing.close();
    }

    // Evict oldest session if pool reaches capacity.
    if (SmppConnectionPool.sessions.size >= MAX_POOLED_SESSIONS) {
      let oldestKey: string | null = null;
      let oldestTime: number = Infinity;

      for (const [k, s] of SmppConnectionPool.sessions.entries()) {
        if (s.lastUsedAt < oldestTime) {
          oldestTime = s.lastUsedAt;
          oldestKey = k;
        }
      }

      if (oldestKey) {
        const evicted: SmppSession | undefined =
          SmppConnectionPool.sessions.get(oldestKey);
        SmppConnectionPool.sessions.delete(oldestKey);
        await evicted?.close();
      }
    }

    const session: SmppSession = new SmppSession(config, () => {
      if (SmppConnectionPool.sessions.get(key) === session) {
        SmppConnectionPool.sessions.delete(key);
      }
    });

    SmppConnectionPool.sessions.set(key, session);

    try {
      await session.connectAndBind();
      return session;
    } catch (err: unknown) {
      if (SmppConnectionPool.sessions.get(key) === session) {
        SmppConnectionPool.sessions.delete(key);
      }
      throw err;
    }
  }

  public static getActiveSessionCount(): number {
    return SmppConnectionPool.sessions.size;
  }

  public static async closeAll(): Promise<void> {
    const sessions: Array<SmppSession> = Array.from(
      SmppConnectionPool.sessions.values(),
    );
    SmppConnectionPool.sessions.clear();
    await Promise.all(
      sessions.map((session: SmppSession): Promise<void> => {
        return session.close();
      }),
    );
  }
}
