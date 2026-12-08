import crypto from "crypto";
import {
  openSipTransport,
  SipEndpointConfig,
  SipTransportHandle,
} from "./SipClient";
import {
  buildSipDigestAuthorization,
  parseSipDigestChallenge,
  SipDigestChallenge,
} from "./SipDigestAuth";
import { getSipHeader, serializeSipRequest, SipMessage } from "./SipMessage";

/*
 * PURE-NODE RFC 3261 SIP REGISTER CLIENT (UDP, TCP, AND TLS).
 *
 * Maintains an active SIP trunk registration binding with enterprise PBXs
 * (Wazo Platform, Asterisk / FreePBX, 3CX, Cisco CUCM, FreeSWITCH):
 *   - Supports RFC 2617 MD5 and RFC 7616 SHA-256 Digest auth (401 / 407)
 *   - Maintains stable Call-ID and monotonically incrementing CSeq
 *   - Honors server Expires / Contact;expires= and handles 423 Interval Too Brief
 *   - Refreshes proactively before expiry and retries with capped exponential backoff
 *   - Sends graceful REGISTER with Expires: 0 on shutdown
 */

export type SipRegistrationState =
  | "disabled"
  | "registering"
  | "registered"
  | "failed";

export interface SipRegistrarConfig {
  sip: SipEndpointConfig;
  authUsername?: string | undefined;
  expiresSeconds?: number | undefined;
  contactHost?: string | undefined;
  contactPort?: number | undefined;
  requestTimeoutMs?: number | undefined;
  initialBackoffMs?: number | undefined;
  maxBackoffMs?: number | undefined;
  refreshRatio?: number | undefined;
  jitterRatio?: number | undefined;
  degradedFailureThreshold?: number | undefined;
}

export interface SipRegistrationStatus {
  state: SipRegistrationState;
  lastRegisteredAt?: string | undefined;
  expiresAt?: string | undefined;
  expiresSeconds?: number | undefined;
  consecutiveFailures: number;
  degraded: boolean;
  lastError?: string | undefined;
  contactUri?: string | undefined;
}

const CONTACT_EXPIRES_PATTERN: RegExp = /;\s*expires\s*=\s*(\d+)/i;

function randomBranch(): string {
  return `z9hG4bK${crypto.randomBytes(8).toString("hex")}`;
}

function randomTag(): string {
  return crypto.randomBytes(6).toString("hex");
}

function parsePositiveInt(raw: string | undefined): number | null {
  if (!raw) {
    return null;
  }
  const n: number = parseInt(raw.trim(), 10);
  return Number.isFinite(n) && n > 0 ? n : null;
}

export function extractGrantedExpires(
  msg: SipMessage,
  fallbackSeconds: number,
): number {
  const contactHeaders: Array<string> = msg.headers["contact"] || [];
  for (const contact of contactHeaders) {
    const match: RegExpExecArray | null = CONTACT_EXPIRES_PATTERN.exec(contact);
    if (match && match[1]) {
      const parsed: number | null = parsePositiveInt(match[1]);
      if (parsed !== null) {
        return parsed;
      }
    }
  }

  const expiresHeader: number | null = parsePositiveInt(
    getSipHeader(msg, "expires"),
  );
  if (expiresHeader !== null) {
    return expiresHeader;
  }

  return fallbackSeconds;
}

export default class SipRegistrar {
  private readonly config: SipRegistrarConfig;
  private readonly domain: string;
  private readonly aorUser: string;
  private readonly authUsername: string;
  private readonly requestTimeoutMs: number;
  private readonly initialBackoffMs: number;
  private readonly maxBackoffMs: number;
  private readonly refreshRatio: number;
  private readonly jitterRatio: number;
  private readonly degradedFailureThreshold: number;

  private readonly callId: string;
  private readonly fromTag: string;
  private cseq: number = 0;
  private effectiveExpiresSeconds: number;

  private state: SipRegistrationState = "registering";
  private lastRegisteredAt: string | undefined = undefined;
  private expiresAt: string | undefined = undefined;
  private grantedExpiresSeconds: number | undefined = undefined;
  private consecutiveFailures: number = 0;
  private lastError: string | undefined = undefined;
  private contactUri: string | undefined = undefined;

  private stopped: boolean = false;
  private started: boolean = false;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private inflightAttempt: Promise<boolean> | null = null;

  public constructor(config: SipRegistrarConfig) {
    this.config = config;
    this.domain = (config.sip.domain || config.sip.pbxHost || "").trim();
    this.aorUser = (config.sip.username || config.sip.fromNumber || "oneuptime")
      .trim()
      .replace(/\s+/g, "");
    this.authUsername = (
      config.authUsername ||
      config.sip.username ||
      this.aorUser
    ).trim();
    this.effectiveExpiresSeconds = Math.max(
      1,
      Math.floor(config.expiresSeconds ?? 300),
    );
    this.requestTimeoutMs = Math.max(200, config.requestTimeoutMs ?? 5000);
    this.initialBackoffMs = Math.max(50, config.initialBackoffMs ?? 2000);
    this.maxBackoffMs = Math.max(
      this.initialBackoffMs,
      config.maxBackoffMs ?? 60000,
    );
    this.refreshRatio = Math.min(
      0.95,
      Math.max(0.1, config.refreshRatio ?? 0.8),
    );
    this.jitterRatio = Math.min(0.25, Math.max(0, config.jitterRatio ?? 0.05));
    this.degradedFailureThreshold = Math.max(
      1,
      config.degradedFailureThreshold ?? 3,
    );

    const callIdHost: string =
      config.contactHost || config.sip.localIp || this.domain || "oneuptime";
    this.callId = `${crypto.randomUUID()}@${callIdHost}`;
    this.fromTag = randomTag();
  }

  public getStatus(): SipRegistrationStatus {
    return {
      state: this.state,
      ...(this.lastRegisteredAt
        ? { lastRegisteredAt: this.lastRegisteredAt }
        : {}),
      ...(this.expiresAt ? { expiresAt: this.expiresAt } : {}),
      ...(this.grantedExpiresSeconds !== undefined
        ? { expiresSeconds: this.grantedExpiresSeconds }
        : {}),
      consecutiveFailures: this.consecutiveFailures,
      degraded:
        this.state === "failed" &&
        this.consecutiveFailures >= this.degradedFailureThreshold,
      ...(this.lastError ? { lastError: this.lastError } : {}),
      ...(this.contactUri ? { contactUri: this.contactUri } : {}),
    };
  }

  public getCallId(): string {
    return this.callId;
  }

  public getLastCSeq(): number {
    return this.cseq;
  }

  public async start(): Promise<boolean> {
    if (this.started) {
      return this.state === "registered";
    }
    this.started = true;
    this.stopped = false;
    this.state = "registering";
    return await this.registerOnce();
  }

  public async stop(): Promise<void> {
    this.stopped = true;
    this.clearTimer();

    // Wait briefly if an attempt is already in flight.
    if (this.inflightAttempt) {
      try {
        await this.inflightAttempt;
      } catch {
        // Ignore in-flight errors during shutdown.
      }
    }

    // Send graceful deregistration (Expires: 0) if we ever registered.
    if (this.started && this.lastRegisteredAt) {
      try {
        await this.performRegisterTransaction(
          0,
          Math.min(3000, this.requestTimeoutMs),
        );
      } catch {
        // Best-effort deregister on shutdown.
      }
    }
  }

  private clearTimer(): void {
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private sanitizeError(err: unknown): string {
    let msg: string = err instanceof Error ? err.message : String(err);
    const pwd: string | undefined = this.config.sip.password;
    if (pwd && pwd.length > 0) {
      msg = msg.split(pwd).join("***");
    }
    return msg;
  }

  private scheduleNext(delayMs: number): void {
    if (this.stopped) {
      return;
    }
    this.clearTimer();
    const boundedDelay: number = Math.max(25, Math.round(delayMs));
    this.timer = setTimeout(() => {
      this.timer = null;
      if (!this.stopped) {
        void this.registerOnce();
      }
    }, boundedDelay);
    this.timer.unref?.();
  }

  public async registerOnce(): Promise<boolean> {
    if (this.stopped) {
      return false;
    }

    const run: Promise<boolean> = (async (): Promise<boolean> => {
      try {
        const granted: number = await this.performRegisterTransaction(
          this.effectiveExpiresSeconds,
          this.requestTimeoutMs,
        );

        const nowMs: number = Date.now();
        this.state = "registered";
        this.consecutiveFailures = 0;
        this.lastError = undefined;
        this.grantedExpiresSeconds = granted;
        this.lastRegisteredAt = new Date(nowMs).toISOString();
        this.expiresAt = new Date(nowMs + granted * 1000).toISOString();

        const baseRefreshMs: number = granted * 1000 * this.refreshRatio;
        const jitterFactor: number =
          this.jitterRatio > 0 ? 1 - this.jitterRatio * Math.random() : 1;
        this.scheduleNext(baseRefreshMs * jitterFactor);
        return true;
      } catch (err: unknown) {
        this.consecutiveFailures += 1;
        this.state = "failed";
        this.lastError = this.sanitizeError(err);

        const backoffMs: number = Math.min(
          this.maxBackoffMs,
          this.initialBackoffMs * Math.pow(2, this.consecutiveFailures - 1),
        );
        this.scheduleNext(backoffMs);
        return false;
      } finally {
        this.inflightAttempt = null;
      }
    })();

    this.inflightAttempt = run;
    return await run;
  }

  private async performRegisterTransaction(
    expiresSeconds: number,
    timeoutMs: number,
  ): Promise<number> {
    const transport: SipTransportHandle = await openSipTransport(
      this.config.sip,
      timeoutMs,
    );

    try {
      const contactHost: string = (
        this.config.contactHost ||
        this.config.sip.localIp ||
        transport.localAddress
      ).trim();
      const contactPort: number =
        this.config.contactPort || transport.localPort;
      const transportParam: string = this.config.sip.transport.toLowerCase();
      const contactUri: string = `sip:${this.aorUser}@${contactHost}:${contactPort};transport=${transportParam}`;
      this.contactUri = contactUri;

      const requestUri: string = `sip:${this.domain}`;
      const aorUri: string = `sip:${this.aorUser}@${this.domain}`;

      let currentExpires: number = expiresSeconds;
      let authHeaderName: "Authorization" | "Proxy-Authorization" | null = null;
      let authHeaderValue: string | null = null;
      let authRetried: boolean = false;
      let intervalRetried: boolean = false;

      // Allow initial + 423 retry + 401/407 auth retry (max 4 exchanges).
      for (let attempt: number = 0; attempt < 4; attempt++) {
        this.cseq += 1;
        const currentCSeq: number = this.cseq;
        const branch: string = randomBranch();

        const headers: Array<[string, string]> = [
          [
            "Via",
            `SIP/2.0/${transport.transportName} ${contactHost}:${transport.localPort};branch=${branch};rport`,
          ],
          ["Max-Forwards", "70"],
          ["From", `<${aorUri}>;tag=${this.fromTag}`],
          ["To", `<${aorUri}>`],
          ["Call-ID", this.callId],
          ["CSeq", `${currentCSeq} REGISTER`],
          ["Contact", `<${contactUri}>`],
          ["Expires", String(currentExpires)],
          ["User-Agent", "OneUptime-SipVoiceGateway/1.0"],
        ];

        if (authHeaderName && authHeaderValue) {
          headers.push([authHeaderName, authHeaderValue]);
        }

        const reqBuf: Buffer = serializeSipRequest({
          method: "REGISTER",
          requestUri,
          headers,
        });

        const resp: SipMessage = await this.sendAndAwaitFinalResponse(
          transport,
          reqBuf,
          currentCSeq,
          timeoutMs,
        );

        const code: number = resp.statusCode || 0;

        if (code >= 200 && code < 300) {
          if (currentExpires === 0) {
            return 0;
          }
          return extractGrantedExpires(resp, currentExpires);
        }

        if (code === 423 && currentExpires > 0 && !intervalRetried) {
          intervalRetried = true;
          const minExpires: number | null = parsePositiveInt(
            getSipHeader(resp, "min-expires"),
          );
          if (minExpires === null) {
            throw new Error(
              "SIP REGISTER rejected with 423 Interval Too Brief without Min-Expires header.",
            );
          }
          currentExpires = Math.max(currentExpires, minExpires);
          this.effectiveExpiresSeconds = currentExpires;
          continue;
        }

        if ((code === 401 || code === 407) && !authRetried) {
          authRetried = true;
          const challengeRaw: string | undefined =
            code === 407
              ? getSipHeader(resp, "proxy-authenticate")
              : getSipHeader(resp, "www-authenticate");

          if (!challengeRaw) {
            throw new Error(
              `SIP REGISTER received ${code} without authentication challenge header.`,
            );
          }

          if (!this.config.sip.password) {
            throw new Error(
              `SIP REGISTER received ${code} Digest challenge, but SIP password is not configured.`,
            );
          }

          const challenge: SipDigestChallenge =
            parseSipDigestChallenge(challengeRaw);
          authHeaderName =
            code === 407 ? "Proxy-Authorization" : "Authorization";
          authHeaderValue = buildSipDigestAuthorization({
            challenge,
            username: this.authUsername,
            password: this.config.sip.password,
            method: "REGISTER",
            uri: requestUri,
          });
          continue;
        }

        throw new Error(
          `SIP REGISTER failed with ${code} ${resp.reasonPhrase || ""}`.trim(),
        );
      }

      throw new Error("SIP REGISTER exceeded maximum challenge retries.");
    } finally {
      transport.close();
    }
  }

  private sendAndAwaitFinalResponse(
    transport: SipTransportHandle,
    reqBuf: Buffer,
    expectedCSeq: number,
    timeoutMs: number,
  ): Promise<SipMessage> {
    return new Promise(
      (resolve: (msg: SipMessage) => void, reject: (err: Error) => void) => {
        let settled: boolean = false;

        const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
          if (settled) {
            return;
          }
          settled = true;
          reject(new Error(`SIP REGISTER timed out after ${timeoutMs}ms.`));
        }, timeoutMs);
        timer.unref?.();

        transport.onMessage((msg: SipMessage) => {
          if (settled || !msg.isResponse) {
            return;
          }

          const msgCallId: string | undefined = getSipHeader(msg, "call-id");
          if (msgCallId && msgCallId.trim() !== this.callId) {
            return;
          }

          const cseqRaw: string | undefined = getSipHeader(msg, "cseq");
          if (cseqRaw) {
            const parts: Array<string> = cseqRaw.trim().split(/\s+/);
            const seq: number = parseInt(parts[0] || "0", 10);
            if (seq !== expectedCSeq) {
              return;
            }
          }

          const code: number = msg.statusCode || 0;
          if (code >= 100 && code < 200) {
            // Provisional response; keep waiting for final status.
            return;
          }

          settled = true;
          clearTimeout(timer);
          resolve(msg);
        });

        transport.send(reqBuf).catch((err: Error) => {
          if (settled) {
            return;
          }
          settled = true;
          clearTimeout(timer);
          reject(err);
        });
      },
    );
  }
}
