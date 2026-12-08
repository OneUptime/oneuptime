import SipVoiceGatewayServer from "./Server";
import { SipEndpointConfig, SipTransportKind } from "./SipClient";
import SipInboundServer, { SipInboundTransportMode } from "./SipInboundServer";
import SipRegistrar from "./SipRegistrar";
import { SipSrtpMode } from "./SrtpContext";
import TtsEngine, { TtsBackendKind } from "./TtsEngine";

function readBooleanEnv(name: string, fallback: boolean): boolean {
  const raw: string | undefined = process.env[name];
  if (!raw) {
    return fallback;
  }
  const normalized: string = raw.trim().toLowerCase();
  if (normalized === "true" || normalized === "1" || normalized === "yes") {
    return true;
  }
  if (normalized === "false" || normalized === "0" || normalized === "no") {
    return false;
  }
  return fallback;
}

function readNumberEnv(name: string, fallback: number): number {
  const raw: string | undefined = process.env[name];

  if (!raw) {
    return fallback;
  }

  const parsed: number = Number(raw);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
}

async function main(): Promise<void> {
  const port: number = readNumberEnv("PORT", 3500);
  const pbxHost: string = (process.env["SIP_PBX_HOST"] || "").trim();
  const pbxPort: number = readNumberEnv("SIP_PBX_PORT", 5060);
  const rawTransport: string = (
    process.env["SIP_TRANSPORT"] || "udp"
  ).toLowerCase();
  const transport: SipTransportKind =
    rawTransport === "tls" ? "tls" : rawTransport === "tcp" ? "tcp" : "udp";

  const rawTts: string = (process.env["TTS_ENGINE"] || "auto").toLowerCase();
  const ttsEngine: "auto" | TtsBackendKind =
    rawTts === "piper"
      ? "piper"
      : rawTts === "espeak-ng"
        ? "espeak-ng"
        : rawTts === "synthetic"
          ? "synthetic"
          : "auto";

  const piperVoicesDir: string = process.env["PIPER_VOICES_DIR"] || "/voices";
  const rtpPortMin: number = readNumberEnv("RTP_PORT_MIN", 10000);
  const rtpPortMax: number = readNumberEnv("RTP_PORT_MAX", 10200);
  const gatewaySecret: string | undefined =
    process.env["GATEWAY_SECRET"] || undefined;

  const rawSrtpMode: string = (
    process.env["SIP_SRTP_MODE"] || "off"
  ).toLowerCase();
  const srtpMode: SipSrtpMode =
    rawSrtpMode === "required"
      ? "required"
      : rawSrtpMode === "optional"
        ? "optional"
        : "off";

  const defaultSip: SipEndpointConfig | undefined = pbxHost
    ? {
        pbxHost,
        pbxPort,
        transport,
        domain: process.env["SIP_DOMAIN"] || pbxHost,
        username: process.env["SIP_USERNAME"] || undefined,
        password: process.env["SIP_PASSWORD"] || undefined,
        fromNumber: process.env["SIP_FROM_NUMBER"] || undefined,
        localIp: process.env["SIP_LOCAL_IP"] || undefined,
        rtpPortMin,
        rtpPortMax,
        srtpMode,
      }
    : undefined;

  const incomingWebhookUrl: string = (
    process.env["INCOMING_CALL_WEBHOOK_URL"] || ""
  ).trim();
  const sipListenPort: number = readNumberEnv("SIP_LISTEN_PORT", 5060);

  let inboundServer: SipInboundServer | null = null;

  if (incomingWebhookUrl) {
    const rawListenTransport: string = (
      process.env["SIP_LISTEN_TRANSPORT"] || "both"
    ).toLowerCase();
    const listenTransport: SipInboundTransportMode =
      rawListenTransport === "udp"
        ? "udp"
        : rawListenTransport === "tcp"
          ? "tcp"
          : "both";
    const allowedIps: Array<string> = (
      process.env["SIP_INBOUND_ALLOWED_IPS"] || ""
    )
      .split(",")
      .map((s: string): string => {
        return s.trim();
      })
      .filter(Boolean);

    inboundServer = new SipInboundServer({
      listenHost: process.env["BIND_HOST"] || "0.0.0.0",
      listenPort: sipListenPort,
      transport: listenTransport,
      localIp: process.env["SIP_LOCAL_IP"] || undefined,
      allowedIps,
      incomingCallWebhookUrl: incomingWebhookUrl,
      gatewaySecret,
      outboundSip: defaultSip,
      rtpPortMin,
      rtpPortMax,
      srtpMode,
      tts: new TtsEngine({
        enginePreference: ttsEngine,
        piperVoicesDir,
      }),
    });

    const bound: { udpPort: number; tcpPort: number } =
      await inboundServer.start();
    process.stdout.write(
      `OneUptime Inbound SIP UAS listening (UDP:${bound.udpPort}, TCP:${bound.tcpPort})\n`,
    );
  }

  let registrar: SipRegistrar | null = null;
  const registerEnabled: boolean = readBooleanEnv(
    "SIP_REGISTER_ENABLED",
    false,
  );

  if (registerEnabled && defaultSip) {
    const registerExpires: number = readNumberEnv("SIP_REGISTER_EXPIRES", 300);
    const authUsername: string | undefined =
      (process.env["SIP_AUTH_USERNAME"] || "").trim() || undefined;
    const contactHost: string | undefined =
      (
        process.env["SIP_PUBLIC_HOST"] ||
        process.env["SIP_REGISTER_CONTACT_HOST"] ||
        process.env["SIP_LOCAL_IP"] ||
        ""
      ).trim() || undefined;
    const contactPort: number | undefined = inboundServer
      ? sipListenPort
      : undefined;

    registrar = new SipRegistrar({
      sip: defaultSip,
      authUsername,
      expiresSeconds: registerExpires,
      contactHost,
      contactPort,
    });
    void registrar.start();
    process.stdout.write(
      `OneUptime SIP REGISTER enabled for ${defaultSip.pbxHost}:${defaultSip.pbxPort} (expires=${registerExpires}s)\n`,
    );
  }

  const server: SipVoiceGatewayServer = new SipVoiceGatewayServer({
    port,
    host: process.env["BIND_HOST"] || "0.0.0.0",
    gatewaySecret,
    ttsEngine,
    piperVoicesDir,
    defaultSip,
    inboundSipEnabled: Boolean(inboundServer),
    inboundSipListenPort: inboundServer ? sipListenPort : undefined,
    registrar: registrar || undefined,
  });

  const boundPort: number = await server.start();
  process.stdout.write(
    `OneUptime SIP Voice Gateway listening on port ${boundPort}\n`,
  );

  const shutdown: () => void = (): void => {
    void Promise.all([
      registrar ? registrar.stop() : Promise.resolve(),
      server.stop(),
      inboundServer ? inboundServer.stop() : Promise.resolve(),
    ]).finally(() => {
      process.exit(0);
    });
  };

  process.on("SIGTERM", shutdown);
  process.on("SIGINT", shutdown);
}

void main();
