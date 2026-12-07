import assert from "node:assert/strict";
import dgram from "dgram";
import http from "http";
import net from "net";
import { after, before, beforeEach, describe, it } from "node:test";
import {
  encodeAlawBuffer,
  encodeMulawBuffer,
  generateSineTonePcm16,
} from "../src/G711Codec";
import { encodeRtpPacket } from "../src/RtpSession";
import {
  buildSdpOffer,
  parseSdpAnswer,
  ParsedSdpAnswer,
} from "../src/SdpParser";
import { verifyGatewaySignature } from "../src/Server";
import SipInboundServer, { extractSipUser } from "../src/SipInboundServer";
import {
  extractSipStreamMessages,
  getSipHeader,
  parseSipMessage,
  serializeSipRequest,
  serializeSipResponse,
  SipMessage,
} from "../src/SipMessage";
import TtsEngine from "../src/TtsEngine";

function readHttpBody(req: http.IncomingMessage): Promise<string> {
  return new Promise(
    (resolve: (b: string) => void, reject: (err: Error) => void) => {
      const chunks: Array<Buffer> = [];
      req.on("data", (chunk: Buffer) => {
        chunks.push(chunk);
      });
      req.on("end", () => {
        resolve(Buffer.concat(chunks).toString("utf8"));
      });
      req.on("error", reject);
    },
  );
}

interface RecordedWebhook {
  path: string;
  signature: string | undefined;
  rawBody: string;
  json: Record<string, unknown>;
}

void describe("SipInboundServer live UDP/TCP SIP UAS + B2BUA RTP bridge", () => {
  const secret: string = "inbound-sip-hmac-secret";
  let webhookServer: http.Server;
  let webhookBaseUrl: string;
  let recordedWebhooks: Array<RecordedWebhook> = [];
  let webhookHandler: (
    pathname: string,
    json: Record<string, unknown>,
  ) => Array<Record<string, unknown>> = (): Array<Record<string, unknown>> => {
    return [{ action: "hangup" }];
  };

  before(async () => {
    webhookServer = http.createServer(
      (req: http.IncomingMessage, res: http.ServerResponse) => {
        void (async (): Promise<void> => {
          const rawBody: string = await readHttpBody(req);
          const pathname: string = (req.url || "/").split("?")[0] || "/";
          const sig: string | undefined =
            typeof req.headers["x-oneuptime-signature"] === "string"
              ? req.headers["x-oneuptime-signature"]
              : undefined;
          const json: Record<string, unknown> = JSON.parse(
            rawBody || "{}",
          ) as Record<string, unknown>;
          recordedWebhooks.push({
            path: pathname,
            signature: sig,
            rawBody,
            json,
          });
          const actions: Array<Record<string, unknown>> = webhookHandler(
            pathname,
            json,
          );
          const respText: string = JSON.stringify(actions);
          res.writeHead(200, {
            "Content-Type": "application/json",
            "Content-Length": Buffer.byteLength(respText, "utf8"),
          });
          res.end(respText);
        })();
      },
    );

    await new Promise<void>((resolve: () => void) => {
      webhookServer.listen(0, "127.0.0.1", resolve);
    });
    const port: number = (webhookServer.address() as { port: number }).port;
    webhookBaseUrl = `http://127.0.0.1:${port}`;
  });

  beforeEach(() => {
    recordedWebhooks = [];
  });

  after(async () => {
    await new Promise<void>((resolve: () => void) => {
      webhookServer.closeAllConnections?.();
      webhookServer.close(() => {
        resolve();
      });
    });
  });

  void it("extracts SIP user / phone numbers cleanly from SIP headers and URIs", () => {
    assert.equal(
      extractSipUser('"Alice" <sip:+14155550100@wazo.corp.local>;tag=123'),
      "+14155550100",
    );
    assert.equal(extractSipUser("sips:1001@pbx.internal:5061"), "1001");
    assert.equal(extractSipUser("invalid"), "");
  });

  void it("answers SIP OPTIONS with 200 OK and blocks disallowed peer IPs with 403 Forbidden", async () => {
    const server: SipInboundServer = new SipInboundServer({
      listenHost: "127.0.0.1",
      listenPort: 0,
      transport: "udp",
      allowedIps: ["10.99.99.99"],
      incomingCallWebhookUrl: `${webhookBaseUrl}/voice`,
      gatewaySecret: secret,
      tts: new TtsEngine({ enginePreference: "synthetic" }),
    });
    const { udpPort } = await server.start();

    const sock: dgram.Socket = dgram.createSocket("udp4");
    await new Promise<void>((resolve: () => void) => {
      sock.bind(0, "127.0.0.1", resolve);
    });

    try {
      const optPdu: Buffer = serializeSipRequest({
        method: "OPTIONS",
        requestUri: `sip:127.0.0.1:${udpPort}`,
        headers: [
          [
            "Via",
            `SIP/2.0/UDP 127.0.0.1:${sock.address().port};branch=z9hG4bKopt1`,
          ],
          ["From", "<sip:wazo@127.0.0.1>;tag=f1"],
          ["To", "<sip:oneuptime@127.0.0.1>"],
          ["Call-ID", "opt-blocked@127.0.0.1"],
          ["CSeq", "1 OPTIONS"],
        ],
      });

      const forbiddenResp: SipMessage = await new Promise<SipMessage>(
        (resolve: (m: SipMessage) => void) => {
          sock.once("message", (buf: Buffer) => {
            resolve(parseSipMessage(buf));
          });
          sock.send(optPdu, udpPort, "127.0.0.1");
        },
      );
      assert.equal(forbiddenResp.statusCode, 403);
    } finally {
      sock.close();
      await server.stop();
    }

    // Now allow 127.0.0.1 and confirm OPTIONS -> 200 OK
    const allowedServer: SipInboundServer = new SipInboundServer({
      listenHost: "127.0.0.1",
      listenPort: 0,
      transport: "udp",
      allowedIps: ["127.0.0.1"],
      incomingCallWebhookUrl: `${webhookBaseUrl}/voice`,
      gatewaySecret: secret,
      tts: new TtsEngine({ enginePreference: "synthetic" }),
    });
    const { udpPort: okPort } = await allowedServer.start();
    const sock2: dgram.Socket = dgram.createSocket("udp4");
    await new Promise<void>((resolve: () => void) => {
      sock2.bind(0, "127.0.0.1", resolve);
    });

    try {
      const optPdu: Buffer = serializeSipRequest({
        method: "OPTIONS",
        requestUri: `sip:127.0.0.1:${okPort}`,
        headers: [
          [
            "Via",
            `SIP/2.0/UDP 127.0.0.1:${sock2.address().port};branch=z9hG4bKopt2`,
          ],
          ["From", "<sip:wazo@127.0.0.1>;tag=f2"],
          ["To", "<sip:oneuptime@127.0.0.1>"],
          ["Call-ID", "opt-ok@127.0.0.1"],
          ["CSeq", "1 OPTIONS"],
        ],
      });

      const okResp: SipMessage = await new Promise<SipMessage>(
        (resolve: (m: SipMessage) => void) => {
          sock2.once("message", (buf: Buffer) => {
            resolve(parseSipMessage(buf));
          });
          sock2.send(optPdu, okPort, "127.0.0.1");
        },
      );
      assert.equal(okResp.statusCode, 200);
      assert.ok((getSipHeader(okResp, "allow") || "").includes("INVITE"));
    } finally {
      sock2.close();
      await allowedServer.stop();
    }
  });

  void it("answers inbound UDP INVITE, plays offline TTS greeting, escalates on 486 Busy, bridges live bidirectional RTP with PCMU<->PCMA transcoding, and sends BYE", async () => {
    // 1. Spin up mock on-prem PBX for outbound B2BUA legs (Engineer #1 = 486 Busy, Engineer #2 = 200 OK with PCMA!)
    const pbxSock: dgram.Socket = dgram.createSocket("udp4");
    const eng2RtpSock: dgram.Socket = dgram.createSocket("udp4");
    const eng2ReceivedRtp: Array<Buffer> = [];
    let eng2GotBye: boolean = false;
    let eng2GatewayRtpIp: string = "127.0.0.1";
    let eng2GatewayRtpPort: number = 0;

    await new Promise<void>((resolve: () => void) => {
      eng2RtpSock.bind(0, "127.0.0.1", resolve);
    });
    const eng2RtpPort: number = eng2RtpSock.address().port;

    eng2RtpSock.on("message", (pkt: Buffer) => {
      eng2ReceivedRtp.push(pkt);
    });

    pbxSock.on("message", (buf: Buffer, rinfo: dgram.RemoteInfo) => {
      const msg: SipMessage = parseSipMessage(buf);
      if (msg.isResponse || !msg.method) {
        return;
      }

      const via: string = getSipHeader(msg, "via") || "";
      const from: string = getSipHeader(msg, "from") || "";
      const to: string = getSipHeader(msg, "to") || "";
      const callId: string = getSipHeader(msg, "call-id") || "";
      const cseq: string = getSipHeader(msg, "cseq") || "";

      if (msg.method === "INVITE") {
        const dialedUser: string = extractSipUser(msg.requestUri);

        if (dialedUser === "+15550001001") {
          // Engineer #1 is busy -> triggers escalation!
          pbxSock.send(
            serializeSipResponse({
              statusCode: 486,
              reasonPhrase: "Busy Here",
              headers: [
                ["Via", via],
                ["From", from],
                ["To", `${to};tag=eng1busy`],
                ["Call-ID", callId],
                ["CSeq", cseq],
              ],
            }),
            rinfo.port,
            rinfo.address,
          );
          return;
        }

        // Engineer #2 answers using PCMA (PT 8) while caller uses PCMU (PT 0) -> tests transcoding!
        const offer: ParsedSdpAnswer = parseSdpAnswer(msg.body);
        eng2GatewayRtpIp = offer.remoteIp;
        eng2GatewayRtpPort = offer.remoteRtpPort;

        const eng2Sdp: string = [
          "v=0",
          "o=wazo 1 1 IN IP4 127.0.0.1",
          "s=Engineer2",
          "c=IN IP4 127.0.0.1",
          "t=0 0",
          `m=audio ${eng2RtpPort} RTP/AVP 8`,
          "a=rtpmap:8 PCMA/8000",
          "",
        ].join("\r\n");

        pbxSock.send(
          serializeSipResponse({
            statusCode: 200,
            reasonPhrase: "OK",
            headers: [
              ["Via", via],
              ["From", from],
              ["To", `${to};tag=eng2ok`],
              ["Call-ID", callId],
              ["CSeq", cseq],
              ["Content-Type", "application/sdp"],
            ],
            body: eng2Sdp,
          }),
          rinfo.port,
          rinfo.address,
        );

        // Stream 2 PCMA frames from Engineer #2 to Caller, then wait for Caller's RTP and hang up cleanly!
        setTimeout(() => {
          const alaw: Buffer = encodeAlawBuffer(
            generateSineTonePcm16(20, 600, 8000),
          );
          const pkt: Buffer = encodeRtpPacket({
            payloadType: 8,
            marker: true,
            sequenceNumber: 10,
            timestamp: 160,
            ssrc: 0x22222222,
            payload: alaw,
          });
          eng2RtpSock.send(pkt, eng2GatewayRtpPort, eng2GatewayRtpIp);
        }, 30);

        setTimeout(() => {
          const bye: Buffer = serializeSipRequest({
            method: "BYE",
            requestUri: `sip:oneuptime@${rinfo.address}:${rinfo.port}`,
            headers: [
              [
                "Via",
                `SIP/2.0/UDP 127.0.0.1:${pbxSock.address().port};branch=z9hG4bKeng2bye`,
              ],
              ["From", `${to};tag=eng2ok`],
              ["To", from],
              ["Call-ID", callId],
              ["CSeq", "2 BYE"],
            ],
          });
          eng2GotBye = true;
          pbxSock.send(bye, rinfo.port, rinfo.address);
        }, 120);
      }
    });

    await new Promise<void>((resolve: () => void) => {
      pbxSock.bind(0, "127.0.0.1", resolve);
    });
    const pbxPort: number = pbxSock.address().port;

    // 2. Configure mock OneUptime Incoming Call Policy webhook server
    webhookHandler = (
      pathname: string,
      json: Record<string, unknown>,
    ): Array<Record<string, unknown>> => {
      if (pathname === "/voice") {
        return [
          {
            action: "say",
            text: "Connecting you to on call",
            language: "en-US",
          },
          {
            action: "dial",
            to: "+15550001001",
            from: "+14155550100",
            timeoutSeconds: 5,
            statusCallbackUrl: `${webhookBaseUrl}/dial-status/step1`,
          },
        ];
      }

      if (pathname === "/dial-status/step1" && json["status"] === "busy") {
        return [
          { action: "say", text: "Trying next engineer", language: "en-US" },
          {
            action: "dial",
            to: "+15550001002",
            from: "+14155550100",
            timeoutSeconds: 5,
            statusCallbackUrl: `${webhookBaseUrl}/dial-status/step2`,
          },
        ];
      }

      return [{ action: "hangup" }];
    };

    // 3. Start SipInboundServer
    const inbound: SipInboundServer = new SipInboundServer({
      listenHost: "127.0.0.1",
      listenPort: 0,
      transport: "udp",
      incomingCallWebhookUrl: `${webhookBaseUrl}/voice`,
      gatewaySecret: secret,
      frameIntervalMs: 5,
      outboundSip: {
        pbxHost: "127.0.0.1",
        pbxPort,
        transport: "udp",
        fromNumber: "+14155550100",
      },
      tts: new TtsEngine({ enginePreference: "synthetic" }),
    });
    const { udpPort: inboundPort } = await inbound.start();

    // 4. Simulate inbound caller PBX sending INVITE (PCMU PT 0) + RTP audio!
    const callerSipSock: dgram.Socket = dgram.createSocket("udp4");
    const callerRtpSock: dgram.Socket = dgram.createSocket("udp4");
    const callerReceivedRtp: Array<Buffer> = [];
    let callerSaw200: boolean = false;
    let callerReceivedBye: boolean = false;
    let gwRtpIp: string = "127.0.0.1";
    let gwRtpPort: number = 0;

    await new Promise<void>((resolve: () => void) => {
      callerRtpSock.bind(0, "127.0.0.1", resolve);
    });
    await new Promise<void>((resolve: () => void) => {
      callerSipSock.bind(0, "127.0.0.1", resolve);
    });
    const callerSipPort: number = callerSipSock.address().port;
    const callerRtpPort: number = callerRtpSock.address().port;

    callerRtpSock.on("message", (pkt: Buffer) => {
      callerReceivedRtp.push(pkt);
    });

    const byeDone: Promise<void> = new Promise<void>((resolve: () => void) => {
      callerSipSock.on("message", (buf: Buffer) => {
        const msg: SipMessage = parseSipMessage(buf);
        if (msg.isResponse && msg.statusCode === 200 && !callerSaw200) {
          callerSaw200 = true;
          const answer: ParsedSdpAnswer = parseSdpAnswer(msg.body);
          gwRtpIp = answer.remoteIp;
          gwRtpPort = answer.remoteRtpPort;

          // Send ACK
          const ack: Buffer = serializeSipRequest({
            method: "ACK",
            requestUri: `sip:+14155550100@127.0.0.1:${inboundPort}`,
            headers: [
              [
                "Via",
                `SIP/2.0/UDP 127.0.0.1:${callerSipPort};branch=z9hG4bKack1`,
              ],
              ["From", "<sip:+19998887777@wazo.local>;tag=caller1"],
              ["To", getSipHeader(msg, "to") || ""],
              ["Call-ID", "inbound-call-1@wazo.local"],
              ["CSeq", "1 ACK"],
            ],
          });
          callerSipSock.send(ack, inboundPort, "127.0.0.1");

          // Periodically send Caller PCMU RTP packets so Engineer #2 receives transcoded PCMA!
          const mulaw: Buffer = encodeMulawBuffer(
            generateSineTonePcm16(20, 440, 8000),
          );
          let seq: number = 1;
          const rtpSender: ReturnType<typeof setInterval> = setInterval(() => {
            if (callerReceivedBye) {
              clearInterval(rtpSender);
              return;
            }
            const pkt: Buffer = encodeRtpPacket({
              payloadType: 0,
              marker: seq === 1,
              sequenceNumber: seq++,
              timestamp: seq * 160,
              ssrc: 0x11111111,
              payload: mulaw,
            });
            callerRtpSock.send(pkt, gwRtpPort, gwRtpIp);
          }, 15);
          rtpSender.unref?.();
        } else if (!msg.isResponse && msg.method === "BYE") {
          callerReceivedBye = true;
          callerSipSock.send(
            serializeSipResponse({
              statusCode: 200,
              reasonPhrase: "OK",
              headers: [
                ["Via", getSipHeader(msg, "via") || ""],
                ["From", getSipHeader(msg, "from") || ""],
                ["To", getSipHeader(msg, "to") || ""],
                ["Call-ID", getSipHeader(msg, "call-id") || ""],
                ["CSeq", getSipHeader(msg, "cseq") || "1 BYE"],
              ],
            }),
            inboundPort,
            "127.0.0.1",
          );
          resolve();
        }
      });
    });

    try {
      const callerSdp: string = buildSdpOffer({
        localIp: "127.0.0.1",
        localRtpPort: callerRtpPort,
      });
      const invite: Buffer = serializeSipRequest({
        method: "INVITE",
        requestUri: `sip:+14155550100@127.0.0.1:${inboundPort}`,
        headers: [
          ["Via", `SIP/2.0/UDP 127.0.0.1:${callerSipPort};branch=z9hG4bKinv1`],
          ["From", "<sip:+19998887777@wazo.local>;tag=caller1"],
          ["To", "<sip:+14155550100@127.0.0.1>"],
          ["Call-ID", "inbound-call-1@wazo.local"],
          ["CSeq", "1 INVITE"],
          ["Contact", `<sip:+19998887777@127.0.0.1:${callerSipPort}>`],
          ["Content-Type", "application/sdp"],
        ],
        body: callerSdp,
      });
      callerSipSock.send(invite, inboundPort, "127.0.0.1");

      await byeDone;

      // Verify full webhook chain with valid HMAC signatures
      const voiceHook: RecordedWebhook | undefined = recordedWebhooks.find(
        (w: RecordedWebhook): boolean => {
          return w.path === "/voice";
        },
      );
      const step1Hook: RecordedWebhook | undefined = recordedWebhooks.find(
        (w: RecordedWebhook): boolean => {
          return w.path === "/dial-status/step1";
        },
      );
      const step2Hook: RecordedWebhook | undefined = recordedWebhooks.find(
        (w: RecordedWebhook): boolean => {
          return w.path === "/dial-status/step2";
        },
      );

      assert.ok(voiceHook !== undefined);
      assert.equal(
        verifyGatewaySignature(voiceHook.rawBody, voiceHook.signature, secret),
        true,
      );
      assert.equal(voiceHook.json["from"], "+19998887777");
      assert.equal(voiceHook.json["to"], "+14155550100");

      assert.ok(step1Hook !== undefined);
      assert.equal(step1Hook.json["status"], "busy");

      assert.ok(step2Hook !== undefined);
      assert.equal(step2Hook.json["status"], "completed");
      assert.equal(step2Hook.json["callerHungUp"], false);
      assert.equal(eng2GotBye, true);
      assert.equal(callerReceivedBye, true);

      // Verify bidirectional RTP audio flowed both ways AND transcoded PCMU (PT 0) -> PCMA (PT 8)!
      assert.ok(callerReceivedRtp.length > 0);
      assert.equal(callerReceivedRtp[0]![1]! & 0x7f, 0); // Caller gets PCMU PT 0
      assert.ok(eng2ReceivedRtp.length > 0);
      assert.equal(eng2ReceivedRtp[0]![1]! & 0x7f, 8); // Engineer #2 gets transcoded PCMA PT 8!
    } finally {
      callerSipSock.close();
      callerRtpSock.close();
      pbxSock.close();
      eng2RtpSock.close();
      await inbound.stop();
    }
  });

  void it("sends RFC 3261 CANCEL to ringing engineer leg over TCP when caller hangs up mid-ring", async () => {
    let engineerSawCancel: boolean = false;
    let engineerSawInvite: boolean = false;

    const engPbx: dgram.Socket = dgram.createSocket("udp4");
    engPbx.on("message", (buf: Buffer, rinfo: dgram.RemoteInfo) => {
      const msg: SipMessage = parseSipMessage(buf);
      if (msg.isResponse || !msg.method) {
        return;
      }

      const via: string = getSipHeader(msg, "via") || "";
      const from: string = getSipHeader(msg, "from") || "";
      const to: string = getSipHeader(msg, "to") || "";
      const callId: string = getSipHeader(msg, "call-id") || "";
      const cseq: string = getSipHeader(msg, "cseq") || "";

      if (msg.method === "INVITE") {
        engineerSawInvite = true;
        // Ring forever (180 Ringing, no 200 OK) until caller hangs up!
        engPbx.send(
          serializeSipResponse({
            statusCode: 180,
            reasonPhrase: "Ringing",
            headers: [
              ["Via", via],
              ["From", from],
              ["To", `${to};tag=ring1`],
              ["Call-ID", callId],
              ["CSeq", cseq],
            ],
          }),
          rinfo.port,
          rinfo.address,
        );
      } else if (msg.method === "CANCEL") {
        engineerSawCancel = true;
        engPbx.send(
          serializeSipResponse({
            statusCode: 200,
            reasonPhrase: "OK",
            headers: [
              ["Via", via],
              ["From", from],
              ["To", to],
              ["Call-ID", callId],
              ["CSeq", cseq],
            ],
          }),
          rinfo.port,
          rinfo.address,
        );
      }
    });

    await new Promise<void>((resolve: () => void) => {
      engPbx.bind(0, "127.0.0.1", resolve);
    });
    const engPbxPort: number = engPbx.address().port;

    webhookHandler = (pathname: string): Array<Record<string, unknown>> => {
      if (pathname === "/voice") {
        return [
          {
            action: "dial",
            to: "+15550009999",
            from: "+14155550100",
            timeoutSeconds: 10,
            statusCallbackUrl: `${webhookBaseUrl}/dial-status/cancel-test`,
          },
        ];
      }
      return [{ action: "hangup" }];
    };

    const inbound: SipInboundServer = new SipInboundServer({
      listenHost: "127.0.0.1",
      listenPort: 0,
      transport: "tcp",
      incomingCallWebhookUrl: `${webhookBaseUrl}/voice`,
      gatewaySecret: secret,
      outboundSip: {
        pbxHost: "127.0.0.1",
        pbxPort: engPbxPort,
        transport: "udp",
      },
      tts: new TtsEngine({ enginePreference: "synthetic" }),
    });
    const { tcpPort } = await inbound.start();

    const tcpClient: net.Socket = net.connect({
      host: "127.0.0.1",
      port: tcpPort,
    });

    try {
      await new Promise<void>((resolve: () => void) => {
        tcpClient.once("connect", resolve);
      });

      let buf: Buffer = Buffer.alloc(0);
      let answeredToHeader: string = "";

      const answered: Promise<void> = new Promise<void>(
        (resolve: () => void) => {
          tcpClient.on("data", (chunk: Buffer) => {
            buf = Buffer.concat([buf, chunk]);
            const { messages, remainder } = extractSipStreamMessages(buf);
            buf = remainder;

            for (const msg of messages) {
              if (
                msg.isResponse &&
                msg.statusCode === 200 &&
                !answeredToHeader
              ) {
                answeredToHeader = getSipHeader(msg, "to") || "";
                resolve();
              }
            }
          });
        },
      );

      const invite: Buffer = serializeSipRequest({
        method: "INVITE",
        requestUri: `sip:+14155550100@127.0.0.1:${tcpPort}`,
        headers: [
          [
            "Via",
            `SIP/2.0/TCP 127.0.0.1:${tcpClient.localPort};branch=z9hG4bKtcp1`,
          ],
          ["From", "<sip:+18881112222@pbx.local>;tag=tcpcaller"],
          ["To", "<sip:+14155550100@127.0.0.1>"],
          ["Call-ID", "tcp-cancel-call@pbx.local"],
          ["CSeq", "1 INVITE"],
          ["Content-Type", "application/sdp"],
        ],
        body: buildSdpOffer({ localIp: "127.0.0.1", localRtpPort: 19990 }),
      });
      tcpClient.write(invite);
      await answered;

      // Wait until engineer leg is ringing, then caller sends BYE!
      const waitInviteEnd: number = Date.now() + 2000;
      while (!engineerSawInvite && Date.now() < waitInviteEnd) {
        await new Promise<void>((r: () => void) => {
          setTimeout(r, 15);
        });
      }
      assert.equal(engineerSawInvite, true);

      const callerBye: Buffer = serializeSipRequest({
        method: "BYE",
        requestUri: `sip:+14155550100@127.0.0.1:${tcpPort}`,
        headers: [
          [
            "Via",
            `SIP/2.0/TCP 127.0.0.1:${tcpClient.localPort};branch=z9hG4bKtcpbye`,
          ],
          ["From", "<sip:+18881112222@pbx.local>;tag=tcpcaller"],
          ["To", answeredToHeader],
          ["Call-ID", "tcp-cancel-call@pbx.local"],
          ["CSeq", "2 BYE"],
        ],
      });
      tcpClient.write(callerBye);

      const waitCbEnd: number = Date.now() + 2000;
      while (
        Date.now() < waitCbEnd &&
        !recordedWebhooks.some((w: RecordedWebhook): boolean => {
          return w.path === "/dial-status/cancel-test";
        })
      ) {
        await new Promise<void>((r: () => void) => {
          setTimeout(r, 20);
        });
      }

      assert.equal(engineerSawCancel, true);
      const cancelCb: RecordedWebhook | undefined = recordedWebhooks.find(
        (w: RecordedWebhook): boolean => {
          return w.path === "/dial-status/cancel-test";
        },
      );
      assert.ok(cancelCb !== undefined);
      assert.equal(cancelCb.json["status"], "canceled");
      assert.equal(cancelCb.json["callerHungUp"], true);
    } finally {
      tcpClient.destroy();
      engPbx.close();
      await inbound.stop();
    }
  });
});
