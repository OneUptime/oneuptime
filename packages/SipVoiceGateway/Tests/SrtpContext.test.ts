import assert from "node:assert/strict";
import dgram from "dgram";
import http from "http";
import { describe, it } from "node:test";
import { encodeRfc4733EventPacket, encodeRtpPacket } from "../src/RtpSession";
import {
  buildSdpOffer,
  formatSdpCryptoLine,
  generateDefaultSdesOffers,
  generateSdpCryptoAttribute,
  parseSdpAnswer,
  ParsedSdpAnswer,
  SdpCryptoAttribute,
} from "../src/SdpParser";
import SipClient, { SipCallResult } from "../src/SipClient";
import SipInboundServer from "../src/SipInboundServer";
import {
  getSipHeader,
  parseSipMessage,
  serializeSipRequest,
  serializeSipResponse,
  SipMessage,
} from "../src/SipMessage";
import SrtpContext, {
  aesCmCrypt,
  deriveSrtpSessionKeys,
  scrubSdpCryptoKeys,
  SrtpSessionKeys,
} from "../src/SrtpContext";
import TtsEngine from "../src/TtsEngine";

void describe("SrtpContext RFC 3711 cryptography and SDES-SRTP", () => {
  void it("matches RFC 3711 Appendix B.3 Key Derivation Function (KDF) test vectors", () => {
    const masterKey: Buffer = Buffer.from(
      "E1F97A0D3E018BE0D64FA32C06DE4139",
      "hex",
    );
    const masterSalt: Buffer = Buffer.from(
      "0EC675AD498AFEEBB6960B3AABE6",
      "hex",
    );

    const derived: SrtpSessionKeys = deriveSrtpSessionKeys(
      masterKey,
      masterSalt,
    );

    assert.equal(
      derived.sessionEncKey.toString("hex").toUpperCase(),
      "C61E7A93744F39EE10734AFE3FF7A087",
    );
    assert.equal(
      derived.sessionAuthKey.toString("hex").toUpperCase(),
      "CEBE321F6FF7716B6FD4AB49AF256A156D38BAA4",
    );
    assert.equal(
      derived.sessionSalt.toString("hex").toUpperCase(),
      "30CBBC08863D8C85D49DB34A9AE1",
    );
  });

  void it("matches RFC 3711 Appendix B.2 AES-CM keystream test vector", () => {
    const sessionKey: Buffer = Buffer.from(
      "2B7E151628AED2A6ABF7158809CF4F3C",
      "hex",
    );
    const sessionSalt: Buffer = Buffer.from(
      "F0F1F2F3F4F5F6F7F8F9FAFBFCFD",
      "hex",
    );
    const zeros: Buffer = Buffer.alloc(48, 0);

    const keystream: Buffer = aesCmCrypt(
      sessionKey,
      sessionSalt,
      0,
      0,
      0,
      zeros,
    );

    assert.equal(
      keystream.toString("hex").toUpperCase(),
      "E03EAD0935C95E80E166B16DD92B4EB4" +
        "D23513162B02D0F72A43A2FE4A5F97AB" +
        "41E95B3BB0A2E8DD477901E4FCA894C0",
    );
  });

  void it("encrypts and authenticates with HMAC-SHA1-80 and HMAC-SHA1-32 and rejects tampering/replays", () => {
    const masterKey: Buffer = Buffer.from(
      "E1F97A0D3E018BE0D64FA32C06DE4139",
      "hex",
    );
    const masterSalt: Buffer = Buffer.from(
      "0EC675AD498AFEEBB6960B3AABE6",
      "hex",
    );

    for (const [suite, tagLen] of [
      ["AES_CM_128_HMAC_SHA1_80", 10],
      ["AES_CM_128_HMAC_SHA1_32", 4],
    ] as const) {
      const tx: SrtpContext = new SrtpContext({ suite, masterKey, masterSalt });
      const rx: SrtpContext = new SrtpContext({ suite, masterKey, masterSalt });

      const payload: Buffer = Buffer.alloc(160, 0x55);
      const rtp: Buffer = encodeRtpPacket({
        payloadType: 0,
        marker: true,
        sequenceNumber: 100,
        timestamp: 1600,
        ssrc: 0x12345678,
        payload,
      });

      const srtp: Buffer = tx.protect(rtp);
      assert.equal(srtp.length, rtp.length + tagLen);
      // Header stays cleartext; payload is encrypted.
      assert.deepEqual(srtp.subarray(0, 12), rtp.subarray(0, 12));
      assert.notDeepEqual(srtp.subarray(12, 12 + payload.length), payload);

      // Tampered payload rejected without poisoning replay window.
      const tamperedPayload: Buffer = Buffer.from(srtp);
      tamperedPayload[20] = tamperedPayload[20]! ^ 0x01;
      assert.equal(rx.unprotect(tamperedPayload), null);

      // Tampered auth tag rejected.
      const tamperedTag: Buffer = Buffer.from(srtp);
      tamperedTag[tamperedTag.length - 1] =
        tamperedTag[tamperedTag.length - 1]! ^ 0xff;
      assert.equal(rx.unprotect(tamperedTag), null);

      // Valid packet decrypts back to exact original RTP packet.
      const decrypted: Buffer | null = rx.unprotect(srtp);
      assert.ok(decrypted);
      assert.deepEqual(decrypted, rtp);

      // Duplicate replay rejected.
      assert.equal(rx.unprotect(srtp), null);

      // Out-of-order within window accepted once, then rejected on duplicate; >64 behind rejected.
      const pktOld: Buffer = tx.protect(
        encodeRtpPacket({
          payloadType: 0,
          marker: false,
          sequenceNumber: 101,
          timestamp: 1760,
          ssrc: 0x12345678,
          payload: Buffer.alloc(160, 0xaa),
        }),
      );
      const pktAhead: Buffer = tx.protect(
        encodeRtpPacket({
          payloadType: 0,
          marker: false,
          sequenceNumber: 170,
          timestamp: 12800,
          ssrc: 0x12345678,
          payload: Buffer.alloc(160, 0xbb),
        }),
      );
      const pktInWindow: Buffer = tx.protect(
        encodeRtpPacket({
          payloadType: 0,
          marker: false,
          sequenceNumber: 150,
          timestamp: 9600,
          ssrc: 0x12345678,
          payload: Buffer.alloc(160, 0xcc),
        }),
      );

      assert.ok(rx.unprotect(pktAhead));
      assert.ok(rx.unprotect(pktInWindow));
      assert.equal(rx.unprotect(pktInWindow), null);
      // seq 101 is 69 packets behind seq 170 -> outside 64-packet replay window
      assert.equal(rx.unprotect(pktOld), null);
    }
  });

  void it("tracks ROC rollover cleanly across 16-bit sequence wrap (65534 -> 65535 -> 0 -> 1)", () => {
    const masterKey: Buffer = Buffer.from(
      "00112233445566778899AABBCCDDEEFF",
      "hex",
    );
    const masterSalt: Buffer = Buffer.from(
      "0102030405060708090A0B0C0D0E",
      "hex",
    );

    const tx: SrtpContext = new SrtpContext({
      suite: "AES_CM_128_HMAC_SHA1_80",
      masterKey,
      masterSalt,
    });
    const rx: SrtpContext = new SrtpContext({
      suite: "AES_CM_128_HMAC_SHA1_80",
      masterKey,
      masterSalt,
    });

    for (const seq of [65534, 65535, 0, 1, 2]) {
      const rtp: Buffer = encodeRtpPacket({
        payloadType: 0,
        marker: false,
        sequenceNumber: seq,
        timestamp: (seq * 160) >>> 0,
        ssrc: 0xabcdef01,
        payload: Buffer.alloc(160, seq & 0xff),
      });
      const protectedPkt: Buffer = tx.protect(rtp);
      const unprotectedPkt: Buffer | null = rx.unprotect(protectedPkt);
      assert.ok(unprotectedPkt, `Failed to unprotect seq=${seq}`);
      assert.deepEqual(unprotectedPkt, rtp);
    }

    assert.equal(tx.getRoc(), 1);
    assert.equal(rx.getRoc(), 1);
  });

  void it("round-trips SDES SDP attributes and scrubs inline master keys from logs", () => {
    const offers: Array<SdpCryptoAttribute> = generateDefaultSdesOffers();
    const sdp: string = buildSdpOffer({
      localIp: "10.0.0.5",
      localRtpPort: 10002,
      srtpMode: "required",
      cryptoAttributes: offers,
    });

    assert.ok(sdp.includes("m=audio 10002 RTP/SAVP"));
    assert.ok(sdp.includes("AES_CM_128_HMAC_SHA1_80"));
    assert.ok(sdp.includes("AES_CM_128_HMAC_SHA1_32"));

    const parsed: ParsedSdpAnswer = parseSdpAnswer(sdp);
    assert.equal(parsed.mediaProtocol, "RTP/SAVP");
    assert.equal(parsed.isSrtp, true);
    assert.equal(parsed.cryptoAttributes.length, 2);
    assert.deepEqual(
      parsed.cryptoAttributes[0]!.masterKey,
      offers[0]!.masterKey,
    );
    assert.deepEqual(
      parsed.cryptoAttributes[0]!.masterSalt,
      offers[0]!.masterSalt,
    );

    const scrubbed: string = scrubSdpCryptoKeys(sdp);
    assert.ok(!scrubbed.includes(offers[0]!.inlineKeyMaterial));
    assert.ok(!scrubbed.includes(offers[1]!.inlineKeyMaterial));
    assert.ok(scrubbed.includes("inline:***REDACTED***"));
  });
});

void describe("SDES-SRTP end-to-end outbound and inbound B2BUA loopback", () => {
  void it("negotiates RTP/SAVP on outbound call, encrypts G.711 TTS, decrypts SRTP RFC 4733 DTMF '1', and rejects plain RTP peers when required", async () => {
    const pbxSock: dgram.Socket = dgram.createSocket("udp4");
    const rtpSock: dgram.Socket = dgram.createSocket("udp4");
    await new Promise<void>((resolve: () => void) => {
      rtpSock.bind(0, "127.0.0.1", resolve);
    });
    const pbxRtpPort: number = rtpSock.address().port;

    let answerPlainRtp: boolean = false;
    let pbxRxSrtp: SrtpContext | null = null;
    let pbxTxSrtp: SrtpContext | null = null;
    let clientRtpIp: string = "127.0.0.1";
    let clientRtpPort: number = 0;
    let decryptedAudioCount: number = 0;
    let dtmfSent: boolean = false;

    rtpSock.on("message", (pkt: Buffer) => {
      if (!pbxRxSrtp || !pbxTxSrtp) {
        return;
      }
      // Verify packet is authenticated SRTP (12 header + 160 payload + 10 tag = 182 bytes)
      const plain: Buffer | null = pbxRxSrtp.unprotect(pkt);
      if (plain && plain.length === 172) {
        decryptedAudioCount += 1;
        if (!dtmfSent && decryptedAudioCount >= 2 && clientRtpPort > 0) {
          dtmfSent = true;
          const rawDtmf: Buffer = encodeRfc4733EventPacket({
            payloadType: 101,
            digit: "1",
            endOfEvent: true,
            sequenceNumber: 1,
            timestamp: 1600,
            ssrc: 0x778899aa,
          });
          const encryptedDtmf: Buffer = pbxTxSrtp.protect(rawDtmf);
          rtpSock.send(encryptedDtmf, clientRtpPort, clientRtpIp);
        }
      }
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
        const offer: ParsedSdpAnswer = parseSdpAnswer(msg.body);
        clientRtpIp = offer.remoteIp;
        clientRtpPort = offer.remoteRtpPort;

        if (answerPlainRtp) {
          const plainSdp: string = [
            "v=0",
            "o=pbx 1 1 IN IP4 127.0.0.1",
            "s=PlainPBX",
            "c=IN IP4 127.0.0.1",
            "t=0 0",
            `m=audio ${pbxRtpPort} RTP/AVP 0 101`,
            "a=rtpmap:0 PCMU/8000",
            "a=rtpmap:101 telephone-event/8000",
            "",
          ].join("\r\n");

          pbxSock.send(
            serializeSipResponse({
              statusCode: 200,
              reasonPhrase: "OK",
              headers: [
                ["Via", via],
                ["From", from],
                ["To", `${to};tag=plain200`],
                ["Call-ID", callId],
                ["CSeq", cseq],
                ["Content-Type", "application/sdp"],
              ],
              body: plainSdp,
            }),
            rinfo.port,
            rinfo.address,
          );
          return;
        }

        const remoteCrypto: SdpCryptoAttribute = offer.cryptoAttributes[0]!;
        const pbxCrypto: SdpCryptoAttribute = generateSdpCryptoAttribute(
          remoteCrypto.tag,
          remoteCrypto.suite,
        );
        pbxRxSrtp = new SrtpContext({
          suite: remoteCrypto.suite,
          masterKey: remoteCrypto.masterKey,
          masterSalt: remoteCrypto.masterSalt,
        });
        pbxTxSrtp = new SrtpContext({
          suite: pbxCrypto.suite,
          masterKey: pbxCrypto.masterKey,
          masterSalt: pbxCrypto.masterSalt,
        });

        const srtpSdp: string = [
          "v=0",
          "o=pbx 1 1 IN IP4 127.0.0.1",
          "s=SrtpPBX",
          "c=IN IP4 127.0.0.1",
          "t=0 0",
          `m=audio ${pbxRtpPort} RTP/SAVP 0 101`,
          "a=rtpmap:0 PCMU/8000",
          "a=rtpmap:101 telephone-event/8000",
          formatSdpCryptoLine(pbxCrypto),
          "",
        ].join("\r\n");

        pbxSock.send(
          serializeSipResponse({
            statusCode: 200,
            reasonPhrase: "OK",
            headers: [
              ["Via", via],
              ["From", from],
              ["To", `${to};tag=srtp200`],
              ["Call-ID", callId],
              ["CSeq", cseq],
              ["Content-Type", "application/sdp"],
            ],
            body: srtpSdp,
          }),
          rinfo.port,
          rinfo.address,
        );
      } else if (msg.method === "BYE") {
        pbxSock.send(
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
      pbxSock.bind(0, "127.0.0.1", resolve);
    });
    const pbxPort: number = pbxSock.address().port;

    try {
      const client: SipClient = new SipClient(
        {
          pbxHost: "127.0.0.1",
          pbxPort,
          transport: "udp",
          srtpMode: "required",
        },
        new TtsEngine({ enginePreference: "synthetic" }),
      );

      // 1. Successful encrypted SRTP call with encrypted DTMF '1'
      const okResult: SipCallResult = await client.placeCall({
        to: "+15551234567",
        message: "Encrypted sovereign alert",
        frameIntervalMs: 5,
        dtmfTimeoutMs: 500,
      });
      assert.equal(okResult.outcome, "answered");
      assert.equal(okResult.dtmfDigit, "1");
      assert.ok(decryptedAudioCount >= 2);

      // 2. Plain RTP/AVP answer rejected when srtpMode="required"
      answerPlainRtp = true;
      const failResult: SipCallResult = await client.placeCall({
        to: "+15551234567",
        message: "Must fail without SRTP",
        frameIntervalMs: 5,
        dtmfTimeoutMs: 200,
      });
      assert.equal(failResult.outcome, "failed");
      assert.equal(failResult.sipStatusCode, 488);
    } finally {
      pbxSock.close();
      rtpSock.close();
    }
  });

  void it("negotiates SDES-SRTP on both inbound B2BUA legs and rejects plain RTP/AVP with 488 when required", async () => {
    // 1. Mock responder PBX that speaks SDES-SRTP and echoes audio + sends encrypted DTMF
    const respSipSock: dgram.Socket = dgram.createSocket("udp4");
    const respRtpSock: dgram.Socket = dgram.createSocket("udp4");
    await new Promise<void>((resolve: () => void) => {
      respRtpSock.bind(0, "127.0.0.1", resolve);
    });
    const respRtpPort: number = respRtpSock.address().port;

    let respRxSrtp: SrtpContext | null = null;
    let respTxSrtp: SrtpContext | null = null;
    let gwCalleeRtpPort: number = 0;
    let responderReceivedEncryptedFrames: number = 0;

    respRtpSock.on("message", (pkt: Buffer) => {
      if (!respRxSrtp || !respTxSrtp) {
        return;
      }
      const plain: Buffer | null = respRxSrtp.unprotect(pkt);
      if (plain) {
        responderReceivedEncryptedFrames += 1;
        // Reply with encrypted audio frame back to caller via gateway B2BUA bridge
        const replyPlain: Buffer = encodeRtpPacket({
          payloadType: 0,
          marker: false,
          sequenceNumber: responderReceivedEncryptedFrames,
          timestamp: responderReceivedEncryptedFrames * 160,
          ssrc: 0x33445566,
          payload: Buffer.alloc(160, 0x33),
        });
        respRtpSock.send(
          respTxSrtp.protect(replyPlain),
          gwCalleeRtpPort,
          "127.0.0.1",
        );
      }
    });

    respSipSock.on("message", (buf: Buffer, rinfo: dgram.RemoteInfo) => {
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
        const offer: ParsedSdpAnswer = parseSdpAnswer(msg.body);
        gwCalleeRtpPort = offer.remoteRtpPort;
        const gwCrypto: SdpCryptoAttribute = offer.cryptoAttributes[0]!;
        const respCrypto: SdpCryptoAttribute = generateSdpCryptoAttribute(
          gwCrypto.tag,
          gwCrypto.suite,
        );
        respRxSrtp = new SrtpContext({
          suite: gwCrypto.suite,
          masterKey: gwCrypto.masterKey,
          masterSalt: gwCrypto.masterSalt,
        });
        respTxSrtp = new SrtpContext({
          suite: respCrypto.suite,
          masterKey: respCrypto.masterKey,
          masterSalt: respCrypto.masterSalt,
        });

        const sdp: string = [
          "v=0",
          "o=resp 1 1 IN IP4 127.0.0.1",
          "s=RespSRTP",
          "c=IN IP4 127.0.0.1",
          "t=0 0",
          `m=audio ${respRtpPort} RTP/SAVP 0 101`,
          "a=rtpmap:0 PCMU/8000",
          "a=rtpmap:101 telephone-event/8000",
          formatSdpCryptoLine(respCrypto),
          "",
        ].join("\r\n");

        respSipSock.send(
          serializeSipResponse({
            statusCode: 200,
            reasonPhrase: "OK",
            headers: [
              ["Via", via],
              ["From", from],
              ["To", `${to};tag=resp200`],
              ["Call-ID", callId],
              ["CSeq", cseq],
              ["Content-Type", "application/sdp"],
            ],
            body: sdp,
          }),
          rinfo.port,
          rinfo.address,
        );
      } else if (msg.method === "BYE") {
        respSipSock.send(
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
      respSipSock.bind(0, "127.0.0.1", resolve);
    });
    const respSipPort: number = respSipSock.address().port;

    // 2. Mock OneUptime incoming webhook instructing dial to responder
    const webhookServer: http.Server = http.createServer(
      (_req: http.IncomingMessage, res: http.ServerResponse) => {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify([
            { action: "dial", to: "+15559990000", timeoutSeconds: 5 },
          ]),
        );
      },
    );
    await new Promise<void>((resolve: () => void) => {
      webhookServer.listen(0, "127.0.0.1", resolve);
    });
    const webhookPort: number = (webhookServer.address() as { port: number })
      .port;

    const inbound: SipInboundServer = new SipInboundServer({
      listenHost: "127.0.0.1",
      listenPort: 0,
      transport: "udp",
      localIp: "127.0.0.1",
      incomingCallWebhookUrl: `http://127.0.0.1:${webhookPort}/voice`,
      srtpMode: "required",
      outboundSip: {
        pbxHost: "127.0.0.1",
        pbxPort: respSipPort,
        transport: "udp",
        srtpMode: "required",
      },
      frameIntervalMs: 5,
      tts: new TtsEngine({ enginePreference: "synthetic" }),
    });
    const bound: { udpPort: number; tcpPort: number } = await inbound.start();

    const callerSipSock: dgram.Socket = dgram.createSocket("udp4");
    const callerRtpSock: dgram.Socket = dgram.createSocket("udp4");
    await new Promise<void>((resolve: () => void) => {
      callerSipSock.bind(0, "127.0.0.1", resolve);
    });
    await new Promise<void>((resolve: () => void) => {
      callerRtpSock.bind(0, "127.0.0.1", resolve);
    });
    const callerSipPort: number = callerSipSock.address().port;
    const callerRtpPort: number = callerRtpSock.address().port;

    try {
      // A. Plain RTP/AVP offer must be rejected with 488 Not Acceptable Here
      const plainOffer: string = buildSdpOffer({
        localIp: "127.0.0.1",
        localRtpPort: callerRtpPort,
        srtpMode: "off",
      });
      const resp488Promise: Promise<SipMessage> = new Promise(
        (resolve: (m: SipMessage) => void) => {
          const onMsg: (b: Buffer) => void = (b: Buffer): void => {
            const m: SipMessage = parseSipMessage(b);
            if (m.isResponse && (m.statusCode || 0) >= 200) {
              callerSipSock.removeListener("message", onMsg);
              resolve(m);
            }
          };
          callerSipSock.on("message", onMsg);
        },
      );
      callerSipSock.send(
        serializeSipRequest({
          method: "INVITE",
          requestUri: `sip:+14150001111@127.0.0.1:${bound.udpPort}`,
          headers: [
            [
              "Via",
              `SIP/2.0/UDP 127.0.0.1:${callerSipPort};branch=z9hG4bKplain488`,
            ],
            ["Max-Forwards", "70"],
            ["From", "<sip:+14159998888@127.0.0.1>;tag=cplain"],
            ["To", "<sip:+14150001111@127.0.0.1>"],
            ["Call-ID", "srtp-reject-plain@127.0.0.1"],
            ["CSeq", "1 INVITE"],
            ["Contact", `<sip:+14159998888@127.0.0.1:${callerSipPort}>`],
            ["Content-Type", "application/sdp"],
          ],
          body: plainOffer,
        }),
        bound.udpPort,
        "127.0.0.1",
      );
      const plainResp: SipMessage = await resp488Promise;
      assert.equal(plainResp.statusCode, 488);

      // B. SDES-SRTP offer accepted and bridged bidirectionally to SRTP responder
      const callerCrypto: SdpCryptoAttribute = generateSdpCryptoAttribute(
        1,
        "AES_CM_128_HMAC_SHA1_80",
      );
      const srtpOffer: string = buildSdpOffer({
        localIp: "127.0.0.1",
        localRtpPort: callerRtpPort,
        srtpMode: "required",
        cryptoAttributes: [callerCrypto],
      });

      const resp200Promise: Promise<SipMessage> = new Promise(
        (resolve: (m: SipMessage) => void) => {
          const onMsg: (b: Buffer) => void = (b: Buffer): void => {
            const m: SipMessage = parseSipMessage(b);
            if (m.isResponse && (m.statusCode || 0) >= 200) {
              callerSipSock.removeListener("message", onMsg);
              resolve(m);
            }
          };
          callerSipSock.on("message", onMsg);
        },
      );

      callerSipSock.send(
        serializeSipRequest({
          method: "INVITE",
          requestUri: `sip:+14150001111@127.0.0.1:${bound.udpPort}`,
          headers: [
            [
              "Via",
              `SIP/2.0/UDP 127.0.0.1:${callerSipPort};branch=z9hG4bKsrtp200`,
            ],
            ["Max-Forwards", "70"],
            ["From", "<sip:+14159998888@127.0.0.1>;tag=csrtp"],
            ["To", "<sip:+14150001111@127.0.0.1>"],
            ["Call-ID", "srtp-bridge-call@127.0.0.1"],
            ["CSeq", "1 INVITE"],
            ["Contact", `<sip:+14159998888@127.0.0.1:${callerSipPort}>`],
            ["Content-Type", "application/sdp"],
          ],
          body: srtpOffer,
        }),
        bound.udpPort,
        "127.0.0.1",
      );

      const okResp: SipMessage = await resp200Promise;
      assert.equal(okResp.statusCode, 200);
      const answer: ParsedSdpAnswer = parseSdpAnswer(okResp.body);
      assert.equal(answer.mediaProtocol, "RTP/SAVP");
      assert.equal(answer.cryptoAttributes.length, 1);

      const callerTxSrtp: SrtpContext = new SrtpContext({
        suite: callerCrypto.suite,
        masterKey: callerCrypto.masterKey,
        masterSalt: callerCrypto.masterSalt,
      });
      const callerRxSrtp: SrtpContext = new SrtpContext({
        suite: answer.cryptoAttributes[0]!.suite,
        masterKey: answer.cryptoAttributes[0]!.masterKey,
        masterSalt: answer.cryptoAttributes[0]!.masterSalt,
      });

      let callerReceivedEncryptedEcho: boolean = false;
      callerRtpSock.on("message", (pkt: Buffer) => {
        const plain: Buffer | null = callerRxSrtp.unprotect(pkt);
        if (
          plain &&
          plain.subarray(12).every((b: number): boolean => {
            return b === 0x33;
          })
        ) {
          callerReceivedEncryptedEcho = true;
        }
      });

      // Wait briefly for B2BUA bridge to connect responder leg, then send encrypted frames from caller.
      for (let seq: number = 1; seq <= 20; seq++) {
        const frame: Buffer = encodeRtpPacket({
          payloadType: 0,
          marker: seq === 1,
          sequenceNumber: seq,
          timestamp: seq * 160,
          ssrc: 0x99887766,
          payload: Buffer.alloc(160, 0x44),
        });
        callerRtpSock.send(
          callerTxSrtp.protect(frame),
          answer.remoteRtpPort,
          answer.remoteIp,
        );
        await new Promise<void>((r: () => void) => {
          setTimeout(r, 20);
        });
        if (callerReceivedEncryptedEcho) {
          break;
        }
      }

      assert.ok(
        responderReceivedEncryptedFrames >= 1,
        "Responder leg should have received decrypted-then-re-encrypted SRTP frames",
      );
      assert.equal(
        callerReceivedEncryptedEcho,
        true,
        "Caller leg should have received SRTP-encrypted audio relayed back from responder",
      );

      // Tear down call cleanly with BYE
      callerSipSock.send(
        serializeSipRequest({
          method: "BYE",
          requestUri: `sip:+14150001111@127.0.0.1:${bound.udpPort}`,
          headers: [
            [
              "Via",
              `SIP/2.0/UDP 127.0.0.1:${callerSipPort};branch=z9hG4bKbyesrtp`,
            ],
            ["Max-Forwards", "70"],
            ["From", "<sip:+14159998888@127.0.0.1>;tag=csrtp"],
            ["To", getSipHeader(okResp, "to") || ""],
            ["Call-ID", "srtp-bridge-call@127.0.0.1"],
            ["CSeq", "2 BYE"],
          ],
        }),
        bound.udpPort,
        "127.0.0.1",
      );
      await new Promise<void>((r: () => void) => {
        setTimeout(r, 50);
      });
    } finally {
      callerSipSock.close();
      callerRtpSock.close();
      respSipSock.close();
      respRtpSock.close();
      await inbound.stop();
      await new Promise<void>((resolve: () => void) => {
        webhookServer.close(() => {
          resolve();
        });
      });
    }
  });
});
