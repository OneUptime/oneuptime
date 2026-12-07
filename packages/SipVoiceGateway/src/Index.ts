import SipVoiceGatewayServer from "./Server";
import { SipTransportKind } from "./SipClient";
import { TtsBackendKind } from "./TtsEngine";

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

  const server: SipVoiceGatewayServer = new SipVoiceGatewayServer({
    port,
    host: process.env["BIND_HOST"] || "0.0.0.0",
    gatewaySecret: process.env["GATEWAY_SECRET"] || undefined,
    ttsEngine,
    piperVoicesDir: process.env["PIPER_VOICES_DIR"] || "/voices",
    defaultSip: pbxHost
      ? {
          pbxHost,
          pbxPort,
          transport,
          domain: process.env["SIP_DOMAIN"] || pbxHost,
          username: process.env["SIP_USERNAME"] || undefined,
          password: process.env["SIP_PASSWORD"] || undefined,
          fromNumber: process.env["SIP_FROM_NUMBER"] || undefined,
          localIp: process.env["SIP_LOCAL_IP"] || undefined,
          rtpPortMin: readNumberEnv("RTP_PORT_MIN", 10000),
          rtpPortMax: readNumberEnv("RTP_PORT_MAX", 10200),
        }
      : undefined,
  });

  const boundPort: number = await server.start();
  process.stdout.write(
    `OneUptime SIP Voice Gateway listening on port ${boundPort}\n`,
  );

  const shutdown: () => void = (): void => {
    void server.stop().finally(() => {
      process.exit(0);
    });
  };

  process.on("SIGTERM", shutdown);
  process.on("SIGINT", shutdown);
}

void main();
