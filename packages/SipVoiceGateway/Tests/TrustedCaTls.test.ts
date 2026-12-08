import assert from "node:assert/strict";
import { ChildProcess, execFileSync, spawn } from "child_process";
import fs from "fs";
import http from "http";
import https from "https";
import { after, before, describe, it } from "node:test";
import os from "os";
import path from "path";
import tls from "tls";
import { verifyGatewaySignature } from "../src/Server";
import {
  extractSipStreamMessages,
  getSipHeader,
  serializeSipResponse,
} from "../src/SipMessage";

interface GeneratedCertBundle {
  dir: string;
  caPemPath: string;
  serverKeyPem: string;
  serverCertPem: string;
}

function generateInternalCaAndServerCert(): GeneratedCertBundle {
  const dir: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "sip-gw-trusted-ca-"),
  );
  const caKeyPath: string = path.join(dir, "ca.key");
  const caPemPath: string = path.join(dir, "ca.pem");
  const serverKeyPath: string = path.join(dir, "server.key");
  const serverCsrPath: string = path.join(dir, "server.csr");
  const serverCertPath: string = path.join(dir, "server.pem");
  const extPath: string = path.join(dir, "ext.cnf");

  execFileSync(
    "openssl",
    [
      "req",
      "-x509",
      "-newkey",
      "rsa:2048",
      "-keyout",
      caKeyPath,
      "-out",
      caPemPath,
      "-days",
      "1",
      "-nodes",
      "-subj",
      "/CN=OneUptime Test Internal CA",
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
      serverKeyPath,
      "-out",
      serverCsrPath,
      "-nodes",
      "-subj",
      "/CN=localhost",
    ],
    { stdio: "ignore" },
  );

  fs.writeFileSync(
    extPath,
    "subjectAltName=DNS:localhost,IP:127.0.0.1\n",
    "utf8",
  );

  execFileSync(
    "openssl",
    [
      "x509",
      "-req",
      "-in",
      serverCsrPath,
      "-CA",
      caPemPath,
      "-CAkey",
      caKeyPath,
      "-CAcreateserial",
      "-out",
      serverCertPath,
      "-days",
      "1",
      "-extfile",
      extPath,
    ],
    { stdio: "ignore" },
  );

  return {
    dir,
    caPemPath,
    serverKeyPem: fs.readFileSync(serverKeyPath, "utf8"),
    serverCertPem: fs.readFileSync(serverCertPath, "utf8"),
  };
}

interface ChildRunResult {
  code: number | null;
  stdout: string;
  stderr: string;
}

function runNodeProbe(
  script: string,
  extraEnv: Record<string, string | undefined>,
): Promise<ChildRunResult> {
  return new Promise(
    (resolve: (res: ChildRunResult) => void, reject: (err: Error) => void) => {
      const env: NodeJS.ProcessEnv = { ...process.env };
      delete env["NODE_EXTRA_CA_CERTS"];
      delete env["NODE_TLS_REJECT_UNAUTHORIZED"];
      for (const [k, v] of Object.entries(extraEnv)) {
        if (v === undefined) {
          delete env[k];
        } else {
          env[k] = v;
        }
      }

      const child: ChildProcess = spawn(process.execPath, ["-e", script], {
        env,
        stdio: ["ignore", "pipe", "pipe"],
      });

      let stdout: string = "";
      let stderr: string = "";

      child.stdout?.on("data", (chunk: Buffer) => {
        stdout += chunk.toString("utf8");
      });
      child.stderr?.on("data", (chunk: Buffer) => {
        stderr += chunk.toString("utf8");
      });
      child.on("error", reject);
      child.on("close", (code: number | null) => {
        resolve({ code, stdout: stdout.trim(), stderr: stderr.trim() });
      });
    },
  );
}

describe("SipVoiceGateway internal PKI trust via NODE_EXTRA_CA_CERTS", () => {
  const gatewaySecret: string = "test-internal-pki-hmac-secret";
  let bundle: GeneratedCertBundle;
  let httpsServer: https.Server;
  let httpsPort: number = 0;
  let tlsSipServer: tls.Server;
  let tlsSipPort: number = 0;
  let receivedCallbacks: Array<{
    body: Record<string, unknown>;
    signatureValid: boolean;
  }> = [];

  // Compiled dist directory for child process imports.
  const distSrcDir: string = path.resolve(__dirname, "..", "src");

  before(async () => {
    bundle = generateInternalCaAndServerCert();

    httpsServer = https.createServer(
      {
        key: bundle.serverKeyPem,
        cert: bundle.serverCertPem,
      },
      (req: http.IncomingMessage, res: http.ServerResponse) => {
        const chunks: Array<Buffer> = [];
        req.on("data", (c: Buffer) => {
          chunks.push(c);
        });
        req.on("end", () => {
          const raw: string = Buffer.concat(chunks).toString("utf8");
          const sig: string | undefined =
            typeof req.headers["x-oneuptime-signature"] === "string"
              ? req.headers["x-oneuptime-signature"]
              : undefined;
          receivedCallbacks.push({
            body: JSON.parse(raw || "{}") as Record<string, unknown>,
            signatureValid: verifyGatewaySignature(raw, sig, gatewaySecret),
          });
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ ok: true }));
        });
      },
    );

    await new Promise<void>((resolve: () => void) => {
      httpsServer.listen(0, "127.0.0.1", resolve);
    });
    httpsPort = (httpsServer.address() as { port: number }).port;

    tlsSipServer = tls.createServer(
      {
        key: bundle.serverKeyPem,
        cert: bundle.serverCertPem,
      },
      (socket: tls.TLSSocket) => {
        let buf: Buffer = Buffer.alloc(0);
        socket.on("data", (chunk: Buffer) => {
          buf = Buffer.concat([buf, chunk]);
          const { messages, remainder } = extractSipStreamMessages(buf);
          buf = remainder;
          for (const parsed of messages) {
            if (parsed.isResponse) {
              continue;
            }
            const via: string = getSipHeader(parsed, "via") || "";
            const from: string = getSipHeader(parsed, "from") || "";
            const to: string = getSipHeader(parsed, "to") || "";
            const callId: string = getSipHeader(parsed, "call-id") || "";
            const cseq: string = getSipHeader(parsed, "cseq") || "";

            if (parsed.method === "OPTIONS") {
              const resp: Buffer = serializeSipResponse({
                statusCode: 200,
                reasonPhrase: "OK",
                headers: [
                  ["Via", via],
                  ["From", from],
                  ["To", `${to};tag=mockpbxtls`],
                  ["Call-ID", callId],
                  ["CSeq", cseq],
                ],
              });
              socket.write(resp);
            }
          }
        });
      },
    );

    await new Promise<void>((resolve: () => void) => {
      tlsSipServer.listen(0, "127.0.0.1", resolve);
    });
    tlsSipPort = (tlsSipServer.address() as { port: number }).port;
  });

  after(async () => {
    await new Promise<void>((resolve: () => void) => {
      httpsServer.closeAllConnections?.();
      httpsServer.close(() => {
        resolve();
      });
    });
    await new Promise<void>((resolve: () => void) => {
      tlsSipServer.close(() => {
        resolve();
      });
    });
    fs.rmSync(bundle.dir, { recursive: true, force: true });
  });

  it("rejects internal-CA HTTPS callback and SIP-TLS connection when NODE_EXTRA_CA_CERTS is unset", async () => {
    receivedCallbacks = [];
    const sipClientPath: string = path.join(distSrcDir, "SipClient.js");
    const ttsPath: string = path.join(distSrcDir, "TtsEngine.js");

    const script: string = `
      const SipClient = require(${JSON.stringify(sipClientPath)}).default;
      const TtsEngine = require(${JSON.stringify(ttsPath)}).default;
      (async () => {
        let httpsFailed = false;
        try {
          await fetch("https://127.0.0.1:${httpsPort}/callback", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ callId: "c1" }),
          });
        } catch {
          httpsFailed = true;
        }
        const client = new SipClient({
          pbxHost: "127.0.0.1",
          pbxPort: ${tlsSipPort},
          transport: "tls",
        }, new TtsEngine({ enginePreference: "synthetic" }));
        let sipOk = false;
        let sipError = "";
        try {
          const ping = await client.pingOptions(2000);
          sipOk = ping.ok;
          sipError = ping.reason;
        } catch (err) {
          sipOk = false;
          sipError = err && (err.code || err.message) ? String(err.code || err.message) : String(err);
        }
        console.log(JSON.stringify({ httpsFailed, sipOk, sipError }));
      })();
    `;

    const result: ChildRunResult = await runNodeProbe(script, {});
    assert.equal(result.code, 0, `Probe exited with stderr: ${result.stderr}`);
    const parsed: { httpsFailed: boolean; sipOk: boolean; sipError: string } =
      JSON.parse(result.stdout) as {
        httpsFailed: boolean;
        sipOk: boolean;
        sipError: string;
      };
    assert.equal(parsed.httpsFailed, true);
    assert.equal(parsed.sipOk, false);
    assert.match(
      parsed.sipError,
      /UNABLE_TO_VERIFY_LEAF_SIGNATURE|SELF_SIGNED_CERT_IN_CHAIN|unable to verify/i,
    );
    assert.equal(receivedCallbacks.length, 0);
  });

  it("trusts internal-CA HTTPS callbacks and SIP-TLS connections when NODE_EXTRA_CA_CERTS is set", async () => {
    receivedCallbacks = [];
    const serverPath: string = path.join(distSrcDir, "Server.js");
    const sipClientPath: string = path.join(distSrcDir, "SipClient.js");
    const ttsPath: string = path.join(distSrcDir, "TtsEngine.js");

    const script: string = `
      const SipVoiceGatewayServer = require(${JSON.stringify(serverPath)}).default;
      const { signGatewayBody } = require(${JSON.stringify(serverPath)});
      const SipClient = require(${JSON.stringify(sipClientPath)}).default;
      const TtsEngine = require(${JSON.stringify(ttsPath)}).default;
      (async () => {
        // 1. Verify SIP-TLS trusts NODE_EXTRA_CA_CERTS without customCaPem or rejectUnauthorized:false.
        const client = new SipClient({
          pbxHost: "127.0.0.1",
          pbxPort: ${tlsSipPort},
          transport: "tls",
        }, new TtsEngine({ enginePreference: "synthetic" }));
        const ping = await client.pingOptions(2000);

        // 2. Verify SipVoiceGatewayServer delivers signed HTTPS statusCallbackUrl over internal-CA HTTPS.
        const gw = new SipVoiceGatewayServer({
          port: 0,
          host: "127.0.0.1",
          gatewaySecret: ${JSON.stringify(gatewaySecret)},
          defaultSip: {
            pbxHost: "127.0.0.1",
            pbxPort: ${tlsSipPort},
            transport: "tls",
          },
          ttsEngine: "synthetic",
        });
        const gwPort = await gw.start();
        const body = JSON.stringify({
          callId: "ca-test-call",
          to: "+15551234567",
          message: "Internal CA test",
          sync: true,
          ringTimeoutMs: 500,
          statusCallbackUrl: "https://127.0.0.1:${httpsPort}/callback",
        });
        const resp = await fetch("http://127.0.0.1:" + gwPort + "/call", {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "X-OneUptime-Signature": signGatewayBody(body, ${JSON.stringify(gatewaySecret)}),
          },
          body,
        });
        const respJson = await resp.json();
        await gw.stop();
        console.log(JSON.stringify({ sipOk: ping.ok, sipStatus: ping.statusCode, callHttpStatus: resp.status, callId: respJson.callId }));
      })();
    `;

    const result: ChildRunResult = await runNodeProbe(script, {
      NODE_EXTRA_CA_CERTS: bundle.caPemPath,
    });
    assert.equal(result.code, 0, `Probe exited with stderr: ${result.stderr}`);
    const parsed: {
      sipOk: boolean;
      sipStatus: number;
      callHttpStatus: number;
      callId: string;
    } = JSON.parse(result.stdout) as {
      sipOk: boolean;
      sipStatus: number;
      callHttpStatus: number;
      callId: string;
    };

    assert.equal(parsed.sipOk, true);
    assert.equal(parsed.sipStatus, 200);
    assert.equal(parsed.callHttpStatus, 200);
    assert.equal(parsed.callId, "ca-test-call");
    assert.equal(receivedCallbacks.length, 1);
    assert.equal(receivedCallbacks[0]!.signatureValid, true);
    assert.equal(receivedCallbacks[0]!.body["callId"], "ca-test-call");
  });
});
