import crypto from "crypto";
import dgram from "dgram";
import net from "net";
import os from "os";
import { RtpSession } from "./RtpSession";
import {
  formatSdpCryptoLine,
  generateSdpCryptoAttribute,
  parseSdpAnswer,
  ParsedSdpAnswer,
  SdpCryptoAttribute,
} from "./SdpParser";
import { signGatewayBody } from "./Server";
import SipClient, { SipBridgeLegResult, SipEndpointConfig } from "./SipClient";
import {
  extractSipStreamMessages,
  getSipHeader,
  parseSipMessage,
  serializeSipRequest,
  serializeSipResponse,
  SipMessage,
} from "./SipMessage";
import SrtpContext, { SipSrtpMode } from "./SrtpContext";
import TtsEngine from "./TtsEngine";

/*
 * PURE-NODE RFC 3261 INBOUND SIP UAS + B2BUA ACTION ENGINE (UDP & TCP).
 *
 * Accepts inbound SIP INVITE calls from any on-premises PBX (Wazo Platform,
 * Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio),
 * dispatches HMAC-SHA256 signed webhooks to OneUptime's Incoming Call Policy
 * endpoint (/notification/incoming-call/voice), executes the returned JSON
 * actions (offline TTS greeting, B2BUA SIP+RTP call bridging with ring timeout
 * and cascading escalation, hangup), and tears down calls cleanly with BYE/CANCEL.
 */

export type SipInboundTransportMode = "udp" | "tcp" | "both";

export interface SipInboundServerConfig {
  listenHost?: string | undefined;
  listenPort: number;
  transport?: SipInboundTransportMode | undefined;
  localIp?: string | undefined;
  allowedIps?: Array<string> | undefined;
  incomingCallWebhookUrl: string;
  gatewaySecret?: string | undefined;
  outboundSip?: SipEndpointConfig | undefined;
  rtpPortMin?: number | undefined;
  rtpPortMax?: number | undefined;
  srtpMode?: SipSrtpMode | undefined;
  frameIntervalMs?: number | undefined;
  tts: TtsEngine;
}

export type InboundCallAction =
  | {
      action: "say";
      text: string;
      language?: string | undefined;
    }
  | {
      action: "dial";
      to: string;
      from?: string | undefined;
      timeoutSeconds?: number | undefined;
      statusCallbackUrl?: string | undefined;
    }
  | {
      action: "hangup";
    };

interface ActiveInboundDialog {
  callId: string;
  fromHeader: string;
  toHeaderWithTag: string;
  remoteContactUri: string;
  viaTransport: "UDP" | "TCP";
  localIp: string;
  localSipPort: number;
  sendPacket: (buf: Buffer) => Promise<void>;
  rtp: RtpSession;
  abortController: AbortController;
  remoteEnded: boolean;
  cseq: number;
}

const SIP_USER_PATTERN: RegExp = /sips?:([^@;>\s]+)@/i;
const SIP_URI_IN_ANGLE_PATTERN: RegExp = /<(sips?:[^>]+)>/i;
const SIP_URI_BARE_PATTERN: RegExp = /(sips?:[^\s;>]+)/i;
const IPV4_MAPPED_PREFIX_PATTERN: RegExp = /^::ffff:/i;
const MAX_ACTION_ROUNDS: number = 25;

function normalizeIp(raw: string | undefined): string {
  return (raw || "").trim().replace(IPV4_MAPPED_PREFIX_PATTERN, "");
}

function detectLocalIp(peerIp: string): string {
  if (peerIp === "127.0.0.1" || peerIp === "::1") {
    return "127.0.0.1";
  }

  const ifaces: NodeJS.Dict<Array<os.NetworkInterfaceInfo>> =
    os.networkInterfaces();

  for (const entries of Object.values(ifaces)) {
    if (!entries) {
      continue;
    }

    for (const info of entries) {
      if (info.family === "IPv4" && !info.internal) {
        return info.address;
      }
    }
  }

  return "127.0.0.1";
}

export function extractSipUser(headerOrUri: string | undefined): string {
  const raw: string = (headerOrUri || "").trim();
  const match: RegExpExecArray | null = SIP_USER_PATTERN.exec(raw);
  return match ? match[1]!.trim() : "";
}

function extractSipContactUri(headerValue: string | undefined): string {
  const raw: string = (headerValue || "").trim();
  const angle: RegExpExecArray | null = SIP_URI_IN_ANGLE_PATTERN.exec(raw);
  if (angle) {
    return angle[1]!.trim();
  }
  const bare: RegExpExecArray | null = SIP_URI_BARE_PATTERN.exec(raw);
  return bare ? bare[1]!.trim() : "";
}

function buildNegotiatedSdpAnswer(data: {
  localIp: string;
  localRtpPort: number;
  offer: ParsedSdpAnswer;
  localCrypto?: SdpCryptoAttribute | undefined;
}): string {
  const sid: string = String(Math.floor(Date.now() / 1000));
  const payloadTypes: Array<string> = [String(data.offer.codecPayloadType)];
  const lines: Array<string> = [
    "v=0",
    `o=oneuptime ${sid} ${sid} IN IP4 ${data.localIp}`,
    "s=OneUptime Inbound SIP Gateway",
    `c=IN IP4 ${data.localIp}`,
    "t=0 0",
  ];

  if (data.offer.telephoneEventPayloadType !== null) {
    payloadTypes.push(String(data.offer.telephoneEventPayloadType));
  }

  const mediaProfile: string = data.localCrypto
    ? data.offer.mediaProtocol === "RTP/SAVP" ||
      data.offer.mediaProtocol === "RTP/SAVPF"
      ? data.offer.mediaProtocol
      : "RTP/AVP"
    : "RTP/AVP";

  lines.push(
    `m=audio ${data.localRtpPort} ${mediaProfile} ${payloadTypes.join(" ")}`,
  );
  lines.push(
    data.offer.codec === "PCMA"
      ? "a=rtpmap:8 PCMA/8000"
      : "a=rtpmap:0 PCMU/8000",
  );

  if (data.offer.telephoneEventPayloadType !== null) {
    lines.push(
      `a=rtpmap:${data.offer.telephoneEventPayloadType} telephone-event/8000`,
      `a=fmtp:${data.offer.telephoneEventPayloadType} 0-15`,
    );
  }

  if (data.localCrypto) {
    lines.push(formatSdpCryptoLine(data.localCrypto));
  }

  lines.push("a=ptime:20", "a=sendrecv", "");
  return lines.join("\r\n");
}

function randomBranch(): string {
  return `z9hG4bK${crypto.randomBytes(8).toString("hex")}`;
}

function randomTag(): string {
  return crypto.randomBytes(6).toString("hex");
}

function parseActionArray(rawText: string): Array<InboundCallAction> {
  if (!rawText || !rawText.trim()) {
    return [];
  }

  try {
    const parsed: unknown = JSON.parse(rawText);
    if (!Array.isArray(parsed)) {
      return [];
    }

    const actions: Array<InboundCallAction> = [];

    for (const item of parsed) {
      if (!item || typeof item !== "object") {
        continue;
      }

      const rec: Record<string, unknown> = item as Record<string, unknown>;
      const kind: string = String(rec["action"] || "").toLowerCase();

      if (kind === "say" && typeof rec["text"] === "string") {
        actions.push({
          action: "say",
          text: rec["text"],
          language:
            typeof rec["language"] === "string" ? rec["language"] : undefined,
        });
      } else if (kind === "dial" && typeof rec["to"] === "string") {
        actions.push({
          action: "dial",
          to: rec["to"],
          from: typeof rec["from"] === "string" ? rec["from"] : undefined,
          timeoutSeconds:
            typeof rec["timeoutSeconds"] === "number"
              ? rec["timeoutSeconds"]
              : undefined,
          statusCallbackUrl:
            typeof rec["statusCallbackUrl"] === "string"
              ? rec["statusCallbackUrl"]
              : undefined,
        });
      } else if (kind === "hangup") {
        actions.push({ action: "hangup" });
      }
    }

    return actions;
  } catch {
    return [];
  }
}

export default class SipInboundServer {
  private readonly config: SipInboundServerConfig;
  private readonly allowedIps: Set<string>;
  private udpSocket: dgram.Socket | null = null;
  private tcpServer: net.Server | null = null;
  private udpPort: number = 0;
  private tcpPort: number = 0;
  private readonly activeDialogs: Map<string, ActiveInboundDialog> = new Map();
  private readonly activeTcpSockets: Set<net.Socket> = new Set();

  public constructor(config: SipInboundServerConfig) {
    this.config = config;
    this.allowedIps = new Set(
      (config.allowedIps || [])
        .map((ip: string): string => {
          return normalizeIp(ip);
        })
        .filter(Boolean),
    );
  }

  public getUdpPort(): number {
    return this.udpPort;
  }

  public getTcpPort(): number {
    return this.tcpPort;
  }

  public async start(): Promise<{ udpPort: number; tcpPort: number }> {
    const bindHost: string = this.config.listenHost || "0.0.0.0";
    const mode: SipInboundTransportMode = this.config.transport || "both";

    if (mode === "udp" || mode === "both") {
      const sock: dgram.Socket = dgram.createSocket("udp4");
      this.udpSocket = sock;

      sock.on("message", (buf: Buffer, rinfo: dgram.RemoteInfo) => {
        const peerIp: string = normalizeIp(rinfo.address);
        const sendPacket: (resp: Buffer) => Promise<void> = (
          resp: Buffer,
        ): Promise<void> => {
          return new Promise<void>((resolve: () => void) => {
            if (!this.udpSocket) {
              resolve();
              return;
            }
            this.udpSocket.send(resp, rinfo.port, rinfo.address, () => {
              resolve();
            });
          });
        };

        try {
          const msg: SipMessage = parseSipMessage(buf);
          void this.handleSipMessage({
            msg,
            peerIp,
            transport: "UDP",
            localSipPort: this.udpPort,
            sendPacket,
          });
        } catch {
          // Ignore malformed UDP datagrams.
        }
      });

      await new Promise<void>((resolve: () => void) => {
        sock.bind(this.config.listenPort, bindHost, resolve);
      });
      this.udpPort = sock.address().port;
    }

    if (mode === "tcp" || mode === "both") {
      const server: net.Server = net.createServer((sock: net.Socket) => {
        this.activeTcpSockets.add(sock);
        const peerIp: string = normalizeIp(sock.remoteAddress);
        let streamBuf: Buffer = Buffer.alloc(0);

        const sendPacket: (resp: Buffer) => Promise<void> = (
          resp: Buffer,
        ): Promise<void> => {
          return new Promise<void>((resolve: () => void) => {
            if (sock.destroyed) {
              resolve();
              return;
            }
            sock.write(resp, () => {
              resolve();
            });
          });
        };

        sock.on("data", (chunk: Buffer) => {
          streamBuf =
            streamBuf.length === 0 ? chunk : Buffer.concat([streamBuf, chunk]);
          const { messages, remainder } = extractSipStreamMessages(streamBuf);
          streamBuf = remainder;

          for (const msg of messages) {
            void this.handleSipMessage({
              msg,
              peerIp,
              transport: "TCP",
              localSipPort: this.tcpPort,
              sendPacket,
            });
          }
        });

        sock.on("close", () => {
          this.activeTcpSockets.delete(sock);
        });
        sock.on("error", () => {
          this.activeTcpSockets.delete(sock);
        });
      });

      this.tcpServer = server;
      const tcpBindPort: number =
        mode === "both" && this.config.listenPort === 0
          ? 0
          : this.config.listenPort;
      await new Promise<void>((resolve: () => void) => {
        server.listen(tcpBindPort, bindHost, resolve);
      });
      this.tcpPort = (server.address() as { port: number }).port;
    }

    return { udpPort: this.udpPort, tcpPort: this.tcpPort };
  }

  public async stop(): Promise<void> {
    for (const dialog of this.activeDialogs.values()) {
      dialog.remoteEnded = true;
      dialog.abortController.abort();
      dialog.rtp.close();
    }
    this.activeDialogs.clear();

    for (const sock of this.activeTcpSockets) {
      sock.destroy();
    }
    this.activeTcpSockets.clear();

    if (this.udpSocket) {
      const sock: dgram.Socket = this.udpSocket;
      this.udpSocket = null;
      await new Promise<void>((resolve: () => void) => {
        try {
          sock.close(() => {
            resolve();
          });
        } catch {
          resolve();
        }
      });
    }

    if (this.tcpServer) {
      const srv: net.Server = this.tcpServer;
      this.tcpServer = null;
      await new Promise<void>((resolve: () => void) => {
        srv.close(() => {
          resolve();
        });
      });
    }
  }

  private isPeerAllowed(peerIp: string): boolean {
    if (this.allowedIps.size === 0) {
      return true;
    }
    return this.allowedIps.has(normalizeIp(peerIp));
  }

  private async handleSipMessage(ctx: {
    msg: SipMessage;
    peerIp: string;
    transport: "UDP" | "TCP";
    localSipPort: number;
    sendPacket: (buf: Buffer) => Promise<void>;
  }): Promise<void> {
    const { msg, peerIp, transport, localSipPort, sendPacket } = ctx;

    if (msg.isResponse || !msg.method) {
      return;
    }

    const via: string = getSipHeader(msg, "via") || "";
    const from: string = getSipHeader(msg, "from") || "";
    const to: string = getSipHeader(msg, "to") || "";
    const callId: string = getSipHeader(msg, "call-id") || crypto.randomUUID();
    const cseq: string = getSipHeader(msg, "cseq") || `1 ${msg.method}`;

    if (!this.isPeerAllowed(peerIp)) {
      await sendPacket(
        serializeSipResponse({
          statusCode: 403,
          reasonPhrase: "Forbidden",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", `${to};tag=${randomTag()}`],
            ["Call-ID", callId],
            ["CSeq", cseq],
          ],
        }),
      );
      return;
    }

    if (msg.method === "OPTIONS") {
      await sendPacket(
        serializeSipResponse({
          statusCode: 200,
          reasonPhrase: "OK",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", `${to};tag=${randomTag()}`],
            ["Call-ID", callId],
            ["CSeq", cseq],
            ["Allow", "INVITE, ACK, BYE, CANCEL, OPTIONS"],
          ],
        }),
      );
      return;
    }

    if (msg.method === "ACK") {
      return;
    }

    if (msg.method === "BYE" || msg.method === "CANCEL") {
      const existing: ActiveInboundDialog | undefined =
        this.activeDialogs.get(callId);

      if (existing) {
        existing.remoteEnded = true;
        existing.rtp.stopPlayback();
        existing.abortController.abort();
      }

      await sendPacket(
        serializeSipResponse({
          statusCode: 200,
          reasonPhrase: "OK",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", existing ? existing.toHeaderWithTag : to],
            ["Call-ID", callId],
            ["CSeq", cseq],
          ],
        }),
      );
      return;
    }

    if (msg.method !== "INVITE") {
      await sendPacket(
        serializeSipResponse({
          statusCode: 405,
          reasonPhrase: "Method Not Allowed",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", `${to};tag=${randomTag()}`],
            ["Call-ID", callId],
            ["CSeq", cseq],
          ],
        }),
      );
      return;
    }

    // Deduplicate retransmitted INVITE for an already-active call.
    if (this.activeDialogs.has(callId)) {
      return;
    }

    // 1. Provisional 100 Trying
    await sendPacket(
      serializeSipResponse({
        statusCode: 100,
        reasonPhrase: "Trying",
        headers: [
          ["Via", via],
          ["From", from],
          ["To", to],
          ["Call-ID", callId],
          ["CSeq", cseq],
        ],
      }),
    );

    let sdpOffer: ParsedSdpAnswer;
    try {
      sdpOffer = parseSdpAnswer(msg.body);
    } catch {
      await sendPacket(
        serializeSipResponse({
          statusCode: 488,
          reasonPhrase: "Not Acceptable Here",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", `${to};tag=${randomTag()}`],
            ["Call-ID", callId],
            ["CSeq", cseq],
          ],
        }),
      );
      return;
    }

    // Negotiate SDES-SRTP policy for inbound leg
    const srtpMode: SipSrtpMode =
      this.config.srtpMode || this.config.outboundSip?.srtpMode || "off";
    const remoteCrypto: SdpCryptoAttribute | undefined =
      sdpOffer.cryptoAttributes[0];
    const offerRequiresSrtp: boolean =
      sdpOffer.mediaProtocol === "RTP/SAVP" ||
      sdpOffer.mediaProtocol === "RTP/SAVPF";

    let localAnswerCrypto: SdpCryptoAttribute | undefined = undefined;
    let inboundSrtpPair: { send: SrtpContext; receive: SrtpContext } | null =
      null;

    if (srtpMode === "off") {
      if (offerRequiresSrtp) {
        await sendPacket(
          serializeSipResponse({
            statusCode: 488,
            reasonPhrase: "Not Acceptable Here",
            headers: [
              ["Via", via],
              ["From", from],
              ["To", `${to};tag=${randomTag()}`],
              ["Call-ID", callId],
              ["CSeq", cseq],
            ],
          }),
        );
        return;
      }
    } else if (remoteCrypto) {
      localAnswerCrypto = generateSdpCryptoAttribute(
        remoteCrypto.tag,
        remoteCrypto.suite,
      );
      inboundSrtpPair = {
        send: new SrtpContext({
          suite: localAnswerCrypto.suite,
          masterKey: localAnswerCrypto.masterKey,
          masterSalt: localAnswerCrypto.masterSalt,
        }),
        receive: new SrtpContext({
          suite: remoteCrypto.suite,
          masterKey: remoteCrypto.masterKey,
          masterSalt: remoteCrypto.masterSalt,
        }),
      };
    } else if (srtpMode === "required" || offerRequiresSrtp) {
      await sendPacket(
        serializeSipResponse({
          statusCode: 488,
          reasonPhrase: "Not Acceptable Here",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", `${to};tag=${randomTag()}`],
            ["Call-ID", callId],
            ["CSeq", cseq],
          ],
        }),
      );
      return;
    }

    const localIp: string = this.config.localIp || detectLocalIp(peerIp);
    const localTag: string = randomTag();
    const toWithTag: string = to.includes(";tag=")
      ? to
      : `${to};tag=${localTag}`;
    const rtp: RtpSession = new RtpSession();

    const localRtpPort: number = await rtp.open({
      bindIp: peerIp === "127.0.0.1" ? "127.0.0.1" : "0.0.0.0",
      portMin: this.config.rtpPortMin,
      portMax: this.config.rtpPortMax,
    });

    if (inboundSrtpPair) {
      rtp.configureSrtp(inboundSrtpPair);
    }

    rtp.configureRemote({
      remoteIp: sdpOffer.remoteIp,
      remotePort: sdpOffer.remoteRtpPort,
      codec: sdpOffer.codec,
      codecPayloadType: sdpOffer.codecPayloadType,
      telephoneEventPayloadType: sdpOffer.telephoneEventPayloadType,
    });

    const callerUser: string = extractSipUser(from) || "unknown";
    const calledUser: string =
      extractSipUser(msg.requestUri) || extractSipUser(to) || "unknown";
    const remoteContactUri: string =
      extractSipContactUri(getSipHeader(msg, "contact")) ||
      extractSipContactUri(from) ||
      `sip:${callerUser}@${peerIp}`;

    const dialog: ActiveInboundDialog = {
      callId,
      fromHeader: from,
      toHeaderWithTag: toWithTag,
      remoteContactUri,
      viaTransport: transport,
      localIp,
      localSipPort,
      sendPacket,
      rtp,
      abortController: new AbortController(),
      remoteEnded: false,
      cseq: 1,
    };

    this.activeDialogs.set(callId, dialog);

    // 2. Answer inbound INVITE with 180 Ringing then 200 OK + SDP
    await sendPacket(
      serializeSipResponse({
        statusCode: 180,
        reasonPhrase: "Ringing",
        headers: [
          ["Via", via],
          ["From", from],
          ["To", toWithTag],
          ["Call-ID", callId],
          ["CSeq", cseq],
        ],
      }),
    );

    const sdpAnswer: string = buildNegotiatedSdpAnswer({
      localIp,
      localRtpPort,
      offer: sdpOffer,
      localCrypto: localAnswerCrypto,
    });

    await sendPacket(
      serializeSipResponse({
        statusCode: 200,
        reasonPhrase: "OK",
        headers: [
          ["Via", via],
          ["From", from],
          ["To", toWithTag],
          ["Call-ID", callId],
          ["CSeq", cseq],
          ["Contact", `<sip:${calledUser}@${localIp}:${localSipPort}>`],
          ["Content-Type", "application/sdp"],
        ],
        body: sdpAnswer,
      }),
    );

    // 3. Drive OneUptime Incoming Call Policy webhook + B2BUA action loop
    void this.runInboundCallPolicy(dialog, callerUser, calledUser);
  }

  private async postSignedWebhook(
    url: string,
    payload: Record<string, unknown>,
  ): Promise<Array<InboundCallAction>> {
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
      const res: Response = await fetch(url, {
        method: "POST",
        headers,
        body: rawBody,
      });

      if (!res.ok) {
        return [{ action: "hangup" }];
      }

      const text: string = await res.text();
      return parseActionArray(text);
    } catch {
      return [{ action: "hangup" }];
    }
  }

  private async runInboundCallPolicy(
    dialog: ActiveInboundDialog,
    callerNumber: string,
    calledNumber: string,
  ): Promise<void> {
    try {
      let actions: Array<InboundCallAction> = await this.postSignedWebhook(
        this.config.incomingCallWebhookUrl,
        {
          callId: dialog.callId,
          from: callerNumber,
          to: calledNumber,
        },
      );

      let round: number = 0;

      while (actions.length > 0 && round < MAX_ACTION_ROUNDS) {
        round++;
        let nextRoundActions: Array<InboundCallAction> = [];
        let shouldHangup: boolean = false;

        for (const step of actions) {
          if (dialog.remoteEnded || dialog.abortController.signal.aborted) {
            shouldHangup = true;
            break;
          }

          if (step.action === "say") {
            const pcm: Int16Array =
              await this.config.tts.synthesizeToPcm16Mono8k(
                step.text,
                step.language,
              );
            if (!dialog.remoteEnded) {
              await dialog.rtp.streamPcm16Audio(pcm, {
                frameIntervalMs: this.config.frameIntervalMs,
              });
            }
          } else if (step.action === "dial") {
            const dialResult: SipBridgeLegResult = await this.executeDialAction(
              dialog,
              step,
            );

            if (step.statusCallbackUrl) {
              nextRoundActions = await this.postSignedWebhook(
                step.statusCallbackUrl,
                {
                  callId: dialog.callId,
                  status: dialResult.status,
                  duration: dialResult.durationSeconds,
                  callerHungUp: dialResult.callerHungUp || dialog.remoteEnded,
                },
              );
            } else {
              shouldHangup = true;
            }
            break;
          } else if (step.action === "hangup") {
            shouldHangup = true;
            break;
          }
        }

        if (shouldHangup || dialog.remoteEnded) {
          break;
        }

        actions = nextRoundActions;
      }

      if (!dialog.remoteEnded) {
        await this.sendCallerBye(dialog);
      }
    } finally {
      this.activeDialogs.delete(dialog.callId);
      dialog.rtp.close();
    }
  }

  private async executeDialAction(
    dialog: ActiveInboundDialog,
    step: Extract<InboundCallAction, { action: "dial" }>,
  ): Promise<SipBridgeLegResult> {
    if (!this.config.outboundSip) {
      return {
        status: "failed",
        sipStatusCode: 503,
        durationSeconds: 0,
        callerHungUp: dialog.remoteEnded,
      };
    }

    const client: SipClient = new SipClient(
      this.config.outboundSip,
      this.config.tts,
    );

    return await client.dialBridgeLeg({
      to: step.to,
      from: step.from,
      timeoutSeconds: step.timeoutSeconds ?? 30,
      callerRtp: dialog.rtp,
      abortSignal: dialog.abortController.signal,
    });
  }

  private async sendCallerBye(dialog: ActiveInboundDialog): Promise<void> {
    const byeCSeq: number = dialog.cseq++;
    const byePdu: Buffer = serializeSipRequest({
      method: "BYE",
      requestUri: dialog.remoteContactUri,
      headers: [
        [
          "Via",
          `SIP/2.0/${dialog.viaTransport} ${dialog.localIp}:${dialog.localSipPort};branch=${randomBranch()};rport`,
        ],
        ["Max-Forwards", "70"],
        ["From", dialog.toHeaderWithTag],
        ["To", dialog.fromHeader],
        ["Call-ID", dialog.callId],
        ["CSeq", `${byeCSeq} BYE`],
      ],
    });
    await dialog.sendPacket(byePdu).catch(() => {});
  }
}
