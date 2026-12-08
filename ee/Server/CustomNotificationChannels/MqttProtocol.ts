import crypto from "crypto";

/*
 * PURE-NODE MQTT 3.1.1 & 5.0 WIRE PROTOCOL CODEC (#13419).
 *
 * Implements the exact subset of MQTT needed by OneUptime's native MQTT
 * Custom Notification Channel publisher:
 *   - CONNECT (v5.0 with automatic fallback to v3.1.1 when broker answers
 *     unacceptable/unsupported protocol version)
 *   - CONNACK (v3.1.1 return codes and v5.0 reason codes)
 *   - PUBLISH (QoS 0, 1, 2; Retain; MQTT 5.0 Content-Type + User Properties
 *     such as X-OneUptime-Signature and X-OneUptime-Event)
 *   - PUBACK (QoS 1)
 *   - PUBREC -> PUBREL -> PUBCOMP (QoS 2)
 *   - PINGRESP / DISCONNECT
 *   - Minimal RFC 6455 WebSocket client handshake & binary framing for ws://
 *     and wss:// brokers using the "mqtt" subprotocol.
 *
 * Zero external runtime dependencies, zero I/O, fully deterministic.
 */

export type MqttProtocolVersion = 4 | 5;

export enum MqttPacketType {
  Connect = 1,
  Connack = 2,
  Publish = 3,
  Puback = 4,
  Pubrec = 5,
  Pubrel = 6,
  Pubcomp = 7,
  Pingreq = 12,
  Pingresp = 13,
  Disconnect = 14,
}

export interface MqttConnectPacketInput {
  protocolVersion: MqttProtocolVersion;
  clientId: string;
  keepAliveSeconds: number;
  cleanSession: boolean;
  username?: string | undefined;
  password?: string | undefined;
}

export interface MqttPublishPacketInput {
  protocolVersion: MqttProtocolVersion;
  topic: string;
  payload: Buffer;
  qos: 0 | 1 | 2;
  retain: boolean;
  packetId?: number | undefined;
  contentType?: string | undefined;
  userProperties?: ReadonlyArray<readonly [string, string]> | undefined;
}

export type DecodedMqttPacket =
  | {
      type: MqttPacketType.Connack;
      sessionPresent: boolean;
      reasonCode: number;
    }
  | {
      type: MqttPacketType.Puback;
      packetId: number;
      reasonCode: number;
    }
  | {
      type: MqttPacketType.Pubrec;
      packetId: number;
      reasonCode: number;
    }
  | {
      type: MqttPacketType.Pubcomp;
      packetId: number;
      reasonCode: number;
    }
  | {
      type: MqttPacketType.Pingresp;
    }
  | {
      type: MqttPacketType.Disconnect;
      reasonCode: number;
    }
  | {
      type: "unknown";
      packetType: number;
      rawPayload: Buffer;
    };

export interface DecodedPacketResult {
  packet: DecodedMqttPacket;
  bytesConsumed: number;
}

const MAX_REMAINING_LENGTH: number = 268_435_455;
const WS_GUID: string = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

export function encodeRemainingLength(length: number): Buffer {
  if (
    !Number.isInteger(length) ||
    length < 0 ||
    length > MAX_REMAINING_LENGTH
  ) {
    throw new Error(`Invalid MQTT remaining length: ${length}`);
  }

  const bytes: Array<number> = [];
  let value: number = length;

  do {
    let encodedByte: number = value % 128;
    value = Math.floor(value / 128);
    if (value > 0) {
      encodedByte = encodedByte | 0x80;
    }
    bytes.push(encodedByte);
  } while (value > 0);

  return Buffer.from(bytes);
}

export function decodeRemainingLength(
  buffer: Buffer,
  offset: number,
): { value: number; bytesRead: number } | null {
  let multiplier: number = 1;
  let value: number = 0;
  let bytesRead: number = 0;

  while (true) {
    if (offset + bytesRead >= buffer.length) {
      return null;
    }

    const encodedByte: number = buffer[offset + bytesRead]!;
    bytesRead++;
    value += (encodedByte & 0x7f) * multiplier;

    if (bytesRead > 4) {
      throw new Error("Malformed MQTT remaining length (exceeds 4 bytes).");
    }

    if ((encodedByte & 0x80) === 0) {
      return { value, bytesRead };
    }

    multiplier *= 128;
  }
}

export function encodeUtf8String(text: string): Buffer {
  const bytes: Buffer = Buffer.from(text, "utf8");
  if (bytes.length > 0xffff) {
    throw new Error(
      `MQTT UTF-8 string exceeds maximum length of 65535 bytes (${bytes.length}).`,
    );
  }

  const out: Buffer = Buffer.allocUnsafe(2 + bytes.length);
  out.writeUInt16BE(bytes.length, 0);
  bytes.copy(out, 2);
  return out;
}

export function encodeConnectPacket(input: MqttConnectPacketInput): Buffer {
  const protocolName: Buffer = encodeUtf8String("MQTT");
  const protocolLevel: Buffer = Buffer.from([input.protocolVersion]);

  const hasUsername: boolean =
    typeof input.username === "string" && input.username.length > 0;
  const hasPassword: boolean =
    typeof input.password === "string" && input.password.length > 0;

  let connectFlags: number = 0;
  if (input.cleanSession) {
    connectFlags |= 0x02;
  }
  if (hasUsername) {
    connectFlags |= 0x80;
  }
  if (hasPassword) {
    connectFlags |= 0x40;
  }

  const flagsAndKeepAlive: Buffer = Buffer.allocUnsafe(3);
  flagsAndKeepAlive.writeUInt8(connectFlags, 0);
  flagsAndKeepAlive.writeUInt16BE(
    Math.max(0, Math.min(0xffff, Math.floor(input.keepAliveSeconds))),
    1,
  );

  const variableHeaderParts: Array<Buffer> = [
    protocolName,
    protocolLevel,
    flagsAndKeepAlive,
  ];

  // MQTT 5.0 CONNECT carries a Properties section (0 length when empty).
  if (input.protocolVersion === 5) {
    variableHeaderParts.push(Buffer.from([0x00]));
  }

  const payloadParts: Array<Buffer> = [encodeUtf8String(input.clientId)];
  if (hasUsername) {
    payloadParts.push(encodeUtf8String(input.username!));
  }
  if (hasPassword) {
    payloadParts.push(encodeUtf8String(input.password!));
  }

  const body: Buffer = Buffer.concat([...variableHeaderParts, ...payloadParts]);
  const header: Buffer = Buffer.concat([
    Buffer.from([MqttPacketType.Connect << 4]),
    encodeRemainingLength(body.length),
  ]);

  return Buffer.concat([header, body]);
}

export function encodePublishPacket(input: MqttPublishPacketInput): Buffer {
  const fixedHeaderByte: number =
    (MqttPacketType.Publish << 4) |
    ((input.qos & 0x03) << 1) |
    (input.retain ? 0x01 : 0x00);

  const variableHeaderParts: Array<Buffer> = [encodeUtf8String(input.topic)];

  if (input.qos > 0) {
    const packetId: number = input.packetId ?? 1;
    if (!Number.isInteger(packetId) || packetId < 1 || packetId > 0xffff) {
      throw new Error(`Invalid MQTT packet identifier: ${packetId}`);
    }
    const packetIdBuf: Buffer = Buffer.allocUnsafe(2);
    packetIdBuf.writeUInt16BE(packetId, 0);
    variableHeaderParts.push(packetIdBuf);
  }

  if (input.protocolVersion === 5) {
    const propertyParts: Array<Buffer> = [];

    if (input.contentType) {
      // Property 0x03: Content Type (UTF-8 String).
      propertyParts.push(
        Buffer.from([0x03]),
        encodeUtf8String(input.contentType),
      );
    }

    if (input.userProperties && input.userProperties.length > 0) {
      for (const [key, value] of input.userProperties) {
        // Property 0x26: User Property (UTF-8 String Pair).
        propertyParts.push(
          Buffer.from([0x26]),
          encodeUtf8String(key),
          encodeUtf8String(value),
        );
      }
    }

    const propertiesPayload: Buffer = Buffer.concat(propertyParts);
    variableHeaderParts.push(
      encodeRemainingLength(propertiesPayload.length),
      propertiesPayload,
    );
  }

  const body: Buffer = Buffer.concat([...variableHeaderParts, input.payload]);
  const header: Buffer = Buffer.concat([
    Buffer.from([fixedHeaderByte]),
    encodeRemainingLength(body.length),
  ]);

  return Buffer.concat([header, body]);
}

export function encodePubrelPacket(packetId: number): Buffer {
  if (!Number.isInteger(packetId) || packetId < 1 || packetId > 0xffff) {
    throw new Error(`Invalid MQTT packet identifier: ${packetId}`);
  }

  /*
   * Fixed header for PUBREL MUST have flags 0010 (0x62). Remaining length 2 is
   * valid in both MQTT 3.1.1 and MQTT 5.0 (success with no properties).
   */
  const out: Buffer = Buffer.allocUnsafe(4);
  out.writeUInt8((MqttPacketType.Pubrel << 4) | 0x02, 0);
  out.writeUInt8(0x02, 1);
  out.writeUInt16BE(packetId, 2);
  return out;
}

export function encodeDisconnectPacket(): Buffer {
  return Buffer.from([MqttPacketType.Disconnect << 4, 0x00]);
}

export function decodeNextPacket(
  buffer: Buffer,
  protocolVersion: MqttProtocolVersion,
): DecodedPacketResult | null {
  if (buffer.length < 2) {
    return null;
  }

  const fixedHeaderByte: number = buffer[0]!;
  const packetType: number = (fixedHeaderByte >> 4) & 0x0f;

  const remaining: { value: number; bytesRead: number } | null =
    decodeRemainingLength(buffer, 1);

  if (!remaining) {
    return null;
  }

  const headerLength: number = 1 + remaining.bytesRead;
  const totalLength: number = headerLength + remaining.value;

  if (buffer.length < totalLength) {
    return null;
  }

  const body: Buffer = buffer.subarray(headerLength, totalLength);

  switch (packetType) {
    case MqttPacketType.Connack: {
      if (body.length < 2) {
        throw new Error("Malformed MQTT CONNACK packet.");
      }

      const sessionPresent: boolean = (body[0]! & 0x01) === 1;
      const reasonCode: number = body[1]!;

      return {
        packet: {
          type: MqttPacketType.Connack,
          sessionPresent,
          reasonCode,
        },
        bytesConsumed: totalLength,
      };
    }

    case MqttPacketType.Puback:
    case MqttPacketType.Pubrec:
    case MqttPacketType.Pubcomp: {
      if (body.length < 2) {
        throw new Error(`Malformed MQTT packet type ${packetType}.`);
      }

      const packetId: number = body.readUInt16BE(0);
      /*
       * In MQTT 5.0, a reason code byte follows the 2-byte packet ID when
       * remaining length > 2; omitting it means 0x00 (Success).
       */
      const reasonCode: number =
        protocolVersion === 5 && body.length >= 3 ? body[2]! : 0x00;

      if (packetType === MqttPacketType.Puback) {
        return {
          packet: {
            type: MqttPacketType.Puback,
            packetId,
            reasonCode,
          },
          bytesConsumed: totalLength,
        };
      }

      if (packetType === MqttPacketType.Pubrec) {
        return {
          packet: {
            type: MqttPacketType.Pubrec,
            packetId,
            reasonCode,
          },
          bytesConsumed: totalLength,
        };
      }

      return {
        packet: {
          type: MqttPacketType.Pubcomp,
          packetId,
          reasonCode,
        },
        bytesConsumed: totalLength,
      };
    }

    case MqttPacketType.Pingresp: {
      return {
        packet: { type: MqttPacketType.Pingresp },
        bytesConsumed: totalLength,
      };
    }

    case MqttPacketType.Disconnect: {
      const reasonCode: number =
        protocolVersion === 5 && body.length >= 1 ? body[0]! : 0x00;
      return {
        packet: {
          type: MqttPacketType.Disconnect,
          reasonCode,
        },
        bytesConsumed: totalLength,
      };
    }

    default: {
      return {
        packet: {
          type: "unknown",
          packetType: packetType,
          rawPayload: Buffer.from(body),
        },
        bytesConsumed: totalLength,
      };
    }
  }
}

export function isConnackUnsupportedProtocolVersion(
  protocolVersion: MqttProtocolVersion,
  reasonCode: number,
): boolean {
  /*
   * MQTT 3.1.1: 0x01 (Unacceptable protocol level).
   * MQTT 5.0:   0x84 (Unsupported Protocol Version), plus some 3.1.1 brokers
   *             respond with 0x01 to a v5 CONNECT packet.
   */
  return reasonCode === 0x01 || (protocolVersion === 5 && reasonCode === 0x84);
}

export function isConnackAuthenticationError(
  protocolVersion: MqttProtocolVersion,
  reasonCode: number,
): boolean {
  if (protocolVersion === 4) {
    // 0x04 Bad User Name or Password, 0x05 Not Authorized.
    return reasonCode === 0x04 || reasonCode === 0x05;
  }

  /*
   * MQTT 5.0: 0x86 Bad User Name or Password, 0x87 Not Authorized,
   * 0x8C Bad Authentication Method.
   */
  return reasonCode === 0x86 || reasonCode === 0x87 || reasonCode === 0x8c;
}

export function isConnackTransientError(
  protocolVersion: MqttProtocolVersion,
  reasonCode: number,
): boolean {
  if (protocolVersion === 4) {
    // 0x03 Server Unavailable.
    return reasonCode === 0x03;
  }

  // MQTT 5.0: 0x88 Server Unavailable, 0x89 Server Busy, 0x92/0x97 quota/rate.
  return (
    reasonCode === 0x88 ||
    reasonCode === 0x89 ||
    reasonCode === 0x97 ||
    reasonCode === 0x9c ||
    reasonCode === 0x9d
  );
}

export function describeConnackReason(
  protocolVersion: MqttProtocolVersion,
  reasonCode: number,
): string {
  if (reasonCode === 0x00) {
    return "Connection accepted";
  }

  if (protocolVersion === 4) {
    const v4Reasons: Record<number, string> = {
      0x01: "Unacceptable protocol version",
      0x02: "Client identifier rejected",
      0x03: "Server unavailable",
      0x04: "Bad username or password",
      0x05: "Not authorized",
    };

    return (
      v4Reasons[reasonCode] || `CONNACK error 0x${reasonCode.toString(16)}`
    );
  }

  const v5Reasons: Record<number, string> = {
    0x01: "Unsupported protocol version",
    0x80: "Unspecified error",
    0x81: "Malformed packet",
    0x82: "Protocol error",
    0x83: "Implementation specific error",
    0x84: "Unsupported protocol version",
    0x85: "Client identifier not valid",
    0x86: "Bad username or password",
    0x87: "Not authorized",
    0x88: "Server unavailable",
    0x89: "Server busy",
    0x8a: "Banned",
    0x8c: "Bad authentication method",
    0x90: "Topic name invalid",
    0x95: "Packet too large",
    0x97: "Quota exceeded",
    0x99: "Payload format invalid",
    0x9a: "Retain not supported",
    0x9b: "QoS not supported",
    0x9c: "Use another server",
    0x9d: "Server moved",
    0x9f: "Connection rate exceeded",
  };

  return v5Reasons[reasonCode] || `CONNACK reason 0x${reasonCode.toString(16)}`;
}

/*
 * Minimal RFC 6455 WebSocket helpers for MQTT-over-WebSocket (`ws://`/`wss://`).
 */
export function buildWebSocketUpgradeRequest(data: {
  hostHeader: string;
  pathAndQuery: string;
  secWebSocketKey: string;
}): Buffer {
  const path: string = data.pathAndQuery || "/mqtt";
  const lines: Array<string> = [
    `GET ${path} HTTP/1.1`,
    `Host: ${data.hostHeader}`,
    "Upgrade: websocket",
    "Connection: Upgrade",
    `Sec-WebSocket-Key: ${data.secWebSocketKey}`,
    "Sec-WebSocket-Version: 13",
    "Sec-WebSocket-Protocol: mqtt",
    "",
    "",
  ];
  return Buffer.from(lines.join("\r\n"), "utf8");
}

export function computeWebSocketAcceptKey(secWebSocketKey: string): string {
  return crypto
    .createHash("sha1")
    .update(`${secWebSocketKey}${WS_GUID}`)
    .digest("base64");
}

export function encodeWebSocketClientFrame(
  payload: Buffer,
  opcode: number = 0x02,
): Buffer {
  const maskKey: Buffer = crypto.randomBytes(4);
  const length: number = payload.length;

  let headerLength: number = 2;
  if (length >= 126 && length <= 0xffff) {
    headerLength = 4;
  } else if (length > 0xffff) {
    headerLength = 10;
  }

  const out: Buffer = Buffer.allocUnsafe(headerLength + 4 + length);
  // FIN=1 | opcode
  out[0] = 0x80 | (opcode & 0x0f);

  if (length < 126) {
    out[1] = 0x80 | length;
  } else if (length <= 0xffff) {
    out[1] = 0x80 | 126;
    out.writeUInt16BE(length, 2);
  } else {
    out[1] = 0x80 | 127;
    out.writeBigUInt64BE(BigInt(length), 2);
  }

  maskKey.copy(out, headerLength);

  const dataOffset: number = headerLength + 4;
  for (let i: number = 0; i < length; i++) {
    out[dataOffset + i] = payload[i]! ^ maskKey[i % 4]!;
  }

  return out;
}

export interface DecodedWebSocketFrame {
  fin: boolean;
  opcode: number;
  payload: Buffer;
  bytesConsumed: number;
}

export function decodeNextWebSocketFrame(
  buffer: Buffer,
): DecodedWebSocketFrame | null {
  if (buffer.length < 2) {
    return null;
  }

  const firstByte: number = buffer[0]!;
  const secondByte: number = buffer[1]!;
  const fin: boolean = (firstByte & 0x80) !== 0;
  const opcode: number = firstByte & 0x0f;
  const masked: boolean = (secondByte & 0x80) !== 0;
  let payloadLength: number = secondByte & 0x7f;
  let offset: number = 2;

  if (payloadLength === 126) {
    if (buffer.length < 4) {
      return null;
    }
    payloadLength = buffer.readUInt16BE(2);
    offset = 4;
  } else if (payloadLength === 127) {
    if (buffer.length < 10) {
      return null;
    }
    const bigLen: bigint = buffer.readBigUInt64BE(2);
    if (bigLen > BigInt(16 * 1024 * 1024)) {
      throw new Error("WebSocket frame exceeds maximum allowed size.");
    }
    payloadLength = Number(bigLen);
    offset = 10;
  }

  let maskKey: Buffer | null = null;
  if (masked) {
    if (buffer.length < offset + 4) {
      return null;
    }
    maskKey = buffer.subarray(offset, offset + 4);
    offset += 4;
  }

  if (buffer.length < offset + payloadLength) {
    return null;
  }

  const payload: Buffer = Buffer.from(
    buffer.subarray(offset, offset + payloadLength),
  );

  if (maskKey) {
    for (let i: number = 0; i < payload.length; i++) {
      payload[i] = payload[i]! ^ maskKey[i % 4]!;
    }
  }

  return {
    fin,
    opcode,
    payload,
    bytesConsumed: offset + payloadLength,
  };
}
