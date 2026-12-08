import crypto from "crypto";
import http from "http";
import SipClient, {
  SipCallResult,
  SipEndpointConfig,
  SipTransportKind,
} from "./SipClient";
import SipRegistrar, { SipRegistrationStatus } from "./SipRegistrar";
import { scrubSdpCryptoKeys, SipSrtpMode } from "./SrtpContext";
import TtsEngine, { TtsBackendKind, TtsVoicesInfo } from "./TtsEngine";

/*
 * HMAC-SHA256 SECURED HTTP CONTROL SERVER FOR THE OFFLINE SIP VOICE GATEWAY.
 *
 * Routes:
 *   GET  /healthz  -> liveness/readiness probe
 *   GET  /voices   -> active offline TTS engine & installed local voices
 *   POST /test     -> SIP OPTIONS reachability check (HMAC signed)
 *   POST /call     -> initiates outbound SIP+RTP call (HMAC signed), executes
 *                     DTMF action links, and posts signed outcome callback.
 */

export interface SipVoiceGatewayServerConfig {
  port: number;
  host?: string | undefined;
  gatewaySecret?: string | undefined;
  defaultSip?: SipEndpointConfig | undefined;
  ttsEngine?: "auto" | TtsBackendKind | undefined;
  piperVoicesDir?: string | undefined;
  inboundSipEnabled?: boolean | undefined;
  inboundSipListenPort?: number | undefined;
  registrar?: SipRegistrar | undefined;
}

export interface CallDispatchBody {
  callId?: string | undefined;
  to: string;
  from?: string | undefined;
  message: string;
  language?: string | undefined;
  repeatCount?: number | undefined;
  dtmfTimeoutMs?: number | undefined;
  ringTimeoutMs?: number | undefined;
  frameIntervalMs?: number | undefined;
  sync?: boolean | undefined;
  statusCallbackUrl?: string | undefined;
  actions?: Record<string, string> | undefined;
  sip?: Partial<SipEndpointConfig> | undefined;
}

export function signGatewayBody(rawBody: string, secret: string): string {
  return (
    "sha256=" +
    crypto.createHmac("sha256", secret).update(rawBody, "utf8").digest("hex")
  );
}

export function verifyGatewaySignature(
  rawBody: string,
  signatureHeader: string | undefined,
  secret: string | undefined,
): boolean {
  if (!secret) {
    return true;
  }

  const received: string = (signatureHeader || "").trim();

  if (!received.startsWith("sha256=")) {
    return false;
  }

  const expected: string = signGatewayBody(rawBody, secret);
  const a: Buffer = Buffer.from(received, "utf8");
  const b: Buffer = Buffer.from(expected, "utf8");
  return a.length === b.length && crypto.timingSafeEqual(a, b);
}

function readRequestBody(req: http.IncomingMessage): Promise<string> {
  return new Promise(
    (resolve: (body: string) => void, reject: (err: Error) => void) => {
      const chunks: Array<Buffer> = [];
      let total: number = 0;

      req.on("data", (chunk: Buffer) => {
        total += chunk.length;
        if (total > 1024 * 1024) {
          reject(new Error("Request body exceeds 1 MB limit."));
          return;
        }
        chunks.push(chunk);
      });
      req.on("end", () => {
        resolve(Buffer.concat(chunks).toString("utf8"));
      });
      req.on("error", (err: Error) => {
        reject(err);
      });
    },
  );
}

function sendJson(
  res: http.ServerResponse,
  status: number,
  body: Record<string, unknown>,
): void {
  const payload: string = JSON.stringify(body);
  res.writeHead(status, {
    "Content-Type": "application/json",
    "Content-Length": Buffer.byteLength(payload, "utf8"),
  });
  res.end(payload);
}

export default class SipVoiceGatewayServer {
  private readonly config: SipVoiceGatewayServerConfig;
  private readonly tts: TtsEngine;
  private server: http.Server | null = null;
  private activePort: number = 0;

  public constructor(config: SipVoiceGatewayServerConfig) {
    this.config = config;
    this.tts = new TtsEngine({
      enginePreference: config.ttsEngine || "auto",
      piperVoicesDir: config.piperVoicesDir || "/voices",
    });
  }

  public getPort(): number {
    return this.activePort;
  }

  public async start(): Promise<number> {
    this.server = http.createServer(
      (req: http.IncomingMessage, res: http.ServerResponse) => {
        void this.handleRequest(req, res).catch((err: unknown) => {
          const msg: string = scrubSdpCryptoKeys(
            err instanceof Error ? err.message : String(err),
          );
          if (!res.headersSent) {
            sendJson(res, 500, { ok: false, error: msg });
          }
        });
      },
    );

    const bindHost: string = this.config.host || "0.0.0.0";

    await new Promise<void>((resolve: () => void) => {
      this.server!.listen(this.config.port, bindHost, resolve);
    });

    const addr: { port: number } = this.server.address() as { port: number };
    this.activePort = addr.port;
    return this.activePort;
  }

  public async stop(): Promise<void> {
    if (!this.server) {
      return;
    }

    const s: http.Server = this.server;
    this.server = null;

    await new Promise<void>((resolve: () => void) => {
      s.closeAllConnections?.();
      s.close(() => {
        resolve();
      });
    });
  }

  private resolveSipConfig(
    override?: Partial<SipEndpointConfig>,
  ): SipEndpointConfig {
    const base: Partial<SipEndpointConfig> = this.config.defaultSip || {};
    const pbxHost: string = override?.pbxHost || base.pbxHost || "";
    const pbxPort: number = override?.pbxPort || base.pbxPort || 5060;
    const rawTransport: string = (
      override?.transport ||
      base.transport ||
      "udp"
    ).toLowerCase();
    const transport: SipTransportKind =
      rawTransport === "tls" ? "tls" : rawTransport === "tcp" ? "tcp" : "udp";

    if (!pbxHost) {
      throw new Error("SIP PBX host is not configured.");
    }

    const rawSrtpMode: string = (
      override?.srtpMode ||
      base.srtpMode ||
      "off"
    ).toLowerCase();
    const srtpMode: SipSrtpMode =
      rawSrtpMode === "required"
        ? "required"
        : rawSrtpMode === "optional"
          ? "optional"
          : "off";

    return {
      pbxHost,
      pbxPort,
      transport,
      domain: override?.domain || base.domain || pbxHost,
      username: override?.username ?? base.username,
      password: override?.password ?? base.password,
      fromNumber: override?.fromNumber ?? base.fromNumber,
      localIp: override?.localIp ?? base.localIp,
      customCaPem: override?.customCaPem ?? base.customCaPem,
      rejectUnauthorized:
        override?.rejectUnauthorized ?? base.rejectUnauthorized,
      rtpPortMin: override?.rtpPortMin ?? base.rtpPortMin,
      rtpPortMax: override?.rtpPortMax ?? base.rtpPortMax,
      srtpMode,
    };
  }

  private async handleRequest(
    req: http.IncomingMessage,
    res: http.ServerResponse,
  ): Promise<void> {
    const method: string = (req.method || "GET").toUpperCase();
    const pathname: string = (req.url || "/").split("?")[0] || "/";

    if (method === "GET" && pathname === "/healthz") {
      const info: TtsVoicesInfo = this.tts.inspect();
      const registration: SipRegistrationStatus = this.config.registrar
        ? this.config.registrar.getStatus()
        : {
            state: "disabled",
            consecutiveFailures: 0,
            degraded: false,
          };
      const isDegraded: boolean = registration.degraded;
      sendJson(res, isDegraded ? 503 : 200, {
        ok: !isDegraded,
        ...(isDegraded ? { degraded: true } : {}),
        service: "oneuptime-sip-voice-gateway",
        ttsEngine: info.activeEngine,
        piperBinaryAvailable: info.piperBinaryAvailable,
        ...(info.warning ? { ttsWarning: info.warning } : {}),
        inboundSipEnabled: Boolean(this.config.inboundSipEnabled),
        ...(this.config.inboundSipEnabled && this.config.inboundSipListenPort
          ? { inboundSipPort: this.config.inboundSipListenPort }
          : {}),
        srtpMode: this.config.defaultSip?.srtpMode || "off",
        sipRegistration: registration,
      });
      return;
    }

    if (method === "GET" && pathname === "/voices") {
      const info: TtsVoicesInfo = this.tts.inspect();
      sendJson(res, 200, {
        ok: true,
        activeEngine: info.activeEngine,
        piperBinaryAvailable: info.piperBinaryAvailable,
        piperVoices: info.piperVoices,
        orphanedPiperVoices: info.orphanedPiperVoices,
        espeakAvailable: info.espeakAvailable,
        ...(info.warning ? { warning: info.warning } : {}),
      });
      return;
    }

    if (method !== "POST") {
      sendJson(res, 404, { ok: false, error: "Not Found" });
      return;
    }

    const rawBody: string = await readRequestBody(req);
    const sigHeader: string | undefined =
      typeof req.headers["x-oneuptime-signature"] === "string"
        ? req.headers["x-oneuptime-signature"]
        : undefined;

    if (
      !verifyGatewaySignature(rawBody, sigHeader, this.config.gatewaySecret)
    ) {
      sendJson(res, 403, { ok: false, error: "Invalid HMAC signature." });
      return;
    }

    let parsed: Record<string, unknown>;

    try {
      parsed = (JSON.parse(rawBody || "{}") || {}) as Record<string, unknown>;
    } catch {
      sendJson(res, 400, { ok: false, error: "Invalid JSON payload." });
      return;
    }

    if (pathname === "/test") {
      const sipCfg: SipEndpointConfig = this.resolveSipConfig(
        parsed["sip"] as Partial<SipEndpointConfig> | undefined,
      );
      const client: SipClient = new SipClient(sipCfg, this.tts);
      const ping: { ok: boolean; statusCode: number; reason: string } =
        await client.pingOptions();
      const registration: SipRegistrationStatus = this.config.registrar
        ? this.config.registrar.getStatus()
        : {
            state: "disabled",
            consecutiveFailures: 0,
            degraded: false,
          };
      sendJson(res, ping.ok ? 200 : 502, {
        ok: ping.ok,
        statusCode: ping.statusCode,
        message: `SIP OPTIONS ${ping.statusCode} ${ping.reason}`.trim(),
        sipRegistration: registration,
      });
      return;
    }

    if (pathname === "/call") {
      const body: CallDispatchBody = parsed as unknown as CallDispatchBody;

      if (!body.to || !body.message) {
        sendJson(res, 400, {
          ok: false,
          error: 'Both "to" and "message" are required.',
        });
        return;
      }

      const sipCfg: SipEndpointConfig = this.resolveSipConfig(body.sip);
      const callId: string = body.callId || crypto.randomUUID();
      const client: SipClient = new SipClient(sipCfg, this.tts);

      const executeCall: () => Promise<SipCallResult> =
        async (): Promise<SipCallResult> => {
          const result: SipCallResult = await client.placeCall({
            callId,
            to: body.to,
            from: body.from,
            message: body.message,
            language: body.language,
            repeatCount: body.repeatCount,
            dtmfTimeoutMs: body.dtmfTimeoutMs,
            ringTimeoutMs: body.ringTimeoutMs,
            frameIntervalMs: body.frameIntervalMs,
            onDtmf: async (digit: string): Promise<void> => {
              const actionUrl: string | undefined = body.actions?.[digit];
              if (actionUrl) {
                await this.postCallback(actionUrl, {
                  callId,
                  digit,
                });
              }
            },
          });

          if (body.statusCallbackUrl) {
            await this.postCallback(body.statusCallbackUrl, {
              callId: result.callId,
              status: result.outcome,
              statusMessage: result.statusMessage,
              sipStatusCode: result.sipStatusCode,
              dtmfDigit: result.dtmfDigit || null,
              durationSeconds: result.durationSeconds,
            });
          }

          return result;
        };

      if (body.sync) {
        const result: SipCallResult = await executeCall();
        sendJson(res, 200, {
          ok: result.outcome === "answered",
          ...result,
        });
        return;
      }

      // Async dispatch: return 202 immediately while SIP+RTP call proceeds.
      void executeCall().catch(() => {});
      sendJson(res, 202, {
        ok: true,
        callId,
        status: "calling",
      });
      return;
    }

    sendJson(res, 404, { ok: false, error: "Not Found" });
  }

  private async postCallback(
    url: string,
    payload: Record<string, unknown>,
  ): Promise<void> {
    const rawBody: string = JSON.stringify(payload);
    const headers: Record<string, string> = {
      "Content-Type": "application/json",
    };

    if (this.config.gatewaySecret) {
      headers["X-OneUptime-Signature"] = signGatewayBody(
        rawBody,
        this.config.gatewaySecret,
      );
    }

    try {
      await fetch(url, {
        method: "POST",
        headers,
        body: rawBody,
      });
    } catch {
      // Best-effort callback delivery.
    }
  }
}
