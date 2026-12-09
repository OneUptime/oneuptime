import crypto from "crypto";
import dgram from "dgram";
import net from "net";
import os from "os";
import tls from "tls";
import { bridgeRtpSessions, RtpSession } from "./RtpSession";
import {
  buildSdpOffer,
  generateDefaultSdesOffers,
  parseSdpAnswer,
  ParsedSdpAnswer,
  SdpCryptoAttribute,
} from "./SdpParser";
import {
  buildSipDigestAuthorization,
  parseSipDigestChallenge,
  SipDigestChallenge,
} from "./SipDigestAuth";
import {
  extractSipStreamMessages,
  extractTagFromHeader,
  getSipHeader,
  parseCSeqHeader,
  parseSipMessage,
  serializeSipRequest,
  serializeSipResponse,
  SipMessage,
} from "./SipMessage";
import SrtpContext, { scrubSdpCryptoKeys, SipSrtpMode } from "./SrtpContext";
import TtsEngine from "./TtsEngine";

/*
 * PURE-NODE RFC 3261 SIP USER AGENT CLIENT (UDP, TCP, AND TLS).
 *
 * Places outbound SIP calls directly to any on-premises PBX (Asterisk,
 * FreePBX, Cisco CUCM, Avaya, 3CX, FreeSWITCH, Kamailio), negotiates SDP +
 * G.711 RTP, speaks local offline TTS audio, captures RFC 4733 / Goertzel
 * DTMF digits with barge-in, and terminates cleanly with BYE.
 */

export type SipTransportKind = "udp" | "tcp" | "tls";

export interface SipEndpointConfig {
  pbxHost: string;
  pbxPort: number;
  transport: SipTransportKind;
  domain?: string | undefined;
  username?: string | undefined;
  password?: string | undefined;
  fromNumber?: string | undefined;
  localIp?: string | undefined;
  customCaPem?: string | undefined;
  rejectUnauthorized?: boolean | undefined;
  rtpPortMin?: number | undefined;
  rtpPortMax?: number | undefined;
  srtpMode?: SipSrtpMode | undefined;
}

export interface SipCallInput {
  callId?: string | undefined;
  to: string;
  from?: string | undefined;
  message: string;
  language?: string | undefined;
  repeatCount?: number | undefined;
  dtmfTimeoutMs?: number | undefined;
  ringTimeoutMs?: number | undefined;
  frameIntervalMs?: number | undefined;
  onDtmf?: ((digit: string) => Promise<void> | void) | undefined;
}

export interface SipCallResult {
  callId: string;
  outcome: "answered" | "busy" | "no-answer" | "failed";
  sipStatusCode: number;
  statusMessage: string;
  dtmfDigit?: string | undefined;
  durationSeconds: number;
}

export interface SipBridgeLegInput {
  to: string;
  from?: string | undefined;
  timeoutSeconds: number;
  callerRtp: RtpSession;
  abortSignal?: AbortSignal | undefined;
}

export interface SipBridgeLegResult {
  status: "completed" | "busy" | "no-answer" | "failed" | "canceled";
  sipStatusCode: number;
  durationSeconds: number;
  callerHungUp: boolean;
}

export interface SipTransportHandle {
  localAddress: string;
  localPort: number;
  transportName: "UDP" | "TCP" | "TLS";
  send(buf: Buffer): Promise<void>;
  onMessage(handler: (msg: SipMessage) => void): void;
  close(): void;
}

function detectLocalIp(targetHost: string): string {
  if (targetHost === "127.0.0.1" || targetHost === "localhost") {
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

function stripNonSipUserChars(target: string): string {
  return (target || "").trim().replace(/\s+/g, "");
}

function negotiateOutboundSrtp(
  srtpMode: SipSrtpMode,
  localOffers: Array<SdpCryptoAttribute>,
  answer: ParsedSdpAnswer,
): { send: SrtpContext; receive: SrtpContext } | null {
  if (srtpMode === "off") {
    return null;
  }

  for (const remoteAttr of answer.cryptoAttributes) {
    const localMatch: SdpCryptoAttribute | undefined =
      localOffers.find((l: SdpCryptoAttribute): boolean => {
        return l.tag === remoteAttr.tag && l.suite === remoteAttr.suite;
      }) ||
      localOffers.find((l: SdpCryptoAttribute): boolean => {
        return l.suite === remoteAttr.suite;
      });

    if (localMatch) {
      return {
        send: new SrtpContext({
          suite: localMatch.suite,
          masterKey: localMatch.masterKey,
          masterSalt: localMatch.masterSalt,
        }),
        receive: new SrtpContext({
          suite: remoteAttr.suite,
          masterKey: remoteAttr.masterKey,
          masterSalt: remoteAttr.masterSalt,
        }),
      };
    }
  }

  if (srtpMode === "required") {
    throw new Error(
      "SRTP is required by policy, but the remote peer did not negotiate a matching SDES-SRTP crypto suite.",
    );
  }

  return null;
}

function randomBranch(): string {
  return `z9hG4bK${crypto.randomBytes(8).toString("hex")}`;
}

function randomTag(): string {
  return crypto.randomBytes(6).toString("hex");
}

export function openSipTransport(
  config: SipEndpointConfig,
  connectTimeoutMs: number,
): Promise<SipTransportHandle> {
  if (config.transport === "udp") {
    return new Promise((resolve: (handle: SipTransportHandle) => void) => {
      const sock: dgram.Socket = dgram.createSocket("udp4");
      const handlers: Array<(msg: SipMessage) => void> = [];

      sock.on("message", (buf: Buffer) => {
        try {
          const parsed: SipMessage = parseSipMessage(buf);
          for (const h of handlers) {
            h(parsed);
          }
        } catch {
          // Ignore malformed UDP datagrams.
        }
      });

      const bindIp: string =
        config.pbxHost === "127.0.0.1" ? "127.0.0.1" : "0.0.0.0";

      sock.bind(0, bindIp, () => {
        const addr: { address: string; port: number } = sock.address();
        const advertisedIp: string =
          config.localIp ||
          (addr.address === "0.0.0.0"
            ? detectLocalIp(config.pbxHost)
            : addr.address);

        resolve({
          localAddress: advertisedIp,
          localPort: addr.port,
          transportName: "UDP",
          send: (buf: Buffer): Promise<void> => {
            return new Promise((res: () => void, rej: (err: Error) => void) => {
              sock.send(
                buf,
                config.pbxPort,
                config.pbxHost,
                (err: Error | null) => {
                  if (err) {
                    rej(err);
                    return;
                  }
                  res();
                },
              );
            });
          },
          onMessage: (handler: (msg: SipMessage) => void): void => {
            handlers.push(handler);
          },
          close: (): void => {
            try {
              sock.close();
            } catch {
              // Ignore double-close.
            }
          },
        });
      });
    });
  }

  return new Promise(
    (
      resolve: (handle: SipTransportHandle) => void,
      reject: (err: Error) => void,
    ) => {
      let settled: boolean = false;
      const handlers: Array<(msg: SipMessage) => void> = [];
      let streamBuf: Buffer = Buffer.alloc(0);

      const onConnected: (sock: net.Socket | tls.TLSSocket) => void = (
        sock: net.Socket | tls.TLSSocket,
      ): void => {
        if (settled) {
          return;
        }
        settled = true;
        clearTimeout(timer);

        sock.on("data", (chunk: Buffer) => {
          streamBuf =
            streamBuf.length === 0 ? chunk : Buffer.concat([streamBuf, chunk]);
          const { messages, remainder } = extractSipStreamMessages(streamBuf);
          streamBuf = remainder;

          for (const msg of messages) {
            for (const h of handlers) {
              h(msg);
            }
          }
        });

        const advertisedIp: string =
          config.localIp ||
          sock.localAddress?.replace(/^::ffff:/, "") ||
          detectLocalIp(config.pbxHost);

        resolve({
          localAddress: advertisedIp,
          localPort: sock.localPort || 5060,
          transportName: config.transport === "tls" ? "TLS" : "TCP",
          send: (buf: Buffer): Promise<void> => {
            return new Promise((res: () => void, rej: (err: Error) => void) => {
              if (sock.destroyed) {
                rej(new Error("SIP socket closed."));
                return;
              }
              sock.write(buf, (err?: Error | null) => {
                if (err) {
                  rej(err);
                  return;
                }
                res();
              });
            });
          },
          onMessage: (handler: (msg: SipMessage) => void): void => {
            handlers.push(handler);
          },
          close: (): void => {
            sock.removeAllListeners();
            sock.destroy();
          },
        });
      };

      let sock: net.Socket | tls.TLSSocket;

      if (config.transport === "tls") {
        const tlsOpts: tls.ConnectionOptions = {
          host: config.pbxHost,
          port: config.pbxPort,
          rejectUnauthorized: config.rejectUnauthorized !== false,
        };

        if (net.isIP(config.pbxHost) === 0) {
          tlsOpts.servername = config.pbxHost;
        }

        if (config.customCaPem) {
          tlsOpts.ca = [...tls.rootCertificates, config.customCaPem];
        }

        sock = tls.connect(tlsOpts, () => {
          onConnected(sock);
        });
      } else {
        sock = net.connect(
          { host: config.pbxHost, port: config.pbxPort },
          () => {
            onConnected(sock);
          },
        );
      }

      const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
        if (settled) {
          return;
        }
        settled = true;
        sock.destroy();
        reject(
          new Error(`SIP connection timed out after ${connectTimeoutMs}ms.`),
        );
      }, connectTimeoutMs);
      timer.unref?.();

      sock.once("error", (err: Error) => {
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

export default class SipClient {
  private readonly endpoint: SipEndpointConfig;
  private readonly tts: TtsEngine;

  public constructor(endpoint: SipEndpointConfig, tts: TtsEngine) {
    this.endpoint = endpoint;
    this.tts = tts;
  }

  public async pingOptions(timeoutMs: number = 5_000): Promise<{
    ok: boolean;
    statusCode: number;
    reason: string;
  }> {
    const transport: SipTransportHandle = await openSipTransport(
      this.endpoint,
      timeoutMs,
    );

    try {
      const domain: string = this.endpoint.domain || this.endpoint.pbxHost;
      const callId: string = `${crypto.randomUUID()}@${transport.localAddress}`;
      const fromUser: string = this.endpoint.username || "oneuptime";
      const reqUri: string = `sip:${domain}`;
      const branch: string = randomBranch();

      const pdu: Buffer = serializeSipRequest({
        method: "OPTIONS",
        requestUri: reqUri,
        headers: [
          [
            "Via",
            `SIP/2.0/${transport.transportName} ${transport.localAddress}:${transport.localPort};branch=${branch};rport`,
          ],
          ["Max-Forwards", "70"],
          ["From", `<sip:${fromUser}@${domain}>;tag=${randomTag()}`],
          ["To", `<${reqUri}>`],
          ["Call-ID", callId],
          ["CSeq", "1 OPTIONS"],
          [
            "Contact",
            `<sip:${fromUser}@${transport.localAddress}:${transport.localPort}>`,
          ],
          ["Accept", "application/sdp"],
        ],
      });

      const resp: SipMessage = await new Promise<SipMessage>(
        (resolve: (m: SipMessage) => void, reject: (err: Error) => void) => {
          const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
            reject(new Error("SIP OPTIONS ping timed out."));
          }, timeoutMs);
          timer.unref?.();

          transport.onMessage((msg: SipMessage) => {
            if (msg.isResponse && getSipHeader(msg, "call-id") === callId) {
              clearTimeout(timer);
              resolve(msg);
            }
          });

          void transport.send(pdu).catch((err: unknown) => {
            clearTimeout(timer);
            reject(err instanceof Error ? err : new Error(String(err)));
          });
        },
      );

      const code: number = resp.statusCode || 0;
      return {
        ok: code >= 200 && code < 500,
        statusCode: code,
        reason: resp.reasonPhrase || "",
      };
    } finally {
      transport.close();
    }
  }

  public async placeCall(input: SipCallInput): Promise<SipCallResult> {
    const startedAt: number = Date.now();
    const ringTimeoutMs: number = input.ringTimeoutMs ?? 30_000;
    const dtmfTimeoutMs: number = input.dtmfTimeoutMs ?? 8_000;
    const repeatCount: number = Math.max(1, input.repeatCount ?? 1);

    const transport: SipTransportHandle = await openSipTransport(
      this.endpoint,
      10_000,
    );
    const rtp: RtpSession = new RtpSession();

    const domain: string = this.endpoint.domain || this.endpoint.pbxHost;
    const toUser: string = stripNonSipUserChars(input.to);
    const fromUser: string = stripNonSipUserChars(
      input.from ||
        this.endpoint.fromNumber ||
        this.endpoint.username ||
        "oneuptime",
    );
    const sipCallId: string =
      input.callId || `${crypto.randomUUID()}@${transport.localAddress}`;
    const fromTag: string = randomTag();
    const requestUri: string = `sip:${toUser}@${domain}`;
    const fromHeader: string = `<sip:${fromUser}@${domain}>;tag=${fromTag}`;
    const toHeaderBase: string = `<sip:${toUser}@${domain}>`;
    const contactHeader: string = `<sip:${fromUser}@${transport.localAddress}:${transport.localPort}>`;

    let cseq: number = 1;
    let toTag: string = "";
    let remoteByeReceived: boolean = false;
    let capturedDtmf: string | undefined = undefined;
    let resolveDtmfOrBye: (() => void) | null = null;

    try {
      const localRtpPort: number = await rtp.open({
        bindIp: this.endpoint.pbxHost === "127.0.0.1" ? "127.0.0.1" : "0.0.0.0",
        portMin: this.endpoint.rtpPortMin,
        portMax: this.endpoint.rtpPortMax,
      });

      const srtpMode: SipSrtpMode = this.endpoint.srtpMode || "off";
      const localSdesOffers: Array<SdpCryptoAttribute> =
        srtpMode !== "off" ? generateDefaultSdesOffers() : [];

      const sdpOffer: string = buildSdpOffer({
        localIp: transport.localAddress,
        localRtpPort,
        srtpMode,
        cryptoAttributes: localSdesOffers,
      });

      // Synthesize offline TTS audio up front so playback starts instantaneously on 200 OK.
      const pcmAudio: Int16Array = await this.tts.synthesizeToPcm16Mono8k(
        input.message,
        input.language,
      );

      const sendAck: (
        ackCSeq: number,
        ackToHeader: string,
        ackBranch?: string,
      ) => Promise<void> = async (
        ackCSeq: number,
        ackToHeader: string,
        ackBranch?: string,
      ): Promise<void> => {
        const ackPdu: Buffer = serializeSipRequest({
          method: "ACK",
          requestUri,
          headers: [
            [
              "Via",
              `SIP/2.0/${transport.transportName} ${transport.localAddress}:${transport.localPort};branch=${ackBranch || randomBranch()};rport`,
            ],
            ["Max-Forwards", "70"],
            ["From", fromHeader],
            ["To", ackToHeader],
            ["Call-ID", sipCallId],
            ["CSeq", `${ackCSeq} ACK`],
            ["Contact", contactHeader],
          ],
        });
        await transport.send(ackPdu);
      };

      const sendInviteAndWaitFinal: (
        authHeader?: [string, string],
      ) => Promise<SipMessage> = (
        authHeader?: [string, string],
      ): Promise<SipMessage> => {
        const inviteCSeq: number = cseq++;
        const branch: string = randomBranch();
        const headers: Array<[string, string]> = [
          [
            "Via",
            `SIP/2.0/${transport.transportName} ${transport.localAddress}:${transport.localPort};branch=${branch};rport`,
          ],
          ["Max-Forwards", "70"],
          ["From", fromHeader],
          ["To", toHeaderBase],
          ["Call-ID", sipCallId],
          ["CSeq", `${inviteCSeq} INVITE`],
          ["Contact", contactHeader],
          ["User-Agent", "OneUptime-SipVoiceGateway/1.0"],
          ["Content-Type", "application/sdp"],
        ];

        if (authHeader) {
          headers.push(authHeader);
        }

        const invitePdu: Buffer = serializeSipRequest({
          method: "INVITE",
          requestUri,
          headers,
          body: sdpOffer,
        });

        return new Promise<SipMessage>(
          (resolve: (m: SipMessage) => void, reject: (err: Error) => void) => {
            let done: boolean = false;
            const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
              if (!done) {
                done = true;
                reject(new Error("SIP INVITE ring timeout."));
              }
            }, ringTimeoutMs);
            timer.unref?.();

            transport.onMessage((msg: SipMessage) => {
              if (done || !msg.isResponse) {
                return;
              }

              if (getSipHeader(msg, "call-id") !== sipCallId) {
                return;
              }

              const parsedCSeq: { seq: number; method: string } | null =
                parseCSeqHeader(getSipHeader(msg, "cseq"));

              if (
                !parsedCSeq ||
                parsedCSeq.seq !== inviteCSeq ||
                parsedCSeq.method !== "INVITE"
              ) {
                return;
              }

              const code: number = msg.statusCode || 0;

              if (code >= 100 && code < 200) {
                // Provisional response (100 Trying / 180 Ringing / 183 Session Progress)
                return;
              }

              done = true;
              clearTimeout(timer);
              resolve(msg);
            });

            void transport.send(invitePdu).catch((err: unknown) => {
              if (!done) {
                done = true;
                clearTimeout(timer);
                reject(err instanceof Error ? err : new Error(String(err)));
              }
            });
          },
        );
      };

      // Listen for remote BYE requests once connected.
      transport.onMessage((msg: SipMessage) => {
        if (
          !msg.isResponse &&
          msg.method === "BYE" &&
          getSipHeader(msg, "call-id") === sipCallId
        ) {
          remoteByeReceived = true;
          rtp.stopPlayback();
          const okBye: Buffer = serializeSipResponse({
            statusCode: 200,
            reasonPhrase: "OK",
            headers: [
              ["Via", getSipHeader(msg, "via") || ""],
              ["From", getSipHeader(msg, "from") || ""],
              ["To", getSipHeader(msg, "to") || ""],
              ["Call-ID", sipCallId],
              ["CSeq", getSipHeader(msg, "cseq") || "1 BYE"],
            ],
          });
          void transport.send(okBye).catch(() => {});
          resolveDtmfOrBye?.();
        }
      });

      // Step 1: Initial INVITE
      let finalResp: SipMessage = await sendInviteAndWaitFinal();
      let statusCode: number = finalResp.statusCode || 0;

      // Step 2: Handle 401 Unauthorized / 407 Proxy Authentication Required
      if (statusCode === 401 || statusCode === 407) {
        const respTo: string = getSipHeader(finalResp, "to") || toHeaderBase;
        await sendAck(cseq - 1, respTo);

        const challengeHeaderName: string =
          statusCode === 401 ? "www-authenticate" : "proxy-authenticate";
        const authHeaderName: string =
          statusCode === 401 ? "Authorization" : "Proxy-Authorization";
        const rawChallenge: string | undefined = getSipHeader(
          finalResp,
          challengeHeaderName,
        );

        if (
          !rawChallenge ||
          !this.endpoint.username ||
          this.endpoint.password === undefined
        ) {
          return {
            callId: sipCallId,
            outcome: "failed",
            sipStatusCode: statusCode,
            statusMessage: `SIP authentication failed (HTTP/SIP ${statusCode}).`,
            durationSeconds: 0,
          };
        }

        const challenge: SipDigestChallenge =
          parseSipDigestChallenge(rawChallenge);
        const authValue: string = buildSipDigestAuthorization({
          challenge,
          username: this.endpoint.username,
          password: this.endpoint.password,
          method: "INVITE",
          uri: requestUri,
        });

        finalResp = await sendInviteAndWaitFinal([authHeaderName, authValue]);
        statusCode = finalResp.statusCode || 0;
      }

      const finalToHeader: string =
        getSipHeader(finalResp, "to") || toHeaderBase;
      toTag = extractTagFromHeader(finalToHeader);

      // Handle non-2xx final SIP response
      if (statusCode < 200 || statusCode >= 300) {
        await sendAck(cseq - 1, finalToHeader);
        const outcome: SipCallResult["outcome"] =
          statusCode === 486 || statusCode === 600
            ? "busy"
            : statusCode === 480 || statusCode === 408 || statusCode === 404
              ? "no-answer"
              : "failed";
        return {
          callId: sipCallId,
          outcome,
          sipStatusCode: statusCode,
          statusMessage:
            `SIP ${statusCode} ${finalResp.reasonPhrase || ""}`.trim(),
          durationSeconds: 0,
        };
      }

      // Step 3: 200 OK -> parse SDP answer, negotiate SRTP if configured, configure RTP, send ACK
      const answeredAt: number = Date.now();
      const sdpAnswer: ParsedSdpAnswer = parseSdpAnswer(finalResp.body);

      try {
        const srtpPair: { send: SrtpContext; receive: SrtpContext } | null =
          negotiateOutboundSrtp(srtpMode, localSdesOffers, sdpAnswer);
        if (srtpPair) {
          rtp.configureSrtp(srtpPair);
        }
      } catch (srtpErr: unknown) {
        await sendAck(cseq - 1, finalToHeader);
        const byeCSeq: number = cseq++;
        const byeTo: string = toTag
          ? `${toHeaderBase};tag=${toTag}`
          : finalToHeader;
        const byePdu: Buffer = serializeSipRequest({
          method: "BYE",
          requestUri,
          headers: [
            [
              "Via",
              `SIP/2.0/${transport.transportName} ${transport.localAddress}:${transport.localPort};branch=${randomBranch()};rport`,
            ],
            ["Max-Forwards", "70"],
            ["From", fromHeader],
            ["To", byeTo],
            ["Call-ID", sipCallId],
            ["CSeq", `${byeCSeq} BYE`],
            ["Contact", contactHeader],
          ],
        });
        await transport.send(byePdu).catch(() => {});
        return {
          callId: sipCallId,
          outcome: "failed",
          sipStatusCode: 488,
          statusMessage: scrubSdpCryptoKeys(
            srtpErr instanceof Error ? srtpErr.message : String(srtpErr),
          ),
          durationSeconds: 0,
        };
      }

      rtp.configureRemote({
        remoteIp: sdpAnswer.remoteIp,
        remotePort: sdpAnswer.remoteRtpPort,
        codec: sdpAnswer.codec,
        codecPayloadType: sdpAnswer.codecPayloadType,
        telephoneEventPayloadType: sdpAnswer.telephoneEventPayloadType,
      });

      await sendAck(cseq - 1, finalToHeader);

      // Listen for DTMF digits (barge-in immediately stops playback)
      rtp.onDtmf((digit: string) => {
        if (!capturedDtmf) {
          capturedDtmf = digit;
          rtp.stopPlayback();
          resolveDtmfOrBye?.();
        }
      });

      const waitForDtmfWindow: () => Promise<void> = (): Promise<void> => {
        return new Promise<void>((resolve: () => void) => {
          const waitTimer: ReturnType<typeof setTimeout> = setTimeout(() => {
            resolveDtmfOrBye = null;
            resolve();
          }, dtmfTimeoutMs);
          waitTimer.unref?.();

          resolveDtmfOrBye = (): void => {
            clearTimeout(waitTimer);
            resolveDtmfOrBye = null;
            resolve();
          };
        });
      };

      // Step 4: Stream offline TTS audio + wait for DTMF or timeout
      for (let attempt: number = 0; attempt < repeatCount; attempt++) {
        if (capturedDtmf || remoteByeReceived) {
          break;
        }

        await rtp.streamPcm16Audio(pcmAudio, {
          frameIntervalMs: input.frameIntervalMs,
        });

        if (capturedDtmf || remoteByeReceived) {
          break;
        }

        // Wait for DTMF keypress window after audio finishes
        await waitForDtmfWindow();
      }

      if (capturedDtmf && input.onDtmf) {
        await input.onDtmf(capturedDtmf);
      }

      // Step 5: Send BYE if callee didn't hang up first
      if (!remoteByeReceived) {
        const byeCSeq: number = cseq++;
        const byeTo: string = toTag
          ? `${toHeaderBase};tag=${toTag}`
          : finalToHeader;
        const byePdu: Buffer = serializeSipRequest({
          method: "BYE",
          requestUri,
          headers: [
            [
              "Via",
              `SIP/2.0/${transport.transportName} ${transport.localAddress}:${transport.localPort};branch=${randomBranch()};rport`,
            ],
            ["Max-Forwards", "70"],
            ["From", fromHeader],
            ["To", byeTo],
            ["Call-ID", sipCallId],
            ["CSeq", `${byeCSeq} BYE`],
            ["Contact", contactHeader],
          ],
        });
        await transport.send(byePdu).catch(() => {});
      }

      const durationSeconds: number = Math.max(
        1,
        Math.round((Date.now() - answeredAt) / 1000),
      );

      return {
        callId: sipCallId,
        outcome: "answered",
        sipStatusCode: 200,
        statusMessage: capturedDtmf
          ? `Call answered; callee pressed DTMF ${capturedDtmf}.`
          : "Call answered and alert message spoken.",
        dtmfDigit: capturedDtmf,
        durationSeconds,
      };
    } catch (err: unknown) {
      const msg: string = err instanceof Error ? err.message : String(err);
      return {
        callId: sipCallId,
        outcome: msg.toLowerCase().includes("timeout") ? "no-answer" : "failed",
        sipStatusCode: msg.toLowerCase().includes("timeout") ? 408 : 500,
        statusMessage: msg,
        durationSeconds: Math.round((Date.now() - startedAt) / 1000),
      };
    } finally {
      rtp.close();
      transport.close();
    }
  }

  /*
   * Places an outbound B2BUA SIP leg to an on-call responder and bridges
   * bidirectional G.711 RTP audio with an already-answered inbound caller leg.
   * Sends RFC 3261 CANCEL if timeoutSeconds expires or caller hangs up mid-ring,
   * and sends BYE when either side terminates after answer.
   */
  public async dialBridgeLeg(
    input: SipBridgeLegInput,
  ): Promise<SipBridgeLegResult> {
    if (input.abortSignal?.aborted) {
      return {
        status: "canceled",
        sipStatusCode: 487,
        durationSeconds: 0,
        callerHungUp: true,
      };
    }

    const ringTimeoutMs: number = Math.max(1_000, input.timeoutSeconds * 1000);
    const transport: SipTransportHandle = await openSipTransport(
      this.endpoint,
      Math.min(10_000, ringTimeoutMs),
    );
    const calleeRtp: RtpSession = new RtpSession();

    const domain: string = this.endpoint.domain || this.endpoint.pbxHost;
    const toUser: string = stripNonSipUserChars(input.to);
    const fromUser: string = stripNonSipUserChars(
      input.from ||
        this.endpoint.fromNumber ||
        this.endpoint.username ||
        "oneuptime",
    );
    const sipCallId: string = `${crypto.randomUUID()}@${transport.localAddress}`;
    const fromTag: string = randomTag();
    const requestUri: string = `sip:${toUser}@${domain}`;
    const fromHeader: string = `<sip:${fromUser}@${domain}>;tag=${fromTag}`;
    const toHeaderBase: string = `<sip:${toUser}@${domain}>`;
    const contactHeader: string = `<sip:${fromUser}@${transport.localAddress}:${transport.localPort}>`;

    let cseq: number = 1;
    let unbridge: (() => void) | null = null;

    try {
      const localRtpPort: number = await calleeRtp.open({
        bindIp: this.endpoint.pbxHost === "127.0.0.1" ? "127.0.0.1" : "0.0.0.0",
        portMin: this.endpoint.rtpPortMin,
        portMax: this.endpoint.rtpPortMax,
      });

      const srtpMode: SipSrtpMode = this.endpoint.srtpMode || "off";
      const localSdesOffers: Array<SdpCryptoAttribute> =
        srtpMode !== "off" ? generateDefaultSdesOffers() : [];

      const sdpOffer: string = buildSdpOffer({
        localIp: transport.localAddress,
        localRtpPort,
        srtpMode,
        cryptoAttributes: localSdesOffers,
      });

      const sendAck: (
        ackCSeq: number,
        ackToHeader: string,
      ) => Promise<void> = async (
        ackCSeq: number,
        ackToHeader: string,
      ): Promise<void> => {
        const ackPdu: Buffer = serializeSipRequest({
          method: "ACK",
          requestUri,
          headers: [
            [
              "Via",
              `SIP/2.0/${transport.transportName} ${transport.localAddress}:${transport.localPort};branch=${randomBranch()};rport`,
            ],
            ["Max-Forwards", "70"],
            ["From", fromHeader],
            ["To", ackToHeader],
            ["Call-ID", sipCallId],
            ["CSeq", `${ackCSeq} ACK`],
            ["Contact", contactHeader],
          ],
        });
        await transport.send(ackPdu).catch(() => {});
      };

      const sendCancel: (
        cancelCSeq: number,
        inviteBranch: string,
      ) => Promise<void> = async (
        cancelCSeq: number,
        inviteBranch: string,
      ): Promise<void> => {
        const cancelPdu: Buffer = serializeSipRequest({
          method: "CANCEL",
          requestUri,
          headers: [
            [
              "Via",
              `SIP/2.0/${transport.transportName} ${transport.localAddress}:${transport.localPort};branch=${inviteBranch};rport`,
            ],
            ["Max-Forwards", "70"],
            ["From", fromHeader],
            ["To", toHeaderBase],
            ["Call-ID", sipCallId],
            ["CSeq", `${cancelCSeq} CANCEL`],
          ],
        });
        await transport.send(cancelPdu).catch(() => {});
      };

      interface InviteOutcome {
        response?: SipMessage | undefined;
        timedOut?: boolean | undefined;
        abortedByCaller?: boolean | undefined;
      }

      const sendInvite: (
        authHeader?: [string, string],
      ) => Promise<InviteOutcome> = (
        authHeader?: [string, string],
      ): Promise<InviteOutcome> => {
        const inviteCSeq: number = cseq++;
        const branch: string = randomBranch();
        const headers: Array<[string, string]> = [
          [
            "Via",
            `SIP/2.0/${transport.transportName} ${transport.localAddress}:${transport.localPort};branch=${branch};rport`,
          ],
          ["Max-Forwards", "70"],
          ["From", fromHeader],
          ["To", toHeaderBase],
          ["Call-ID", sipCallId],
          ["CSeq", `${inviteCSeq} INVITE`],
          ["Contact", contactHeader],
          ["User-Agent", "OneUptime-SipVoiceGateway/1.0"],
          ["Content-Type", "application/sdp"],
        ];

        if (authHeader) {
          headers.push(authHeader);
        }

        const invitePdu: Buffer = serializeSipRequest({
          method: "INVITE",
          requestUri,
          headers,
          body: sdpOffer,
        });

        return new Promise<InviteOutcome>(
          (resolve: (r: InviteOutcome) => void) => {
            let done: boolean = false;

            const finish: (outcome: InviteOutcome) => void = (
              outcome: InviteOutcome,
            ): void => {
              if (done) {
                return;
              }
              done = true;
              clearTimeout(timer);
              input.abortSignal?.removeEventListener("abort", onAbort);
              resolve(outcome);
            };

            const onAbort: () => void = (): void => {
              void sendCancel(inviteCSeq, branch).finally(() => {
                finish({ abortedByCaller: true });
              });
            };

            if (input.abortSignal?.aborted) {
              finish({ abortedByCaller: true });
              return;
            }

            input.abortSignal?.addEventListener("abort", onAbort, {
              once: true,
            });

            const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
              void sendCancel(inviteCSeq, branch).finally(() => {
                finish({ timedOut: true });
              });
            }, ringTimeoutMs);
            timer.unref?.();

            transport.onMessage((msg: SipMessage) => {
              if (done || !msg.isResponse) {
                return;
              }

              if (getSipHeader(msg, "call-id") !== sipCallId) {
                return;
              }

              const parsedCSeq: { seq: number; method: string } | null =
                parseCSeqHeader(getSipHeader(msg, "cseq"));

              if (
                !parsedCSeq ||
                parsedCSeq.seq !== inviteCSeq ||
                parsedCSeq.method !== "INVITE"
              ) {
                return;
              }

              const code: number = msg.statusCode || 0;
              if (code >= 100 && code < 200) {
                return;
              }

              finish({ response: msg });
            });

            void transport.send(invitePdu).catch(() => {
              finish({});
            });
          },
        );
      };

      let outcome: InviteOutcome = await sendInvite();

      if (outcome.abortedByCaller) {
        return {
          status: "canceled",
          sipStatusCode: 487,
          durationSeconds: 0,
          callerHungUp: true,
        };
      }

      if (outcome.timedOut) {
        return {
          status: "no-answer",
          sipStatusCode: 408,
          durationSeconds: 0,
          callerHungUp: false,
        };
      }

      let finalResp: SipMessage | undefined = outcome.response;
      let statusCode: number = finalResp?.statusCode || 500;

      if (finalResp && (statusCode === 401 || statusCode === 407)) {
        const respTo: string = getSipHeader(finalResp, "to") || toHeaderBase;
        await sendAck(cseq - 1, respTo);

        const challengeHeaderName: string =
          statusCode === 401 ? "www-authenticate" : "proxy-authenticate";
        const authHeaderName: string =
          statusCode === 401 ? "Authorization" : "Proxy-Authorization";
        const rawChallenge: string | undefined = getSipHeader(
          finalResp,
          challengeHeaderName,
        );

        if (
          !rawChallenge ||
          !this.endpoint.username ||
          this.endpoint.password === undefined
        ) {
          return {
            status: "failed",
            sipStatusCode: statusCode,
            durationSeconds: 0,
            callerHungUp: false,
          };
        }

        const challenge: SipDigestChallenge =
          parseSipDigestChallenge(rawChallenge);
        const authValue: string = buildSipDigestAuthorization({
          challenge,
          username: this.endpoint.username,
          password: this.endpoint.password,
          method: "INVITE",
          uri: requestUri,
        });

        outcome = await sendInvite([authHeaderName, authValue]);
        if (outcome.abortedByCaller) {
          return {
            status: "canceled",
            sipStatusCode: 487,
            durationSeconds: 0,
            callerHungUp: true,
          };
        }
        if (outcome.timedOut) {
          return {
            status: "no-answer",
            sipStatusCode: 408,
            durationSeconds: 0,
            callerHungUp: false,
          };
        }
        finalResp = outcome.response;
        statusCode = finalResp?.statusCode || 500;
      }

      if (!finalResp) {
        return {
          status: "failed",
          sipStatusCode: 500,
          durationSeconds: 0,
          callerHungUp: false,
        };
      }

      const finalToHeader: string =
        getSipHeader(finalResp, "to") || toHeaderBase;

      if (statusCode < 200 || statusCode >= 300) {
        await sendAck(cseq - 1, finalToHeader);
        const status: SipBridgeLegResult["status"] =
          statusCode === 486 || statusCode === 600
            ? "busy"
            : statusCode === 480 || statusCode === 408 || statusCode === 404
              ? "no-answer"
              : statusCode === 487
                ? "canceled"
                : "failed";
        return {
          status,
          sipStatusCode: statusCode,
          durationSeconds: 0,
          callerHungUp: Boolean(input.abortSignal?.aborted),
        };
      }

      // 200 OK -> configure callee RTP (+ SRTP), send ACK, and bridge bidirectional audio!
      const answeredAt: number = Date.now();
      const sdpAnswer: ParsedSdpAnswer = parseSdpAnswer(finalResp.body);

      try {
        const srtpPair: { send: SrtpContext; receive: SrtpContext } | null =
          negotiateOutboundSrtp(srtpMode, localSdesOffers, sdpAnswer);
        if (srtpPair) {
          calleeRtp.configureSrtp(srtpPair);
        }
      } catch {
        await sendAck(cseq - 1, finalToHeader);
        const failToTag: string = extractTagFromHeader(finalToHeader);
        const byeCSeq: number = cseq++;
        const byePdu: Buffer = serializeSipRequest({
          method: "BYE",
          requestUri,
          headers: [
            [
              "Via",
              `SIP/2.0/${transport.transportName} ${transport.localAddress}:${transport.localPort};branch=${randomBranch()};rport`,
            ],
            ["Max-Forwards", "70"],
            ["From", fromHeader],
            [
              "To",
              failToTag ? `${toHeaderBase};tag=${failToTag}` : finalToHeader,
            ],
            ["Call-ID", sipCallId],
            ["CSeq", `${byeCSeq} BYE`],
            ["Contact", contactHeader],
          ],
        });
        await transport.send(byePdu).catch(() => {});
        return {
          status: "failed",
          sipStatusCode: 488,
          durationSeconds: 0,
          callerHungUp: false,
        };
      }

      calleeRtp.configureRemote({
        remoteIp: sdpAnswer.remoteIp,
        remotePort: sdpAnswer.remoteRtpPort,
        codec: sdpAnswer.codec,
        codecPayloadType: sdpAnswer.codecPayloadType,
        telephoneEventPayloadType: sdpAnswer.telephoneEventPayloadType,
      });

      await sendAck(cseq - 1, finalToHeader);
      unbridge = bridgeRtpSessions(input.callerRtp, calleeRtp);

      const toTag: string = extractTagFromHeader(finalToHeader);
      const callerHungUpAfterAnswer: boolean = await new Promise<boolean>(
        (resolve: (callerEnded: boolean) => void) => {
          let ended: boolean = false;

          const finishCall: (callerEnded: boolean) => void = (
            callerEnded: boolean,
          ): void => {
            if (ended) {
              return;
            }
            ended = true;
            input.abortSignal?.removeEventListener("abort", onCallerBye);
            resolve(callerEnded);
          };

          const onCallerBye: () => void = (): void => {
            const byeCSeq: number = cseq++;
            const byeTo: string = toTag
              ? `${toHeaderBase};tag=${toTag}`
              : finalToHeader;
            const byePdu: Buffer = serializeSipRequest({
              method: "BYE",
              requestUri,
              headers: [
                [
                  "Via",
                  `SIP/2.0/${transport.transportName} ${transport.localAddress}:${transport.localPort};branch=${randomBranch()};rport`,
                ],
                ["Max-Forwards", "70"],
                ["From", fromHeader],
                ["To", byeTo],
                ["Call-ID", sipCallId],
                ["CSeq", `${byeCSeq} BYE`],
                ["Contact", contactHeader],
              ],
            });
            void transport
              .send(byePdu)
              .catch(() => {})
              .finally(() => {
                finishCall(true);
              });
          };

          if (input.abortSignal?.aborted) {
            onCallerBye();
            return;
          }

          input.abortSignal?.addEventListener("abort", onCallerBye, {
            once: true,
          });

          transport.onMessage((msg: SipMessage) => {
            if (
              !msg.isResponse &&
              msg.method === "BYE" &&
              getSipHeader(msg, "call-id") === sipCallId
            ) {
              const okBye: Buffer = serializeSipResponse({
                statusCode: 200,
                reasonPhrase: "OK",
                headers: [
                  ["Via", getSipHeader(msg, "via") || ""],
                  ["From", getSipHeader(msg, "from") || ""],
                  ["To", getSipHeader(msg, "to") || ""],
                  ["Call-ID", sipCallId],
                  ["CSeq", getSipHeader(msg, "cseq") || "1 BYE"],
                ],
              });
              void transport
                .send(okBye)
                .catch(() => {})
                .finally(() => {
                  finishCall(false);
                });
            }
          });
        },
      );

      const durationSeconds: number = Math.max(
        1,
        Math.round((Date.now() - answeredAt) / 1000),
      );

      return {
        status: "completed",
        sipStatusCode: 200,
        durationSeconds,
        callerHungUp: callerHungUpAfterAnswer,
      };
    } catch {
      return {
        status: "failed",
        sipStatusCode: 500,
        durationSeconds: 0,
        callerHungUp: Boolean(input.abortSignal?.aborted),
      };
    } finally {
      unbridge?.();
      calleeRtp.close();
      transport.close();
    }
  }
}
