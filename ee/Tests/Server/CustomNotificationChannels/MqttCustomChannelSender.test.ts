import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { execFileSync } from "child_process";
import fs from "fs";
import net from "net";
import os from "os";
import path from "path";
import tls from "tls";

import MqttCustomChannelSender, {
  MqttPublishOutcome,
  buildMqttTrustedCa,
  scrubMqttSecrets,
} from "../../../Server/CustomNotificationChannels/MqttCustomChannelSender";
import {
  DecodedPacketResult,
  DecodedWebSocketFrame,
  MqttPacketType,
  computeWebSocketAcceptKey,
  decodeNextPacket,
  decodeNextWebSocketFrame,
  decodeRemainingLength,
  encodeConnectPacket,
  encodePublishPacket,
  encodePubrelPacket,
  encodeRemainingLength,
  encodeWebSocketClientFrame,
} from "../../../Server/CustomNotificationChannels/MqttProtocol";
import CustomChannelSender from "../../../Server/CustomNotificationChannels/CustomChannelSender";
import CustomNotificationChannelHealth from "../../../Server/CustomNotificationChannels/CustomNotificationChannelHealth";
import { CustomChannelDeliveryResult } from "Common/Server/Services/CustomNotificationChannelDeliveryService";
import { SpyInstance } from "jest-mock";
import { signWebhookBody } from "App/FeatureSet/Notification/Utils/SignedWebhookPost";
import CustomNotificationChannel from "Common/Models/DatabaseModels/CustomNotificationChannel";
import CustomNotificationChannelService from "Common/Server/Services/CustomNotificationChannelService";
import CustomChannelEdition from "Common/Server/Utils/Notification/CustomChannelEdition";
import CustomChannelActionToken from "Common/Server/Utils/OnCall/CustomChannelActionToken";
import { CustomChannelFailure } from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import { CustomChannelTransport } from "Common/Types/CustomNotificationChannel/CustomChannelTransport";
import {
  CUSTOM_CHANNEL_EVENT_HEADER,
  CUSTOM_CHANNEL_SIGNATURE_HEADER,
  CustomChannelAction,
  CustomChannelEvent,
  CustomChannelRecordType,
  buildCustomChannelPagePayload,
} from "Common/Types/CustomNotificationChannel/CustomNotificationChannelPayload";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

interface CertBundle {
  dir: string;
  caCert: string;
  serverCert: string;
  serverKey: string;
  clientCert: string;
  clientKey: string;
  rogueClientCert: string;
  rogueClientKey: string;
}

function generateTlsFixtures(): CertBundle {
  const dir: string = fs.mkdtempSync(path.join(os.tmpdir(), "mqtt-tls-test-"));
  const runOpenssl: (args: Array<string>) => void = (
    args: Array<string>,
  ): void => {
    execFileSync("openssl", args, { stdio: "pipe" });
  };

  // Internal Root CA
  runOpenssl([
    "req",
    "-x509",
    "-newkey",
    "rsa:2048",
    "-nodes",
    "-keyout",
    path.join(dir, "ca.key"),
    "-out",
    path.join(dir, "ca.crt"),
    "-days",
    "2",
    "-subj",
    "/CN=OneUptime Test Internal CA",
  ]);

  // Server cert with SAN = IP:127.0.0.1, DNS:localhost
  fs.writeFileSync(
    path.join(dir, "server.ext"),
    "subjectAltName=IP:127.0.0.1,DNS:localhost\nextendedKeyUsage=serverAuth\n",
  );
  runOpenssl([
    "req",
    "-newkey",
    "rsa:2048",
    "-nodes",
    "-keyout",
    path.join(dir, "server.key"),
    "-out",
    path.join(dir, "server.csr"),
    "-subj",
    "/CN=localhost",
  ]);
  runOpenssl([
    "x509",
    "-req",
    "-in",
    path.join(dir, "server.csr"),
    "-CA",
    path.join(dir, "ca.crt"),
    "-CAkey",
    path.join(dir, "ca.key"),
    "-CAcreateserial",
    "-out",
    path.join(dir, "server.crt"),
    "-days",
    "2",
    "-extfile",
    path.join(dir, "server.ext"),
  ]);

  // Valid mTLS client cert signed by Internal CA
  fs.writeFileSync(
    path.join(dir, "client.ext"),
    "extendedKeyUsage=clientAuth\n",
  );
  runOpenssl([
    "req",
    "-newkey",
    "rsa:2048",
    "-nodes",
    "-keyout",
    path.join(dir, "client.key"),
    "-out",
    path.join(dir, "client.csr"),
    "-subj",
    "/CN=oneuptime-notifier",
  ]);
  runOpenssl([
    "x509",
    "-req",
    "-in",
    path.join(dir, "client.csr"),
    "-CA",
    path.join(dir, "ca.crt"),
    "-CAkey",
    path.join(dir, "ca.key"),
    "-CAcreateserial",
    "-out",
    path.join(dir, "client.crt"),
    "-days",
    "2",
    "-extfile",
    path.join(dir, "client.ext"),
  ]);

  // Rogue self-signed client cert (not signed by Internal CA)
  runOpenssl([
    "req",
    "-x509",
    "-newkey",
    "rsa:2048",
    "-nodes",
    "-keyout",
    path.join(dir, "rogue.key"),
    "-out",
    path.join(dir, "rogue.crt"),
    "-days",
    "2",
    "-subj",
    "/CN=rogue-client",
  ]);

  return {
    dir,
    caCert: fs.readFileSync(path.join(dir, "ca.crt"), "utf8"),
    serverCert: fs.readFileSync(path.join(dir, "server.crt"), "utf8"),
    serverKey: fs.readFileSync(path.join(dir, "server.key"), "utf8"),
    clientCert: fs.readFileSync(path.join(dir, "client.crt"), "utf8"),
    clientKey: fs.readFileSync(path.join(dir, "client.key"), "utf8"),
    rogueClientCert: fs.readFileSync(path.join(dir, "rogue.crt"), "utf8"),
    rogueClientKey: fs.readFileSync(path.join(dir, "rogue.key"), "utf8"),
  };
}

function buildSamplePagePayload(signingSecret?: string): {
  payload: JSONObject;
  notificationId: string;
} {
  const notificationId: string = "a1b2c3d4-0000-4000-8000-000000000042";
  const actionToken: string = signingSecret
    ? CustomChannelActionToken.sign({
        userOnCallLogTimelineId: new ObjectID(notificationId),
      })
    : "signed-test-token";

  const payload: JSONObject = buildCustomChannelPagePayload({
    event: CustomChannelEvent.IncidentCreated,
    notificationId,
    sentAt: new Date("2026-12-08T10:00:00.000Z"),
    channel: { id: "c4a30000-0000-4000-8000-000000000001", name: "GovMQTT" },
    title: "New Incident INC-99: Core router down",
    message: "Core router unreachable in Zone A",
    project: { id: "proj-1", name: "Sovereign Ops" },
    user: { id: "user-1", name: "Ada", email: "ada@agency.gov" },
    recordType: CustomChannelRecordType.Incident,
    record: {
      id: "inc-99",
      number: "INC-99",
      title: "Core router down",
      description: "Packet loss 100%",
      severity: "Critical",
      state: "Created",
      url: "https://oneuptime.internal/dashboard/proj-1/incidents/inc-99",
    },
    isPageAgain: false,
    actions: {
      [CustomChannelAction.Acknowledge]: `https://oneuptime.internal/api/custom-notification-channel/page/${notificationId}/acknowledge?token=${actionToken}`,
      [CustomChannelAction.Escalate]: `https://oneuptime.internal/api/custom-notification-channel/page/${notificationId}/escalate?token=${actionToken}`,
      [CustomChannelAction.Resolve]: `https://oneuptime.internal/api/custom-notification-channel/page/${notificationId}/resolve?token=${actionToken}`,
    },
  });

  return { payload, notificationId };
}

interface CapturedV5Publish {
  topic: string;
  qos: number;
  retain: boolean;
  payload: Buffer;
  contentType?: string | undefined;
  userProperties: Array<[string, string]>;
  username?: string | undefined;
  password?: string | undefined;
  clientId: string;
  pubrelReceived: boolean;
}

interface MockMqttBrokerHandle {
  port: number;
  published: Array<CapturedV5Publish>;
  connectionCount: () => number;
  close: () => Promise<void>;
}

interface Utf8ReadResult {
  value: string;
  nextOffset: number;
}

interface RemainingLengthResult {
  value: number;
  bytesRead: number;
}

function readMqttUtf8(buf: Buffer, offset: number): Utf8ReadResult {
  const len: number = buf.readUInt16BE(offset);
  const value: string = buf
    .subarray(offset + 2, offset + 2 + len)
    .toString("utf8");
  return { value, nextOffset: offset + 2 + len };
}

/*
 * Lightweight in-process MQTT 3.1.1 / 5.0 broker (supports TCP, TLS, mTLS,
 * and WebSocket) for asserting:
 *   - MQTT 5.0 User Properties (X-OneUptime-Signature, X-OneUptime-Event)
 *   - MQTT 3.1.1 fallback (CONNACK 0x01 Unacceptable Protocol Version)
 *   - Username/password auth, QoS 0/1/2 handshakes, Retain
 *   - TLS with custom internal CA and mTLS client certificate enforcement
 *   - Transient disconnect retries, PUBACK rejections, and timeouts.
 */
async function startMockMqttBroker(options?: {
  protocol?: 4 | 5;
  expectedAuth?: { username: string; password: string };
  connackReasonCode?: number;
  pubackReasonCode?: number;
  dropFirstConnection?: boolean;
  websocket?: boolean;
  stallAfterConnack?: boolean;
  tls?: tls.TlsOptions;
}): Promise<MockMqttBrokerHandle> {
  const published: Array<CapturedV5Publish> = [];
  let connections: number = 0;
  const brokerProtocol: 4 | 5 = options?.protocol ?? 5;

  const onSocket: (socket: net.Socket) => void = (socket: net.Socket): void => {
    connections++;
    const connNum: number = connections;

    let rawBuf: Buffer = Buffer.alloc(0);
    let mqttBuf: Buffer = Buffer.alloc(0);
    let wsUpgraded: boolean = !options?.websocket;
    let clientId: string = "";
    let username: string | undefined;
    let password: string | undefined;
    let clientProtocol: 4 | 5 = brokerProtocol;
    let pendingQos2: CapturedV5Publish | null = null;

    const sendBytes: (bytes: Buffer) => void = (bytes: Buffer): void => {
      if (socket.destroyed) {
        return;
      }

      if (options?.websocket) {
        // Unmasked server WebSocket binary frame (RFC 6455 §5.1).
        const len: number = bytes.length;
        const header: Buffer =
          len < 126
            ? Buffer.from([0x82, len])
            : (() => {
                const h: Buffer = Buffer.allocUnsafe(4);
                h[0] = 0x82;
                h[1] = 126;
                h.writeUInt16BE(len, 2);
                return h;
              })();
        socket.write(Buffer.concat([header, bytes]));
      } else {
        socket.write(bytes);
      }
    };

    const handleMqtt: () => void = (): void => {
      while (mqttBuf.length >= 2) {
        const type: number = (mqttBuf[0]! >> 4) & 0x0f;
        const flags: number = mqttBuf[0]! & 0x0f;
        const rem: RemainingLengthResult | null = decodeRemainingLength(
          mqttBuf,
          1,
        );
        if (!rem) {
          return;
        }
        const total: number = 1 + rem.bytesRead + rem.value;
        if (mqttBuf.length < total) {
          return;
        }
        const body: Buffer = mqttBuf.subarray(1 + rem.bytesRead, total);
        mqttBuf = mqttBuf.subarray(total);

        if (type === MqttPacketType.Connect) {
          if (options?.dropFirstConnection && connNum === 1) {
            socket.destroy();
            return;
          }

          let off: number = 0;
          const proto: Utf8ReadResult = readMqttUtf8(body, off);
          off = proto.nextOffset;
          const level: number = body[off++]!;
          const connectFlags: number = body[off++]!;
          off += 2; // keepAlive

          if (brokerProtocol === 4 && level === 5) {
            // MQTT 3.1.1 broker rejects v5 with CONNACK return code 0x01.
            sendBytes(Buffer.from([0x20, 0x02, 0x00, 0x01]));
            socket.end();
            return;
          }

          clientProtocol = level === 5 ? 5 : 4;

          if (level === 5) {
            const propsLen: RemainingLengthResult = decodeRemainingLength(
              body,
              off,
            )!;
            off += propsLen.bytesRead + propsLen.value;
          }
          const cid: Utf8ReadResult = readMqttUtf8(body, off);
          clientId = cid.value;
          off = cid.nextOffset;
          if ((connectFlags & 0x80) !== 0) {
            const u: Utf8ReadResult = readMqttUtf8(body, off);
            username = u.value;
            off = u.nextOffset;
          }
          if ((connectFlags & 0x40) !== 0) {
            const p: Utf8ReadResult = readMqttUtf8(body, off);
            password = p.value;
            off = p.nextOffset;
          }

          let reason: number = options?.connackReasonCode ?? 0x00;
          if (
            reason === 0x00 &&
            options?.expectedAuth &&
            (username !== options.expectedAuth.username ||
              password !== options.expectedAuth.password)
          ) {
            reason = clientProtocol === 5 ? 0x86 : 0x04;
          }

          if (clientProtocol === 5) {
            sendBytes(Buffer.from([0x20, 0x03, 0x00, reason, 0x00]));
          } else {
            sendBytes(Buffer.from([0x20, 0x02, 0x00, reason]));
          }
          if (reason !== 0x00) {
            socket.end();
          }
          continue;
        }

        if (type === MqttPacketType.Publish) {
          if (options?.stallAfterConnack) {
            continue;
          }

          const qos: number = (flags >> 1) & 0x03;
          const retain: boolean = (flags & 0x01) === 1;
          let off: number = 0;
          const topicRes: Utf8ReadResult = readMqttUtf8(body, off);
          off = topicRes.nextOffset;

          let packetId: number = 0;
          if (qos > 0) {
            packetId = body.readUInt16BE(off);
            off += 2;
          }

          let contentType: string | undefined;
          const userProperties: Array<[string, string]> = [];

          if (clientProtocol === 5) {
            const propsLen: RemainingLengthResult = decodeRemainingLength(
              body,
              off,
            )!;
            off += propsLen.bytesRead;
            const propsEnd: number = off + propsLen.value;

            while (off < propsEnd) {
              const propId: number = body[off++]!;
              if (propId === 0x03) {
                const ct: Utf8ReadResult = readMqttUtf8(body, off);
                contentType = ct.value;
                off = ct.nextOffset;
              } else if (propId === 0x26) {
                const k: Utf8ReadResult = readMqttUtf8(body, off);
                const v: Utf8ReadResult = readMqttUtf8(body, k.nextOffset);
                userProperties.push([k.value, v.value]);
                off = v.nextOffset;
              } else {
                break;
              }
            }
            off = propsEnd;
          }

          const payload: Buffer = Buffer.from(body.subarray(off));
          const record: CapturedV5Publish = {
            topic: topicRes.value,
            qos,
            retain,
            payload,
            contentType,
            userProperties,
            username,
            password,
            clientId,
            pubrelReceived: false,
          };

          if (qos === 0) {
            published.push(record);
          } else if (qos === 1) {
            const rc: number = options?.pubackReasonCode ?? 0x00;
            if (rc === 0x00) {
              published.push(record);
            }
            const puback: Buffer =
              clientProtocol === 5
                ? Buffer.from([
                    0x40,
                    0x04,
                    (packetId >> 8) & 0xff,
                    packetId & 0xff,
                    rc,
                    0x00,
                  ])
                : Buffer.from([
                    0x40,
                    0x02,
                    (packetId >> 8) & 0xff,
                    packetId & 0xff,
                  ]);
            sendBytes(puback);
          } else if (qos === 2) {
            pendingQos2 = record;
            const pubrec: Buffer =
              clientProtocol === 5
                ? Buffer.from([
                    0x50,
                    0x04,
                    (packetId >> 8) & 0xff,
                    packetId & 0xff,
                    0x00,
                    0x00,
                  ])
                : Buffer.from([
                    0x50,
                    0x02,
                    (packetId >> 8) & 0xff,
                    packetId & 0xff,
                  ]);
            sendBytes(pubrec);
          }
          continue;
        }

        if (type === MqttPacketType.Pubrel) {
          const packetId: number = body.readUInt16BE(0);
          if (pendingQos2) {
            pendingQos2.pubrelReceived = true;
            published.push(pendingQos2);
            pendingQos2 = null;
          }
          const pubcomp: Buffer =
            clientProtocol === 5
              ? Buffer.from([
                  0x70,
                  0x04,
                  (packetId >> 8) & 0xff,
                  packetId & 0xff,
                  0x00,
                  0x00,
                ])
              : Buffer.from([
                  0x70,
                  0x02,
                  (packetId >> 8) & 0xff,
                  packetId & 0xff,
                ]);
          sendBytes(pubcomp);
          continue;
        }

        if (type === MqttPacketType.Disconnect) {
          socket.end();
        }
      }
    };

    socket.on("data", (chunk: Buffer) => {
      if (!options?.websocket) {
        mqttBuf = Buffer.concat([mqttBuf, chunk]);
        handleMqtt();
        return;
      }

      rawBuf = Buffer.concat([rawBuf, chunk]);
      if (!wsUpgraded) {
        const delim: number = rawBuf.indexOf("\r\n\r\n");
        if (delim === -1) {
          return;
        }
        const headers: string = rawBuf.subarray(0, delim).toString("utf8");
        rawBuf = rawBuf.subarray(delim + 4);
        const keyLine: string | undefined = headers
          .split("\r\n")
          .find((l: string): boolean => {
            return l.toLowerCase().startsWith("sec-websocket-key:");
          });
        const wsKey: string = keyLine
          ? keyLine.slice(keyLine.indexOf(":") + 1).trim()
          : "";
        const accept: string = computeWebSocketAcceptKey(wsKey);
        socket.write(
          [
            "HTTP/1.1 101 Switching Protocols",
            "Upgrade: websocket",
            "Connection: Upgrade",
            `Sec-WebSocket-Accept: ${accept}`,
            "Sec-WebSocket-Protocol: mqtt",
            "",
            "",
          ].join("\r\n"),
        );
        wsUpgraded = true;
      }

      while (rawBuf.length > 0) {
        const frame: DecodedWebSocketFrame | null =
          decodeNextWebSocketFrame(rawBuf);
        if (!frame) {
          break;
        }
        rawBuf = rawBuf.subarray(frame.bytesConsumed);
        if (frame.opcode === 0x02) {
          mqttBuf = Buffer.concat([mqttBuf, frame.payload]);
          handleMqtt();
        }
      }
    });
  };

  const server: net.Server | tls.Server = options?.tls
    ? tls.createServer(options.tls, onSocket)
    : net.createServer(onSocket);

  await new Promise<void>((resolve: () => void): void => {
    server.listen(0, "127.0.0.1", () => {
      resolve();
    });
  });

  const addr: net.AddressInfo = server.address() as net.AddressInfo;

  return {
    port: addr.port,
    published,
    connectionCount: (): number => {
      return connections;
    },
    close: async (): Promise<void> => {
      await new Promise<void>((resolve: () => void): void => {
        server.close(() => {
          resolve();
        });
      });
    },
  };
}

describe("MqttProtocol codec", () => {
  test("encodes and decodes variable-byte remaining length across 1..4 byte boundaries", () => {
    for (const value of [0, 1, 127, 128, 16383, 16384, 2097151, 2097152]) {
      const encoded: Buffer = encodeRemainingLength(value);
      const decoded: RemainingLengthResult | null = decodeRemainingLength(
        encoded,
        0,
      );
      expect(decoded).toEqual({ value, bytesRead: encoded.length });
    }
  });

  test("encodes CONNECT, PUBLISH, PUBREL, and decodes CONNACK/PUBACK/PUBREC/PUBCOMP", () => {
    const connectV5: Buffer = encodeConnectPacket({
      protocolVersion: 5,
      clientId: "oneuptime-test",
      keepAliveSeconds: 30,
      cleanSession: true,
      username: "alice",
      password: "secret",
    });
    expect(connectV5[0]).toBe(0x10);

    const publishV5: Buffer = encodePublishPacket({
      protocolVersion: 5,
      topic: "oneuptime/pages/alice",
      payload: Buffer.from('{"ok":true}'),
      qos: 1,
      retain: true,
      packetId: 7,
      contentType: "application/json",
      userProperties: [[CUSTOM_CHANNEL_SIGNATURE_HEADER, "sha256=deadbeef"]],
    });
    // Fixed header: PUBLISH (0x30) | QoS 1 (0x02) | Retain (0x01) = 0x33
    expect(publishV5[0]).toBe(0x33);

    const pubrel: Buffer = encodePubrelPacket(7);
    expect(pubrel).toEqual(Buffer.from([0x62, 0x02, 0x00, 0x07]));

    const connack: DecodedPacketResult | null = decodeNextPacket(
      Buffer.from([0x20, 0x03, 0x00, 0x86, 0x00]),
      5,
    );
    expect(connack?.packet).toEqual({
      type: MqttPacketType.Connack,
      sessionPresent: false,
      reasonCode: 0x86,
    });

    const puback: DecodedPacketResult | null = decodeNextPacket(
      Buffer.from([0x40, 0x04, 0x00, 0x07, 0x87, 0x00]),
      5,
    );
    expect(puback?.packet).toEqual({
      type: MqttPacketType.Puback,
      packetId: 7,
      reasonCode: 0x87,
    });
  });

  test("masks and decodes RFC 6455 WebSocket frames cleanly", () => {
    const original: Buffer = Buffer.from("hello-mqtt-over-ws", "utf8");
    const framed: Buffer = encodeWebSocketClientFrame(original, 0x02);
    // Client frames MUST set the mask bit (0x80).
    expect((framed[1]! & 0x80) !== 0).toBe(true);

    const decoded: DecodedWebSocketFrame | null =
      decodeNextWebSocketFrame(framed);
    expect(decoded).not.toBeNull();
    expect(decoded!.opcode).toBe(0x02);
    expect(decoded!.payload).toEqual(original);
  });
});

describe("MqttCustomChannelSender security & scrubbing", () => {
  const savedEnv: Record<string, string | undefined> = {};

  beforeEach(() => {
    savedEnv["ALLOW_PRIVATE_NETWORK_WEBHOOKS"] =
      process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"];
    savedEnv["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] =
      process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
  });

  afterEach(() => {
    for (const [k, v] of Object.entries(savedEnv)) {
      if (v === undefined) {
        delete process.env[k];
      } else {
        process.env[k] = v;
      }
    }
    jest.restoreAllMocks();
  });

  test("scrubs broker URLs, passwords, signing secrets, and mTLS keys from error strings", () => {
    const raw: string =
      "Failed connecting to mqtts://admin:SuperSecretPass99@broker.internal:8883 with key PRIVATE_KEY_BODY_12345 and sig SIGNING_SECRET_XYZ";
    const scrubbed: string = scrubMqttSecrets(raw, [
      "SuperSecretPass99",
      "PRIVATE_KEY_BODY_12345",
      "SIGNING_SECRET_XYZ",
    ]);

    expect(scrubbed).not.toContain("broker.internal");
    expect(scrubbed).not.toContain("SuperSecretPass99");
    expect(scrubbed).not.toContain("PRIVATE_KEY_BODY_12345");
    expect(scrubbed).not.toContain("SIGNING_SECRET_XYZ");
    expect(scrubbed).toContain("[redacted-broker-url]");
    expect(scrubbed).toContain("[redacted]");
  });

  test("refuses disallowed private IPs when private webhooks are off and always refuses metadata IPs", async () => {
    delete process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"];
    delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];

    const { payload } = buildSamplePagePayload();

    const privateResult: MqttPublishOutcome =
      await MqttCustomChannelSender.publish({
        channelId: "chan-1",
        config: {
          brokerUrl: "mqtt://10.20.30.40:1883",
          signingSecret: "secret-123",
        },
        eventType: CustomChannelEvent.IncidentCreated,
        payload,
      });

    expect(privateResult.isDelivered).toBe(false);
    expect(privateResult.failure).toBe(CustomChannelFailure.UrlRefused);
    expect(privateResult.attempts).toBe(0);

    process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"] = "true";

    // Link-local metadata endpoint is ALWAYS forbidden unless explicitly allowlisted.
    const metadataResult: MqttPublishOutcome =
      await MqttCustomChannelSender.publish({
        channelId: "chan-1",
        config: {
          brokerUrl: "mqtt://169.254.169.254:1883",
          signingSecret: "secret-123",
        },
        eventType: CustomChannelEvent.IncidentCreated,
        payload,
      });

    expect(metadataResult.isDelivered).toBe(false);
    expect(metadataResult.failure).toBe(CustomChannelFailure.UrlRefused);
    expect(metadataResult.attempts).toBe(0);
  });

  test("rejects invalid broker URL protocols before dialing", async () => {
    const { payload } = buildSamplePagePayload();
    const res: MqttPublishOutcome = await MqttCustomChannelSender.publish({
      channelId: "chan-1",
      config: {
        brokerUrl: "https://broker.example.com",
        signingSecret: "secret-123",
      },
      eventType: CustomChannelEvent.IncidentCreated,
      payload,
    });

    expect(res.isDelivered).toBe(false);
    expect(res.failure).toBe(CustomChannelFailure.UrlRefused);
    expect(res.error).toMatch(/mqtt, mqtts, ws, or wss/i);
  });

  test("buildMqttTrustedCa merges system roots and per-channel CA PEM", () => {
    expect(buildMqttTrustedCa(undefined)).toBeUndefined();
    const certs: Array<string> | undefined = buildMqttTrustedCa(
      "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----",
    );
    expect(certs).toBeDefined();
    expect(certs!.length).toBeGreaterThan(1);
    expect(certs![certs!.length - 1]).toContain("BEGIN CERTIFICATE");
  });
});

describe("MqttCustomChannelSender integration with MQTT 3.1.1, MQTT 5.0, TLS/mTLS & WebSocket brokers", () => {
  let certs: CertBundle;
  const savedAllowlist: string | undefined =
    process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];

  beforeEach(() => {
    process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = "127.0.0.1,localhost";
    jest.spyOn(MqttCustomChannelSender, "sleep").mockResolvedValue();
  });

  afterEach(() => {
    if (savedAllowlist === undefined) {
      delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    } else {
      process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = savedAllowlist;
    }
    jest.restoreAllMocks();
  });

  test("delivers canonical JSON v1 payload to MQTT 3.1.1 TCP broker (auto v5->v3.1.1 fallback, auth, QoS 1 & 2, retain)", async () => {
    const broker: MockMqttBrokerHandle = await startMockMqttBroker({
      protocol: 4,
      expectedAuth: { username: "oneuptime", password: "s3cr3t-pass" },
    });

    try {
      const { payload } = buildSamplePagePayload();

      // QoS 1 delivery with valid credentials
      const okOutcome: MqttPublishOutcome =
        await MqttCustomChannelSender.publish({
          channelId: "chan-1",
          config: {
            brokerUrl: `mqtt://127.0.0.1:${broker.port}`,
            topicTemplate: "oneuptime/pages/{{user.email}}",
            qos: 1,
            retain: true,
            username: "oneuptime",
            password: "s3cr3t-pass",
            signingSecret: "my-signing-secret",
          },
          eventType: CustomChannelEvent.IncidentCreated,
          payload,
        });

      expect(okOutcome.isDelivered).toBe(true);
      expect(okOutcome.protocolVersion).toBe(4);
      expect(okOutcome.qos).toBe(1);
      expect(broker.published).toHaveLength(1);
      expect(broker.published[0]!.topic).toBe("oneuptime/pages/ada@agency.gov");
      expect(broker.published[0]!.qos).toBe(1);
      expect(broker.published[0]!.retain).toBe(true);
      expect(JSON.parse(broker.published[0]!.payload.toString("utf8"))).toEqual(
        payload,
      );

      // QoS 2 delivery
      const qos2Outcome: MqttPublishOutcome =
        await MqttCustomChannelSender.publish({
          channelId: "chan-1",
          config: {
            brokerUrl: `mqtt://127.0.0.1:${broker.port}`,
            topicTemplate: "oneuptime/qos2/{{user.id}}",
            qos: 2,
            username: "oneuptime",
            password: "s3cr3t-pass",
            signingSecret: "my-signing-secret",
          },
          eventType: CustomChannelEvent.IncidentCreated,
          payload,
        });
      expect(qos2Outcome.isDelivered).toBe(true);
      expect(broker.published).toHaveLength(2);
      expect(broker.published[1]!.qos).toBe(2);
      expect(broker.published[1]!.pubrelReceived).toBe(true);

      // Wrong password -> AuthenticationFailed, single attempt (no futile retries), password scrubbed
      const badAuth: MqttPublishOutcome = await MqttCustomChannelSender.publish(
        {
          channelId: "chan-1",
          config: {
            brokerUrl: `mqtt://127.0.0.1:${broker.port}`,
            username: "oneuptime",
            password: "wrong-secret-password-999",
            signingSecret: "my-signing-secret",
          },
          eventType: CustomChannelEvent.IncidentCreated,
          payload,
        },
      );

      expect(badAuth.isDelivered).toBe(false);
      expect(badAuth.failure).toBe(CustomChannelFailure.AuthenticationFailed);
      expect(badAuth.attempts).toBe(1);
      expect(badAuth.error || "").not.toContain("wrong-secret-password-999");
    } finally {
      await broker.close();
    }
  });

  test("delivers over TLS with custom CA and mutual TLS (mTLS) against TLS MQTT broker", async () => {
    certs = generateTlsFixtures();

    const broker: MockMqttBrokerHandle = await startMockMqttBroker({
      protocol: 5,
      tls: {
        key: certs.serverKey,
        cert: certs.serverCert,
        ca: [certs.caCert],
        requestCert: true,
        rejectUnauthorized: true,
      },
    });

    try {
      const { payload } = buildSamplePagePayload();

      // 1. Valid mTLS (custom CA + valid client cert & key) succeeds
      const mtlsOk: MqttPublishOutcome = await MqttCustomChannelSender.publish({
        channelId: "chan-tls",
        config: {
          brokerUrl: `mqtts://localhost:${broker.port}`,
          topicTemplate: "secure/pages/{{user.email}}",
          qos: 1,
          caCertPem: certs.caCert,
          clientCertPem: certs.clientCert,
          clientKeyPem: certs.clientKey,
          signingSecret: "tls-secret",
        },
        eventType: CustomChannelEvent.IncidentCreated,
        payload,
      });

      expect(mtlsOk.isDelivered).toBe(true);
      expect(
        broker.published.map((m: CapturedV5Publish): string => {
          return m.topic;
        }),
      ).toEqual(["secure/pages/ada@agency.gov"]);

      // 2. Missing CA cert fails with Certificate failure (no retry)
      const missingCa: MqttPublishOutcome =
        await MqttCustomChannelSender.publish({
          channelId: "chan-tls",
          config: {
            brokerUrl: `mqtts://localhost:${broker.port}`,
            qos: 1,
            clientCertPem: certs.clientCert,
            clientKeyPem: certs.clientKey,
            signingSecret: "tls-secret",
          },
          eventType: CustomChannelEvent.IncidentCreated,
          payload,
        });

      expect(missingCa.isDelivered).toBe(false);
      expect(missingCa.failure).toBe(CustomChannelFailure.Certificate);
      expect(missingCa.attempts).toBe(1);

      // 3. Untrusted client cert is rejected by broker mTLS
      const rogueMtls: MqttPublishOutcome =
        await MqttCustomChannelSender.publish({
          channelId: "chan-tls",
          config: {
            brokerUrl: `mqtts://localhost:${broker.port}`,
            qos: 1,
            caCertPem: certs.caCert,
            clientCertPem: certs.rogueClientCert,
            clientKeyPem: certs.rogueClientKey,
            signingSecret: "tls-secret",
          },
          eventType: CustomChannelEvent.IncidentCreated,
          payload,
        });

      expect(rogueMtls.isDelivered).toBe(false);
      expect(rogueMtls.error || "").not.toContain(certs.rogueClientKey);
    } finally {
      await broker.close();
      fs.rmSync(certs.dir, { recursive: true, force: true });
    }
  });

  test("delivers MQTT 5.0 with valid X-OneUptime-Signature & X-OneUptime-Event user properties, QoS 2, WS, retries, and timeouts", async () => {
    const signingSecret: string = "super-secret-signing-key-2026";
    const { payload } = buildSamplePagePayload();

    // 1. MQTT 5.0 QoS 2 + signature verification + transient disconnect recovery
    const broker: MockMqttBrokerHandle = await startMockMqttBroker({
      dropFirstConnection: true,
    });
    try {
      const outcome: MqttPublishOutcome = await MqttCustomChannelSender.publish(
        {
          channelId: "chan-v5",
          config: {
            brokerUrl: `mqtt://127.0.0.1:${broker.port}`,
            topicTemplate: "oneuptime/v5/{{user.email}}/{{event}}",
            qos: 2,
            clientIdPrefix: "sovereign",
            signingSecret,
          },
          eventType: CustomChannelEvent.IncidentCreated,
          payload,
        },
      );

      expect(outcome.isDelivered).toBe(true);
      expect(outcome.protocolVersion).toBe(5);
      expect(outcome.attempts).toBe(2);
      expect(broker.connectionCount()).toBe(2);
      expect(broker.published).toHaveLength(1);

      const msg: CapturedV5Publish = broker.published[0]!;
      expect(msg.topic).toBe(
        "oneuptime/v5/ada@agency.gov/on-call.incident.created",
      );
      expect(msg.qos).toBe(2);
      expect(msg.pubrelReceived).toBe(true);
      expect(msg.clientId.startsWith("sovereign-")).toBe(true);
      expect(msg.contentType).toBe("application/json");

      const sigHeader: [string, string] | undefined = msg.userProperties.find(
        ([k]: [string, string]): boolean => {
          return k === CUSTOM_CHANNEL_SIGNATURE_HEADER;
        },
      );
      const evtHeader: [string, string] | undefined = msg.userProperties.find(
        ([k]: [string, string]): boolean => {
          return k === CUSTOM_CHANNEL_EVENT_HEADER;
        },
      );
      expect(evtHeader?.[1]).toBe(CustomChannelEvent.IncidentCreated);
      expect(sigHeader?.[1]).toBe(
        signWebhookBody({
          secret: signingSecret,
          body: msg.payload.toString("utf8"),
        }),
      );
    } finally {
      await broker.close();
    }

    // 2. MQTT over WebSocket (ws://)
    const wsBroker: MockMqttBrokerHandle = await startMockMqttBroker({
      websocket: true,
    });
    try {
      const wsOutcome: MqttPublishOutcome =
        await MqttCustomChannelSender.publish({
          channelId: "chan-ws",
          config: {
            brokerUrl: `ws://127.0.0.1:${wsBroker.port}/mqtt`,
            qos: 1,
            signingSecret,
          },
          eventType: CustomChannelEvent.IncidentCreated,
          payload,
        });

      expect(wsOutcome.isDelivered).toBe(true);
      expect(wsOutcome.protocolVersion).toBe(5);
      expect(wsBroker.published).toHaveLength(1);
    } finally {
      await wsBroker.close();
    }

    // 3. MQTT 5.0 PUBACK 0x87 (Not Authorized) -> AuthenticationFailed
    const aclBroker: MockMqttBrokerHandle = await startMockMqttBroker({
      pubackReasonCode: 0x87,
    });
    try {
      const aclOutcome: MqttPublishOutcome =
        await MqttCustomChannelSender.publish({
          channelId: "chan-acl",
          config: {
            brokerUrl: `mqtt://127.0.0.1:${aclBroker.port}`,
            qos: 1,
            signingSecret,
          },
          eventType: CustomChannelEvent.IncidentCreated,
          payload,
        });

      expect(aclOutcome.isDelivered).toBe(false);
      expect(aclOutcome.failure).toBe(
        CustomChannelFailure.AuthenticationFailed,
      );
      expect(aclOutcome.attempts).toBe(1);
    } finally {
      await aclBroker.close();
    }

    // 4. Broker timeout handling
    const stallBroker: MockMqttBrokerHandle = await startMockMqttBroker({
      stallAfterConnack: true,
    });
    try {
      const timeoutOutcome: MqttPublishOutcome =
        await MqttCustomChannelSender.publish({
          channelId: "chan-timeout",
          config: {
            brokerUrl: `mqtt://127.0.0.1:${stallBroker.port}`,
            qos: 1,
            signingSecret,
          },
          eventType: CustomChannelEvent.IncidentCreated,
          payload,
          timeoutMs: 120,
          maxAttempts: 2,
        });

      expect(timeoutOutcome.isDelivered).toBe(false);
      expect(timeoutOutcome.failure).toBe(CustomChannelFailure.Timeout);
      expect(timeoutOutcome.attempts).toBe(2);
    } finally {
      await stallBroker.close();
    }
  });

  test("CustomChannelSender.send() dispatches MQTT channels, updates health, validates signed action link, and hides broker URL/secrets from user-visible messages", async () => {
    const broker: MockMqttBrokerHandle = await startMockMqttBroker();
    const channelId: ObjectID = new ObjectID(
      "c4a30000-0000-4000-8000-000000000099",
    );

    const channel: CustomNotificationChannel = new CustomNotificationChannel();
    channel._id = channelId.toString();
    channel.name = "SovereignMQTT";
    channel.transport = CustomChannelTransport.Mqtt;
    channel.mqttBrokerUrl = `mqtt://127.0.0.1:${broker.port}`;
    channel.mqttTopicTemplate = "oneuptime/pages/{{user.email}}";
    channel.mqttQos = 1;
    channel.mqttRetain = false;
    channel.mqttPassword = "top-secret-mqtt-pass";
    channel.secret = "channel-signing-secret-abcdef";
    channel.isEnabled = true;

    jest.spyOn(CustomChannelEdition, "isActive").mockReturnValue(true);
    jest
      .spyOn(CustomNotificationChannelService, "findOneById")
      .mockResolvedValue(channel);
    const healthSpy: SpyInstance<
      typeof CustomNotificationChannelHealth.record
    > = jest
      .spyOn(CustomNotificationChannelHealth, "record")
      .mockResolvedValue();

    try {
      const { payload, notificationId } = buildSamplePagePayload(
        channel.secret,
      );

      const result: CustomChannelDeliveryResult =
        await CustomChannelSender.send({
          customNotificationChannelId: channelId,
          eventType: CustomChannelEvent.IncidentCreated,
          payload,
        });

      expect(result.ok).toBe(true);
      expect(result.message).toBe("Sent to SovereignMQTT (MQTT QoS 1).");
      expect(result.message).not.toContain("127.0.0.1");
      expect(result.message).not.toContain("top-secret-mqtt-pass");
      expect(healthSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          channelId,
          outcome: { isDelivered: true },
        }),
      );

      expect(broker.published).toHaveLength(1);
      const parsedPayload: JSONObject = JSON.parse(
        broker.published[0]!.payload.toString("utf8"),
      ) as JSONObject;
      const actions: Record<string, string> = parsedPayload[
        "actions"
      ] as Record<string, string>;
      const ackUrl: globalThis.URL = new globalThis.URL(
        actions["acknowledge"]!,
      );
      const tokenParam: string = ackUrl.searchParams.get("token") || "";

      // Verify the signed action token carried in the MQTT payload is genuine!
      expect(
        CustomChannelActionToken.isValid({
          token: tokenParam,
          userOnCallLogTimelineId: new ObjectID(notificationId),
        }),
      ).toBe(true);

      // Now simulate auth failure and verify health & scrubbed user message
      await broker.close();
      const authFailBroker: MockMqttBrokerHandle = await startMockMqttBroker({
        connackReasonCode: 0x86,
      });
      channel.mqttBrokerUrl = `mqtt://127.0.0.1:${authFailBroker.port}`;

      try {
        const failResult: CustomChannelDeliveryResult =
          await CustomChannelSender.send({
            customNotificationChannelId: channelId,
            eventType: CustomChannelEvent.IncidentCreated,
            payload,
          });

        expect(failResult.ok).toBe(false);
        expect(failResult.message).toBe(
          "Not delivered: SovereignMQTT rejected authentication.",
        );
        expect(failResult.message).not.toContain("127.0.0.1");
        expect(failResult.message).not.toContain("top-secret-mqtt-pass");
        expect(healthSpy).toHaveBeenLastCalledWith(
          expect.objectContaining({
            channelId,
            outcome: {
              isDelivered: false,
              failure: CustomChannelFailure.AuthenticationFailed,
              attempts: 1,
            },
          }),
        );
      } finally {
        await authFailBroker.close();
      }
    } finally {
      await broker.close().catch(() => {});
    }
  });
});
