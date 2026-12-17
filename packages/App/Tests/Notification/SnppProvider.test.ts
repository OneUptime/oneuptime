import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpiedFunction } from "jest-mock";
import { execFileSync } from "child_process";
import dns from "dns";
import fs from "fs";
import net from "net";
import os from "os";
import path from "path";
import tls from "tls";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import { ensureDefaultCallAndSmsProvidersRegistered } from "../../FeatureSet/Notification/Providers/RegisterDefaultProviders";
import SmsProviderRegistry from "../../FeatureSet/Notification/Providers/SmsProviderRegistry";
import { SmsProviderSendResult } from "../../FeatureSet/Notification/Providers/ISmsProvider";
import SnppClient, {
  encodeSnppDataBlock,
  parseSnppResponseLine,
  sanitizeSingleLine,
  SnppProtocolError,
} from "../../FeatureSet/Notification/Providers/Snpp/SnppClient";
import SnppSmsProvider, {
  formatSnppPagerId,
} from "../../FeatureSet/Notification/Providers/Snpp/SnppSmsProvider";

interface RecordedSnppSession {
  commands: Array<string>;
  pagerId: string;
  message: string;
  usedData: boolean;
}

class MockSnppServer {
  private server: net.Server | tls.Server;
  private sockets: Set<net.Socket> = new Set();
  public port: number = 0;
  public sessions: Array<RecordedSnppSession> = [];
  public supportDataCommand: boolean = true;
  public expectedLogin?: { user: string; pass?: string } | undefined;
  public rejectPagerIds: Set<string> = new Set();
  public busyNextCount: number = 0;

  public constructor(tlsCert?: { keyPem: string; certPem: string }) {
    const onSocket: (socket: net.Socket) => void = (
      socket: net.Socket,
    ): void => {
      this.sockets.add(socket);
      const session: RecordedSnppSession = {
        commands: [],
        pagerId: "",
        message: "",
        usedData: false,
      };
      this.sessions.push(session);

      let buf: string = "";
      let inDataMode: boolean = false;
      const dataLines: Array<string> = [];

      socket.write("220 Mock SNPP Gateway Ready\r\n");

      socket.on("data", (chunk: Buffer) => {
        buf += chunk.toString("utf8");
        let idx: number = buf.indexOf("\n");

        while (idx !== -1) {
          const line: string = buf.slice(0, idx).replace(/\r$/, "");
          buf = buf.slice(idx + 1);

          if (inDataMode) {
            if (line === ".") {
              inDataMode = false;
              session.message = dataLines.join("\n");
              socket.write("250 Message OK\r\n");
            } else {
              // Un-stuff leading dot per RFC 1861
              dataLines.push(line.startsWith("..") ? line.slice(1) : line);
            }
          } else {
            session.commands.push(line);
            const spaceIdx: number = line.indexOf(" ");
            const verb: string = (
              spaceIdx === -1 ? line : line.slice(0, spaceIdx)
            ).toUpperCase();
            const arg: string = spaceIdx === -1 ? "" : line.slice(spaceIdx + 1);

            if (verb === "LOGI") {
              const parts: Array<string> = arg.split(" ");
              if (
                this.expectedLogin &&
                (parts[0] !== this.expectedLogin.user ||
                  (this.expectedLogin.pass &&
                    parts[1] !== this.expectedLogin.pass))
              ) {
                socket.write(`550 Invalid Login for ${arg}\r\n`);
              } else {
                socket.write("250 Login Accepted\r\n");
              }
            } else if (verb === "PAGE") {
              if (this.rejectPagerIds.has(arg)) {
                socket.write("550 Error, Invalid Pager ID\r\n");
              } else {
                session.pagerId = arg;
                socket.write("250 Pager ID Accepted\r\n");
              }
            } else if (verb === "MESS") {
              session.message = arg;
              socket.write("250 Message OK\r\n");
            } else if (verb === "DATA") {
              if (!this.supportDataCommand) {
                socket.write("500 Command Not Implemented\r\n");
              } else {
                inDataMode = true;
                session.usedData = true;
                socket.write("354 Begin Input; End with <CRLF>.<CRLF>\r\n");
              }
            } else if (verb === "SEND") {
              if (this.busyNextCount > 0) {
                this.busyNextCount--;
                socket.write("421 Gateway Temporarily Busy, Try Again\r\n");
              } else {
                socket.write("250 Message Sent Successfully (TX-42)\r\n");
              }
            } else if (verb === "QUIT") {
              socket.write("221 OK, Goodbye\r\n");
              socket.end();
            } else {
              socket.write("500 Unknown Command\r\n");
            }
          }

          idx = buf.indexOf("\n");
        }
      });

      socket.on("close", () => {
        this.sockets.delete(socket);
      });
    };

    if (tlsCert) {
      this.server = tls.createServer(
        { key: tlsCert.keyPem, cert: tlsCert.certPem },
        onSocket,
      );
    } else {
      this.server = net.createServer(onSocket);
    }
  }

  public async start(): Promise<void> {
    await new Promise<void>((resolve: () => void) => {
      this.server.listen(0, "127.0.0.1", resolve);
    });
    const addr: { port: number } = this.server.address() as { port: number };
    this.port = addr.port;
  }

  public async stop(): Promise<void> {
    for (const s of this.sockets) {
      s.destroy();
    }
    this.sockets.clear();
    await new Promise<void>((resolve: () => void) => {
      this.server.close(() => {
        resolve();
      });
    });
  }

  public reset(): void {
    this.sessions = [];
    this.supportDataCommand = true;
    this.expectedLogin = undefined;
    this.rejectPagerIds.clear();
    this.busyNextCount = 0;
  }
}

function generateSelfSignedCertForLoopback(): {
  certPem: string;
  keyPem: string;
} {
  const tmpDir: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-snpp-tls-"),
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

    return {
      certPem: fs.readFileSync(certPath, "utf8"),
      keyPem: fs.readFileSync(keyPath, "utf8"),
    };
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

describe("SNPP RFC 1861 protocol helpers", () => {
  test("sanitizes single-line fields against CRLF command injection and formats pager IDs", () => {
    expect(sanitizeSingleLine("Alert\r\nPAGE 999\nSEND")).toBe(
      "Alert PAGE 999 SEND",
    );
    expect(formatSnppPagerId("+15551234567")).toBe("15551234567");
    expect(formatSnppPagerId("44201")).toBe("44201");
  });

  test("dot-stuffs leading periods in DATA blocks and parses response codes", () => {
    const block: string = encodeSnppDataBlock("Line 1\n.\n..dot\nLine 4");
    expect(block).toBe("Line 1\r\n..\r\n...dot\r\nLine 4\r\n.\r\n");

    expect(parseSnppResponseLine("250 Message Sent\r")).toEqual({
      code: 250,
      text: "Message Sent",
      rawLine: "250 Message Sent",
    });

    expect(() => {
      parseSnppResponseLine("NOT_A_CODE");
    }).toThrow(SnppProtocolError);
  });
});

describe("SnppSmsProvider live TCP & TLS SNPP server integration", () => {
  let tcpServer: MockSnppServer;
  let tlsServer: MockSnppServer;
  let selfSignedCertPem: string;
  let previousAllowlist: string | undefined;

  beforeAll(async () => {
    previousAllowlist = process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = "127.0.0.1";

    tcpServer = new MockSnppServer();
    await tcpServer.start();

    const certPair: { certPem: string; keyPem: string } =
      generateSelfSignedCertForLoopback();
    selfSignedCertPem = certPair.certPem;
    tlsServer = new MockSnppServer(certPair);
    await tlsServer.start();
  });

  afterAll(async () => {
    await tcpServer.stop();
    await tlsServer.stop();

    if (previousAllowlist === undefined) {
      delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    } else {
      process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = previousAllowlist;
    }
  });

  beforeEach(() => {
    tcpServer.reset();
    tlsServer.reset();
  });

  test("registers Snpp in SmsProviderRegistry", () => {
    ensureDefaultCallAndSmsProvidersRegistered();
    expect(SmsProviderRegistry.has(CallAndSmsProviderType.Snpp)).toBe(true);
  });

  test("delivers single-line Level 1 page using PAGE -> MESS -> SEND -> QUIT", async () => {
    const res: SmsProviderSendResult = await SnppSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "ICU telemetry node offline",
      config: {
        providerType: CallAndSmsProviderType.Snpp,
        providerConfig: {
          host: "127.0.0.1",
          port: tcpServer.port,
        },
        providerSecrets: {},
      },
      smsLogId: ObjectID.generate(),
      isSensitive: false,
    });

    expect(res.status).toBe(SmsStatus.Sent);
    expect(res.statusMessage).toContain("250");
    expect(tcpServer.sessions).toHaveLength(1);
    expect(tcpServer.sessions[0]!.pagerId).toBe("15551234567");
    expect(tcpServer.sessions[0]!.message).toBe("ICU telemetry node offline");
    expect(tcpServer.sessions[0]!.usedData).toBe(false);
    expect(tcpServer.sessions[0]!.commands).toEqual([
      "PAGE 15551234567",
      "MESS ICU telemetry node offline",
      "SEND",
      "QUIT",
    ]);
  });

  test("authenticates with LOGI and sends multi-line DATA with RFC 1861 dot-stuffing", async () => {
    tcpServer.expectedLogin = { user: "hospital-ops", pass: "snpp-pass-42" };

    const multiLineMsg: string =
      "Code Red: Reactor Pump 2\n.\n..status=DOWN\nAcknowledge now";

    const res: SmsProviderSendResult = await SnppSmsProvider.sendSms({
      to: new Phone("+15558887777"),
      message: multiLineMsg,
      config: {
        providerType: CallAndSmsProviderType.Snpp,
        providerConfig: {
          host: "127.0.0.1",
          port: tcpServer.port,
          loginId: "hospital-ops",
          useMultiLineData: true,
        },
        providerSecrets: {
          password: "snpp-pass-42",
        },
      },
      isSensitive: false,
    });

    expect(res.status).toBe(SmsStatus.Sent);
    expect(tcpServer.sessions).toHaveLength(1);
    expect(tcpServer.sessions[0]!.usedData).toBe(true);
    expect(tcpServer.sessions[0]!.message).toBe(multiLineMsg);
    expect(tcpServer.sessions[0]!.commands[0]).toBe(
      "LOGI hospital-ops snpp-pass-42",
    );
  });

  test("falls back gracefully from DATA to MESS on Level-1-only SNPP servers", async () => {
    tcpServer.supportDataCommand = false;

    const res: SmsProviderSendResult = await SnppSmsProvider.sendSms({
      to: new Phone("+15553332222"),
      message: "Line 1\nLine 2",
      config: {
        providerType: CallAndSmsProviderType.Snpp,
        providerConfig: {
          host: "127.0.0.1",
          port: tcpServer.port,
        },
        providerSecrets: {},
      },
      isSensitive: false,
    });

    expect(res.status).toBe(SmsStatus.Sent);
    expect(tcpServer.sessions[0]!.usedData).toBe(false);
    expect(tcpServer.sessions[0]!.message).toBe("Line 1 Line 2");
  });

  test("retries transient 421 busy responses, rejects permanent 550 errors, and scrubs passwords", async () => {
    // 1. Transient 421 busy succeeds on retry
    tcpServer.busyNextCount = 1;

    const okRes: SmsProviderSendResult = await SnppSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "Transient retry page",
      config: {
        providerType: CallAndSmsProviderType.Snpp,
        providerConfig: {
          host: "127.0.0.1",
          port: tcpServer.port,
        },
        providerSecrets: {},
      },
      isSensitive: false,
    });

    expect(okRes.status).toBe(SmsStatus.Sent);
    expect(tcpServer.sessions).toHaveLength(2);

    // 2. Permanent 550 Invalid Login does NOT retry and scrubs password
    tcpServer.reset();
    tcpServer.expectedLogin = { user: "ops", pass: "correct-pass" };

    let thrown: unknown = null;

    try {
      await SnppSmsProvider.sendSms({
        to: new Phone("+15551234567"),
        message: "Bad login",
        config: {
          providerType: CallAndSmsProviderType.Snpp,
          providerConfig: {
            host: "127.0.0.1",
            port: tcpServer.port,
            loginId: "ops",
          },
          providerSecrets: {
            password: "wrong-snpp-secret-pw",
          },
        },
        isSensitive: false,
      });
    } catch (err: unknown) {
      thrown = err;
    }

    expect(thrown).toBeInstanceOf(BadDataException);
    expect(tcpServer.sessions).toHaveLength(1); // Did NOT retry permanent 550
    expect((thrown as Error).message).not.toContain("wrong-snpp-secret-pw");
    expect((thrown as Error).message).toContain("[redacted]");
  });

  test("enforces custom CA TLS verification against a live TLS SNPP gateway", async () => {
    let tlsErr: unknown = null;

    try {
      await SnppSmsProvider.sendSms({
        to: new Phone("+15557776666"),
        message: "TLS untrusted check",
        config: {
          providerType: CallAndSmsProviderType.Snpp,
          providerConfig: {
            host: "127.0.0.1",
            port: tlsServer.port,
            useTls: true,
          },
          providerSecrets: {},
        },
        isSensitive: false,
      });
    } catch (err: unknown) {
      tlsErr = err;
    }

    expect(tlsErr).toBeInstanceOf(BadDataException);
    expect(tlsServer.sessions).toHaveLength(0);

    const okRes: SmsProviderSendResult = await SnppSmsProvider.sendSms({
      to: new Phone("+15557776666"),
      message: "TLS encrypted pager alert",
      config: {
        providerType: CallAndSmsProviderType.Snpp,
        providerConfig: {
          host: "127.0.0.1",
          port: tlsServer.port,
          useTls: true,
          customCaPem: selfSignedCertPem,
        },
        providerSecrets: {},
      },
      isSensitive: false,
    });

    expect(okRes.status).toBe(SmsStatus.Sent);
    expect(tlsServer.sessions).toHaveLength(1);
    expect(tlsServer.sessions[0]!.message).toBe("TLS encrypted pager alert");
  });
});

describe("SnppClient SSRF protection", () => {
  let prevAllow: string | undefined;
  let prevAllowlist: string | undefined;

  beforeEach(() => {
    prevAllow = process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"];
    prevAllowlist = process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    delete process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"];
    delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
  });

  afterEach(() => {
    jest.restoreAllMocks();

    if (prevAllow === undefined) {
      delete process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"];
    } else {
      process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"] = prevAllow;
    }

    if (prevAllowlist === undefined) {
      delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    } else {
      process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = prevAllowlist;
    }
  });

  test.each([
    ["loopback IPv4", "127.0.0.1", 444],
    ["loopback IPv6", "::1", 444],
    ["cloud metadata IP", "169.254.169.254", 80],
    ["RFC1918 internal IP", "10.123.0.1", 10250],
    ["GKE internal ClusterIP", "34.118.224.1", 443],
    ["GCP metadata hostname", "metadata.google.internal", 443],
    ["Kubernetes service FQDN", "kubernetes.default.svc", 443],
  ])(
    "refuses %s (%s:%d) immediately without retrying or opening a socket",
    async (_label: string, host: string, port: number) => {
      const netConnectSpy: SpiedFunction<typeof net.connect> = jest.spyOn(
        net,
        "connect",
      );
      const tlsConnectSpy: SpiedFunction<typeof tls.connect> = jest.spyOn(
        tls,
        "connect",
      );

      await expect(
        SnppClient.sendPage({
          host,
          port,
          useTls: false,
          pagerId: "12345",
          message: "probe",
          timeoutMs: 1000,
        }),
      ).rejects.toThrow(SnppProtocolError);

      expect(netConnectSpy).not.toHaveBeenCalled();
      expect(tlsConnectSpy).not.toHaveBeenCalled();
    },
  );

  test("refuses a hostname resolving to cloud metadata without opening a socket", async () => {
    const netConnectSpy: SpiedFunction<typeof net.connect> = jest.spyOn(
      net,
      "connect",
    );
    const lookupSpy: SpiedFunction<typeof dns.promises.lookup> = jest.spyOn(
      dns.promises,
      "lookup",
    );
    lookupSpy.mockResolvedValue([
      { address: "169.254.169.254", family: 4 },
    ] as never);

    await expect(
      SnppClient.sendPage({
        host: "rebind.attacker.example",
        port: 80,
        useTls: false,
        pagerId: "12345",
        message: "probe",
        timeoutMs: 1000,
      }),
    ).rejects.toThrow(SnppProtocolError);

    expect(netConnectSpy).not.toHaveBeenCalled();
    // Refusal must be non-retryable (only 1 DNS resolution attempt).
    expect(lookupSpy).toHaveBeenCalledTimes(1);
  });
});
