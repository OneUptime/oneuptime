import {
  SIGNED_WEBHOOK_MAX_ATTEMPTS,
  SIGNED_WEBHOOK_REQUEST_TIMEOUT_MS,
  SIGNED_WEBHOOK_RETRY_DELAYS_MS,
  signWebhookBody,
} from "App/FeatureSet/Notification/Utils/SignedWebhookPost";
import DataSourceEgressGuard, {
  EgressLookupFunction,
} from "Common/Server/Utils/DataSource/EgressGuard";
import SafeWebhookRequest, {
  WebhookTarget,
} from "Common/Server/Utils/SafeWebhookRequest";
import { MQTT_TARGET_VALIDATION_OPTIONS } from "Common/Server/Services/CustomNotificationChannelService";
import CustomChannelHealthUtil, {
  CustomChannelFailure,
} from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import {
  DEFAULT_MQTT_CLIENT_ID_PREFIX,
  DEFAULT_MQTT_QOS,
  DEFAULT_MQTT_TOPIC_TEMPLATE,
  MqttQosLevel,
  extractMqttTopicContextFromPayload,
  normalizeMqttQos,
  renderMqttTopicTemplate,
} from "Common/Types/CustomNotificationChannel/CustomChannelTransport";
import {
  CUSTOM_CHANNEL_EVENT_HEADER,
  CUSTOM_CHANNEL_SIGNATURE_HEADER,
} from "Common/Types/CustomNotificationChannel/CustomNotificationChannelPayload";
import { JSONObject } from "Common/Types/JSON";
import {
  DecodedMqttPacket,
  DecodedPacketResult,
  DecodedWebSocketFrame,
  MqttPacketType,
  MqttProtocolVersion,
  buildWebSocketUpgradeRequest,
  computeWebSocketAcceptKey,
  decodeNextPacket,
  decodeNextWebSocketFrame,
  describeConnackReason,
  encodeConnectPacket,
  encodeDisconnectPacket,
  encodePublishPacket,
  encodePubrelPacket,
  encodeWebSocketClientFrame,
  isConnackAuthenticationError,
  isConnackTransientError,
  isConnackUnsupportedProtocolVersion,
} from "./MqttProtocol";
import crypto from "crypto";
import fs from "fs";
import net from "net";
import tls from "tls";

/*
 * NATIVE MQTT TRANSPORT FOR ENTERPRISE CUSTOM NOTIFICATION CHANNELS (#13419).
 *
 * Publishes the exact canonical CustomNotificationChannelPayload JSON v1
 * payload directly to an enterprise MQTT broker (Mosquitto, EMQX, HiveMQ,
 * VerneMQ) over:
 *   - mqtt://  (plain TCP)
 *   - mqtts:// (TLS / mTLS, trusting cluster NODE_EXTRA_CA_CERTS + optional
 *              per-channel CA PEM)
 *   - ws://    (MQTT over WebSocket)
 *   - wss://   (MQTT over TLS WebSocket)
 *
 * Security invariants:
 *   - Target URL and resolved IPs are validated through SafeWebhookRequest
 *     (respecting ALLOW_PRIVATE_NETWORK_WEBHOOKS and
 *     PRIVATE_NETWORK_WEBHOOK_ALLOWLIST) and pinned into the socket lookup via
 *     DataSourceEgressGuard.createPinnedLookup so DNS rebinding is impossible.
 *   - Negotiates MQTT 5.0 first so X-OneUptime-Signature and X-OneUptime-Event
 *     ride in MQTT 5.0 User Properties; transparently falls back to MQTT 3.1.1
 *     for brokers that only support v3.1.1.
 *   - Scrubs passwords, mTLS private keys, signing secrets, and broker URLs
 *     before returning errors to callers or server logs.
 */

export interface MqttChannelConfig {
  brokerUrl: string;
  topicTemplate?: string | null | undefined;
  qos?: number | null | undefined;
  retain?: boolean | null | undefined;
  clientIdPrefix?: string | null | undefined;
  username?: string | null | undefined;
  password?: string | null | undefined;
  clientCertPem?: string | null | undefined;
  clientKeyPem?: string | null | undefined;
  caCertPem?: string | null | undefined;
  signingSecret: string;
}

export interface MqttPublishOutcome {
  isDelivered: boolean;
  attempts: number;
  topic?: string | undefined;
  qos: MqttQosLevel;
  protocolVersion?: MqttProtocolVersion | undefined;
  failure?: CustomChannelFailure | undefined;
  // Scrubbed error text for the server's log only (never sent to project members).
  error?: string | undefined;
}

interface SingleAttemptOutcome {
  isDelivered: boolean;
  isWorthRetrying: boolean;
  failure?: CustomChannelFailure | undefined;
  error?: string | undefined;
  protocolVersion?: MqttProtocolVersion | undefined;
  retryWithV4?: boolean | undefined;
  closedBeforeConnack?: boolean | undefined;
}

const MQTT_URL_PATTERN: RegExp = /\b(?:mqtts?|wss?):\/\/[^\s'"<>]+/gi;
const DEFAULT_KEEP_ALIVE_SECONDS: number = 30;
const WS_HEADER_DELIMITER: Buffer = Buffer.from("\r\n\r\n", "utf8");

export function scrubMqttSecrets(
  text: string,
  secrets: ReadonlyArray<string | null | undefined>,
): string {
  let scrubbed: string = text.replace(
    MQTT_URL_PATTERN,
    "[redacted-broker-url]",
  );

  for (const secret of secrets) {
    if (!secret || secret.length < 3) {
      continue;
    }

    scrubbed = scrubbed.split(secret).join("[redacted]");
  }

  return scrubbed;
}

export function buildMqttTrustedCa(
  customCaPem?: string | null | undefined,
): Array<string> | undefined {
  const trimmedCustomCa: string = (customCaPem || "").trim();
  if (!trimmedCustomCa) {
    // Let Node use its default root store + NODE_EXTRA_CA_CERTS automatically.
    return undefined;
  }

  const certs: Array<string> = [...tls.rootCertificates];
  const extraCaPath: string = (process.env["NODE_EXTRA_CA_CERTS"] || "").trim();

  if (extraCaPath) {
    try {
      const extraCaContent: string = fs
        .readFileSync(extraCaPath, "utf8")
        .trim();
      if (extraCaContent) {
        certs.push(extraCaContent);
      }
    } catch {
      // Ignore unreadable NODE_EXTRA_CA_CERTS path; per-channel CA still applies.
    }
  }

  certs.push(trimmedCustomCa);
  return certs;
}

export function defaultPortForMqttProtocol(protocol: string): number {
  switch (protocol.toLowerCase()) {
    case "mqtts:":
      return 8883;
    case "ws:":
      return 80;
    case "wss:":
      return 443;
    case "mqtt:":
    default:
      return 1883;
  }
}

export default class MqttCustomChannelSender {
  // Waits between retry attempts. Exposed as a seam for tests.
  public static sleep(ms: number): Promise<void> {
    return new Promise((resolve: () => void): void => {
      setTimeout(resolve, ms);
    });
  }

  public static async resolveBrokerTarget(
    brokerUrl: string,
  ): Promise<WebhookTarget> {
    return await SafeWebhookRequest.resolveTarget(
      brokerUrl,
      MQTT_TARGET_VALIDATION_OPTIONS,
    );
  }

  public static async publish(input: {
    channelId: string;
    config: MqttChannelConfig;
    eventType: string;
    payload: JSONObject;
    timeoutMs?: number | undefined;
    maxAttempts?: number | undefined;
  }): Promise<MqttPublishOutcome> {
    const qos: MqttQosLevel = normalizeMqttQos(
      input.config.qos ?? DEFAULT_MQTT_QOS,
    );
    const retain: boolean = input.config.retain === true;
    const topicTemplate: string =
      (input.config.topicTemplate || "").trim() || DEFAULT_MQTT_TOPIC_TEMPLATE;

    const secretsToScrub: Array<string | null | undefined> = [
      input.config.password,
      input.config.clientKeyPem,
      input.config.signingSecret,
      input.config.brokerUrl,
    ];

    let topic: string;
    try {
      topic = renderMqttTopicTemplate(
        topicTemplate,
        extractMqttTopicContextFromPayload({
          payload: input.payload,
          eventType: input.eventType,
          channelId: input.channelId,
        }),
      );
    } catch (err) {
      return {
        isDelivered: false,
        attempts: 0,
        qos,
        failure: CustomChannelFailure.BrokerRefused,
        error: scrubMqttSecrets(
          err instanceof Error ? err.message : String(err),
          secretsToScrub,
        ),
      };
    }

    let target: WebhookTarget;
    try {
      target = await MqttCustomChannelSender.resolveBrokerTarget(
        input.config.brokerUrl,
      );
    } catch (err) {
      const rawMessage: string =
        err instanceof Error ? err.message : String(err);
      const failure: CustomChannelFailure =
        CustomChannelHealthUtil.getNoAnswerFailure(rawMessage) ===
        CustomChannelFailure.HostNotFound
          ? CustomChannelFailure.HostNotFound
          : CustomChannelFailure.UrlRefused;

      return {
        isDelivered: false,
        attempts: 0,
        topic,
        qos,
        failure,
        error: scrubMqttSecrets(rawMessage, secretsToScrub),
      };
    }

    const bodyString: string = JSON.stringify(input.payload || {});
    const bodyBuffer: Buffer = Buffer.from(bodyString, "utf8");
    const signature: string = signWebhookBody({
      secret: input.config.signingSecret,
      body: bodyString,
    });

    const timeoutMs: number =
      input.timeoutMs ?? SIGNED_WEBHOOK_REQUEST_TIMEOUT_MS;
    const maxAttempts: number =
      input.maxAttempts ?? SIGNED_WEBHOOK_MAX_ATTEMPTS;

    // Extract optional URL userinfo when explicit username/password are absent.
    const urlUsername: string | undefined = target.url.username
      ? decodeURIComponent(target.url.username)
      : undefined;
    const urlPassword: string | undefined = target.url.password
      ? decodeURIComponent(target.url.password)
      : undefined;
    const effectiveUsername: string | undefined =
      (input.config.username || "").trim() || urlUsername;
    const effectivePassword: string | undefined =
      input.config.password && input.config.password.length > 0
        ? input.config.password
        : urlPassword;

    if (urlPassword) {
      secretsToScrub.push(urlPassword);
    }

    const clientIdPrefix: string =
      (input.config.clientIdPrefix || "").trim() ||
      DEFAULT_MQTT_CLIENT_ID_PREFIX;

    let attempts: number = 0;
    let lastOutcome: SingleAttemptOutcome = {
      isDelivered: false,
      isWorthRetrying: true,
      failure: CustomChannelFailure.NoAnswer,
    };
    let preferredVersion: MqttProtocolVersion = 5;
    let consecutiveV5DropsBeforeConnack: number = 0;

    while (attempts < maxAttempts) {
      if (attempts > 0) {
        await MqttCustomChannelSender.sleep(
          SIGNED_WEBHOOK_RETRY_DELAYS_MS[attempts - 1] || 0,
        );
      }

      attempts++;

      lastOutcome = await MqttCustomChannelSender.publishOnce({
        target,
        protocolVersion: preferredVersion,
        clientId: `${clientIdPrefix}-${crypto.randomBytes(6).toString("hex")}`,
        topic,
        payload: bodyBuffer,
        qos,
        retain,
        eventType: input.eventType,
        signature,
        username: effectiveUsername,
        password: effectivePassword,
        clientCertPem: input.config.clientCertPem,
        clientKeyPem: input.config.clientKeyPem,
        caCertPem: input.config.caCertPem,
        timeoutMs,
      });

      if (lastOutcome.closedBeforeConnack && preferredVersion === 5) {
        consecutiveV5DropsBeforeConnack++;
      } else {
        consecutiveV5DropsBeforeConnack = 0;
      }

      /*
       * Transparently fall back from MQTT 5.0 to MQTT 3.1.1 when:
       *  1. The broker explicitly returns CONNACK 0x01 / 0x84 (Unsupported
       *     Protocol Version) — immediate fallback without consuming a retry.
       *  2. A non-compliant 3.1.1 broker silently drops the socket before
       *     CONNACK on two consecutive v5 CONNECT attempts (preserving MQTT 5.0
       *     across a single transient network reset!).
       */
      if (
        preferredVersion === 5 &&
        (lastOutcome.retryWithV4 || consecutiveV5DropsBeforeConnack >= 2)
      ) {
        preferredVersion = 4;
        lastOutcome = await MqttCustomChannelSender.publishOnce({
          target,
          protocolVersion: 4,
          clientId: `${clientIdPrefix}-${crypto.randomBytes(6).toString("hex")}`,
          topic,
          payload: bodyBuffer,
          qos,
          retain,
          eventType: input.eventType,
          signature,
          username: effectiveUsername,
          password: effectivePassword,
          clientCertPem: input.config.clientCertPem,
          clientKeyPem: input.config.clientKeyPem,
          caCertPem: input.config.caCertPem,
          timeoutMs,
        });
      }

      if (lastOutcome.isDelivered || !lastOutcome.isWorthRetrying) {
        break;
      }
    }

    return {
      isDelivered: lastOutcome.isDelivered,
      attempts,
      topic,
      qos,
      protocolVersion: lastOutcome.protocolVersion,
      failure: lastOutcome.isDelivered
        ? undefined
        : lastOutcome.failure || CustomChannelFailure.NoAnswer,
      error: lastOutcome.error
        ? scrubMqttSecrets(lastOutcome.error, secretsToScrub)
        : undefined,
    };
  }

  private static async publishOnce(input: {
    target: WebhookTarget;
    protocolVersion: MqttProtocolVersion;
    clientId: string;
    topic: string;
    payload: Buffer;
    qos: MqttQosLevel;
    retain: boolean;
    eventType: string;
    signature: string;
    username?: string | undefined;
    password?: string | undefined;
    clientCertPem?: string | null | undefined;
    clientKeyPem?: string | null | undefined;
    caCertPem?: string | null | undefined;
    timeoutMs: number;
  }): Promise<SingleAttemptOutcome> {
    const protocol: string = input.target.url.protocol.toLowerCase();
    const isTls: boolean = protocol === "mqtts:" || protocol === "wss:";
    const isWebSocket: boolean = protocol === "ws:" || protocol === "wss:";
    const rawHost: string = input.target.url.hostname.replace(/^\[|\]$/g, "");
    const port: number = input.target.url.port
      ? Number(input.target.url.port)
      : defaultPortForMqttProtocol(protocol);

    const pinnedLookup: EgressLookupFunction =
      DataSourceEgressGuard.createPinnedLookup(input.target.addresses);

    return await new Promise<SingleAttemptOutcome>(
      (resolve: (outcome: SingleAttemptOutcome) => void): void => {
        let settled: boolean = false;
        let socket: net.Socket | tls.TLSSocket | null = null;
        let timer: ReturnType<typeof setTimeout> | null = null;

        let stage:
          | "connecting"
          | "ws-upgrade"
          | "awaiting-connack"
          | "awaiting-puback"
          | "awaiting-pubrec"
          | "awaiting-pubcomp" = "connecting";

        const packetId: number = 1;
        const wsKey: string = crypto.randomBytes(16).toString("base64");
        let rawBuffer: Buffer = Buffer.alloc(0);
        let mqttBuffer: Buffer = Buffer.alloc(0);
        let receivedAnyMqttPacket: boolean = false;

        const finish: (outcome: SingleAttemptOutcome) => void = (
          outcome: SingleAttemptOutcome,
        ): void => {
          if (settled) {
            return;
          }
          settled = true;

          if (timer) {
            clearTimeout(timer);
            timer = null;
          }

          if (socket) {
            try {
              socket.removeAllListeners();
              socket.destroy();
            } catch {
              // Ignore cleanup errors.
            }
            socket = null;
          }

          resolve(outcome);
        };

        const sendMqttBytes: (bytes: Buffer) => void = (
          bytes: Buffer,
        ): void => {
          if (!socket || socket.destroyed) {
            return;
          }

          if (isWebSocket) {
            socket.write(encodeWebSocketClientFrame(bytes, 0x02));
          } else {
            socket.write(bytes);
          }
        };

        const sendConnect: () => void = (): void => {
          stage = "awaiting-connack";
          const connectPacket: Buffer = encodeConnectPacket({
            protocolVersion: input.protocolVersion,
            clientId: input.clientId,
            keepAliveSeconds: DEFAULT_KEEP_ALIVE_SECONDS,
            cleanSession: true,
            username: input.username,
            password: input.password,
          });
          sendMqttBytes(connectPacket);
        };

        const sendPublishAndAdvance: () => void = (): void => {
          const publishPacket: Buffer = encodePublishPacket({
            protocolVersion: input.protocolVersion,
            topic: input.topic,
            payload: input.payload,
            qos: input.qos,
            retain: input.retain,
            packetId: input.qos > 0 ? packetId : undefined,
            contentType: "application/json",
            userProperties: [
              [CUSTOM_CHANNEL_SIGNATURE_HEADER, input.signature],
              [CUSTOM_CHANNEL_EVENT_HEADER, input.eventType],
            ],
          });

          if (input.qos === 0) {
            sendMqttBytes(publishPacket);
            sendMqttBytes(encodeDisconnectPacket());
            if (socket && !socket.destroyed) {
              socket.end(() => {
                finish({
                  isDelivered: true,
                  isWorthRetrying: false,
                  protocolVersion: input.protocolVersion,
                });
              });
            } else {
              finish({
                isDelivered: true,
                isWorthRetrying: false,
                protocolVersion: input.protocolVersion,
              });
            }
            return;
          }

          stage = input.qos === 1 ? "awaiting-puback" : "awaiting-pubrec";
          sendMqttBytes(publishPacket);
        };

        const handleMqttPacket: (packet: DecodedMqttPacket) => void = (
          packet: DecodedMqttPacket,
        ): void => {
          receivedAnyMqttPacket = true;

          if (packet.type === MqttPacketType.Connack) {
            if (stage !== "awaiting-connack") {
              return;
            }

            if (packet.reasonCode === 0x00) {
              sendPublishAndAdvance();
              return;
            }

            if (
              isConnackUnsupportedProtocolVersion(
                input.protocolVersion,
                packet.reasonCode,
              )
            ) {
              finish({
                isDelivered: false,
                isWorthRetrying: false,
                retryWithV4: true,
                failure: CustomChannelFailure.BrokerRefused,
                error: describeConnackReason(
                  input.protocolVersion,
                  packet.reasonCode,
                ),
              });
              return;
            }

            if (
              isConnackAuthenticationError(
                input.protocolVersion,
                packet.reasonCode,
              )
            ) {
              finish({
                isDelivered: false,
                isWorthRetrying: false,
                failure: CustomChannelFailure.AuthenticationFailed,
                error: describeConnackReason(
                  input.protocolVersion,
                  packet.reasonCode,
                ),
              });
              return;
            }

            const transient: boolean = isConnackTransientError(
              input.protocolVersion,
              packet.reasonCode,
            );
            finish({
              isDelivered: false,
              isWorthRetrying: transient,
              failure: CustomChannelFailure.BrokerRefused,
              error: describeConnackReason(
                input.protocolVersion,
                packet.reasonCode,
              ),
            });
            return;
          }

          if (packet.type === MqttPacketType.Puback) {
            if (stage !== "awaiting-puback" || packet.packetId !== packetId) {
              return;
            }

            if (packet.reasonCode >= 0x80) {
              const isAuth: boolean = packet.reasonCode === 0x87;
              finish({
                isDelivered: false,
                isWorthRetrying:
                  packet.reasonCode === 0x97 || packet.reasonCode === 0x80,
                failure: isAuth
                  ? CustomChannelFailure.AuthenticationFailed
                  : CustomChannelFailure.BrokerRefused,
                error: `MQTT PUBACK rejected (reason 0x${packet.reasonCode.toString(16)})`,
              });
              return;
            }

            sendMqttBytes(encodeDisconnectPacket());
            finish({
              isDelivered: true,
              isWorthRetrying: false,
              protocolVersion: input.protocolVersion,
            });
            return;
          }

          if (packet.type === MqttPacketType.Pubrec) {
            if (stage !== "awaiting-pubrec" || packet.packetId !== packetId) {
              return;
            }

            if (packet.reasonCode >= 0x80) {
              const isAuth: boolean = packet.reasonCode === 0x87;
              finish({
                isDelivered: false,
                isWorthRetrying:
                  packet.reasonCode === 0x97 || packet.reasonCode === 0x80,
                failure: isAuth
                  ? CustomChannelFailure.AuthenticationFailed
                  : CustomChannelFailure.BrokerRefused,
                error: `MQTT PUBREC rejected (reason 0x${packet.reasonCode.toString(16)})`,
              });
              return;
            }

            stage = "awaiting-pubcomp";
            sendMqttBytes(encodePubrelPacket(packetId));
            return;
          }

          if (packet.type === MqttPacketType.Pubcomp) {
            if (stage !== "awaiting-pubcomp" || packet.packetId !== packetId) {
              return;
            }

            if (packet.reasonCode >= 0x80) {
              finish({
                isDelivered: false,
                isWorthRetrying: false,
                failure: CustomChannelFailure.BrokerRefused,
                error: `MQTT PUBCOMP rejected (reason 0x${packet.reasonCode.toString(16)})`,
              });
              return;
            }

            sendMqttBytes(encodeDisconnectPacket());
            finish({
              isDelivered: true,
              isWorthRetrying: false,
              protocolVersion: input.protocolVersion,
            });
            return;
          }

          if (packet.type === MqttPacketType.Disconnect) {
            const isAuth: boolean =
              packet.reasonCode === 0x86 || packet.reasonCode === 0x87;
            finish({
              isDelivered: false,
              isWorthRetrying: !isAuth,
              failure: isAuth
                ? CustomChannelFailure.AuthenticationFailed
                : CustomChannelFailure.BrokerRefused,
              error: `Broker sent DISCONNECT (reason 0x${packet.reasonCode.toString(16)})`,
            });
          }
        };

        const processMqttBuffer: () => void = (): void => {
          try {
            while (!settled && mqttBuffer.length > 0) {
              const decoded: DecodedPacketResult | null = decodeNextPacket(
                mqttBuffer,
                input.protocolVersion,
              );
              if (!decoded) {
                break;
              }
              mqttBuffer = mqttBuffer.subarray(decoded.bytesConsumed);
              handleMqttPacket(decoded.packet);
            }
          } catch (err) {
            finish({
              isDelivered: false,
              isWorthRetrying: false,
              failure: CustomChannelFailure.BrokerRefused,
              error: err instanceof Error ? err.message : String(err),
            });
          }
        };

        const processWebSocketFrames: () => void = (): void => {
          try {
            while (!settled && rawBuffer.length > 0) {
              const frame: DecodedWebSocketFrame | null =
                decodeNextWebSocketFrame(rawBuffer);
              if (!frame) {
                break;
              }
              rawBuffer = rawBuffer.subarray(frame.bytesConsumed);

              if (frame.opcode === 0x09) {
                // Ping -> reply with Pong.
                if (socket && !socket.destroyed) {
                  socket.write(encodeWebSocketClientFrame(frame.payload, 0x0a));
                }
                continue;
              }

              if (frame.opcode === 0x08) {
                finish({
                  isDelivered: false,
                  isWorthRetrying: true,
                  failure: CustomChannelFailure.NoAnswer,
                  error:
                    "Broker closed WebSocket connection before delivery completed.",
                });
                return;
              }

              if (frame.opcode === 0x02 || frame.opcode === 0x00) {
                mqttBuffer = Buffer.concat([mqttBuffer, frame.payload]);
                processMqttBuffer();
              }
            }
          } catch (err) {
            finish({
              isDelivered: false,
              isWorthRetrying: false,
              failure: CustomChannelFailure.BrokerRefused,
              error: err instanceof Error ? err.message : String(err),
            });
          }
        };

        const onData: (chunk: Buffer) => void = (chunk: Buffer): void => {
          if (settled) {
            return;
          }

          if (!isWebSocket) {
            mqttBuffer = Buffer.concat([mqttBuffer, chunk]);
            processMqttBuffer();
            return;
          }

          rawBuffer = Buffer.concat([rawBuffer, chunk]);

          if (stage === "ws-upgrade") {
            const headerEnd: number = rawBuffer.indexOf(WS_HEADER_DELIMITER);
            if (headerEnd === -1) {
              if (rawBuffer.length > 16384) {
                finish({
                  isDelivered: false,
                  isWorthRetrying: false,
                  failure: CustomChannelFailure.BrokerRefused,
                  error: "WebSocket upgrade response headers exceeded limit.",
                });
              }
              return;
            }

            const headerText: string = rawBuffer
              .subarray(0, headerEnd)
              .toString("utf8");
            rawBuffer = rawBuffer.subarray(
              headerEnd + WS_HEADER_DELIMITER.length,
            );

            const statusLine: string = headerText.split("\r\n")[0] || "";
            if (!statusLine.includes(" 101 ")) {
              finish({
                isDelivered: false,
                isWorthRetrying: true,
                failure: CustomChannelFailure.BrokerRefused,
                error: `WebSocket upgrade rejected: ${statusLine}`,
              });
              return;
            }

            const expectedAccept: string = computeWebSocketAcceptKey(wsKey);
            const acceptLine: string | undefined = headerText
              .split("\r\n")
              .find((line: string): boolean => {
                return line.toLowerCase().startsWith("sec-websocket-accept:");
              });
            const actualAccept: string = acceptLine
              ? acceptLine.slice(acceptLine.indexOf(":") + 1).trim()
              : "";

            if (actualAccept !== expectedAccept) {
              finish({
                isDelivered: false,
                isWorthRetrying: false,
                failure: CustomChannelFailure.BrokerRefused,
                error:
                  "WebSocket upgrade returned invalid Sec-WebSocket-Accept.",
              });
              return;
            }

            sendConnect();
          }

          if (rawBuffer.length > 0) {
            processWebSocketFrames();
          }
        };

        timer = setTimeout(() => {
          finish({
            isDelivered: false,
            isWorthRetrying: true,
            failure: CustomChannelFailure.Timeout,
            error: `MQTT broker timed out after ${input.timeoutMs}ms during ${stage}.`,
          });
        }, input.timeoutMs);

        const onConnected: () => void = (): void => {
          if (settled) {
            return;
          }

          if (isWebSocket) {
            stage = "ws-upgrade";
            const hostHeader: string = input.target.url.port
              ? `${input.target.url.hostname}:${input.target.url.port}`
              : input.target.url.hostname;
            const pathAndQuery: string = `${input.target.url.pathname || "/mqtt"}${input.target.url.search || ""}`;
            const upgradeReq: Buffer = buildWebSocketUpgradeRequest({
              hostHeader,
              pathAndQuery,
              secWebSocketKey: wsKey,
            });
            socket?.write(upgradeReq);
            return;
          }

          sendConnect();
        };

        try {
          if (isTls) {
            const ca: Array<string> | undefined = buildMqttTrustedCa(
              input.caCertPem,
            );
            const clientCert: string = (input.clientCertPem || "").trim();
            const clientKey: string = (input.clientKeyPem || "").trim();

            const tlsOptions: tls.ConnectionOptions = {
              host: rawHost,
              port,
              lookup: pinnedLookup as never,
              rejectUnauthorized: true,
              // SNI & certificate hostname check use the validated hostname (not IP literals).
              servername: net.isIP(rawHost) === 0 ? rawHost : undefined,
              ...(ca ? { ca } : {}),
              ...(clientCert && clientKey
                ? { cert: clientCert, key: clientKey }
                : {}),
            };

            socket = tls.connect(tlsOptions, onConnected);
          } else {
            socket = net.connect(
              {
                host: rawHost,
                port,
                lookup: pinnedLookup as never,
              },
              onConnected,
            );
          }
        } catch (err) {
          const message: string =
            err instanceof Error ? err.message : String(err);
          const failure: CustomChannelFailure =
            CustomChannelHealthUtil.getNoAnswerFailure(message);
          finish({
            isDelivered: false,
            isWorthRetrying: failure !== CustomChannelFailure.Certificate,
            failure,
            error: message,
          });
          return;
        }

        socket.on("data", onData);

        socket.on("error", (err: Error) => {
          const message: string = err.message || String(err);
          const failure: CustomChannelFailure =
            CustomChannelHealthUtil.getNoAnswerFailure(message);
          finish({
            isDelivered: false,
            isWorthRetrying: failure !== CustomChannelFailure.Certificate,
            failure,
            error: message,
          });
        });

        socket.on("close", () => {
          if (!settled) {
            const droppedBeforeConnack: boolean =
              input.protocolVersion === 5 &&
              stage === "awaiting-connack" &&
              !receivedAnyMqttPacket;

            finish({
              isDelivered: false,
              isWorthRetrying: true,
              closedBeforeConnack: droppedBeforeConnack,
              failure: CustomChannelFailure.NoAnswer,
              error: `MQTT broker closed connection during ${stage}.`,
            });
          }
        });
      },
    );
  }
}
