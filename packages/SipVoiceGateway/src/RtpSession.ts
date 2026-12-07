import crypto from "crypto";
import dgram from "dgram";
import {
  decodeAlawBuffer,
  decodeMulawBuffer,
  encodeAlawBuffer,
  encodeMulawBuffer,
} from "./G711Codec";
import { GoertzelDtmfStream } from "./GoertzelDtmf";
import { NegotiatedCodec } from "./SdpParser";

/*
 * PURE-NODE RFC 3550 RTP + RFC 4733 DTMF MEDIA SESSION OVER UDP.
 *
 * Streams 20ms (160-sample @ 8000Hz) G.711 PCMU/PCMA RTP frames while
 * listening concurrently for:
 *   1. RFC 4733 telephone-event DTMF packets (primary, instant barge-in).
 *   2. In-band G.711 audio DTMF tones via GoertzelDtmfStream (fallback).
 */

const RTP_SAMPLES_PER_FRAME: number = 160; // 20ms at 8000 Hz
const RTP_FRAME_INTERVAL_MS: number = 20;

const RFC4733_EVENT_TO_DIGIT: Readonly<Record<number, string>> = {
  0: "0",
  1: "1",
  2: "2",
  3: "3",
  4: "4",
  5: "5",
  6: "6",
  7: "7",
  8: "8",
  9: "9",
  10: "*",
  11: "#",
  12: "A",
  13: "B",
  14: "C",
  15: "D",
};

export function encodeRtpPacket(data: {
  payloadType: number;
  marker: boolean;
  sequenceNumber: number;
  timestamp: number;
  ssrc: number;
  payload: Buffer;
}): Buffer {
  const header: Buffer = Buffer.alloc(12);
  header[0] = 0x80; // V=2, P=0, X=0, CC=0
  header[1] = (data.marker ? 0x80 : 0x00) | (data.payloadType & 0x7f);
  header.writeUInt16BE(data.sequenceNumber & 0xffff, 2);
  header.writeUInt32BE(data.timestamp >>> 0, 4);
  header.writeUInt32BE(data.ssrc >>> 0, 8);
  return Buffer.concat([header, data.payload]);
}

export function encodeRfc4733EventPacket(data: {
  payloadType: number;
  digit: string;
  endOfEvent: boolean;
  volume?: number | undefined;
  duration?: number | undefined;
  sequenceNumber: number;
  timestamp: number;
  ssrc: number;
}): Buffer {
  let eventCode: number = -1;

  for (const [codeStr, d] of Object.entries(RFC4733_EVENT_TO_DIGIT)) {
    if (d === data.digit.toUpperCase()) {
      eventCode = Number(codeStr);
      break;
    }
  }

  if (eventCode < 0) {
    throw new Error(`Unsupported RFC 4733 DTMF digit "${data.digit}".`);
  }

  const payload: Buffer = Buffer.alloc(4);
  payload[0] = eventCode & 0xff;
  payload[1] = (data.endOfEvent ? 0x80 : 0x00) | ((data.volume ?? 10) & 0x3f);
  payload.writeUInt16BE((data.duration ?? 800) & 0xffff, 2);

  return encodeRtpPacket({
    payloadType: data.payloadType,
    marker: !data.endOfEvent,
    sequenceNumber: data.sequenceNumber,
    timestamp: data.timestamp,
    ssrc: data.ssrc,
    payload,
  });
}

export class RtpSession {
  private socket: dgram.Socket | null = null;
  private localPort: number = 0;
  private readonly ssrc: number = crypto.randomBytes(4).readUInt32BE(0);
  private sequenceNumber: number = crypto.randomBytes(2).readUInt16BE(0);
  private timestamp: number = crypto.randomBytes(4).readUInt32BE(0);
  private remoteIp: string = "";
  private remotePort: number = 0;
  private codec: NegotiatedCodec = "PCMU";
  private codecPt: number = 0;
  private telephoneEventPt: number | null = 101;
  private lastRfc4733Timestamp: number = -1;
  private readonly goertzel: GoertzelDtmfStream = new GoertzelDtmfStream(2);
  private playbackStopped: boolean = false;
  private playbackTimer: ReturnType<typeof setInterval> | null = null;
  private playbackFinish: (() => void) | null = null;
  private dtmfListeners: Array<(digit: string) => void> = [];
  private isClosed: boolean = false;

  public async open(options?: {
    bindIp?: string | undefined;
    portMin?: number | undefined;
    portMax?: number | undefined;
  }): Promise<number> {
    const bindIp: string = options?.bindIp || "0.0.0.0";
    const sock: dgram.Socket = dgram.createSocket("udp4");
    this.socket = sock;

    sock.on("message", (msg: Buffer) => {
      this.handleIncomingRtp(msg);
    });

    sock.on("error", () => {
      // Errors on teardown are ignored; caller closes cleanly.
    });

    const minPort: number = options?.portMin ?? 0;
    const maxPort: number = options?.portMax ?? 0;

    if (minPort > 0 && maxPort >= minPort) {
      // Pick a random even RTP port within range (RFC 3550 convention).
      const startPort: number =
        minPort +
        2 *
          Math.floor(
            Math.random() * Math.max(1, Math.floor((maxPort - minPort) / 2)),
          );

      for (
        let candidate: number = startPort;
        candidate <= maxPort;
        candidate += 2
      ) {
        try {
          await new Promise<void>(
            (resolve: () => void, reject: (err: Error) => void) => {
              sock.once("error", reject);
              sock.bind(candidate, bindIp, () => {
                sock.removeListener("error", reject);
                resolve();
              });
            },
          );
          this.localPort = sock.address().port;
          return this.localPort;
        } catch {
          // Port in use; try next even port.
        }
      }
    }

    await new Promise<void>((resolve: () => void) => {
      sock.bind(0, bindIp, resolve);
    });

    this.localPort = sock.address().port;
    return this.localPort;
  }

  public getLocalPort(): number {
    return this.localPort;
  }

  public configureRemote(data: {
    remoteIp: string;
    remotePort: number;
    codec: NegotiatedCodec;
    codecPayloadType: number;
    telephoneEventPayloadType: number | null;
  }): void {
    this.remoteIp = data.remoteIp;
    this.remotePort = data.remotePort;
    this.codec = data.codec;
    this.codecPt = data.codecPayloadType;
    this.telephoneEventPt = data.telephoneEventPayloadType;
  }

  public onDtmf(listener: (digit: string) => void): void {
    this.dtmfListeners.push(listener);
  }

  private emitDtmf(digit: string): void {
    for (const listener of this.dtmfListeners) {
      listener(digit);
    }
  }

  private handleIncomingRtp(packet: Buffer): void {
    if (packet.length < 12) {
      return;
    }

    const version: number = (packet[0]! >> 6) & 0x03;

    if (version !== 2) {
      return;
    }

    const csrcCount: number = packet[0]! & 0x0f;
    const hasExtension: boolean = (packet[0]! & 0x10) !== 0;
    const payloadType: number = packet[1]! & 0x7f;
    const rtpTimestamp: number = packet.readUInt32BE(4);
    let offset: number = 12 + csrcCount * 4;

    if (hasExtension && offset + 4 <= packet.length) {
      const extWords: number = packet.readUInt16BE(offset + 2);
      offset += 4 + extWords * 4;
    }

    if (offset >= packet.length) {
      return;
    }

    const payload: Buffer = packet.subarray(offset);

    // 1. Primary: RFC 4733 telephone-event
    if (
      this.telephoneEventPt !== null &&
      payloadType === this.telephoneEventPt &&
      payload.length >= 4
    ) {
      const eventCode: number = payload[0]!;
      const isEnd: boolean = (payload[1]! & 0x80) !== 0;
      const digit: string | undefined = RFC4733_EVENT_TO_DIGIT[eventCode];

      if (digit && (isEnd || rtpTimestamp !== this.lastRfc4733Timestamp)) {
        if (rtpTimestamp !== this.lastRfc4733Timestamp) {
          this.lastRfc4733Timestamp = rtpTimestamp;
          this.emitDtmf(digit);
        }
      }
      return;
    }

    // 2. Fallback: In-band Goertzel DTMF detection on G.711 PCMU (PT 0) / PCMA (PT 8)
    if (payloadType === 0 || payloadType === 8) {
      const pcm: Int16Array =
        payloadType === 8
          ? decodeAlawBuffer(payload)
          : decodeMulawBuffer(payload);
      const digit: string | null = this.goertzel.pushFrame(pcm, 8000);

      if (digit) {
        this.emitDtmf(digit);
      }
    }
  }

  public stopPlayback(): void {
    this.playbackStopped = true;

    if (this.playbackTimer) {
      clearInterval(this.playbackTimer);
      this.playbackTimer = null;
    }

    if (this.playbackFinish) {
      const done: () => void = this.playbackFinish;
      this.playbackFinish = null;
      done();
    }
  }

  public async streamPcm16Audio(
    pcm16: Int16Array,
    options?: { frameIntervalMs?: number | undefined },
  ): Promise<void> {
    if (!this.socket || this.isClosed || !this.remoteIp || !this.remotePort) {
      return;
    }

    this.playbackStopped = false;
    const encoded: Buffer =
      this.codec === "PCMA"
        ? encodeAlawBuffer(pcm16)
        : encodeMulawBuffer(pcm16);

    const intervalMs: number =
      options?.frameIntervalMs ?? RTP_FRAME_INTERVAL_MS;
    const silenceByte: number = this.codec === "PCMA" ? 0xd5 : 0xff;
    let offset: number = 0;
    let firstFrame: boolean = true;

    await new Promise<void>((resolve: () => void) => {
      let resolved: boolean = false;
      const finish: () => void = (): void => {
        if (resolved) {
          return;
        }
        resolved = true;
        this.playbackFinish = null;
        if (this.playbackTimer) {
          clearInterval(this.playbackTimer);
          this.playbackTimer = null;
        }
        resolve();
      };

      this.playbackFinish = finish;

      const sendNextFrame: () => void = (): void => {
        if (
          this.playbackStopped ||
          this.isClosed ||
          !this.socket ||
          offset >= encoded.length
        ) {
          finish();
          return;
        }

        const chunk: Buffer = encoded.subarray(
          offset,
          Math.min(offset + RTP_SAMPLES_PER_FRAME, encoded.length),
        );
        offset += RTP_SAMPLES_PER_FRAME;

        const payload: Buffer =
          chunk.length === RTP_SAMPLES_PER_FRAME
            ? chunk
            : Buffer.concat([
                chunk,
                Buffer.alloc(RTP_SAMPLES_PER_FRAME - chunk.length, silenceByte),
              ]);

        const packet: Buffer = encodeRtpPacket({
          payloadType: this.codecPt,
          marker: firstFrame,
          sequenceNumber: this.sequenceNumber,
          timestamp: this.timestamp,
          ssrc: this.ssrc,
          payload,
        });
        firstFrame = false;
        this.sequenceNumber = (this.sequenceNumber + 1) & 0xffff;
        this.timestamp = (this.timestamp + RTP_SAMPLES_PER_FRAME) >>> 0;

        this.socket.send(packet, this.remotePort, this.remoteIp);
      };

      sendNextFrame();

      if (offset < encoded.length && !this.playbackStopped && !this.isClosed) {
        this.playbackTimer = setInterval(sendNextFrame, intervalMs);
        this.playbackTimer.unref?.();
      } else {
        finish();
      }
    });
  }

  public close(): void {
    if (this.isClosed) {
      return;
    }

    this.isClosed = true;
    this.stopPlayback();
    this.dtmfListeners = [];

    if (this.socket) {
      try {
        this.socket.close();
      } catch {
        // Already closed.
      }
      this.socket = null;
    }
  }
}
