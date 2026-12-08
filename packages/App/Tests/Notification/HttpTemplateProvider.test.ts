import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import { execFileSync } from "child_process";
import fs from "fs";
import http from "http";
import https from "https";
import os from "os";
import path from "path";
import CallRequest from "Common/Types/Call/CallRequest";
import CallStatus from "Common/Types/Call/CallStatus";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import SafeWebhookRequest from "Common/Server/Utils/SafeWebhookRequest";
import { FastestRun, fastestRun } from "Common/Tests/Helpers/FastestRun";
import HttpTemplateSmsProvider from "../../FeatureSet/Notification/Providers/HttpTemplate/HttpTemplateSmsProvider";
import HttpTemplateCallProvider from "../../FeatureSet/Notification/Providers/HttpTemplate/HttpTemplateCallProvider";
import {
  buildHttpTemplateRequest,
  BuiltHttpTemplateRequest,
  normalizeHttpTemplatePreset,
} from "../../FeatureSet/Notification/Providers/HttpTemplate/HttpTemplatePreset";
import {
  extractJsonPath,
  HttpTemplateVariables,
  matchesSuccessBodyPattern,
  renderHeaderValue,
  renderTemplate,
  stripToDigits,
} from "../../FeatureSet/Notification/Providers/HttpTemplate/HttpTemplateRenderer";
import HttpTemplateTokenManager, {
  formatTokenHeaderValue,
} from "../../FeatureSet/Notification/Providers/HttpTemplate/HttpTemplateTokenManager";
import { ensureDefaultCallAndSmsProvidersRegistered } from "../../FeatureSet/Notification/Providers/RegisterDefaultProviders";
import SmsProviderRegistry from "../../FeatureSet/Notification/Providers/SmsProviderRegistry";
import OutboundCallProviderRegistry from "../../FeatureSet/Notification/Providers/OutboundCallProviderRegistry";
import { SmsProviderSendResult } from "../../FeatureSet/Notification/Providers/ISmsProvider";
import { CallProviderSendResult } from "../../FeatureSet/Notification/Providers/IOutboundCallProvider";

interface CapturedRequest {
  method: string;
  url: string;
  headers: http.IncomingHttpHeaders;
  body: string;
}

function makeSampleVars(
  overrides?: Partial<HttpTemplateVariables>,
): HttpTemplateVariables {
  return {
    to: "+15551234567",
    toDigits: "15551234567",
    message: 'Alert: "DB Primary" down\nLine 2 & <check>',
    from: "+15550009999",
    id: "log-123",
    language: "en-US",
    isSensitive: "false",
    projectId: "proj-1",
    projectName: "Core Infra",
    acknowledgeUrl: "https://oneuptime.example/ack/1",
    escalateUrl: "https://oneuptime.example/esc/1",
    resolveUrl: "https://oneuptime.example/res/1",
    statusCallbackUrl: "",
    username: "router-admin",
    password: "router-secret-password",
    authToken: "eagle-token-9988",
    ...overrides,
  };
}

function generateSelfSignedCertForLoopback(): {
  certPem: string;
  keyPem: string;
} {
  const tmpDir: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-http-template-tls-"),
  );
  const keyPath: string = path.join(tmpDir, "key.pem");
  const certPath: string = path.join(tmpDir, "cert.pem");

  try {
    execFileSync(
      "openssl",
      [
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-keyout",
        keyPath,
        "-out",
        certPath,
        "-days",
        "1",
        "-nodes",
        "-subj",
        "/CN=127.0.0.1",
        "-addext",
        "subjectAltName=IP:127.0.0.1",
      ],
      { stdio: "pipe" },
    );

    const certPem: string = fs.readFileSync(certPath, "utf8");
    const keyPem: string = fs.readFileSync(keyPath, "utf8");
    return { certPem, keyPem };
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

describe("HttpTemplateRenderer", () => {
  test("escapes JSON strings safely so quotes, newlines, backslashes, and emojis never break JSON", () => {
    const vars: HttpTemplateVariables = makeSampleVars({
      message:
        'Incident "High CPU" on node\\01\nLine 2\tTab 🚀 {"injected":true}',
    });

    const rendered: string = renderTemplate(
      '{"to":["{{to}}"],"digits":"{{toDigits}}","text":"{{message}}"}',
      vars,
      "json",
    );

    const parsed: Record<string, unknown> = JSON.parse(rendered) as Record<
      string,
      unknown
    >;
    expect(parsed["to"]).toEqual(["+15551234567"]);
    expect(parsed["digits"]).toBe("15551234567");
    expect(parsed["text"]).toBe(
      'Incident "High CPU" on node\\01\nLine 2\tTab 🚀 {"injected":true}',
    );
  });

  test("escapes form, query, and XML contexts and honors explicit filters", () => {
    const vars: HttpTemplateVariables = makeSampleVars({
      message: "a&b=c <tag> +1",
    });

    expect(renderTemplate("to={{to}}&msg={{message}}", vars, "form")).toBe(
      "to=%2B15551234567&msg=a%26b%3Dc%20%3Ctag%3E%20%2B1",
    );

    expect(renderTemplate("<sms>{{message}}</sms>", vars, "xml")).toBe(
      "<sms>a&amp;b=c &lt;tag&gt; +1</sms>",
    );

    expect(
      renderTemplate("raw={{message|raw}}&enc={{message|url}}", vars, "raw"),
    ).toBe("raw=a&b=c <tag> +1&enc=a%26b%3Dc%20%3Ctag%3E%20%2B1");
  });

  test("leaves unknown placeholders intact and strips CRLF in header values", () => {
    const vars: HttpTemplateVariables = makeSampleVars({
      projectName: "Prod\r\nX-Injected: evil",
    });

    expect(renderTemplate("{{unknown_key}} {{id}}", vars, "raw")).toBe(
      "{{unknown_key}} log-123",
    );
    expect(renderHeaderValue("OneUptime-{{projectName}}", vars)).toBe(
      "OneUptime-Prod X-Injected: evil",
    );
    expect(stripToDigits("+44 (20) 7946-0958")).toBe("442079460958");
  });

  test("extractJsonPath extracts nested, array, bracketed, and default provider message IDs", () => {
    expect(extractJsonPath('[{"id":88421,"status":"queued"}]', "0.id")).toBe(
      "88421",
    );
    expect(
      extractJsonPath(
        '{"data":{"messages":[{"uid":"m-1"},{"uid":"m-2"}]}}',
        "data.messages[1].uid",
      ),
    ).toBe("m-2");
    expect(extractJsonPath('{"data":{"sms_id":"tel-55"}}')).toBe("tel-55");
    expect(extractJsonPath('[{"id":777}]')).toBe("777");
    expect(extractJsonPath("OK: queued")).toBeUndefined();
  });

  test("matchesSuccessBodyPattern validates regex matches and rejects invalid patterns", () => {
    expect(matchesSuccessBodyPattern("OK: 12345", "^OK:")).toBe(true);
    expect(matchesSuccessBodyPattern("ERR: bad auth", "^OK:")).toBe(false);
    expect(() => {
      matchesSuccessBodyPattern("OK", "[invalid");
    }).toThrow(BadDataException);
  });

  test("matchesSuccessBodyPattern runs the pattern in linear time, and says why it cannot run one that refers back", () => {
    /*
     * Backtracking, this pattern tried every way to split the run of "a"s
     * between its groups: a time that doubled with each "a".
     */
    const answer: string = `${"a".repeat(50_000)}!`;
    const checked: FastestRun<boolean> = fastestRun({
      run: (): boolean => {
        return matchesSuccessBodyPattern(answer, "^(a+)+$");
      },
      limitInMs: 2000,
    });

    expect(checked.result).toBe(false);
    expect(checked.inMs).toBeLessThan(2000);

    expect(() => {
      matchesSuccessBodyPattern("OK OK", "^(OK) \\1$");
    }).toThrow(
      "HTTP Template: Invalid successBodyPattern regular expression (this pattern refers back to what an earlier group matched",
    );
  });
});

describe("HttpTemplatePreset", () => {
  test("normalizes presets case-insensitively and resolves SMSEagle SMS & Call defaults", () => {
    expect(normalizeHttpTemplatePreset("SMSEagle")).toBe("smseagle");
    expect(normalizeHttpTemplatePreset("teltonika")).toBe("teltonika");
    expect(normalizeHttpTemplatePreset("Custom")).toBe("custom");

    const smsReq: BuiltHttpTemplateRequest = buildHttpTemplateRequest({
      channel: "sms",
      config: {
        preset: "SMSEagle",
        url: "https://192.168.1.50",
      },
      secrets: {
        authToken: "eagle-secret-1",
      },
      vars: makeSampleVars(),
    });

    expect(smsReq.url).toBe("https://192.168.1.50/api/v2/messages/sms");
    expect(smsReq.method).toBe("POST");
    expect(smsReq.headers["access-token"]).toBe("eagle-secret-1");
    expect(smsReq.headers["Content-Type"]).toBe("application/json");

    const callReq: BuiltHttpTemplateRequest = buildHttpTemplateRequest({
      channel: "call",
      config: {
        preset: "smseagle",
        url: "https://192.168.1.50/api/v2/messages/sms",
      },
      secrets: {
        authToken: "eagle-secret-1",
      },
      vars: makeSampleVars(),
    });

    expect(callReq.url).toBe("https://192.168.1.50/api/v2/calls/tts");
    expect(callReq.method).toBe("POST");
  });

  test("resolves Teltonika RUTOS JSON API and legacy CGI GET modes", () => {
    const rutosReq: BuiltHttpTemplateRequest = buildHttpTemplateRequest({
      channel: "sms",
      config: {
        preset: "Teltonika",
        url: "http://192.168.1.1",
      },
      secrets: {
        authToken: "rutos-jwt-token",
      },
      vars: makeSampleVars({ message: "Server down" }),
    });

    expect(rutosReq.url).toBe("http://192.168.1.1/api/messages/actions/send");
    expect(rutosReq.method).toBe("POST");
    expect(rutosReq.headers["Authorization"]).toBe("Bearer rutos-jwt-token");
    expect(JSON.parse(rutosReq.body!)).toEqual({
      data: { number: "+15551234567", message: "Server down" },
    });

    const cgiReq: BuiltHttpTemplateRequest = buildHttpTemplateRequest({
      channel: "sms",
      config: {
        preset: "teltonika",
        url: "http://192.168.1.1/cgi-bin/sms_send",
        username: "admin",
      },
      secrets: {
        password: "p@ss word",
      },
      vars: makeSampleVars({ message: "Disk 99%" }),
    });

    expect(cgiReq.method).toBe("GET");
    expect(cgiReq.body).toBeUndefined();
    const parsedUrl: globalThis.URL = new globalThis.URL(cgiReq.url);
    expect(parsedUrl.pathname).toBe("/cgi-bin/sms_send");
    expect(parsedUrl.searchParams.get("username")).toBe("admin");
    expect(parsedUrl.searchParams.get("password")).toBe("p@ss word");
    expect(parsedUrl.searchParams.get("number")).toBe("+15551234567");
    expect(parsedUrl.searchParams.get("text")).toBe("Disk 99%");
  });

  test("rejects invalid URLs, missing auth credentials, and malformed custom headers", () => {
    expect(() => {
      buildHttpTemplateRequest({
        channel: "sms",
        config: { url: "ftp://invalid.local/sms" },
        secrets: {},
        vars: makeSampleVars(),
      });
    }).toThrow(BadDataException);

    expect(() => {
      buildHttpTemplateRequest({
        channel: "sms",
        config: { url: "https://gw.local/sms", authType: "Bearer" },
        secrets: {},
        vars: makeSampleVars(),
      });
    }).toThrow(BadDataException);

    expect(() => {
      buildHttpTemplateRequest({
        channel: "sms",
        config: {
          url: "https://gw.local/sms",
          customHeaders: "not-json",
        },
        secrets: {},
        vars: makeSampleVars(),
      });
    }).toThrow(BadDataException);
  });
});

describe("HttpTemplateSmsProvider & HttpTemplateCallProvider live HTTP/HTTPS integration", () => {
  let httpServer: http.Server;
  let httpBaseUrl: string;
  let httpsServer: https.Server;
  let httpsBaseUrl: string;
  let selfSignedCertPem: string;
  let capturedRequests: Array<CapturedRequest> = [];
  let nextResponse: {
    status: number;
    contentType?: string;
    body: string;
  } = { status: 200, contentType: "application/json", body: '{"id":"ok"}' };
  let previousAllowlist: string | undefined;

  const handleRequest: (
    req: http.IncomingMessage,
    res: http.ServerResponse,
  ) => void = (req: http.IncomingMessage, res: http.ServerResponse): void => {
    const chunks: Array<Buffer> = [];
    req.on("data", (chunk: Buffer) => {
      chunks.push(chunk);
    });
    req.on("end", () => {
      capturedRequests.push({
        method: req.method || "",
        url: req.url || "",
        headers: req.headers,
        body: Buffer.concat(chunks).toString("utf8"),
      });
      res.writeHead(nextResponse.status, {
        "Content-Type": nextResponse.contentType || "application/json",
      });
      res.end(nextResponse.body);
    });
  };

  beforeAll(async () => {
    previousAllowlist = process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = "127.0.0.1";

    httpServer = http.createServer(handleRequest);
    await new Promise<void>((resolve: () => void) => {
      httpServer.listen(0, "127.0.0.1", resolve);
    });
    const httpAddr: { port: number } = httpServer.address() as { port: number };
    httpBaseUrl = `http://127.0.0.1:${httpAddr.port}`;

    const certPair: { certPem: string; keyPem: string } =
      generateSelfSignedCertForLoopback();
    selfSignedCertPem = certPair.certPem;

    httpsServer = https.createServer(
      { key: certPair.keyPem, cert: certPair.certPem },
      handleRequest,
    );
    await new Promise<void>((resolve: () => void) => {
      httpsServer.listen(0, "127.0.0.1", resolve);
    });
    const httpsAddr: { port: number } = httpsServer.address() as {
      port: number;
    };
    httpsBaseUrl = `https://127.0.0.1:${httpsAddr.port}`;
  });

  afterAll(async () => {
    SafeWebhookRequest.destroyPooledAgents();

    if (previousAllowlist === undefined) {
      delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    } else {
      process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = previousAllowlist;
    }

    await new Promise<void>((resolve: () => void) => {
      httpServer.closeAllConnections?.();
      httpServer.close(() => {
        resolve();
      });
    });
    await new Promise<void>((resolve: () => void) => {
      httpsServer.closeAllConnections?.();
      httpsServer.close(() => {
        resolve();
      });
    });
  });

  beforeEach(() => {
    capturedRequests = [];
    nextResponse = {
      status: 200,
      contentType: "application/json",
      body: '{"id":"default-1"}',
    };
  });

  afterEach(() => {
    SafeWebhookRequest.destroyPooledAgents();
  });

  test("registers HttpTemplate in both SmsProviderRegistry and OutboundCallProviderRegistry", () => {
    ensureDefaultCallAndSmsProvidersRegistered();
    expect(SmsProviderRegistry.has(CallAndSmsProviderType.HttpTemplate)).toBe(
      true,
    );
    expect(
      OutboundCallProviderRegistry.has(CallAndSmsProviderType.HttpTemplate),
    ).toBe(true);
  });

  test("SMSEagle preset sends SMS with access-token header, JSON-escaped message, and extracts array ID", async () => {
    nextResponse = {
      status: 200,
      body: '[{"id":88421,"status":"queued"}]',
    };

    const result: SmsProviderSendResult = await HttpTemplateSmsProvider.sendSms(
      {
        to: new Phone("+15551234567"),
        message: 'Alert: "API" down\nCheck cluster\\1',
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          configId: "smseagle-1",
          providerConfig: {
            preset: "SMSEagle",
            url: httpBaseUrl,
            fromNumber: "+15550001111",
          },
          providerSecrets: {
            authToken: "eagle-live-secret-token",
          },
        },
        smsLogId: ObjectID.generate(),
        isSensitive: false,
      },
    );

    expect(result.status).toBe(SmsStatus.Sent);
    expect(result.providerMessageId).toBe("88421");
    expect(result.fromNumber?.toString()).toBe("+15550001111");
    expect(capturedRequests).toHaveLength(1);
    expect(capturedRequests[0]!.method).toBe("POST");
    expect(capturedRequests[0]!.url).toBe("/api/v2/messages/sms");
    expect(capturedRequests[0]!.headers["access-token"]).toBe(
      "eagle-live-secret-token",
    );
    expect(JSON.parse(capturedRequests[0]!.body)).toEqual({
      to: ["+15551234567"],
      text: 'Alert: "API" down\nCheck cluster\\1',
    });
  });

  test("SMSEagle preset places Voice TTS call against /api/v2/calls/tts", async () => {
    nextResponse = {
      status: 200,
      body: '[{"id":55019,"status":"calling"}]',
    };

    const callRequest: CallRequest = {
      to: new Phone("+15559876543"),
      data: [{ sayMessage: "Critical alert on prod" }],
    };

    const result: CallProviderSendResult =
      await HttpTemplateCallProvider.makeCall({
        callRequest,
        spokenMessage: "Critical alert on prod",
        inLanguage: { language: "en-US", message: "Critical alert on prod" },
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          providerConfig: {
            preset: "SMSEagle",
            url: `${httpBaseUrl}/api/v2/messages/sms`,
          },
          providerSecrets: {
            authToken: "eagle-voice-secret",
          },
        },
        callLogId: ObjectID.generate(),
        isSensitive: false,
      });

    expect(result.status).toBe(CallStatus.Success);
    expect(result.providerCallId).toBe("55019");
    expect(capturedRequests).toHaveLength(1);
    expect(capturedRequests[0]!.url).toBe("/api/v2/calls/tts");
    expect(JSON.parse(capturedRequests[0]!.body)).toEqual({
      to: ["+15559876543"],
      text: "Critical alert on prod",
    });
  });

  test("Teltonika RUTOS JSON REST API and legacy CGI GET both deliver SMS", async () => {
    nextResponse = {
      status: 200,
      body: '{"success":true,"data":{"sms_id":"rutos-99"}}',
    };

    const rutosResult: SmsProviderSendResult =
      await HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15552223333"),
        message: "Router link recovered",
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          providerConfig: {
            preset: "Teltonika",
            url: httpBaseUrl,
          },
          providerSecrets: {
            authToken: "rutos-bearer-xyz",
          },
        },
        isSensitive: false,
      });

    expect(rutosResult.providerMessageId).toBe("rutos-99");
    expect(capturedRequests[0]!.url).toBe("/api/messages/actions/send");
    expect(capturedRequests[0]!.headers["authorization"]).toBe(
      "Bearer rutos-bearer-xyz",
    );

    nextResponse = {
      status: 200,
      contentType: "text/plain",
      body: "OK",
    };

    const cgiResult: SmsProviderSendResult =
      await HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15552223333"),
        message: "UPS battery low & warming",
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          providerConfig: {
            preset: "teltonika",
            url: `${httpBaseUrl}/cgi-bin/sms_send`,
            username: "smsuser",
            successBodyPattern: "^OK",
          },
          providerSecrets: {
            password: "cgipassword123",
          },
        },
        isSensitive: false,
      });

    expect(cgiResult.status).toBe(SmsStatus.Sent);
    expect(capturedRequests[1]!.method).toBe("GET");
    expect(capturedRequests[1]!.url).toContain("/cgi-bin/sms_send?");
    expect(capturedRequests[1]!.url).toContain("username=smsuser");
    expect(capturedRequests[1]!.url).toContain("number=%2B15552223333");
    expect(capturedRequests[1]!.url).toContain(
      "text=UPS+battery+low+%26+warming",
    );
  });

  test("Custom form-urlencoded POST with Basic Auth, custom headers, and successBodyPattern enforcement", async () => {
    nextResponse = {
      status: 200,
      contentType: "text/plain",
      body: "QUEUED_ID=9001",
    };

    const okResult: SmsProviderSendResult =
      await HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15554445555"),
        message: "Alert & ack",
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          providerConfig: {
            preset: "Custom",
            url: `${httpBaseUrl}/custom/send`,
            method: "POST",
            contentType: "application/x-www-form-urlencoded",
            authType: "Basic",
            authUsername: "ops",
            customHeaders: {
              "X-Project": "{{projectName}}",
            },
            bodyTemplate:
              "dest={{toDigits}}&body={{message}}&ack={{acknowledgeUrl}}",
            successBodyPattern: "^QUEUED_ID=\\d+",
          },
          providerSecrets: {
            authPassword: "top-secret-basic-pass",
          },
        },
        projectName: "Payments",
        actions: {
          acknowledge: "https://oneuptime.example/ack/42",
          escalate: "https://oneuptime.example/esc/42",
          resolve: "https://oneuptime.example/res/42",
        },
        isSensitive: false,
      });

    expect(okResult.status).toBe(SmsStatus.Sent);
    expect(capturedRequests[0]!.headers["authorization"]).toBe(
      `Basic ${Buffer.from("ops:top-secret-basic-pass").toString("base64")}`,
    );
    expect(capturedRequests[0]!.headers["x-project"]).toBe("Payments");
    expect(capturedRequests[0]!.body).toBe(
      "dest=15554445555&body=Alert%20%26%20ack&ack=https%3A%2F%2Foneuptime.example%2Fack%2F42",
    );

    // HTTP 200 with error body fails when successBodyPattern doesn't match
    nextResponse = {
      status: 200,
      contentType: "text/plain",
      body: "ERR: invalid recipient for top-secret-basic-pass",
    };

    let mismatchErr: unknown = null;

    try {
      await HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15554445555"),
        message: "Will fail pattern",
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          providerConfig: {
            url: `${httpBaseUrl}/custom/send`,
            authType: "Basic",
            authUsername: "ops",
            successBodyPattern: "^QUEUED_ID=\\d+",
          },
          providerSecrets: {
            authPassword: "top-secret-basic-pass",
          },
        },
        isSensitive: false,
      });
    } catch (err: unknown) {
      mismatchErr = err;
    }

    expect(mismatchErr).toBeInstanceOf(BadDataException);
    expect((mismatchErr as Error).message).not.toContain(
      "top-secret-basic-pass",
    );
    expect((mismatchErr as Error).message).toContain("[redacted]");
  });

  test("scrubs secrets from HTTP 401 failure messages and attaches statusCode", async () => {
    const secretToken: string = "ultra-secret-bearer-token-555";
    nextResponse = {
      status: 401,
      contentType: "text/plain",
      body: `Unauthorized token ${secretToken}`,
    };

    let thrown: unknown = null;

    try {
      await HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15551112222"),
        message: "Test",
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          providerConfig: {
            url: `${httpBaseUrl}/secure/sms`,
            authType: "Bearer",
          },
          providerSecrets: {
            authToken: secretToken,
          },
        },
        isSensitive: false,
      });
    } catch (err: unknown) {
      thrown = err;
    }

    expect(thrown).toBeInstanceOf(BadDataException);
    expect((thrown as { statusCode?: number }).statusCode).toBe(401);
    expect((thrown as Error).message).not.toContain(secretToken);
    expect((thrown as Error).message).toContain("[redacted]");
  });

  test("enforces TLS custom CA certificate verification against a live self-signed HTTPS gateway", async () => {
    nextResponse = {
      status: 201,
      body: '{"id":"tls-msg-77"}',
    };

    // 1. Without custom CA, self-signed cert MUST fail TLS verification.
    let tlsFailure: unknown = null;

    try {
      await HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15553334444"),
        message: "TLS check without CA",
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          providerConfig: {
            url: `${httpsBaseUrl}/api/v2/messages/sms`,
          },
          providerSecrets: {},
        },
        isSensitive: false,
      });
    } catch (err: unknown) {
      tlsFailure = err;
    }

    expect(tlsFailure).toBeInstanceOf(Error);
    expect(capturedRequests).toHaveLength(0);

    // 2. With customCaPem in providerConfig (matching UI editor), TLS succeeds!
    const okResult: SmsProviderSendResult =
      await HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15553334444"),
        message: "TLS check with custom CA",
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          providerConfig: {
            preset: "SMSEagle",
            url: `${httpsBaseUrl}/api/v2/messages/sms`,
            customCaPem: selfSignedCertPem,
          },
          providerSecrets: {
            authToken: "tls-eagle-token",
          },
        },
        isSensitive: false,
      });

    expect(okResult.status).toBe(SmsStatus.Sent);
    expect(okResult.providerMessageId).toBe("tls-msg-77");
    expect(capturedRequests).toHaveLength(1);
    expect(capturedRequests[0]!.headers["access-token"]).toBe(
      "tls-eagle-token",
    );
  });
});

describe("HttpTemplate OAuth2 client_credentials & custom-login token exchange (#13420)", () => {
  let tokenServer: http.Server;
  let tokenBaseUrl: string;
  let apiServer: http.Server;
  let apiBaseUrl: string;
  let httpsTokenAndApiServer: https.Server;
  let httpsCombinedBaseUrl: string;
  let selfSignedCertPem: string;

  const tokenRequests: Array<CapturedRequest> = [];
  const apiRequests: Array<CapturedRequest> = [];
  let tokenCounter: number = 0;
  let tokenHandler: (req: CapturedRequest, res: http.ServerResponse) => void = (
    _req: CapturedRequest,
    res: http.ServerResponse,
  ): void => {
    tokenCounter++;
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(
      JSON.stringify({
        access_token: `minted-token-${tokenCounter}`,
        expires_in: 3600,
      }),
    );
  };
  let apiHandler: (req: CapturedRequest, res: http.ServerResponse) => void = (
    _req: CapturedRequest,
    res: http.ServerResponse,
  ): void => {
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ id: "sms-oauth-1" }));
  };

  let prevAllowlist: string | undefined;

  const collectAndDispatch: (
    bucket: Array<CapturedRequest>,
    handlerGetter: () => (
      req: CapturedRequest,
      res: http.ServerResponse,
    ) => void,
  ) => http.RequestListener = (
    bucket: Array<CapturedRequest>,
    handlerGetter: () => (
      req: CapturedRequest,
      res: http.ServerResponse,
    ) => void,
  ): http.RequestListener => {
    return (req: http.IncomingMessage, res: http.ServerResponse): void => {
      const chunks: Array<Buffer> = [];
      req.on("data", (chunk: Buffer) => {
        chunks.push(chunk);
      });
      req.on("end", () => {
        const captured: CapturedRequest = {
          method: req.method || "GET",
          url: req.url || "/",
          headers: req.headers,
          body: Buffer.concat(chunks).toString("utf8"),
        };
        bucket.push(captured);
        handlerGetter()(captured, res);
      });
    };
  };

  beforeAll(async () => {
    prevAllowlist = process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = "127.0.0.1";

    tokenServer = http.createServer(
      collectAndDispatch(tokenRequests, () => {
        return tokenHandler;
      }),
    );
    await new Promise<void>((resolve: () => void): void => {
      tokenServer.listen(0, "127.0.0.1", resolve);
    });
    const tokenPort: number = (tokenServer.address() as { port: number }).port;
    tokenBaseUrl = `http://127.0.0.1:${tokenPort}`;

    apiServer = http.createServer(
      collectAndDispatch(apiRequests, () => {
        return apiHandler;
      }),
    );
    await new Promise<void>((resolve: () => void): void => {
      apiServer.listen(0, "127.0.0.1", resolve);
    });
    const apiPort: number = (apiServer.address() as { port: number }).port;
    apiBaseUrl = `http://127.0.0.1:${apiPort}`;

    const cert: { certPem: string; keyPem: string } =
      generateSelfSignedCertForLoopback();
    selfSignedCertPem = cert.certPem;

    httpsTokenAndApiServer = https.createServer(
      { cert: cert.certPem, key: cert.keyPem },
      (req: http.IncomingMessage, res: http.ServerResponse): void => {
        const chunks: Array<Buffer> = [];
        req.on("data", (chunk: Buffer) => {
          chunks.push(chunk);
        });
        req.on("end", () => {
          const captured: CapturedRequest = {
            method: req.method || "GET",
            url: req.url || "/",
            headers: req.headers,
            body: Buffer.concat(chunks).toString("utf8"),
          };
          if (captured.url.startsWith("/oauth/token")) {
            tokenRequests.push(captured);
            tokenHandler(captured, res);
          } else {
            apiRequests.push(captured);
            apiHandler(captured, res);
          }
        });
      },
    );
    await new Promise<void>((resolve: () => void): void => {
      httpsTokenAndApiServer.listen(0, "127.0.0.1", resolve);
    });
    const httpsPort: number = (
      httpsTokenAndApiServer.address() as { port: number }
    ).port;
    httpsCombinedBaseUrl = `https://127.0.0.1:${httpsPort}`;
  });

  afterAll(async () => {
    SafeWebhookRequest.destroyPooledAgents();
    if (prevAllowlist === undefined) {
      delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    } else {
      process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = prevAllowlist;
    }

    await Promise.all([
      new Promise<void>((resolve: () => void): void => {
        tokenServer.close(() => {
          resolve();
        });
      }),
      new Promise<void>((resolve: () => void): void => {
        apiServer.close(() => {
          resolve();
        });
      }),
      new Promise<void>((resolve: () => void): void => {
        httpsTokenAndApiServer.close(() => {
          resolve();
        });
      }),
    ]);
  });

  beforeEach(() => {
    tokenRequests.length = 0;
    apiRequests.length = 0;
    tokenCounter = 0;
    HttpTemplateTokenManager.clearCache();
    HttpTemplateTokenManager.now = (): number => {
      return Date.now();
    };
    tokenHandler = (_req: CapturedRequest, res: http.ServerResponse): void => {
      tokenCounter++;
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(
        JSON.stringify({
          access_token: `minted-token-${tokenCounter}`,
          expires_in: 3600,
        }),
      );
    };
    apiHandler = (_req: CapturedRequest, res: http.ServerResponse): void => {
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ id: "sms-oauth-ok" }));
    };
  });

  afterEach(() => {
    HttpTemplateTokenManager.now = (): number => {
      return Date.now();
    };
    HttpTemplateTokenManager.clearCache();
  });

  test("formatTokenHeaderValue handles Bearer, custom prefixes, delimiters, and empty prefix", () => {
    expect(formatTokenHeaderValue("Bearer ", "tok123")).toBe("Bearer tok123");
    expect(formatTokenHeaderValue("Bearer", "tok123")).toBe("Bearer tok123");
    expect(formatTokenHeaderValue("Token=", "tok123")).toBe("Token=tok123");
    expect(formatTokenHeaderValue("", "tok123")).toBe("tok123");
  });

  test("OAuth2 client_credentials fetches form-encoded token, caches on 2nd send, and proactively refreshes within 30s of expiry", async () => {
    let fakeClockMs: number = 1_700_000_000_000;
    HttpTemplateTokenManager.now = (): number => {
      return fakeClockMs;
    };

    tokenHandler = (_req: CapturedRequest, res: http.ServerResponse): void => {
      tokenCounter++;
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(
        JSON.stringify({
          access_token: `kc-access-token-${tokenCounter}`,
          expires_in: 120,
        }),
      );
    };

    const providerConfig: {
      providerType: CallAndSmsProviderType;
      configId: string;
      providerConfig: Record<string, string>;
      providerSecrets: Record<string, string>;
    } = {
      providerType: CallAndSmsProviderType.HttpTemplate,
      configId: "slot-oauth2-keycloak",
      providerConfig: {
        url: `${apiBaseUrl}/v1/sms`,
        tokenAuthMode: "oauth2-client-credentials",
        tokenUrl: `${tokenBaseUrl}/realms/ops/protocol/openid-connect/token`,
        oauth2ClientId: "oneuptime-client",
        oauth2Scope: "sms:send voice:call",
      },
      providerSecrets: {
        oauth2ClientSecret: "keycloak-client-secret-abc",
      },
    };

    // 1st send -> fetches token #1
    const first: SmsProviderSendResult = await HttpTemplateSmsProvider.sendSms({
      to: new Phone("+33612345678"),
      message: "Alert 1",
      config: providerConfig,
      isSensitive: false,
    });
    expect(first.status).toBe(SmsStatus.Sent);
    expect(tokenRequests).toHaveLength(1);
    expect(tokenRequests[0]!.headers["content-type"]).toContain(
      "application/x-www-form-urlencoded",
    );
    const formParams: URLSearchParams = new URLSearchParams(
      tokenRequests[0]!.body,
    );
    expect(formParams.get("grant_type")).toBe("client_credentials");
    expect(formParams.get("client_id")).toBe("oneuptime-client");
    expect(formParams.get("client_secret")).toBe("keycloak-client-secret-abc");
    expect(formParams.get("scope")).toBe("sms:send voice:call");
    expect(apiRequests[0]!.headers["authorization"]).toBe(
      "Bearer kc-access-token-1",
    );

    // 2nd send 60s later (still >30s before 120s expiry) -> cache hit!
    fakeClockMs += 60_000;
    await HttpTemplateSmsProvider.sendSms({
      to: new Phone("+33612345678"),
      message: "Alert 2",
      config: providerConfig,
      isSensitive: false,
    });
    expect(tokenRequests).toHaveLength(1);
    expect(apiRequests[1]!.headers["authorization"]).toBe(
      "Bearer kc-access-token-1",
    );

    // 3rd send 35s later (95s elapsed, inside 30s safety buffer) -> proactive refresh!
    fakeClockMs += 35_000;
    await HttpTemplateSmsProvider.sendSms({
      to: new Phone("+33612345678"),
      message: "Alert 3",
      config: providerConfig,
      isSensitive: false,
    });
    expect(tokenRequests).toHaveLength(2);
    expect(apiRequests[2]!.headers["authorization"]).toBe(
      "Bearer kc-access-token-2",
    );
  });

  test("custom-login supports Wazo-style nested JSON token path, Basic auth to login endpoint, and custom header without prefix", async () => {
    tokenHandler = (req: CapturedRequest, res: http.ServerResponse): void => {
      const authHeader: string = String(req.headers["authorization"] || "");
      const expectedBasic: string = `Basic ${Buffer.from("wazo-bot:wazo-pass-99").toString("base64")}`;
      if (authHeader !== expectedBasic) {
        res.writeHead(401, { "Content-Type": "application/json" });
        res.end('{"error":"bad basic auth"}');
        return;
      }

      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(
        JSON.stringify({
          data: {
            token: "wazo-session-uuid-7777",
            expires_in: 1800,
          },
        }),
      );
    };

    const result: SmsProviderSendResult = await HttpTemplateSmsProvider.sendSms(
      {
        to: new Phone("+33123456789"),
        message: "Wazo on-call alert",
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          configId: "slot-wazo-custom-login",
          providerConfig: {
            url: `${apiBaseUrl}/api/chatd/1.0/sms`,
            authUsername: "wazo-bot",
            tokenAuthMode: "custom-login",
            tokenUrl: `${tokenBaseUrl}/api/auth/0.1/token`,
            tokenContentType: "application/json",
            tokenBodyTemplate: '{"backend":"wazo_user","expiration":1800}',
            tokenResponseJsonPath: "data.token",
            tokenExpiresInJsonPath: "data.expires_in",
            tokenHeaderName: "X-Auth-Token",
            tokenHeaderPrefix: "",
          },
          providerSecrets: {
            authPassword: "wazo-pass-99",
          },
        },
        isSensitive: false,
      },
    );

    expect(result.status).toBe(SmsStatus.Sent);
    expect(tokenRequests).toHaveLength(1);
    expect(JSON.parse(tokenRequests[0]!.body)).toEqual({
      backend: "wazo_user",
      expiration: 1800,
    });
    expect(apiRequests).toHaveLength(1);
    expect(apiRequests[0]!.headers["x-auth-token"]).toBe(
      "wazo-session-uuid-7777",
    );
    // Static Basic auth must NOT be leaked onto the SMS endpoint when token exchange is active.
    expect(apiRequests[0]!.headers["authorization"]).toBeUndefined();
  });

  test("concurrent burst sends deduplicate token acquisition into a single auth request", async () => {
    tokenHandler = (_req: CapturedRequest, res: http.ServerResponse): void => {
      tokenCounter++;
      setTimeout(() => {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify({
            access_token: `burst-token-${tokenCounter}`,
            expires_in: 600,
          }),
        );
      }, 40);
    };

    const config: {
      providerType: CallAndSmsProviderType;
      configId: string;
      providerConfig: Record<string, string>;
      providerSecrets: Record<string, string>;
    } = {
      providerType: CallAndSmsProviderType.HttpTemplate,
      configId: "slot-burst-dedup",
      providerConfig: {
        url: `${apiBaseUrl}/v1/sms`,
        tokenAuthMode: "oauth2-client-credentials",
        tokenUrl: `${tokenBaseUrl}/token`,
        oauth2ClientId: "burst-client",
      },
      providerSecrets: {
        oauth2ClientSecret: "burst-secret",
      },
    };

    const results: Array<SmsProviderSendResult> = await Promise.all([
      HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15550001111"),
        message: "Burst 1",
        config,
        isSensitive: false,
      }),
      HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15550002222"),
        message: "Burst 2",
        config,
        isSensitive: false,
      }),
      HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15550003333"),
        message: "Burst 3",
        config,
        isSensitive: false,
      }),
      HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15550004444"),
        message: "Burst 4",
        config,
        isSensitive: false,
      }),
    ]);

    expect(results).toHaveLength(4);
    expect(tokenRequests).toHaveLength(1);
    expect(apiRequests).toHaveLength(4);
    for (const req of apiRequests) {
      expect(req.headers["authorization"]).toBe("Bearer burst-token-1");
    }
  });

  test("HTTP 401 invalidates cached token and retries once (succeeds on fresh token, stops after 1 retry on persistent 401)", async () => {
    // 1. First API attempt returns 401 for token #1, succeeds on retry with token #2
    apiHandler = (req: CapturedRequest, res: http.ServerResponse): void => {
      if (req.headers["authorization"] === "Bearer minted-token-1") {
        res.writeHead(401, { "Content-Type": "application/json" });
        res.end('{"error":"token revoked"}');
        return;
      }
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end('{"id":"retry-ok-99"}');
    };

    const config: {
      providerType: CallAndSmsProviderType;
      configId: string;
      providerConfig: Record<string, string>;
      providerSecrets: Record<string, string>;
    } = {
      providerType: CallAndSmsProviderType.HttpTemplate,
      configId: "slot-401-retry",
      providerConfig: {
        url: `${apiBaseUrl}/v1/sms`,
        tokenAuthMode: "oauth2-client-credentials",
        tokenUrl: `${tokenBaseUrl}/token`,
        oauth2ClientId: "retry-client",
      },
      providerSecrets: {
        oauth2ClientSecret: "retry-secret",
      },
    };

    const ok: SmsProviderSendResult = await HttpTemplateSmsProvider.sendSms({
      to: new Phone("+15559990000"),
      message: "Retry test",
      config,
      isSensitive: false,
    });

    expect(ok.status).toBe(SmsStatus.Sent);
    expect(ok.providerMessageId).toBe("retry-ok-99");
    expect(tokenRequests).toHaveLength(2);
    expect(apiRequests).toHaveLength(2);
    expect(apiRequests[0]!.headers["authorization"]).toBe(
      "Bearer minted-token-1",
    );
    expect(apiRequests[1]!.headers["authorization"]).toBe(
      "Bearer minted-token-2",
    );

    // 2. Persistent 401 must fail cleanly after exactly 1 retry (no infinite loop)
    tokenRequests.length = 0;
    apiRequests.length = 0;
    HttpTemplateTokenManager.clearCache();

    apiHandler = (req: CapturedRequest, res: http.ServerResponse): void => {
      res.writeHead(401, { "Content-Type": "application/json" });
      res.end(
        `Rejected header ${String(req.headers["authorization"] || "")} permanently`,
      );
    };

    let thrown: unknown = null;
    try {
      await HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15559990000"),
        message: "Persistent 401",
        config,
        isSensitive: false,
      });
    } catch (err: unknown) {
      thrown = err;
    }

    expect(thrown).toBeInstanceOf(BadDataException);
    expect((thrown as { statusCode?: number }).statusCode).toBe(401);
    expect(tokenRequests).toHaveLength(2);
    expect(apiRequests).toHaveLength(2);
    // Minted access token echoed back by the server MUST be scrubbed from error message!
    expect((thrown as Error).message).not.toContain("minted-token-");
    expect((thrown as Error).message).toContain("[redacted]");
  });

  test("scrubs oauth2ClientSecret from token endpoint errors and honors customCaPem over internal HTTPS", async () => {
    const secretVal: string = "ultra-secret-oauth-client-key-9999";

    // 1. Token endpoint error echoing client secret must scrub it completely
    tokenHandler = (_req: CapturedRequest, res: http.ServerResponse): void => {
      res.writeHead(400, { "Content-Type": "application/json" });
      res.end(`invalid_client for secret=${secretVal}`);
    };

    let errThrown: unknown = null;
    try {
      await HttpTemplateSmsProvider.sendSms({
        to: new Phone("+15558887777"),
        message: "Error scrub test",
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          configId: "slot-scrub-secret",
          providerConfig: {
            url: `${apiBaseUrl}/v1/sms`,
            tokenAuthMode: "oauth2-client-credentials",
            tokenUrl: `${tokenBaseUrl}/token`,
            oauth2ClientId: "scrub-client",
          },
          providerSecrets: {
            oauth2ClientSecret: secretVal,
          },
        },
        isSensitive: false,
      });
    } catch (err: unknown) {
      errThrown = err;
    }

    expect(errThrown).toBeInstanceOf(BadDataException);
    expect((errThrown as Error).message).not.toContain(secretVal);
    expect((errThrown as Error).message).toContain("[redacted]");

    // 2. Both token endpoint AND call endpoint over internal-CA HTTPS succeed with customCaPem
    tokenRequests.length = 0;
    apiRequests.length = 0;
    tokenHandler = (_req: CapturedRequest, res: http.ServerResponse): void => {
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(
        JSON.stringify({
          access_token: "https-internal-ca-token-555",
          expires_in: 600,
        }),
      );
    };
    apiHandler = (_req: CapturedRequest, res: http.ServerResponse): void => {
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ id: "call-https-42" }));
    };

    const callResult: CallProviderSendResult =
      await HttpTemplateCallProvider.makeCall({
        callRequest: {
          to: new Phone("+33199887766"),
          data: [],
        } as unknown as CallRequest,
        spokenMessage: "Critical alert on internal cluster",
        config: {
          providerType: CallAndSmsProviderType.HttpTemplate,
          configId: "slot-https-ca-call",
          providerConfig: {
            url: `${httpsCombinedBaseUrl}/v1/call`,
            customCaPem: selfSignedCertPem,
            tokenAuthMode: "oauth2-client-credentials",
            tokenUrl: `${httpsCombinedBaseUrl}/oauth/token`,
            oauth2ClientId: "voice-client",
          },
          providerSecrets: {
            oauth2ClientSecret: "voice-secret-42",
          },
        },
        isSensitive: false,
      });

    expect(callResult.status).toBe(CallStatus.Success);
    expect(callResult.providerCallId).toBe("call-https-42");
    expect(tokenRequests).toHaveLength(1);
    expect(apiRequests).toHaveLength(1);
    expect(apiRequests[0]!.headers["authorization"]).toBe(
      "Bearer https-internal-ca-token-555",
    );
  });
});
