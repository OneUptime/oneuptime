import assert from "node:assert/strict";
import { execFileSync } from "child_process";
import crypto from "crypto";
import dgram from "dgram";
import fs from "fs";
import net from "net";
import { describe, it } from "node:test";
import os from "os";
import path from "path";
import tls from "tls";
import SipVoiceGatewayServer, { signGatewayBody } from "../src/Server";
import SipInboundServer from "../src/SipInboundServer";
import {
  extractSipStreamMessages,
  getSipHeader,
  parseCSeqHeader,
  parseSipMessage,
  serializeSipRequest,
  serializeSipResponse,
  SipMessage,
} from "../src/SipMessage";
import SipRegistrar, { SipRegistrationStatus } from "../src/SipRegistrar";
import TtsEngine from "../src/TtsEngine";

const RESPONSE_HEX_PATTERN: RegExp = /response="([0-9a-f]+)"/i;
const USERNAME_PATTERN: RegExp = /username="([^"]+)"/i;
const CNONCE_PATTERN: RegExp = /cnonce="([^"]+)"/i;
const NC_PATTERN: RegExp = /nc=([0-9a-f]+)/i;
const CONTACT_HOST_PORT_PATTERN: RegExp = /sip:[^@]+@([^:;>]+):(\d+)/i;

function verifyDigestHeader(params: {
  header: string;
  algorithm: "MD5" | "SHA-256";
  username: string;
  password: string;
  realm: string;
  nonce: string;
  method: string;
  uri: string;
  withQop: boolean;
}): boolean {
  const userMatch: RegExpExecArray | null = USERNAME_PATTERN.exec(
    params.header,
  );
  const respMatch: RegExpExecArray | null = RESPONSE_HEX_PATTERN.exec(
    params.header,
  );
  if (!userMatch || !respMatch || userMatch[1] !== params.username) {
    return false;
  }

  const alg: string = params.algorithm === "SHA-256" ? "sha256" : "md5";
  const ha1: string = crypto
    .createHash(alg)
    .update(`${params.username}:${params.realm}:${params.password}`)
    .digest("hex");
  const ha2: string = crypto
    .createHash(alg)
    .update(`${params.method}:${params.uri}`)
    .digest("hex");

  let expected: string;
  if (params.withQop) {
    const cnonceMatch: RegExpExecArray | null = CNONCE_PATTERN.exec(
      params.header,
    );
    const ncMatch: RegExpExecArray | null = NC_PATTERN.exec(params.header);
    if (!cnonceMatch || !ncMatch) {
      return false;
    }
    expected = crypto
      .createHash(alg)
      .update(
        `${ha1}:${params.nonce}:${ncMatch[1]!}:${cnonceMatch[1]!}:auth:${ha2}`,
      )
      .digest("hex");
  } else {
    expected = crypto
      .createHash(alg)
      .update(`${ha1}:${params.nonce}:${ha2}`)
      .digest("hex");
  }

  return respMatch[1]!.toLowerCase() === expected;
}

function generateSelfSignedCert(): {
  dir: string;
  caPem: string;
  keyPem: string;
  certPem: string;
} {
  const dir: string = fs.mkdtempSync(path.join(os.tmpdir(), "sip-reg-tls-"));
  const caKey: string = path.join(dir, "ca.key");
  const caCert: string = path.join(dir, "ca.pem");
  const srvKey: string = path.join(dir, "srv.key");
  const srvCsr: string = path.join(dir, "srv.csr");
  const srvCert: string = path.join(dir, "srv.pem");
  const extFile: string = path.join(dir, "ext.cnf");

  execFileSync(
    "openssl",
    [
      "req",
      "-x509",
      "-newkey",
      "rsa:2048",
      "-keyout",
      caKey,
      "-out",
      caCert,
      "-days",
      "1",
      "-nodes",
      "-subj",
      "/CN=Registrar Test CA",
    ],
    { stdio: "ignore" },
  );
  execFileSync(
    "openssl",
    [
      "req",
      "-newkey",
      "rsa:2048",
      "-keyout",
      srvKey,
      "-out",
      srvCsr,
      "-nodes",
      "-subj",
      "/CN=localhost",
    ],
    { stdio: "ignore" },
  );
  fs.writeFileSync(
    extFile,
    "subjectAltName=DNS:localhost,IP:127.0.0.1\n",
    "utf8",
  );
  execFileSync(
    "openssl",
    [
      "x509",
      "-req",
      "-in",
      srvCsr,
      "-CA",
      caCert,
      "-CAkey",
      caKey,
      "-CAcreateserial",
      "-out",
      srvCert,
      "-days",
      "1",
      "-extfile",
      extFile,
    ],
    { stdio: "ignore" },
  );

  return {
    dir,
    caPem: fs.readFileSync(caCert, "utf8"),
    keyPem: fs.readFileSync(srvKey, "utf8"),
    certPem: fs.readFileSync(srvCert, "utf8"),
  };
}

void describe("SipRegistrar RFC 3261 REGISTER client", () => {
  void it("completes UDP REGISTER -> 401 MD5 -> 200 OK, tracks Call-ID/CSeq, and deregisters with Expires: 0 on stop", async () => {
    const sock: dgram.Socket = dgram.createSocket("udp4");
    const seen: Array<{
      callId: string;
      cseq: number;
      expires: string;
      hasAuth: boolean;
      contact: string;
    }> = [];
    const realm: string = "pbx.wazo.local";
    const nonce: string = "udp-nonce-123";
    const password: string = "super-secret-udp-pass";

    sock.on("message", (buf: Buffer, rinfo: dgram.RemoteInfo) => {
      const msg: SipMessage = parseSipMessage(buf);
      if (msg.isResponse || msg.method !== "REGISTER") {
        return;
      }

      const via: string = getSipHeader(msg, "via") || "";
      const from: string = getSipHeader(msg, "from") || "";
      const to: string = getSipHeader(msg, "to") || "";
      const callId: string = getSipHeader(msg, "call-id") || "";
      const cseqRaw: string = getSipHeader(msg, "cseq") || "1 REGISTER";
      const parsedCSeq: { seq: number; method: string } | null =
        parseCSeqHeader(cseqRaw);
      const expires: string = getSipHeader(msg, "expires") || "";
      const contact: string = getSipHeader(msg, "contact") || "";
      const auth: string | undefined = getSipHeader(msg, "authorization");

      seen.push({
        callId,
        cseq: parsedCSeq?.seq || 0,
        expires,
        hasAuth: Boolean(auth),
        contact,
      });

      if (!auth) {
        sock.send(
          serializeSipResponse({
            statusCode: 401,
            reasonPhrase: "Unauthorized",
            headers: [
              ["Via", via],
              ["From", from],
              ["To", `${to};tag=reg401`],
              ["Call-ID", callId],
              ["CSeq", cseqRaw],
              [
                "WWW-Authenticate",
                `Digest realm="${realm}", nonce="${nonce}", qop="auth", algorithm=MD5`,
              ],
            ],
          }),
          rinfo.port,
          rinfo.address,
        );
        return;
      }

      const valid: boolean = verifyDigestHeader({
        header: auth,
        algorithm: "MD5",
        username: "oneuptime-trunk",
        password,
        realm,
        nonce,
        method: "REGISTER",
        uri: msg.requestUri || "",
        withQop: true,
      });

      sock.send(
        serializeSipResponse({
          statusCode: valid ? 200 : 403,
          reasonPhrase: valid ? "OK" : "Forbidden",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", `${to};tag=reg200`],
            ["Call-ID", callId],
            ["CSeq", cseqRaw],
            ["Contact", expires === "0" ? contact : `${contact};expires=120`],
            ["Expires", expires === "0" ? "0" : "120"],
          ],
        }),
        rinfo.port,
        rinfo.address,
      );
    });

    await new Promise<void>((resolve: () => void) => {
      sock.bind(0, "127.0.0.1", resolve);
    });
    const port: number = sock.address().port;

    const registrar: SipRegistrar = new SipRegistrar({
      sip: {
        pbxHost: "127.0.0.1",
        pbxPort: port,
        transport: "udp",
        domain: "pbx.wazo.local",
        username: "oneuptime-trunk",
        password,
      },
      expiresSeconds: 300,
      contactHost: "127.0.0.1",
      contactPort: 5060,
      jitterRatio: 0,
    });

    try {
      const ok: boolean = await registrar.start();
      assert.equal(ok, true);

      const status: SipRegistrationStatus = registrar.getStatus();
      assert.equal(status.state, "registered");
      assert.equal(status.expiresSeconds, 120);
      assert.equal(status.consecutiveFailures, 0);
      assert.equal(status.degraded, false);
      assert.ok(status.lastRegisteredAt);
      assert.ok(status.expiresAt);
      assert.equal(
        status.contactUri,
        "sip:oneuptime-trunk@127.0.0.1:5060;transport=udp",
      );

      await registrar.stop();

      // Should have: initial REGISTER (no auth) -> REGISTER (auth) -> deregister (Expires: 0) -> deregister (auth, Expires: 0)
      assert.ok(seen.length >= 4);
      const uniqueCallIds: Set<string> = new Set(
        seen.map((s: { callId: string }): string => {
          return s.callId;
        }),
      );
      assert.equal(uniqueCallIds.size, 1);

      // Monotonically increasing CSeq
      for (let i: number = 1; i < seen.length; i++) {
        assert.ok(seen[i]!.cseq > seen[i - 1]!.cseq);
      }
      assert.equal(seen[seen.length - 1]!.expires, "0");
      assert.equal(seen[seen.length - 1]!.hasAuth, true);
    } finally {
      sock.close();
    }
  });

  void it("completes TCP REGISTER -> 407 SHA-256 Proxy-Auth with separate authUsername", async () => {
    const realm: string = "pbx.corp.local";
    const nonce: string = "tcp-sha256-nonce";
    const authUser: string = "auth-id-99";
    const password: string = "sha256-pass-secret";
    let authenticated: boolean = false;

    const server: net.Server = net.createServer((socket: net.Socket) => {
      let buf: Buffer = Buffer.alloc(0);
      socket.on("data", (chunk: Buffer) => {
        buf = Buffer.concat([buf, chunk]);
        const { messages, remainder } = extractSipStreamMessages(buf);
        buf = remainder;
        for (const msg of messages) {
          if (msg.isResponse || msg.method !== "REGISTER") {
            continue;
          }
          const via: string = getSipHeader(msg, "via") || "";
          const from: string = getSipHeader(msg, "from") || "";
          const to: string = getSipHeader(msg, "to") || "";
          const callId: string = getSipHeader(msg, "call-id") || "";
          const cseqRaw: string = getSipHeader(msg, "cseq") || "1 REGISTER";
          const proxyAuth: string | undefined = getSipHeader(
            msg,
            "proxy-authorization",
          );

          if (!proxyAuth) {
            socket.write(
              serializeSipResponse({
                statusCode: 407,
                reasonPhrase: "Proxy Authentication Required",
                headers: [
                  ["Via", via],
                  ["From", from],
                  ["To", `${to};tag=proxy407`],
                  ["Call-ID", callId],
                  ["CSeq", cseqRaw],
                  [
                    "Proxy-Authenticate",
                    `Digest realm="${realm}", nonce="${nonce}", algorithm=SHA-256`,
                  ],
                ],
              }),
            );
            continue;
          }

          authenticated = verifyDigestHeader({
            header: proxyAuth,
            algorithm: "SHA-256",
            username: authUser,
            password,
            realm,
            nonce,
            method: "REGISTER",
            uri: msg.requestUri || "",
            withQop: false,
          });

          socket.write(
            serializeSipResponse({
              statusCode: authenticated ? 200 : 403,
              reasonPhrase: authenticated ? "OK" : "Forbidden",
              headers: [
                ["Via", via],
                ["From", from],
                ["To", `${to};tag=proxy200`],
                ["Call-ID", callId],
                ["CSeq", cseqRaw],
                ["Expires", "240"],
              ],
            }),
          );
        }
      });
    });

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    const port: number = (server.address() as { port: number }).port;

    const registrar: SipRegistrar = new SipRegistrar({
      sip: {
        pbxHost: "127.0.0.1",
        pbxPort: port,
        transport: "tcp",
        domain: realm,
        username: "trunk-aor",
        password,
      },
      authUsername: authUser,
      expiresSeconds: 300,
    });

    try {
      const ok: boolean = await registrar.start();
      assert.equal(ok, true);
      assert.equal(authenticated, true);
      assert.equal(registrar.getStatus().expiresSeconds, 240);
      await registrar.stop();
    } finally {
      await new Promise<void>((resolve: () => void) => {
        server.close(() => {
          resolve();
        });
      });
    }
  });

  void it("completes TLS REGISTER with internal CA verification and SHA-256 Digest auth", async () => {
    const certs: {
      dir: string;
      caPem: string;
      keyPem: string;
      certPem: string;
    } = generateSelfSignedCert();
    const realm: string = "tls.pbx.gov";
    const nonce: string = "tls-nonce-42";
    const password: string = "tls-sip-pass";

    const server: tls.Server = tls.createServer(
      { key: certs.keyPem, cert: certs.certPem },
      (socket: tls.TLSSocket) => {
        let buf: Buffer = Buffer.alloc(0);
        socket.on("data", (chunk: Buffer) => {
          buf = Buffer.concat([buf, chunk]);
          const { messages, remainder } = extractSipStreamMessages(buf);
          buf = remainder;
          for (const msg of messages) {
            if (msg.isResponse || msg.method !== "REGISTER") {
              continue;
            }
            const via: string = getSipHeader(msg, "via") || "";
            const from: string = getSipHeader(msg, "from") || "";
            const to: string = getSipHeader(msg, "to") || "";
            const callId: string = getSipHeader(msg, "call-id") || "";
            const cseqRaw: string = getSipHeader(msg, "cseq") || "1 REGISTER";
            const auth: string | undefined = getSipHeader(msg, "authorization");

            if (!auth) {
              socket.write(
                serializeSipResponse({
                  statusCode: 401,
                  reasonPhrase: "Unauthorized",
                  headers: [
                    ["Via", via],
                    ["From", from],
                    ["To", `${to};tag=tls401`],
                    ["Call-ID", callId],
                    ["CSeq", cseqRaw],
                    [
                      "WWW-Authenticate",
                      `Digest realm="${realm}", nonce="${nonce}", qop="auth", algorithm=SHA-256`,
                    ],
                  ],
                }),
              );
              continue;
            }

            const ok: boolean = verifyDigestHeader({
              header: auth,
              algorithm: "SHA-256",
              username: "oneuptime",
              password,
              realm,
              nonce,
              method: "REGISTER",
              uri: msg.requestUri || "",
              withQop: true,
            });
            socket.write(
              serializeSipResponse({
                statusCode: ok ? 200 : 403,
                reasonPhrase: ok ? "OK" : "Forbidden",
                headers: [
                  ["Via", via],
                  ["From", from],
                  ["To", `${to};tag=tls200`],
                  ["Call-ID", callId],
                  ["CSeq", cseqRaw],
                  ["Expires", "180"],
                ],
              }),
            );
          }
        });
      },
    );

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    const port: number = (server.address() as { port: number }).port;

    const registrar: SipRegistrar = new SipRegistrar({
      sip: {
        pbxHost: "127.0.0.1",
        pbxPort: port,
        transport: "tls",
        domain: realm,
        username: "oneuptime",
        password,
        customCaPem: certs.caPem,
      },
      expiresSeconds: 180,
    });

    try {
      const ok: boolean = await registrar.start();
      assert.equal(ok, true);
      assert.equal(registrar.getStatus().state, "registered");
      await registrar.stop();
    } finally {
      await new Promise<void>((resolve: () => void) => {
        server.close(() => {
          resolve();
        });
      });
      fs.rmSync(certs.dir, { recursive: true, force: true });
    }
  });

  void it("handles 423 Interval Too Brief by retrying with Min-Expires and schedules proactive refreshes", async () => {
    const sock: dgram.Socket = dgram.createSocket("udp4");
    const expiresSeen: Array<number> = [];
    const callIdsSeen: Array<string> = [];
    const cseqsSeen: Array<number> = [];
    let sent423: boolean = false;

    sock.on("message", (buf: Buffer, rinfo: dgram.RemoteInfo) => {
      const msg: SipMessage = parseSipMessage(buf);
      if (msg.isResponse || msg.method !== "REGISTER") {
        return;
      }
      const via: string = getSipHeader(msg, "via") || "";
      const from: string = getSipHeader(msg, "from") || "";
      const to: string = getSipHeader(msg, "to") || "";
      const callId: string = getSipHeader(msg, "call-id") || "";
      const cseqRaw: string = getSipHeader(msg, "cseq") || "1 REGISTER";
      const parsedCSeq: { seq: number; method: string } | null =
        parseCSeqHeader(cseqRaw);
      const exp: number = parseInt(getSipHeader(msg, "expires") || "0", 10);

      if (exp > 0) {
        expiresSeen.push(exp);
        callIdsSeen.push(callId);
        cseqsSeen.push(parsedCSeq?.seq || 0);
      }

      if (!sent423 && exp < 2) {
        sent423 = true;
        sock.send(
          serializeSipResponse({
            statusCode: 423,
            reasonPhrase: "Interval Too Brief",
            headers: [
              ["Via", via],
              ["From", from],
              ["To", `${to};tag=reg423`],
              ["Call-ID", callId],
              ["CSeq", cseqRaw],
              ["Min-Expires", "2"],
            ],
          }),
          rinfo.port,
          rinfo.address,
        );
        return;
      }

      sock.send(
        serializeSipResponse({
          statusCode: 200,
          reasonPhrase: "OK",
          headers: [
            ["Via", via],
            ["From", from],
            ["To", `${to};tag=reg200`],
            ["Call-ID", callId],
            ["CSeq", cseqRaw],
            ["Expires", String(exp)],
          ],
        }),
        rinfo.port,
        rinfo.address,
      );
    });

    await new Promise<void>((resolve: () => void) => {
      sock.bind(0, "127.0.0.1", resolve);
    });
    const port: number = sock.address().port;

    const registrar: SipRegistrar = new SipRegistrar({
      sip: {
        pbxHost: "127.0.0.1",
        pbxPort: port,
        transport: "udp",
        username: "refresh-trunk",
      },
      expiresSeconds: 1,
      refreshRatio: 0.1, // refresh at 200ms after granted 2s expiry
      jitterRatio: 0,
    });

    try {
      const ok: boolean = await registrar.start();
      assert.equal(ok, true);
      assert.deepEqual(expiresSeen.slice(0, 2), [1, 2]);
      assert.equal(registrar.getStatus().expiresSeconds, 2);

      // Wait for at least one automatic proactive refresh to fire.
      await new Promise<void>((resolve: () => void) => {
        const deadline: number = Date.now() + 2000;
        const poll: () => void = (): void => {
          if (expiresSeen.length >= 3 || Date.now() > deadline) {
            resolve();
            return;
          }
          setTimeout(poll, 30);
        };
        poll();
      });

      assert.ok(
        expiresSeen.length >= 3,
        `Expected proactive refresh; saw expires=${JSON.stringify(expiresSeen)}`,
      );
      assert.equal(expiresSeen[2], 2);
      assert.equal(new Set(callIdsSeen).size, 1);
      assert.ok(cseqsSeen[2]! > cseqsSeen[1]!);
      await registrar.stop();
    } finally {
      sock.close();
    }
  });

  void it("backs off on persistent 503 failures, exposes degraded /healthz without leaking password, and recovers", async () => {
    const sock: dgram.Socket = dgram.createSocket("udp4");
    const secretPassword: string = "never-leak-this-sip-pwd-999";
    let shouldFail: boolean = true;

    sock.on("message", (buf: Buffer, rinfo: dgram.RemoteInfo) => {
      const msg: SipMessage = parseSipMessage(buf);
      if (msg.isResponse) {
        return;
      }
      const via: string = getSipHeader(msg, "via") || "";
      const from: string = getSipHeader(msg, "from") || "";
      const to: string = getSipHeader(msg, "to") || "";
      const callId: string = getSipHeader(msg, "call-id") || "";
      const cseqRaw: string = getSipHeader(msg, "cseq") || "1 REGISTER";

      if (msg.method === "OPTIONS") {
        sock.send(
          serializeSipResponse({
            statusCode: 200,
            reasonPhrase: "OK",
            headers: [
              ["Via", via],
              ["From", from],
              ["To", `${to};tag=opt200`],
              ["Call-ID", callId],
              ["CSeq", cseqRaw],
            ],
          }),
          rinfo.port,
          rinfo.address,
        );
        return;
      }

      if (msg.method === "REGISTER") {
        if (shouldFail) {
          sock.send(
            serializeSipResponse({
              statusCode: 503,
              reasonPhrase: `Service Unavailable (${secretPassword})`,
              headers: [
                ["Via", via],
                ["From", from],
                ["To", `${to};tag=reg503`],
                ["Call-ID", callId],
                ["CSeq", cseqRaw],
              ],
            }),
            rinfo.port,
            rinfo.address,
          );
          return;
        }
        sock.send(
          serializeSipResponse({
            statusCode: 200,
            reasonPhrase: "OK",
            headers: [
              ["Via", via],
              ["From", from],
              ["To", `${to};tag=reg200`],
              ["Call-ID", callId],
              ["CSeq", cseqRaw],
              ["Expires", "300"],
            ],
          }),
          rinfo.port,
          rinfo.address,
        );
      }
    });

    await new Promise<void>((resolve: () => void) => {
      sock.bind(0, "127.0.0.1", resolve);
    });
    const port: number = sock.address().port;

    const registrar: SipRegistrar = new SipRegistrar({
      sip: {
        pbxHost: "127.0.0.1",
        pbxPort: port,
        transport: "udp",
        username: "degraded-trunk",
        password: secretPassword,
      },
      initialBackoffMs: 50,
      maxBackoffMs: 100,
      degradedFailureThreshold: 2,
    });

    const gatewaySecret: string = "test-gw-secret";
    const gw: SipVoiceGatewayServer = new SipVoiceGatewayServer({
      port: 0,
      host: "127.0.0.1",
      gatewaySecret,
      ttsEngine: "synthetic",
      defaultSip: {
        pbxHost: "127.0.0.1",
        pbxPort: port,
        transport: "udp",
        username: "degraded-trunk",
        password: secretPassword,
      },
      registrar,
    });

    try {
      const gwPort: number = await gw.start();
      const firstOk: boolean = await registrar.start();
      assert.equal(firstOk, false);
      // After 1 failure (< threshold 2), not yet degraded.
      assert.equal(registrar.getStatus().degraded, false);

      // Trigger second failure via backoff or direct retry -> degraded!
      await registrar.registerOnce();
      assert.equal(registrar.getStatus().state, "failed");
      assert.equal(registrar.getStatus().degraded, true);
      assert.ok(!registrar.getStatus().lastError?.includes(secretPassword));

      const healthFailRes: Response = await fetch(
        `http://127.0.0.1:${gwPort}/healthz`,
      );
      assert.equal(healthFailRes.status, 503);
      const healthFailText: string = await healthFailRes.text();
      assert.ok(!healthFailText.includes(secretPassword));
      const healthFailJson: Record<string, unknown> = JSON.parse(
        healthFailText,
      ) as Record<string, unknown>;
      assert.equal(healthFailJson["ok"], false);
      assert.equal(healthFailJson["degraded"], true);

      // POST /test also reports sipRegistration without leaking password.
      const testBody: string = "{}";
      const testRes: Response = await fetch(`http://127.0.0.1:${gwPort}/test`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-OneUptime-Signature": signGatewayBody(testBody, gatewaySecret),
        },
        body: testBody,
      });
      assert.equal(testRes.status, 200);
      const testText: string = await testRes.text();
      assert.ok(!testText.includes(secretPassword));
      const testJson: Record<string, unknown> = JSON.parse(testText) as Record<
        string,
        unknown
      >;
      assert.equal(
        (testJson["sipRegistration"] as Record<string, unknown>)["state"],
        "failed",
      );

      // Recover registrar -> /healthz returns 200 ok!
      shouldFail = false;
      const recovered: boolean = await registrar.registerOnce();
      assert.equal(recovered, true);

      const healthOkRes: Response = await fetch(
        `http://127.0.0.1:${gwPort}/healthz`,
      );
      assert.equal(healthOkRes.status, 200);
      const healthOkJson: Record<string, unknown> =
        (await healthOkRes.json()) as Record<string, unknown>;
      assert.equal(healthOkJson["ok"], true);
      assert.equal(
        (healthOkJson["sipRegistration"] as Record<string, unknown>)["state"],
        "registered",
      );

      await registrar.stop();
      await gw.stop();
    } finally {
      sock.close();
    }
  });

  void it("registers Contact pointing at SipInboundServer so inbound SIP requests reach it", async () => {
    const inbound: SipInboundServer = new SipInboundServer({
      listenHost: "127.0.0.1",
      listenPort: 0,
      transport: "udp",
      localIp: "127.0.0.1",
      incomingCallWebhookUrl: "http://127.0.0.1:1/unused",
      tts: new TtsEngine({ enginePreference: "synthetic" }),
    });
    const bound: { udpPort: number; tcpPort: number } = await inbound.start();

    const pbxSock: dgram.Socket = dgram.createSocket("udp4");
    let registeredContact: string = "";

    pbxSock.on("message", (buf: Buffer, rinfo: dgram.RemoteInfo) => {
      const msg: SipMessage = parseSipMessage(buf);
      if (msg.isResponse || msg.method !== "REGISTER") {
        return;
      }
      registeredContact = getSipHeader(msg, "contact") || "";
      pbxSock.send(
        serializeSipResponse({
          statusCode: 200,
          reasonPhrase: "OK",
          headers: [
            ["Via", getSipHeader(msg, "via") || ""],
            ["From", getSipHeader(msg, "from") || ""],
            ["To", `${getSipHeader(msg, "to") || ""};tag=pbxreg`],
            ["Call-ID", getSipHeader(msg, "call-id") || ""],
            ["CSeq", getSipHeader(msg, "cseq") || "1 REGISTER"],
            ["Expires", "300"],
          ],
        }),
        rinfo.port,
        rinfo.address,
      );
    });

    await new Promise<void>((resolve: () => void) => {
      pbxSock.bind(0, "127.0.0.1", resolve);
    });
    const pbxPort: number = pbxSock.address().port;

    const registrar: SipRegistrar = new SipRegistrar({
      sip: {
        pbxHost: "127.0.0.1",
        pbxPort,
        transport: "udp",
        username: "inbound-did",
      },
      contactHost: "127.0.0.1",
      contactPort: bound.udpPort,
    });

    try {
      const ok: boolean = await registrar.start();
      assert.equal(ok, true);

      const match: RegExpExecArray | null =
        CONTACT_HOST_PORT_PATTERN.exec(registeredContact);
      assert.ok(match, `Unexpected registered Contact: ${registeredContact}`);
      const targetHost: string = match[1]!;
      const targetPort: number = parseInt(match[2]!, 10);
      assert.equal(targetHost, "127.0.0.1");
      assert.equal(targetPort, bound.udpPort);

      // PBX routes an inbound SIP request directly to the registered Contact address.
      const probeSock: dgram.Socket = dgram.createSocket("udp4");
      await new Promise<void>((resolve: () => void) => {
        probeSock.bind(0, "127.0.0.1", resolve);
      });
      const probePort: number = probeSock.address().port;

      try {
        const respPromise: Promise<SipMessage> = new Promise(
          (resolve: (m: SipMessage) => void) => {
            probeSock.once("message", (b: Buffer) => {
              resolve(parseSipMessage(b));
            });
          },
        );
        const optionsReq: Buffer = serializeSipRequest({
          method: "OPTIONS",
          requestUri: `sip:inbound-did@${targetHost}:${targetPort}`,
          headers: [
            [
              "Via",
              `SIP/2.0/UDP 127.0.0.1:${probePort};branch=z9hG4bKreginbound`,
            ],
            ["Max-Forwards", "70"],
            ["From", "<sip:pbx@127.0.0.1>;tag=pbxprobe"],
            ["To", `<sip:inbound-did@${targetHost}:${targetPort}>`],
            ["Call-ID", "reg-inbound-probe@127.0.0.1"],
            ["CSeq", "1 OPTIONS"],
          ],
        });
        probeSock.send(optionsReq, targetPort, targetHost);
        const resp: SipMessage = await respPromise;
        assert.equal(resp.statusCode, 200);
      } finally {
        probeSock.close();
      }

      await registrar.stop();
    } finally {
      await inbound.stop();
      pbxSock.close();
    }
  });
});
