import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import net from "net";
import tls from "tls";
import type { PostgresConnectionTarget } from "../../../../Server/Infrastructure/Postgres/PostgresAdminConnection";
import PostgresTlsVerification, {
  CertificateError,
  PostgresTlsSettings,
} from "../../../../Server/Infrastructure/Postgres/PostgresTlsVerification";
import {
  TestCertificate,
  createTestCertificate,
} from "../../Utils/IRC/TestCertificate";

/*
 * WHAT DATABASE_SSL_* DO TO A REAL TLS HANDSHAKE WITH POSTGRESQL (#12856).
 *
 * A PostgreSQL of the test's own answers the client's SSLRequest, completes
 * the TLS handshake with a certificate made when the suite runs, and lets
 * any user in. The client is node-postgres with the TLS settings OneUptime
 * reads from the environment (PostgresAdminConnection.getAppTarget, the same
 * DATABASE_SSL_* the app's pool reads):
 *
 *   - with DATABASE_SSL_REJECT_UNAUTHORIZED=true, a certificate is taken
 *     only when the CA in DATABASE_SSL_CA signed it for the host connected
 *     to. Any other is refused before the client sends anything, and the
 *     line PostgresDatabase logs then says that TLS verification refused it
 *     and what to set (PostgresTlsVerification);
 *   - DATABASE_SSL_ENABLED with no CA checks it against the public CAs
 *     Node.js trusts, which did not sign a certificate made here;
 *   - a CA with DATABASE_SSL_REJECT_UNAUTHORIZED unset encrypts and takes
 *     any certificate, as it did before: OneUptime Health warns of it;
 *   - no TLS setting connects in plaintext, as before.
 *
 * DATABASE_HOST is an IP address here, as many are: node-postgres names the
 * server to Node.js only by a host name, and Node.js checked a certificate
 * reached at an address against the name "localhost" until the TLS options
 * carried the address (PostgresTlsVerification.withHost).
 */

const PROTOCOL_VERSION_3: number = 196608;
const SSL_REQUEST_CODE: number = 80877103;

function int32(value: number): Buffer {
  const buffer: Buffer = Buffer.alloc(4);
  buffer.writeInt32BE(value);
  return buffer;
}

function message(type: string, body: Buffer): Buffer {
  return Buffer.concat([Buffer.from(type), int32(body.length + 4), body]);
}

// AuthenticationOk, then ReadyForQuery: any user is let in.
const LET_IN: Buffer = Buffer.concat([
  message("R", int32(0)),
  message("Z", Buffer.from("I")),
]);

class TlsPostgres {
  // How each client began: with an SSLRequest, or a startup message in plaintext.
  public readonly began: Array<"tls" | "plaintext"> = [];
  // The startup messages that reached it, each with the user's name in it.
  public startups: number = 0;

  private server: net.Server | null = null;
  private readonly sockets: Set<net.Socket> = new Set<net.Socket>();

  public constructor(private readonly certificate: TestCertificate) {}

  public async start(): Promise<number> {
    const server: net.Server = net.createServer((socket: net.Socket) => {
      this.serve(socket);
    });
    this.server = server;

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });

    return (server.address() as net.AddressInfo).port;
  }

  public async stop(): Promise<void> {
    for (const socket of this.sockets) {
      socket.destroy();
    }

    const server: net.Server | null = this.server;

    if (server) {
      await new Promise<void>((resolve: () => void) => {
        server.close(() => {
          resolve();
        });
      });
    }
  }

  private letIn(stream: net.Socket | tls.TLSSocket, first: Buffer): void {
    if (first.length >= 8 && first.readInt32BE(4) === PROTOCOL_VERSION_3) {
      this.startups++;
      stream.write(LET_IN);
    }

    stream.on("end", () => {
      stream.end();
    });
  }

  private serve(socket: net.Socket): void {
    this.sockets.add(socket);

    socket.on("close", () => {
      this.sockets.delete(socket);
    });

    socket.on("error", () => {
      // The client went away.
    });

    socket.once("data", (chunk: Buffer) => {
      if (chunk.length < 8 || chunk.readInt32BE(4) !== SSL_REQUEST_CODE) {
        this.began.push("plaintext");
        this.letIn(socket, chunk);
        return;
      }

      this.began.push("tls");
      socket.write("S");

      const secure: tls.TLSSocket = new tls.TLSSocket(socket, {
        isServer: true,
        key: this.certificate.key,
        cert: this.certificate.cert,
      });

      secure.on("error", () => {
        // The client refused the certificate.
      });

      secure.once("data", (startup: Buffer) => {
        this.letIn(secure, startup);
      });
    });
  }
}

interface App {
  getAppTarget: () => PostgresConnectionTarget;
  withClient: <T>(
    target: PostgresConnectionTarget,
    run: () => Promise<T>,
  ) => Promise<T>;
  describe: (error: unknown) => string | null;
}

const MANAGED_KEYS: Array<string> = [
  "DATABASE_HOST",
  "DATABASE_PORT",
  "DATABASE_USERNAME",
  "DATABASE_PASSWORD",
  "DATABASE_PASSWORD_FILE",
  "DATABASE_NAME",
  "DATABASE_SSL_CA",
  "DATABASE_SSL_CERT",
  "DATABASE_SSL_KEY",
  "DATABASE_SSL_ENABLED",
  "DATABASE_SSL_REJECT_UNAUTHORIZED",
];

// OneUptime's own modules, loaded with these settings.
function loadApp(port: number, settings: Record<string, string>): App {
  const environment: Record<string, string | undefined> = {};

  for (const key of MANAGED_KEYS) {
    environment[key] = undefined;
  }

  Object.assign(environment, {
    DATABASE_HOST: "127.0.0.1",
    DATABASE_PORT: String(port),
    DATABASE_USERNAME: "oneuptime",
    DATABASE_PASSWORD: "password",
    DATABASE_NAME: "oneuptimedb",
    ...settings,
  });

  const previous: Record<string, string | undefined> = {};

  for (const [key, value] of Object.entries(environment)) {
    previous[key] = process.env[key];

    if (value === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = value;
    }
  }

  let loaded: App | null = null;

  try {
    jest.isolateModules(() => {
      /* eslint-disable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */
      const connection: {
        getAppTarget: App["getAppTarget"];
        withClient: App["withClient"];
      } =
        require("../../../../Server/Infrastructure/Postgres/PostgresAdminConnection").default;
      const verification: typeof PostgresTlsVerification =
        require("../../../../Server/Infrastructure/Postgres/PostgresTlsVerification").default;
      /* eslint-enable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */

      loaded = {
        getAppTarget: (): PostgresConnectionTarget => {
          return connection.getAppTarget();
        },
        withClient: <T>(
          target: PostgresConnectionTarget,
          run: () => Promise<T>,
        ): Promise<T> => {
          return connection.withClient(target, run);
        },
        describe: (error: unknown): string | null => {
          // With the app's own DATABASE_HOST and DATABASE_SSL_CA.
          return verification.describe(error);
        },
      };
    });
  } finally {
    for (const [key, value] of Object.entries(previous)) {
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }
  }

  return loaded!;
}

// "connected", or the error the connection failed with.
async function connect(app: App): Promise<unknown> {
  try {
    return await app.withClient(app.getAppTarget(), async () => {
      return "connected";
    });
  } catch (error) {
    return error;
  }
}

function refusal(
  found: CertificateError,
  settings: PostgresTlsSettings,
): string {
  return `TLS verification of PostgreSQL's certificate failed: ${found.message} (${found.code}). OneUptime checks the certificate (DATABASE_SSL_REJECT_UNAUTHORIZED=true): ${
    settings.hasCa
      ? "the CA in DATABASE_SSL_CA"
      : "a public CA Node.js trusts, as DATABASE_SSL_CA is empty"
  } must have signed it, for ${settings.host}. Give the CA that signed it in DATABASE_SSL_CA (externalPostgres.ssl.ca, or its existingSecret, in the Helm chart), connect by a host name or address the certificate holds, or renew a certificate that expired.`;
}

describe("PostgresTlsVerification.describe", () => {
  const SETTINGS: PostgresTlsSettings = { host: "db.example.com", hasCa: true };

  test("any other error: nothing to add", () => {
    for (const error of [
      Object.assign(new Error("connect ECONNREFUSED 10.0.0.5:5432"), {
        code: "ECONNREFUSED",
      }),
      Object.assign(new Error('password authentication failed for user "x"'), {
        code: "28P01",
      }),
      new Error("The server does not support SSL connections"),
      null,
      undefined,
      "self-signed certificate",
    ]) {
      expect(PostgresTlsVerification.describe(error, SETTINGS)).toBeNull();
    }
  });

  test("a certificate error, or one it wraps, says what refused it and what to set", () => {
    const certificateError: Error = Object.assign(
      new Error("self-signed certificate in certificate chain"),
      { code: "SELF_SIGNED_CERT_IN_CHAIN" },
    );
    const wrapped: Error = Object.assign(new Error("Connection terminated"), {
      cause: certificateError,
    });

    for (const error of [certificateError, wrapped]) {
      expect(PostgresTlsVerification.describe(error, SETTINGS)).toBe(
        refusal(
          {
            code: "SELF_SIGNED_CERT_IN_CHAIN",
            message: "self-signed certificate in certificate chain",
          },
          SETTINGS,
        ),
      );
    }

    expect(
      PostgresTlsVerification.describe(certificateError, {
        host: "db.example.com",
        hasCa: false,
      }),
    ).toContain(
      "a public CA Node.js trusts, as DATABASE_SSL_CA is empty must have signed it, for db.example.com",
    );
  });
});

describe("PostgresTlsVerification.withHost", () => {
  const SSL: { rejectUnauthorized: boolean; ca: string | undefined } = {
    rejectUnauthorized: true,
    ca: "ca",
  };

  test("an IP address is put in the TLS options, for the certificate to be checked against it", () => {
    expect(PostgresTlsVerification.withHost(SSL, "10.0.0.5")).toEqual({
      ...SSL,
      host: "10.0.0.5",
    });
    expect(PostgresTlsVerification.withHost(SSL, " fd00::5 ")).toEqual({
      ...SSL,
      host: "fd00::5",
    });
    // A copy: the options other hosts share are left as they were.
    expect(SSL).not.toHaveProperty("host");
  });

  test("a host name, which node-postgres names the server by, or TLS off: as they were", () => {
    expect(PostgresTlsVerification.withHost(SSL, "db.example.com")).toBe(SSL);
    expect(PostgresTlsVerification.withHost(false, "10.0.0.5")).toBe(false);
  });
});

describe("TLS to PostgreSQL, as DATABASE_SSL_* set it", () => {
  // Certificates for 127.0.0.1, made now: each signed by itself, its own CA.
  const certificate: TestCertificate = createTestCertificate({
    commonName: "postgres.test",
    ipAddresses: ["127.0.0.1"],
  });
  const otherCertificate: TestCertificate = createTestCertificate({
    commonName: "other.test",
    ipAddresses: ["127.0.0.1"],
  });
  // One for another host's name only.
  const misnamedCertificate: TestCertificate = createTestCertificate({
    commonName: "postgres.example.com",
    dnsNames: ["postgres.example.com"],
  });
  // One for the name localhost, which an address was checked against.
  const localhostCertificate: TestCertificate = createTestCertificate({
    commonName: "localhost",
    dnsNames: ["localhost"],
  });

  const server: TlsPostgres = new TlsPostgres(certificate);
  const misnamedServer: TlsPostgres = new TlsPostgres(misnamedCertificate);
  const localhostServer: TlsPostgres = new TlsPostgres(localhostCertificate);
  let port: number = 0;
  let misnamedPort: number = 0;
  let localhostPort: number = 0;

  beforeAll(async () => {
    port = await server.start();
    misnamedPort = await misnamedServer.start();
    localhostPort = await localhostServer.start();
  });

  afterAll(async () => {
    await server.stop();
    await misnamedServer.stop();
    await localhostServer.stop();
  });

  beforeEach(() => {
    for (const each of [server, misnamedServer, localhostServer]) {
      each.began.length = 0;
      each.startups = 0;
    }
  });

  test("the CA that signed it, and DATABASE_SSL_REJECT_UNAUTHORIZED=true: connects over TLS", async () => {
    const app: App = loadApp(port, {
      DATABASE_SSL_CA: certificate.cert,
      DATABASE_SSL_REJECT_UNAUTHORIZED: "true",
    });

    expect(await connect(app)).toBe("connected");
    expect(server.began).toEqual(["tls"]);
    expect(server.startups).toBe(1);
  });

  test("a CA that did not sign it: refused before anything is sent, and the log says what to set", async () => {
    const app: App = loadApp(port, {
      DATABASE_SSL_CA: otherCertificate.cert,
      DATABASE_SSL_REJECT_UNAUTHORIZED: "true",
    });

    const error: unknown = await connect(app);
    const found: CertificateError | null =
      PostgresTlsVerification.findCertificateError(error);

    expect(found).not.toBeNull();
    expect(server.began).toEqual(["tls"]);
    // No user name, no password: nothing reached it over the refused connection.
    expect(server.startups).toBe(0);
    expect(app.describe(error)).toBe(
      refusal(found!, { host: "127.0.0.1", hasCa: true }),
    );
  });

  test("a certificate that names another host: refused, as connecting by a name it holds would not be", async () => {
    const app: App = loadApp(misnamedPort, {
      DATABASE_SSL_CA: misnamedCertificate.cert,
      DATABASE_SSL_REJECT_UNAUTHORIZED: "true",
    });

    const error: unknown = await connect(app);
    const found: CertificateError | null =
      PostgresTlsVerification.findCertificateError(error);

    expect(found?.code).toBe("ERR_TLS_CERT_ALTNAME_INVALID");
    expect(misnamedServer.startups).toBe(0);
    expect(app.describe(error)).toBe(
      refusal(found!, { host: "127.0.0.1", hasCa: true }),
    );
  });

  test("a certificate made for localhost, reached at an IP address: refused, as the address is what is checked", async () => {
    const app: App = loadApp(localhostPort, {
      DATABASE_SSL_CA: localhostCertificate.cert,
      DATABASE_SSL_REJECT_UNAUTHORIZED: "true",
    });

    const error: unknown = await connect(app);

    expect(PostgresTlsVerification.findCertificateError(error)?.code).toBe(
      "ERR_TLS_CERT_ALTNAME_INVALID",
    );
    expect(String((error as Error).message)).toContain("127.0.0.1");
    expect(localhostServer.startups).toBe(0);
  });

  test("DATABASE_SSL_ENABLED with no CA: TLS, checked against the public CAs, which did not sign it", async () => {
    const app: App = loadApp(port, { DATABASE_SSL_ENABLED: "true" });

    const error: unknown = await connect(app);
    const found: CertificateError | null =
      PostgresTlsVerification.findCertificateError(error);

    expect(found).not.toBeNull();
    expect(server.began).toEqual(["tls"]);
    expect(server.startups).toBe(0);
    expect(app.describe(error)).toBe(
      refusal(found!, { host: "127.0.0.1", hasCa: false }),
    );
  });

  test("a CA with DATABASE_SSL_REJECT_UNAUTHORIZED unset, or verification off: encrypted, any certificate taken, as before", async () => {
    for (const settings of [
      { DATABASE_SSL_CA: otherCertificate.cert },
      {
        DATABASE_SSL_ENABLED: "true",
        DATABASE_SSL_REJECT_UNAUTHORIZED: "false",
      },
    ]) {
      expect(await connect(loadApp(port, settings))).toBe("connected");
    }

    expect(server.began).toEqual(["tls", "tls"]);
    expect(server.startups).toBe(2);
  });

  test("no TLS setting: plaintext, as before", async () => {
    expect(await connect(loadApp(port, {}))).toBe("connected");
    expect(server.began).toEqual(["plaintext"]);
    expect(server.startups).toBe(1);
  });
});
