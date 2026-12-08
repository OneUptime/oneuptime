// Set required env vars before importing SSLMonitor (through Register/Config).
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";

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

jest.mock("../../../../Utils/OnlineCheck", () => {
  return {
    __esModule: true,
    default: {
      canProbeMonitorWebsiteMonitors: jest.fn(async (): Promise<boolean> => {
        return true;
      }),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
    },
  };
});

import { execFileSync } from "child_process";
import fs from "fs";
import net, { AddressInfo } from "net";
import os from "os";
import path from "path";
import tls from "tls";
import URL from "Common/Types/API/URL";
import PositiveNumber from "Common/Types/PositiveNumber";
import Sleep from "Common/Types/Sleep";
import SSLMonitor, {
  SslResponse,
} from "../../../../Utils/Monitors/MonitorTypes/SslMonitor";

interface RunningServer {
  server: tls.Server;
  port: number;
  connectionCount: () => number;
}

let tempDir: string;
let ecCert: string;
let ecKey: string;
let rsaCert: string;
let rsaKey: string;

const runningServers: Array<tls.Server> = [];
const acceptedSockets: Array<net.Socket> = [];

const runtimeSupportsPqc: boolean =
  SSLMonitor.getSupportedPqcGroups().includes("X25519MLKEM768");

function generateSelfSignedCert(args: {
  keyArgs: Array<string>;
  keyFile: string;
  certFile: string;
}): { cert: string; key: string } {
  execFileSync(
    "openssl",
    [
      "req",
      "-x509",
      ...args.keyArgs,
      "-nodes",
      "-days",
      "30",
      "-subj",
      "/CN=127.0.0.1",
      "-keyout",
      args.keyFile,
      "-out",
      args.certFile,
    ],
    { stdio: "ignore" },
  );

  return {
    cert: fs.readFileSync(args.certFile, "utf8"),
    key: fs.readFileSync(args.keyFile, "utf8"),
  };
}

async function startTlsServer(options: {
  cert: string;
  key: string;
  ecdhCurve?: string | undefined;
  minVersion?: tls.SecureVersion | undefined;
  maxVersion?: tls.SecureVersion | undefined;
}): Promise<RunningServer> {
  return new Promise<RunningServer>(
    (resolve: (value: RunningServer) => void) => {
      let connections: number = 0;

      const serverOptions: tls.TlsOptions = {
        cert: options.cert,
        key: options.key,
      };

      if (options.ecdhCurve !== undefined) {
        serverOptions.ecdhCurve = options.ecdhCurve;
      }

      if (options.minVersion !== undefined) {
        serverOptions.minVersion = options.minVersion;
      }

      if (options.maxVersion !== undefined) {
        serverOptions.maxVersion = options.maxVersion;
      }

      const server: tls.Server = tls.createServer(
        serverOptions,
        (socket: tls.TLSSocket) => {
          socket.end("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        },
      );

      server.on("connection", (socket: net.Socket) => {
        connections++;
        acceptedSockets.push(socket);
        socket.on("error", () => {
          // Expected when a handshake is rejected.
        });
      });

      server.on("tlsClientError", () => {
        // Expected on mismatched groups or untrusted self-signed certs.
      });

      server.listen(0, "127.0.0.1", () => {
        runningServers.push(server);
        resolve({
          server,
          port: (server.address() as AddressInfo).port,
          connectionCount: (): number => {
            return connections;
          },
        });
      });
    },
  );
}

beforeAll(() => {
  tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "ssl-monitor-pqc-"));

  const ec: { cert: string; key: string } = generateSelfSignedCert({
    keyArgs: ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1"],
    keyFile: path.join(tempDir, "ec.key"),
    certFile: path.join(tempDir, "ec.crt"),
  });
  ecCert = ec.cert;
  ecKey = ec.key;

  const rsa: { cert: string; key: string } = generateSelfSignedCert({
    keyArgs: ["-newkey", "rsa:2048"],
    keyFile: path.join(tempDir, "rsa.key"),
    certFile: path.join(tempDir, "rsa.crt"),
  });
  rsaCert = rsa.cert;
  rsaKey = rsa.key;
});

afterAll(async () => {
  for (const socket of acceptedSockets) {
    socket.destroy();
  }

  for (const server of runningServers) {
    (
      server as unknown as { closeAllConnections?: () => void }
    ).closeAllConnections?.();

    await new Promise<void>((resolve: () => void) => {
      const timer: ReturnType<typeof setTimeout> = setTimeout(resolve, 2000);

      server.close(() => {
        clearTimeout(timer);
        resolve();
      });
    });
  }

  fs.rmSync(tempDir, { recursive: true, force: true });
}, 60000);

describe("SSLMonitor TLS and post-quantum key-exchange inspection", () => {
  test("reports TLS 1.3, cipher suite, ECDSA P-256 public key, and X25519MLKEM768 support", async () => {
    const running: RunningServer = await startTlsServer({
      cert: ecCert,
      key: ecKey,
      ecdhCurve: runtimeSupportsPqc
        ? "X25519MLKEM768:SecP256r1MLKEM768:X25519:prime256v1"
        : "X25519:prime256v1",
      minVersion: "TLSv1.3",
    });

    const response: SslResponse = await SSLMonitor.getSslMonitorResponse(
      "127.0.0.1",
      running.port,
      5000,
    );

    expect(response.isOnline).toBe(true);
    expect(response.tlsProtocol).toBe("TLSv1.3");
    expect(response.tlsCipher).toMatch(/^TLS_/);
    expect(response.publicKeyAlgorithm).toBe("ECDSA (P-256)");

    if (runtimeSupportsPqc) {
      expect(response.supportsPostQuantumKeyExchange).toBe(true);
      expect(response.postQuantumKeyExchangeGroup).toBe("X25519MLKEM768");
    }
  }, 30000);

  test("identifies NIST SecP256r1MLKEM768 hybrid support and RSA 2048-bit public key", async () => {
    if (!SSLMonitor.getSupportedPqcGroups().includes("SecP256r1MLKEM768")) {
      return;
    }

    const running: RunningServer = await startTlsServer({
      cert: rsaCert,
      key: rsaKey,
      ecdhCurve: "SecP256r1MLKEM768:prime256v1",
      minVersion: "TLSv1.3",
    });

    const response: SslResponse = await SSLMonitor.getSslMonitorResponse(
      "127.0.0.1",
      running.port,
      5000,
    );

    expect(response.isOnline).toBe(true);
    expect(response.tlsProtocol).toBe("TLSv1.3");
    expect(response.publicKeyAlgorithm).toBe("RSA (2048-bit)");
    expect(response.supportsPostQuantumKeyExchange).toBe(true);
    expect(response.postQuantumKeyExchangeGroup).toBe("SecP256r1MLKEM768");
  }, 30000);

  test("identifies SecP384r1MLKEM1024 hybrid support", async () => {
    if (!SSLMonitor.getSupportedPqcGroups().includes("SecP384r1MLKEM1024")) {
      return;
    }

    const running: RunningServer = await startTlsServer({
      cert: ecCert,
      key: ecKey,
      ecdhCurve: "SecP384r1MLKEM1024:secp384r1",
      minVersion: "TLSv1.3",
    });

    const response: SslResponse = await SSLMonitor.getSslMonitorResponse(
      "127.0.0.1",
      running.port,
      5000,
    );

    expect(response.isOnline).toBe(true);
    expect(response.supportsPostQuantumKeyExchange).toBe(true);
    expect(response.postQuantumKeyExchangeGroup).toBe("SecP384r1MLKEM1024");
  }, 30000);

  test("reports classical-only TLS 1.3 server as supportsPostQuantumKeyExchange=false in one probe", async () => {
    if (!runtimeSupportsPqc) {
      return;
    }

    const running: RunningServer = await startTlsServer({
      cert: ecCert,
      key: ecKey,
      ecdhCurve: "X25519:prime256v1",
      minVersion: "TLSv1.3",
    });

    const response: SslResponse = await SSLMonitor.getSslMonitorResponse(
      "127.0.0.1",
      running.port,
      5000,
    );

    expect(response.isOnline).toBe(true);
    expect(response.tlsProtocol).toBe("TLSv1.3");
    expect(response.supportsPostQuantumKeyExchange).toBe(false);
    expect(response.postQuantumKeyExchangeGroup).toBeUndefined();
  }, 30000);

  test("reports TLS 1.2-only server as supportsPostQuantumKeyExchange=false without extra PQC probes", async () => {
    const running: RunningServer = await startTlsServer({
      cert: ecCert,
      key: ecKey,
      minVersion: "TLSv1.2",
      maxVersion: "TLSv1.2",
    });

    const response: SslResponse = await SSLMonitor.getSslMonitorResponse(
      "127.0.0.1",
      running.port,
      5000,
    );

    expect(response.isOnline).toBe(true);
    expect(response.tlsProtocol).toBe("TLSv1.2");
    expect(response.supportsPostQuantumKeyExchange).toBe(false);
    expect(response.postQuantumKeyExchangeGroup).toBeUndefined();
    // Strict handshake + lenient fallback only (no extra PQC probe handshake).
    expect(running.connectionCount()).toBe(2);
  }, 30000);
});

/*
 * A monitor's check goes through ping(), which retries a certificate that
 * fails validation, as every self-signed one here does. Each attempt opens
 * a strict handshake and one more for the certificate's details; the
 * post-quantum probe runs once per check, for the result the check keeps.
 */
describe("SSLMonitor.ping asks about post-quantum key exchange once per check", () => {
  const RETRIES: number = 2;
  const ATTEMPT_CONNECTIONS: number = 2 * (RETRIES + 1);

  beforeEach(() => {
    jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function check(port: number): Promise<SslResponse | null> {
    return SSLMonitor.ping(URL.fromString(`https://127.0.0.1:${port}`), {
      retry: RETRIES,
      timeout: new PositiveNumber(5000),
      isOnlineCheckRequest: true,
    });
  }

  test("a hybrid server's retried certificate reports the group it takes, from one probe", async () => {
    if (!runtimeSupportsPqc) {
      return;
    }

    const running: RunningServer = await startTlsServer({
      cert: ecCert,
      key: ecKey,
      ecdhCurve: "X25519MLKEM768:SecP256r1MLKEM768:X25519:prime256v1",
      minVersion: "TLSv1.3",
    });

    const response: SslResponse | null = await check(running.port);

    expect(response?.isOnline).toBe(true);
    expect(response?.isValidCertificate).toBe(false);
    expect(response?.totalAttempts).toBe(RETRIES + 1);
    expect(response?.supportsPostQuantumKeyExchange).toBe(true);
    expect(response?.postQuantumKeyExchangeGroup).toBe("X25519MLKEM768");
    /*
     * The probe: a handshake offering every hybrid group, then - when this
     * runtime has more than one - one naming X25519MLKEM768, the first it
     * tries.
     */
    const probeHandshakes: number =
      SSLMonitor.getSupportedPqcGroups().length > 1 ? 2 : 1;
    expect(running.connectionCount()).toBe(
      ATTEMPT_CONNECTIONS + probeHandshakes,
    );
  }, 30000);

  test("a classical-only server's retried certificate is answered false from one probe handshake", async () => {
    if (!runtimeSupportsPqc) {
      return;
    }

    const running: RunningServer = await startTlsServer({
      cert: ecCert,
      key: ecKey,
      ecdhCurve: "X25519:prime256v1",
      minVersion: "TLSv1.3",
    });

    const response: SslResponse | null = await check(running.port);

    expect(response?.isOnline).toBe(true);
    expect(response?.totalAttempts).toBe(RETRIES + 1);
    expect(response?.supportsPostQuantumKeyExchange).toBe(false);
    expect(response?.postQuantumKeyExchangeGroup).toBeUndefined();
    expect(running.connectionCount()).toBe(ATTEMPT_CONNECTIONS + 1);
  }, 30000);

  test("a TLS 1.2-only server's retried certificate is answered false without a probe handshake", async () => {
    const running: RunningServer = await startTlsServer({
      cert: ecCert,
      key: ecKey,
      minVersion: "TLSv1.2",
      maxVersion: "TLSv1.2",
    });

    const response: SslResponse | null = await check(running.port);

    expect(response?.isOnline).toBe(true);
    expect(response?.tlsProtocol).toBe("TLSv1.2");
    expect(response?.totalAttempts).toBe(RETRIES + 1);
    expect(response?.supportsPostQuantumKeyExchange).toBe(false);
    expect(running.connectionCount()).toBe(ATTEMPT_CONNECTIONS);
  }, 30000);
});
