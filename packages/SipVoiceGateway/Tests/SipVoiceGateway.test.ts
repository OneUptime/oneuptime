import assert from "node:assert/strict";
import crypto from "crypto";
import dgram from "dgram";
import fs from "fs";
import http from "http";
import net from "net";
import { after, before, beforeEach, describe, it } from "node:test";
import os from "os";
import path from "path";
import {
  alawToLinear,
  decodeAlawBuffer,
  decodeMulawBuffer,
  encodeAlawBuffer,
  encodeMulawBuffer,
  generateDtmfTonePcm16,
  generateSineTonePcm16,
  linearToAlaw,
  linearToMulaw,
  mulawToLinear,
  parseWavToPcm16Mono8k,
} from "../src/G711Codec";
import { detectDtmfFromPcm16, GoertzelDtmfStream } from "../src/GoertzelDtmf";
import { encodeRfc4733EventPacket, encodeRtpPacket } from "../src/RtpSession";
import {
  buildSdpOffer,
  parseSdpAnswer,
  ParsedSdpAnswer,
} from "../src/SdpParser";
import SipVoiceGatewayServer, {
  signGatewayBody,
  verifyGatewaySignature,
} from "../src/Server";
import {
  buildSipDigestAuthorization,
  parseSipDigestChallenge,
  SipDigestChallenge,
} from "../src/SipDigestAuth";
import {
  extractSipStreamMessages,
  extractTagFromHeader,
  getSipHeader,
  parseCSeqHeader,
  parseSipMessage,
  serializeSipResponse,
  SipMessage,
} from "../src/SipMessage";
import TtsEngine, { TtsVoicesInfo } from "../src/TtsEngine";

const RESPONSE_HEX_PATTERN: RegExp = /response="([0-9a-f]+)"/i;
const CNONCE_PATTERN: RegExp = /cnonce="([^"]+)"/i;
const NC_PATTERN: RegExp = /nc=([0-9a-f]+)/i;

function buildTestWavBuffer(
  sampleRate: number,
  channels: number,
  frames: Array<Array<number>>,
): Buffer {
  const bitsPerSample: number = 16;
  const bytesPerSample: number = bitsPerSample / 8;
  const dataSize: number = frames.length * channels * bytesPerSample;
  const buf: Buffer = Buffer.alloc(44 + dataSize);

  buf.write("RIFF", 0, "ascii");
  buf.writeUInt32LE(36 + dataSize, 4);
  buf.write("WAVE", 8, "ascii");
  buf.write("fmt ", 12, "ascii");
  buf.writeUInt32LE(16, 16);
  buf.writeUInt16LE(1, 20); // PCM
  buf.writeUInt16LE(channels, 22);
  buf.writeUInt32LE(sampleRate, 24);
  buf.writeUInt32LE(sampleRate * channels * bytesPerSample, 28);
  buf.writeUInt16LE(channels * bytesPerSample, 32);
  buf.writeUInt16LE(bitsPerSample, 34);
  buf.write("data", 36, "ascii");
  buf.writeUInt32LE(dataSize, 40);

  let offset: number = 44;

  for (const frame of frames) {
    for (let ch: number = 0; ch < channels; ch++) {
      buf.writeInt16LE(frame[ch] ?? 0, offset);
      offset += 2;
    }
  }

  return buf;
}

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

async function postJson(
  url: string,
  body: Record<string, unknown>,
  secret?: string,
): Promise<{ status: number; json: Record<string, unknown> }> {
  const rawBody: string = JSON.stringify(body);
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
  };

  if (secret) {
    headers["X-OneUptime-Signature"] = signGatewayBody(rawBody, secret);
  }

  const res: Response = await fetch(url, {
    method: "POST",
    headers,
    body: rawBody,
  });

  const json: Record<string, unknown> = (await res.json()) as Record<
    string,
    unknown
  >;
  return { status: res.status, json };
}

void describe("SipVoiceGateway unit tests", () => {
  void describe("G711Codec", () => {
    void it("round-trips μ-law and A-law PCM16 samples accurately", () => {
      const testSamples: Array<number> = [
        -24000, -8000, -1000, -100, 0, 100, 1000, 8000, 24000,
      ];

      for (const sample of testSamples) {
        const muDecoded: number = mulawToLinear(linearToMulaw(sample));
        const aDecoded: number = alawToLinear(linearToAlaw(sample));
        const tolerance: number = Math.max(48, Math.abs(sample) * 0.08);
        assert.ok(Math.abs(muDecoded - sample) <= tolerance);
        assert.ok(Math.abs(aDecoded - sample) <= tolerance);
      }

      const pcm: Int16Array = generateSineTonePcm16(20, 440, 8000, 12000);
      assert.equal(
        decodeMulawBuffer(encodeMulawBuffer(pcm)).length,
        pcm.length,
      );
      assert.equal(decodeAlawBuffer(encodeAlawBuffer(pcm)).length, pcm.length);
    });

    void it("parses and resamples a 16kHz stereo PCM16 WAV buffer to 8kHz mono", () => {
      const frames: Array<Array<number>> = [];
      for (let i: number = 0; i < 320; i++) {
        const val: number = Math.round(
          10000 * Math.sin((2 * Math.PI * 440 * i) / 16000),
        );
        frames.push([val, val]);
      }

      const wav: Buffer = buildTestWavBuffer(16000, 2, frames);
      const pcm8k: Int16Array = parseWavToPcm16Mono8k(wav);

      assert.equal(pcm8k.length, 160);
      assert.ok(Math.abs(pcm8k[10]! - frames[20]![0]!) < 10);
      assert.throws(() => {
        parseWavToPcm16Mono8k(Buffer.from("not-a-wav"));
      }, /Invalid WAV header/);
    });
  });

  void describe("GoertzelDtmf", () => {
    void it("detects all 12 standard keypad digits raw and after G.711 μ-law & A-law round-trip", () => {
      const digits: Array<string> = [
        "1",
        "2",
        "3",
        "4",
        "5",
        "6",
        "7",
        "8",
        "9",
        "*",
        "0",
        "#",
      ];

      for (const digit of digits) {
        const raw: Int16Array = generateDtmfTonePcm16(digit, 60, 8000);
        assert.equal(detectDtmfFromPcm16(raw, 8000), digit);

        const viaMulaw: Int16Array = decodeMulawBuffer(encodeMulawBuffer(raw));
        assert.equal(detectDtmfFromPcm16(viaMulaw, 8000), digit);

        const viaAlaw: Int16Array = decodeAlawBuffer(encodeAlawBuffer(raw));
        assert.equal(detectDtmfFromPcm16(viaAlaw, 8000), digit);
      }
    });

    void it("rejects silence, single-frequency tones, and debounces repeated frames", () => {
      assert.equal(detectDtmfFromPcm16(new Int16Array(160), 8000), null);
      assert.equal(
        detectDtmfFromPcm16(generateSineTonePcm16(60, 440, 8000), 8000),
        null,
      );
      assert.equal(detectDtmfFromPcm16(new Int16Array(40), 8000), null);

      const stream: GoertzelDtmfStream = new GoertzelDtmfStream(2);
      const tone1: Int16Array = generateDtmfTonePcm16("1", 20, 8000);
      const silence: Int16Array = new Int16Array(160);

      assert.equal(stream.pushFrame(tone1), null);
      assert.equal(stream.pushFrame(tone1), "1");
      assert.equal(stream.pushFrame(tone1), null);
      assert.equal(stream.pushFrame(silence), null);
      assert.equal(stream.pushFrame(tone1), null);
      assert.equal(stream.pushFrame(tone1), "1");
    });
  });

  void describe("SdpParser", () => {
    void it("builds a valid SDP offer and parses PCMU, PCMA, and telephone-event answers", () => {
      const offer: string = buildSdpOffer({
        localIp: "10.0.0.5",
        localRtpPort: 10020,
        sessionId: "12345",
      });
      assert.ok(offer.includes("c=IN IP4 10.0.0.5"));
      assert.ok(offer.includes("m=audio 10020 RTP/AVP 0 8 101"));
      assert.ok(offer.includes("a=rtpmap:101 telephone-event/8000"));

      const pcmaAnswer: ParsedSdpAnswer = parseSdpAnswer(
        [
          "v=0",
          "o=pbx 1 1 IN IP4 192.168.1.50",
          "s=-",
          "c=IN IP4 192.168.1.50",
          "t=0 0",
          "m=audio 22400 RTP/AVP 8 0 96",
          "a=rtpmap:8 PCMA/8000",
          "a=rtpmap:96 telephone-event/8000",
        ].join("\r\n"),
      );
      assert.deepEqual(pcmaAnswer, {
        remoteIp: "192.168.1.50",
        remoteRtpPort: 22400,
        codec: "PCMA",
        codecPayloadType: 8,
        telephoneEventPayloadType: 96,
        mediaProtocol: "RTP/AVP",
        isSrtp: false,
        cryptoAttributes: [],
      });

      const noDtmfAnswer: ParsedSdpAnswer = parseSdpAnswer(
        ["v=0", "c=IN IP4 127.0.0.1", "m=audio 18000 RTP/AVP 0"].join("\r\n"),
      );
      assert.equal(noDtmfAnswer.codec, "PCMU");
      assert.equal(noDtmfAnswer.telephoneEventPayloadType, null);
    });
  });

  void describe("SipMessage & SipDigestAuth", () => {
    void it("parses compact headers and frames coalesced/fragmented TCP SIP streams", () => {
      const msg1: Buffer = serializeSipResponse({
        statusCode: 180,
        reasonPhrase: "Ringing",
        headers: [
          ["v", "SIP/2.0/TCP 127.0.0.1:5060;branch=z9hG4bK1"],
          ["f", "<sip:100@pbx.local>;tag=abc"],
          ["t", "<sip:200@pbx.local>;tag=xyz"],
          ["i", "call-42@pbx.local"],
          ["CSeq", "1 INVITE"],
        ],
      });
      const msg2: Buffer = serializeSipResponse({
        statusCode: 200,
        reasonPhrase: "OK",
        headers: [
          ["Via", "SIP/2.0/TCP 127.0.0.1:5060;branch=z9hG4bK1"],
          ["Call-ID", "call-42@pbx.local"],
          ["CSeq", "1 INVITE"],
        ],
        body: "v=0\r\nc=IN IP4 127.0.0.1\r\n",
      });

      const combined: Buffer = Buffer.concat([
        Buffer.from("\r\n\r\n"),
        msg1,
        msg2,
      ]);

      const splitAt: number = msg1.length + 15;
      const first: { messages: Array<SipMessage>; remainder: Buffer } =
        extractSipStreamMessages(combined.subarray(0, splitAt));
      assert.equal(first.messages.length, 1);
      assert.equal(first.messages[0]!.statusCode, 180);
      assert.equal(
        getSipHeader(first.messages[0]!, "call-id"),
        "call-42@pbx.local",
      );
      assert.equal(
        extractTagFromHeader(getSipHeader(first.messages[0]!, "to")),
        "xyz",
      );
      assert.deepEqual(
        parseCSeqHeader(getSipHeader(first.messages[0]!, "cseq")),
        {
          seq: 1,
          method: "INVITE",
        },
      );

      const second: { messages: Array<SipMessage>; remainder: Buffer } =
        extractSipStreamMessages(
          Buffer.concat([first.remainder, combined.subarray(splitAt)]),
        );
      assert.equal(second.messages.length, 1);
      assert.equal(second.messages[0]!.statusCode, 200);
      assert.ok(second.messages[0]!.body.includes("c=IN IP4 127.0.0.1"));
      assert.equal(second.remainder.length, 0);
    });

    void it("computes RFC 2617 MD5 and RFC 7616 SHA-256 Digest authorizations accurately", () => {
      const md5Challenge: SipDigestChallenge = parseSipDigestChallenge(
        'Digest realm="asterisk", nonce="deadbeef", qop="auth,auth-int", opaque="op1", algorithm=MD5',
      );
      assert.equal(md5Challenge.algorithm, "MD5");

      const authMd5: string = buildSipDigestAuthorization({
        challenge: md5Challenge,
        username: "1001",
        password: "secret",
        method: "INVITE",
        uri: "sip:+15551234567@asterisk",
        nc: "00000001",
        cnonce: "11223344",
      });

      const expectedHa1: string = crypto
        .createHash("md5")
        .update("1001:asterisk:secret")
        .digest("hex");
      const expectedHa2: string = crypto
        .createHash("md5")
        .update("INVITE:sip:+15551234567@asterisk")
        .digest("hex");
      const expectedResp: string = crypto
        .createHash("md5")
        .update(`${expectedHa1}:deadbeef:00000001:11223344:auth:${expectedHa2}`)
        .digest("hex");

      assert.ok(authMd5.includes(`response="${expectedResp}"`));
      assert.ok(authMd5.includes('opaque="op1"'));

      const shaChallenge: SipDigestChallenge = parseSipDigestChallenge(
        'Digest realm="cucm.corp", nonce="nonce99", algorithm=SHA-256',
      );
      const authSha: string = buildSipDigestAuthorization({
        challenge: shaChallenge,
        username: "svc",
        password: "pw",
        method: "INVITE",
        uri: "sip:5000@cucm.corp",
      });
      const shaHa1: string = crypto
        .createHash("sha256")
        .update("svc:cucm.corp:pw")
        .digest("hex");
      const shaHa2: string = crypto
        .createHash("sha256")
        .update("INVITE:sip:5000@cucm.corp")
        .digest("hex");
      const shaResp: string = crypto
        .createHash("sha256")
        .update(`${shaHa1}:nonce99:${shaHa2}`)
        .digest("hex");
      assert.ok(authSha.includes(`response="${shaResp}"`));
      assert.ok(authSha.includes("algorithm=SHA-256"));
    });
  });

  void describe("TtsEngine & HMAC helpers", () => {
    void it("inspects paired Piper models, resolves languages, and synthesizes offline synthetic PCM16 audio", async () => {
      const tmpDir: string = fs.mkdtempSync(
        path.join(os.tmpdir(), "sip-gw-voices-"),
      );
      try {
        fs.writeFileSync(path.join(tmpDir, "en_US-lessac-medium.onnx"), "mock");
        fs.writeFileSync(
          path.join(tmpDir, "en_US-lessac-medium.onnx.json"),
          "{}",
        );
        fs.writeFileSync(path.join(tmpDir, "de_DE-thorsten-low.onnx"), "mock");
        fs.writeFileSync(
          path.join(tmpDir, "de_DE-thorsten-low.onnx.json"),
          "{}",
        );
        fs.writeFileSync(path.join(tmpDir, "fr_FR-siwis-medium.onnx"), "mock");
        fs.writeFileSync(
          path.join(tmpDir, "fr_FR-siwis-medium.onnx.json"),
          "{}",
        );

        const tts: TtsEngine = new TtsEngine({
          enginePreference: "synthetic",
          piperVoicesDir: tmpDir,
        });
        const info: TtsVoicesInfo = tts.inspect();
        assert.equal(info.activeEngine, "synthetic");
        assert.deepEqual(info.piperVoices, [
          "de_DE-thorsten-low.onnx",
          "en_US-lessac-medium.onnx",
          "fr_FR-siwis-medium.onnx",
        ]);
        assert.deepEqual(info.orphanedPiperVoices, []);
        assert.equal(info.warning, undefined);

        // Language matching: exact locale, primary prefix, and fallback to first model.
        assert.equal(
          path.basename(tts.resolvePiperModel("fr-FR") || ""),
          "fr_FR-siwis-medium.onnx",
        );
        assert.equal(
          path.basename(tts.resolvePiperModel("fr") || ""),
          "fr_FR-siwis-medium.onnx",
        );
        assert.equal(
          path.basename(tts.resolvePiperModel("de-DE") || ""),
          "de_DE-thorsten-low.onnx",
        );
        assert.equal(
          path.basename(tts.resolvePiperModel("ja-JP") || ""),
          "de_DE-thorsten-low.onnx",
        );

        const pcm: Int16Array = await tts.synthesizeToPcm16Mono8k(
          "Critical database alert",
          "en-US",
        );
        assert.ok(pcm.length >= 1600);
      } finally {
        fs.rmSync(tmpDir, { recursive: true, force: true });
      }
    });

    void it("detects orphaned .onnx models missing .onnx.json, missing piper binary, and explicit TTS_ENGINE=piper fallback warnings", () => {
      const tmpDir: string = fs.mkdtempSync(
        path.join(os.tmpdir(), "sip-gw-voices-diag-"),
      );
      const fakeBinDir: string = fs.mkdtempSync(
        path.join(os.tmpdir(), "sip-gw-fake-piper-"),
      );
      try {
        const fakePiper: string = path.join(fakeBinDir, "piper");
        fs.writeFileSync(fakePiper, "#!/bin/sh\nexit 0\n", { mode: 0o755 });

        // 1. Orphaned .onnx without .onnx.json sidecar
        fs.writeFileSync(path.join(tmpDir, "fr_FR-orphan.onnx"), "mock");
        const orphanEngine: TtsEngine = new TtsEngine({
          enginePreference: "auto",
          piperBinary: fakePiper,
          piperVoicesDir: tmpDir,
          espeakBinary: "/nonexistent-espeak-binary",
        });
        const orphanInfo: TtsVoicesInfo = orphanEngine.inspect();
        assert.equal(orphanInfo.piperBinaryAvailable, true);
        assert.deepEqual(orphanInfo.piperVoices, []);
        assert.deepEqual(orphanInfo.orphanedPiperVoices, ["fr_FR-orphan.onnx"]);
        assert.equal(orphanInfo.activeEngine, "synthetic");
        assert.match(orphanInfo.warning || "", /missing paired \.onnx\.json/i);

        // 2. Explicit TTS_ENGINE=piper with no valid model pairs
        const forcedEmpty: TtsEngine = new TtsEngine({
          enginePreference: "piper",
          piperBinary: fakePiper,
          piperVoicesDir: tmpDir,
          espeakBinary: "/nonexistent-espeak-binary",
        });
        const forcedEmptyInfo: TtsVoicesInfo = forcedEmpty.inspect();
        assert.equal(forcedEmptyInfo.activeEngine, "synthetic");
        assert.match(
          forcedEmptyInfo.warning || "",
          /TTS_ENGINE=piper requested.*no valid \.onnx/i,
        );

        // 3. Valid .onnx + .onnx.json pair with available piper binary -> activeEngine = "piper"
        fs.writeFileSync(path.join(tmpDir, "fr_FR-siwis-medium.onnx"), "mock");
        fs.writeFileSync(
          path.join(tmpDir, "fr_FR-siwis-medium.onnx.json"),
          "{}",
        );
        const readyEngine: TtsEngine = new TtsEngine({
          enginePreference: "auto",
          piperBinary: fakePiper,
          piperVoicesDir: tmpDir,
          espeakBinary: "/nonexistent-espeak-binary",
        });
        const readyInfo: TtsVoicesInfo = readyEngine.inspect();
        assert.equal(readyInfo.activeEngine, "piper");
        assert.equal(readyInfo.piperBinaryAvailable, true);
        assert.deepEqual(readyInfo.piperVoices, ["fr_FR-siwis-medium.onnx"]);
        assert.deepEqual(readyInfo.orphanedPiperVoices, ["fr_FR-orphan.onnx"]);
        assert.match(readyInfo.warning || "", /fr_FR-orphan\.onnx/);

        // 4. Valid models present, but piper binary is missing -> clear warning
        const missingBinEngine: TtsEngine = new TtsEngine({
          enginePreference: "auto",
          piperBinary: "/nonexistent-piper-binary",
          piperVoicesDir: tmpDir,
          espeakBinary: "/nonexistent-espeak-binary",
        });
        const missingBinInfo: TtsVoicesInfo = missingBinEngine.inspect();
        assert.equal(missingBinInfo.piperBinaryAvailable, false);
        assert.equal(missingBinInfo.activeEngine, "synthetic");
        assert.match(
          missingBinInfo.warning || "",
          /binary is not available on PATH/i,
        );

        // 5. Explicit TTS_ENGINE=piper with missing piper binary -> clear warning
        const forcedMissingBin: TtsEngine = new TtsEngine({
          enginePreference: "piper",
          piperBinary: "/nonexistent-piper-binary",
          piperVoicesDir: tmpDir,
          espeakBinary: "/nonexistent-espeak-binary",
        });
        const forcedMissingBinInfo: TtsVoicesInfo = forcedMissingBin.inspect();
        assert.equal(forcedMissingBinInfo.piperBinaryAvailable, false);
        assert.match(
          forcedMissingBinInfo.warning || "",
          /TTS_ENGINE=piper requested.*binary is unavailable/i,
        );
      } finally {
        fs.rmSync(tmpDir, { recursive: true, force: true });
        fs.rmSync(fakeBinDir, { recursive: true, force: true });
      }
    });

    void it("signs and verifies HMAC-SHA256 gateway bodies in constant time", () => {
      const body: string = '{"to":"+15550001"}';
      const sig: string = signGatewayBody(body, "s3cr3t");
      assert.equal(verifyGatewaySignature(body, sig, "s3cr3t"), true);
      assert.equal(verifyGatewaySignature(body, sig, "wrong"), false);
      assert.equal(verifyGatewaySignature(body, "invalid", "s3cr3t"), false);
      assert.equal(verifyGatewaySignature(body, undefined, undefined), true);
    });
  });
});

interface RecordedCallback {
  path: string;
  signature: string | undefined;
  rawBody: string;
  json: Record<string, unknown>;
}

void describe("SipVoiceGateway end-to-end live SIP + RTP + DTMF integration", () => {
  const secret: string = "air-gapped-gateway-secret-123";
  let gateway: SipVoiceGatewayServer;
  let gatewayUrl: string;
  let callbackServer: http.Server;
  let callbackBaseUrl: string;
  let receivedCallbacks: Array<RecordedCallback> = [];

  before(async () => {
    callbackServer = http.createServer(
      (req: http.IncomingMessage, res: http.ServerResponse) => {
        void (async (): Promise<void> => {
          const rawBody: string = await readHttpBody(req);
          const sig: string | undefined =
            typeof req.headers["x-oneuptime-signature"] === "string"
              ? req.headers["x-oneuptime-signature"]
              : undefined;
          receivedCallbacks.push({
            path: req.url || "/",
            signature: sig,
            rawBody,
            json: JSON.parse(rawBody || "{}") as Record<string, unknown>,
          });
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end('{"ok":true}');
        })();
      },
    );

    await new Promise<void>((resolve: () => void) => {
      callbackServer.listen(0, "127.0.0.1", resolve);
    });
    const cbPort: number = (callbackServer.address() as { port: number }).port;
    callbackBaseUrl = `http://127.0.0.1:${cbPort}`;

    gateway = new SipVoiceGatewayServer({
      port: 0,
      host: "127.0.0.1",
      gatewaySecret: secret,
      ttsEngine: "synthetic",
    });
    const gwPort: number = await gateway.start();
    gatewayUrl = `http://127.0.0.1:${gwPort}`;
  });

  beforeEach(() => {
    receivedCallbacks = [];
  });

  after(async () => {
    await gateway.stop();
    await new Promise<void>((resolve: () => void) => {
      callbackServer.closeAllConnections?.();
      callbackServer.close(() => {
        resolve();
      });
    });
  });

  void it("serves /healthz, /voices, rejects bad HMAC signatures, and validates required fields", async () => {
    const healthRes: Response = await fetch(`${gatewayUrl}/healthz`);
    assert.equal(healthRes.status, 200);
    const healthJson: Record<string, unknown> =
      (await healthRes.json()) as Record<string, unknown>;
    assert.equal(healthJson["ok"], true);
    assert.equal(healthJson["ttsEngine"], "synthetic");
    assert.equal(typeof healthJson["piperBinaryAvailable"], "boolean");

    const voicesRes: Response = await fetch(`${gatewayUrl}/voices`);
    assert.equal(voicesRes.status, 200);
    const voicesJson: Record<string, unknown> =
      (await voicesRes.json()) as Record<string, unknown>;
    assert.equal(voicesJson["activeEngine"], "synthetic");
    assert.equal(typeof voicesJson["piperBinaryAvailable"], "boolean");
    assert.ok(Array.isArray(voicesJson["orphanedPiperVoices"]));

    // Verify /voices and /healthz emit warning diagnostics for orphaned .onnx files.
    const orphanVoicesDir: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "sip-gw-http-orphan-"),
    );
    try {
      fs.writeFileSync(
        path.join(orphanVoicesDir, "fr_FR-broken.onnx"),
        "partial",
      );
      const diagGw: SipVoiceGatewayServer = new SipVoiceGatewayServer({
        port: 0,
        host: "127.0.0.1",
        ttsEngine: "piper",
        piperVoicesDir: orphanVoicesDir,
      });
      const diagPort: number = await diagGw.start();
      try {
        const diagVoices: Record<string, unknown> = (await (
          await fetch(`http://127.0.0.1:${diagPort}/voices`)
        ).json()) as Record<string, unknown>;
        assert.deepEqual(diagVoices["orphanedPiperVoices"], [
          "fr_FR-broken.onnx",
        ]);
        assert.match(String(diagVoices["warning"] || ""), /fr_FR-broken\.onnx/);

        const diagHealth: Record<string, unknown> = (await (
          await fetch(`http://127.0.0.1:${diagPort}/healthz`)
        ).json()) as Record<string, unknown>;
        assert.match(
          String(diagHealth["ttsWarning"] || ""),
          /fr_FR-broken\.onnx/,
        );
      } finally {
        await diagGw.stop();
      }
    } finally {
      fs.rmSync(orphanVoicesDir, { recursive: true, force: true });
    }

    const unsignedRes: { status: number; json: Record<string, unknown> } =
      await postJson(`${gatewayUrl}/call`, {
        to: "+15551234",
        message: "Test",
      });
    assert.equal(unsignedRes.status, 403);

    const wrongSigRes: { status: number; json: Record<string, unknown> } =
      await postJson(
        `${gatewayUrl}/call`,
        { to: "+15551234", message: "Test" },
        "wrong-secret",
      );
    assert.equal(wrongSigRes.status, 403);

    const missingFieldsRes: { status: number; json: Record<string, unknown> } =
      await postJson(`${gatewayUrl}/call`, { to: "+15551234" }, secret);
    assert.equal(missingFieldsRes.status, 400);
  });

  void it("places a UDP SIP call with 401 Digest auth, streams G.711 RTP, captures RFC 4733 DTMF '1', triggers action link, sends BYE, and posts signed status callback", async () => {
    const pbxSock: dgram.Socket = dgram.createSocket("udp4");
    const rtpSock: dgram.Socket = dgram.createSocket("udp4");
    const sipMethodsSeen: Array<string> = [];
    const receivedRtpPackets: Array<Buffer> = [];
    let digestVerified: boolean = false;
    let dtmfSent: boolean = false;
    let clientRtpIp: string = "127.0.0.1";
    let clientRtpPort: number = 0;

    await new Promise<void>((resolve: () => void) => {
      rtpSock.bind(0, "127.0.0.1", resolve);
    });
    const pbxRtpPort: number = rtpSock.address().port;

    rtpSock.on("message", (pkt: Buffer) => {
      receivedRtpPackets.push(pkt);
      if (!dtmfSent && receivedRtpPackets.length >= 3 && clientRtpPort > 0) {
        dtmfSent = true;
        const dtmfPacket: Buffer = encodeRfc4733EventPacket({
          payloadType: 101,
          digit: "1",
          endOfEvent: true,
          sequenceNumber: 1,
          timestamp: 1600,
          ssrc: 0xdeadbeef,
        });
        rtpSock.send(dtmfPacket, clientRtpPort, clientRtpIp);
      }
    });

    const pbxRealm: string = "pbx.airgap.local";
    const pbxNonce: string = "nonce-401-xyz";
    const sipUser: string = "oneuptime-trunk";
    const sipPass: string = "pbx-trunk-pass";

    pbxSock.on("message", (buf: Buffer, rinfo: dgram.RemoteInfo) => {
      const msg: SipMessage = parseSipMessage(buf);
      if (msg.isResponse || !msg.method) {
        return;
      }

      sipMethodsSeen.push(msg.method);
      const via: string = getSipHeader(msg, "via") || "";
      const from: string = getSipHeader(msg, "from") || "";
      const to: string = getSipHeader(msg, "to") || "";
      const callId: string = getSipHeader(msg, "call-id") || "";
      const cseq: string = getSipHeader(msg, "cseq") || "";

      if (msg.method === "INVITE") {
        const auth: string | undefined = getSipHeader(msg, "authorization");

        if (!auth) {
          const challengeResp: Buffer = serializeSipResponse({
            statusCode: 401,
            reasonPhrase: "Unauthorized",
            headers: [
              ["Via", via],
              ["From", from],
              ["To", `${to};tag=pbx401`],
              ["Call-ID", callId],
              ["CSeq", cseq],
              [
                "WWW-Authenticate",
                `Digest realm="${pbxRealm}", nonce="${pbxNonce}", qop="auth", algorithm=MD5`,
              ],
            ],
          });
          pbxSock.send(challengeResp, rinfo.port, rinfo.address);
          return;
        }

        const respMatch: RegExpExecArray | null =
          RESPONSE_HEX_PATTERN.exec(auth);
        const cnonceMatch: RegExpExecArray | null = CNONCE_PATTERN.exec(auth);
        const ncMatch: RegExpExecArray | null = NC_PATTERN.exec(auth);

        if (respMatch && cnonceMatch && ncMatch) {
          const ha1: string = crypto
            .createHash("md5")
            .update(`${sipUser}:${pbxRealm}:${sipPass}`)
            .digest("hex");
          const ha2: string = crypto
            .createHash("md5")
            .update(`INVITE:${msg.requestUri}`)
            .digest("hex");
          const expected: string = crypto
            .createHash("md5")
            .update(
              `${ha1}:${pbxNonce}:${ncMatch[1]!}:${cnonceMatch[1]!}:auth:${ha2}`,
            )
            .digest("hex");
          digestVerified = respMatch[1]!.toLowerCase() === expected;
        }

        const offer: ParsedSdpAnswer = parseSdpAnswer(msg.body);
        clientRtpIp = offer.remoteIp;
        clientRtpPort = offer.remoteRtpPort;

        const ringing: Buffer = serializeSipResponse({
          statusCode: 180,
          reasonPhrase: "Ringing",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", `${to};tag=pbx200`],
            ["Call-ID", callId],
            ["CSeq", cseq],
          ],
        });
        pbxSock.send(ringing, rinfo.port, rinfo.address);

        const sdpAnswer: string = [
          "v=0",
          "o=mockpbx 1 1 IN IP4 127.0.0.1",
          "s=MockPBX",
          "c=IN IP4 127.0.0.1",
          "t=0 0",
          `m=audio ${pbxRtpPort} RTP/AVP 0 101`,
          "a=rtpmap:0 PCMU/8000",
          "a=rtpmap:101 telephone-event/8000",
          "a=fmtp:101 0-15",
          "",
        ].join("\r\n");

        const ok: Buffer = serializeSipResponse({
          statusCode: 200,
          reasonPhrase: "OK",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", `${to};tag=pbx200`],
            ["Call-ID", callId],
            ["CSeq", cseq],
            ["Content-Type", "application/sdp"],
          ],
          body: sdpAnswer,
        });
        pbxSock.send(ok, rinfo.port, rinfo.address);
      } else if (msg.method === "BYE") {
        const okBye: Buffer = serializeSipResponse({
          statusCode: 200,
          reasonPhrase: "OK",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", to],
            ["Call-ID", callId],
            ["CSeq", cseq],
          ],
        });
        pbxSock.send(okBye, rinfo.port, rinfo.address);
      }
    });

    await new Promise<void>((resolve: () => void) => {
      pbxSock.bind(0, "127.0.0.1", resolve);
    });
    const pbxPort: number = pbxSock.address().port;

    try {
      const resp: { status: number; json: Record<string, unknown> } =
        await postJson(
          `${gatewayUrl}/call`,
          {
            callId: "call-udp-e2e-1",
            to: "+15559876543",
            from: "+15550001111",
            message:
              "Critical production database outage. Press 1 to acknowledge.",
            sync: true,
            frameIntervalMs: 5,
            dtmfTimeoutMs: 1500,
            actions: {
              "1": `${callbackBaseUrl}/action/ack`,
              "2": `${callbackBaseUrl}/action/escalate`,
            },
            statusCallbackUrl: `${callbackBaseUrl}/status`,
            sip: {
              pbxHost: "127.0.0.1",
              pbxPort,
              transport: "udp",
              domain: pbxRealm,
              username: sipUser,
              password: sipPass,
            },
          },
          secret,
        );

      assert.equal(resp.status, 200);
      assert.equal(resp.json["ok"], true);
      assert.equal(resp.json["outcome"], "answered");
      assert.equal(resp.json["sipStatusCode"], 200);
      assert.equal(resp.json["dtmfDigit"], "1");

      assert.equal(digestVerified, true);
      assert.ok(sipMethodsSeen.includes("INVITE"));
      assert.ok(sipMethodsSeen.includes("ACK"));
      assert.ok(sipMethodsSeen.includes("BYE"));

      assert.ok(receivedRtpPackets.length >= 3);
      const firstRtp: Buffer = receivedRtpPackets[0]!;
      assert.equal(firstRtp.length, 172);
      assert.equal((firstRtp[0]! >> 6) & 0x03, 2);
      assert.equal(firstRtp[1]! & 0x7f, 0);

      const ackCb: RecordedCallback | undefined = receivedCallbacks.find(
        (c: RecordedCallback): boolean => {
          return c.path === "/action/ack";
        },
      );
      const statusCb: RecordedCallback | undefined = receivedCallbacks.find(
        (c: RecordedCallback): boolean => {
          return c.path === "/status";
        },
      );
      assert.ok(ackCb !== undefined);
      assert.equal(
        verifyGatewaySignature(ackCb.rawBody, ackCb.signature, secret),
        true,
      );
      assert.deepEqual(ackCb.json, {
        callId: "call-udp-e2e-1",
        digit: "1",
      });

      assert.ok(statusCb !== undefined);
      assert.equal(
        verifyGatewaySignature(statusCb.rawBody, statusCb.signature, secret),
        true,
      );
      assert.equal(statusCb.json["status"], "answered");
      assert.equal(statusCb.json["dtmfDigit"], "1");
      assert.equal(statusCb.json["sipStatusCode"], 200);
    } finally {
      pbxSock.close();
      rtpSock.close();
    }
  });

  void it("detects in-band Goertzel DTMF '2' over G.711 PCMU RTP when RFC 4733 is absent", async () => {
    const pbxSock: dgram.Socket = dgram.createSocket("udp4");
    const rtpSock: dgram.Socket = dgram.createSocket("udp4");
    let inbandSent: boolean = false;
    let clientRtpIp: string = "127.0.0.1";
    let clientRtpPort: number = 0;

    await new Promise<void>((resolve: () => void) => {
      rtpSock.bind(0, "127.0.0.1", resolve);
    });
    const pbxRtpPort: number = rtpSock.address().port;

    rtpSock.on("message", () => {
      if (!inbandSent && clientRtpPort > 0) {
        inbandSent = true;
        const tonePcm: Int16Array = generateDtmfTonePcm16("2", 100, 8000);
        const encoded: Buffer = encodeMulawBuffer(tonePcm);

        for (let frame: number = 0; frame < 5; frame++) {
          const payload: Buffer = encoded.subarray(
            frame * 160,
            (frame + 1) * 160,
          );
          const pkt: Buffer = encodeRtpPacket({
            payloadType: 0,
            marker: frame === 0,
            sequenceNumber: frame + 1,
            timestamp: (frame + 1) * 160,
            ssrc: 0x11223344,
            payload,
          });
          rtpSock.send(pkt, clientRtpPort, clientRtpIp);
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

        const sdpAnswer: string = [
          "v=0",
          "o=legacy 1 1 IN IP4 127.0.0.1",
          "s=LegacyPBX",
          "c=IN IP4 127.0.0.1",
          "t=0 0",
          `m=audio ${pbxRtpPort} RTP/AVP 0`,
          "a=rtpmap:0 PCMU/8000",
          "",
        ].join("\r\n");

        const ok: Buffer = serializeSipResponse({
          statusCode: 200,
          reasonPhrase: "OK",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", `${to};tag=legacy1`],
            ["Call-ID", callId],
            ["CSeq", cseq],
            ["Content-Type", "application/sdp"],
          ],
          body: sdpAnswer,
        });
        pbxSock.send(ok, rinfo.port, rinfo.address);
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
      const resp: { status: number; json: Record<string, unknown> } =
        await postJson(
          `${gatewayUrl}/call`,
          {
            callId: "call-inband-2",
            to: "4002",
            message: "Alert! Press 2 to escalate.",
            sync: true,
            frameIntervalMs: 5,
            dtmfTimeoutMs: 1500,
            actions: {
              "2": `${callbackBaseUrl}/action/escalate`,
            },
            sip: {
              pbxHost: "127.0.0.1",
              pbxPort,
              transport: "udp",
            },
          },
          secret,
        );

      assert.equal(resp.status, 200);
      assert.equal(resp.json["outcome"], "answered");
      assert.equal(resp.json["dtmfDigit"], "2");

      const escalateCb: RecordedCallback | undefined = receivedCallbacks.find(
        (c: RecordedCallback): boolean => {
          return c.path === "/action/escalate";
        },
      );
      assert.ok(escalateCb !== undefined);
      assert.deepEqual(escalateCb.json, {
        callId: "call-inband-2",
        digit: "2",
      });
    } finally {
      pbxSock.close();
      rtpSock.close();
    }
  });

  void it("handles SIP over TCP OPTIONS /test and async 202 call dispatch returning 486 Busy Here callback", async () => {
    const tcpServer: net.Server = net.createServer((sock: net.Socket) => {
      let buf: Buffer = Buffer.alloc(0);

      sock.on("data", (chunk: Buffer) => {
        buf = Buffer.concat([buf, chunk]);
        const { messages, remainder } = extractSipStreamMessages(buf);
        buf = remainder;

        for (const msg of messages) {
          if (msg.isResponse || !msg.method) {
            continue;
          }

          const via: string = getSipHeader(msg, "via") || "";
          const from: string = getSipHeader(msg, "from") || "";
          const to: string = getSipHeader(msg, "to") || "";
          const callId: string = getSipHeader(msg, "call-id") || "";
          const cseq: string = getSipHeader(msg, "cseq") || "";

          if (msg.method === "OPTIONS") {
            sock.write(
              serializeSipResponse({
                statusCode: 200,
                reasonPhrase: "OK",
                headers: [
                  ["Via", via],
                  ["From", from],
                  ["To", `${to};tag=opt1`],
                  ["Call-ID", callId],
                  ["CSeq", cseq],
                ],
              }),
            );
          } else if (msg.method === "INVITE") {
            sock.write(
              serializeSipResponse({
                statusCode: 486,
                reasonPhrase: "Busy Here",
                headers: [
                  ["Via", via],
                  ["From", from],
                  ["To", `${to};tag=busy1`],
                  ["Call-ID", callId],
                  ["CSeq", cseq],
                ],
              }),
            );
          }
        }
      });
    });

    await new Promise<void>((resolve: () => void) => {
      tcpServer.listen(0, "127.0.0.1", resolve);
    });
    const tcpPort: number = (tcpServer.address() as { port: number }).port;

    try {
      const testRes: { status: number; json: Record<string, unknown> } =
        await postJson(
          `${gatewayUrl}/test`,
          {
            sip: {
              pbxHost: "127.0.0.1",
              pbxPort: tcpPort,
              transport: "tcp",
            },
          },
          secret,
        );
      assert.equal(testRes.status, 200);
      assert.equal(testRes.json["ok"], true);
      assert.equal(testRes.json["statusCode"], 200);

      const callRes: { status: number; json: Record<string, unknown> } =
        await postJson(
          `${gatewayUrl}/call`,
          {
            callId: "call-tcp-busy-1",
            to: "5001",
            message: "Async busy test",
            statusCallbackUrl: `${callbackBaseUrl}/status-busy`,
            sip: {
              pbxHost: "127.0.0.1",
              pbxPort: tcpPort,
              transport: "tcp",
            },
          },
          secret,
        );
      assert.equal(callRes.status, 202);
      assert.equal(callRes.json["status"], "calling");

      const deadline: number = Date.now() + 3000;
      while (
        Date.now() < deadline &&
        !receivedCallbacks.some((c: RecordedCallback): boolean => {
          return c.path === "/status-busy";
        })
      ) {
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 25);
        });
      }

      const busyCb: RecordedCallback | undefined = receivedCallbacks.find(
        (c: RecordedCallback): boolean => {
          return c.path === "/status-busy";
        },
      );
      assert.ok(busyCb !== undefined);
      assert.equal(
        verifyGatewaySignature(busyCb.rawBody, busyCb.signature, secret),
        true,
      );
      assert.equal(busyCb.json["status"], "busy");
      assert.equal(busyCb.json["sipStatusCode"], 486);
    } finally {
      await new Promise<void>((resolve: () => void) => {
        tcpServer.close(() => {
          resolve();
        });
      });
    }
  });
});
