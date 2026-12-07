/**
 * @jest-environment-options {"customExportConditions": ["node", "node-addons"]}
 */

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
import { Blob as NodeBlob } from "buffer";
import fs from "fs";
import { createServer, Server } from "http";
import { AddressInfo } from "net";
import os from "os";
import path from "path";
import timers from "timers";
import { FindOperator } from "typeorm";
import vm from "vm";
import AcmeCertificateService from "../../../../Server/Services/AcmeCertificateService";
import DashboardDomainService from "../../../../Server/Services/DashboardDomainService";
import FormDomainService from "../../../../Server/Services/FormDomainService";
import StatusPageDomainService from "../../../../Server/Services/StatusPageDomainService";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
} from "../../../../Server/Utils/Express";
import LocalFile from "../../../../Server/Utils/LocalFile";
import logger from "../../../../Server/Utils/Logger";
import { expressErrorHandler } from "../../../../Server/Utils/StartServer";
import IngressCertificatesAPI, {
  ACME_CERTIFICATES_PER_BATCH,
} from "../../../../../App/API/IngressCertificates";
import AcmeWriteCertificatesJob from "../../../../../Nginx/Jobs/AcmeWriteCertificates";
import WriteCustomCertsToDiskJob from "../../../../../Nginx/Jobs/WriteCustomCertsToDisk";
import WriteServerCertToDiskJob from "../../../../../Nginx/Jobs/WriteServerCertToDisk";

/*
 * THE INGRESS'S TLS CERTIFICATES, FROM THE APP (#12140)
 *
 * The ingress copies the certificates nginx serves in one of two ways: from
 * the app, with its ONEUPTIME_SECRET (Nginx/CertificateFetch.js, asking
 * App/API/IngressCertificates.ts), or from the database, where it cannot
 * (Nginx/Jobs, through Common's data layer). Here both run over the same
 * rows - the app's route over HTTP, as the app mounts it, and the fetch as
 * the ingress runs it, into a folder of its own - and write the same files,
 * with the same modes: the database sidecar's own files, as it writes them.
 *
 * The tables are stand-ins, and so is the file system the database sidecar
 * writes to; the fetch writes to disk.
 */

/*
 * The fetch sends a Blob with Node's fetch, and jsdom, the environment of
 * Common's suites, has neither: no fetch, and a Blob nothing can read. Nor
 * has it setImmediate, with which Express's router hands an error on. A
 * `@jest-environment node` docblock is not an option (Common's shared
 * jest.setup.ts touches `window`), and undici is stood in for here
 * (Tests/__mocks__/undici.js). So this suite lends jsdom Node's own while it
 * runs, and the requests cross a real socket to the real route, as the
 * ingress's do.
 */
const NODE_FETCH: typeof fetch = vm.runInThisContext("fetch") as typeof fetch;
const LENT_GLOBALS: Array<{
  name: "fetch" | "Blob" | "setImmediate" | "clearImmediate";
  value: unknown;
}> = [
  { name: "fetch", value: NODE_FETCH },
  { name: "Blob", value: NodeBlob },
  { name: "setImmediate", value: timers.setImmediate },
  { name: "clearImmediate", value: timers.clearImmediate },
];
const jsdomGlobals: Map<string, PropertyDescriptor | undefined> = new Map<
  string,
  PropertyDescriptor | undefined
>();

function lendNodeGlobals(): void {
  for (const lent of LENT_GLOBALS) {
    jsdomGlobals.set(
      lent.name,
      Object.getOwnPropertyDescriptor(globalThis, lent.name),
    );
    Object.defineProperty(globalThis, lent.name, {
      configurable: true,
      writable: true,
      value: lent.value,
    });
  }
}

function takeNodeGlobalsBack(): void {
  for (const lent of LENT_GLOBALS) {
    const descriptor: PropertyDescriptor | undefined = jsdomGlobals.get(
      lent.name,
    );

    if (descriptor) {
      Object.defineProperty(globalThis, lent.name, descriptor);
    } else {
      delete (globalThis as Record<string, unknown>)[lent.name];
    }
  }
}

// The installation's ONEUPTIME_SECRET, which the app and the ingress share.
jest.mock("../../../../Server/EnvironmentConfig", () => {
  process.env["ONEUPTIME_SECRET"] = "3b9f1c7e5a2d48f6-Ab+c/d=e@f&g%h";

  return {
    ...(jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    __esModule: true,
    ProvisionSsl: true,
    // As an operator writes it: the certificate is HOST's, without its port.
    Host: "OneUptime.Acme.com:8443",
  };
});

// The primary host's nginx configuration, which the database sidecar renders and reloads.
jest.mock("../../../../../Nginx/Utils/NginxConfigurator", () => {
  return {
    __esModule: true,
    default: {
      ensurePrimarySslConfigured: jest.fn(async (): Promise<void> => {}),
    },
  };
});

const KEY: string = "3b9f1c7e5a2d48f6-Ab+c/d=e@f&g%h";
const PRIMARY_HOSTNAME: string = "oneuptime.acme.com";
const DATABASE_CERTS_DIRECTORY: string = "/etc/nginx/certs";

type AnyModule = any; // eslint-disable-line @typescript-eslint/no-explicit-any

interface WrittenFile {
  content: string;
  mode: number;
}

interface UploadRow {
  fullDomain: string;
  customCertificate: string;
  customCertificateKey: string;
}

interface AcmeRow {
  _id: string;
  domain: string;
  certificate: string;
  certificateKey: string;
}

interface Tables {
  statusPages: Array<UploadRow>;
  dashboards: Array<UploadRow>;
  forms: Array<UploadRow>;
  acme: Array<AcmeRow>;
  // A read of the uploaded certificates that fails, by kind.
  failingKind?: "statusPages" | undefined;
  // The Let's Encrypt batch whose read fails, counted from 1.
  failingAcmeBatch?: number | undefined;
}

interface Reads {
  uploads: number;
  acmeBatches: Array<number>;
}

function uploaded(domain: string, by: string): UploadRow {
  return {
    fullDomain: domain,
    customCertificate: `-----BEGIN CERTIFICATE-----\n${domain} uploaded by ${by}\n-----END CERTIFICATE-----\n`,
    customCertificateKey: `-----BEGIN PRIVATE KEY-----\n${domain} uploaded by ${by}\n-----END PRIVATE KEY-----\n`,
  };
}

// The n-th certificate's id: the ids sort as the certificates are numbered.
function idOf(index: number): string {
  return `00000000-0000-4000-8000-${index.toString().padStart(12, "0")}`;
}

function letsEncrypt(
  domain: string,
  index: number,
  overrides: Partial<AcmeRow> = {},
): AcmeRow {
  return {
    _id: idOf(index),
    domain: domain,
    certificate: `-----BEGIN CERTIFICATE-----\n${domain} from Let's Encrypt\n-----END CERTIFICATE-----\n`,
    certificateKey: `-----BEGIN EC PRIVATE KEY-----\n${domain} from Let's Encrypt\n-----END EC PRIVATE KEY-----\n`,
    ...overrides,
  };
}

// The id a keyset read starts past: the value of its condition on `_id`.
function pastIdOf(query: Record<string, unknown>): string | undefined {
  const condition: FindOperator<unknown> | undefined = query["_id"] as
    | FindOperator<unknown>
    | undefined;

  if (!condition) {
    return undefined;
  }

  return String(Object.values(condition.objectLiteralParameters || {})[0]);
}

/*
 * An installation's certificates: uploaded ones on each kind of custom
 * domain (one name on two kinds, and one written as an operator might),
 * Let's Encrypt ones (one for a name with an uploaded certificate, one whose
 * key no longer decrypts, and the ACME account's own record), and the
 * primary host's.
 */
function installation(): Tables {
  return {
    statusPages: [
      uploaded("status.acme.com", "a status page"),
      uploaded(" Shared.Acme.com ", "a status page"),
    ],
    dashboards: [
      uploaded("shared.acme.com", "a dashboard"),
      uploaded("dash.acme.com", "a dashboard"),
    ],
    forms: [uploaded("form.acme.com", "a form")],
    acme: [
      letsEncrypt(PRIMARY_HOSTNAME, 0),
      letsEncrypt("status.acme.com", 1),
      letsEncrypt("le.acme.com", 2),
      letsEncrypt("Mixed.Acme.com", 3),
      letsEncrypt("undecryptable.acme.com", 4, { certificateKey: "" }),
      letsEncrypt("__oneuptime_acme_account_key__", 5),
      letsEncrypt("le2.acme.com", 6),
    ],
  };
}

function standInForTables(tables: Tables, reads: Reads): void {
  const uploads: (
    kind: "statusPages" | "dashboards" | "forms",
  ) => () => Promise<Array<UploadRow>> = (
    kind: "statusPages" | "dashboards" | "forms",
  ): (() => Promise<Array<UploadRow>>) => {
    return async (): Promise<Array<UploadRow>> => {
      reads.uploads++;

      if (tables.failingKind === kind) {
        throw new Error("connection terminated unexpectedly");
      }

      return tables[kind].map((row: UploadRow) => {
        return { ...row };
      });
    };
  };

  jest
    .spyOn(StatusPageDomainService, "findAllBy")
    .mockImplementation(uploads("statusPages") as never);
  jest
    .spyOn(DashboardDomainService, "findAllBy")
    .mockImplementation(uploads("dashboards") as never);
  jest
    .spyOn(FormDomainService, "findAllBy")
    .mockImplementation(uploads("forms") as never);

  // The table, read past the id a read names, in the order of the ids.
  jest
    .spyOn(AcmeCertificateService, "findBy")
    .mockImplementation((async (read: {
      query: Record<string, unknown>;
      limit: number;
    }): Promise<Array<AcmeRow>> => {
      reads.acmeBatches.push(read.limit);

      if (tables.failingAcmeBatch === reads.acmeBatches.length) {
        throw new Error("connection terminated unexpectedly");
      }

      const pastId: string | undefined = pastIdOf(read.query);

      return tables.acme
        .filter((row: AcmeRow) => {
          return pastId === undefined || row._id > pastId;
        })
        .slice(0, read.limit)
        .map((row: AcmeRow) => {
          return { ...row };
        });
    }) as never);

  jest
    .spyOn(AcmeCertificateService, "findOneBy")
    .mockImplementation((async (read: {
      query: { domain: string };
    }): Promise<AcmeRow | null> => {
      return (
        tables.acme.find((row: AcmeRow) => {
          return row.domain === read.query.domain;
        }) || null
      );
    }) as never);
}

/*
 * What the database sidecar's jobs write for these tables, by path under
 * the certificates' folder: a file system of their own.
 */
async function databaseSidecarFiles(
  set: "primary-host" | "custom-domains",
): Promise<Record<string, WrittenFile>> {
  const files: Map<string, WrittenFile> = new Map<string, WrittenFile>();

  jest.spyOn(LocalFile, "makeDirectory").mockResolvedValue(undefined as never);
  jest
    .spyOn(LocalFile, "ensurePermissions")
    .mockResolvedValue(undefined as never);
  jest.spyOn(LocalFile, "doesFileExist").mockImplementation((async (
    filePath: string,
  ): Promise<boolean> => {
    return files.has(filePath);
  }) as never);
  jest.spyOn(LocalFile, "read").mockImplementation((async (
    filePath: string,
  ): Promise<string> => {
    const file: WrittenFile | undefined = files.get(filePath);

    if (!file) {
      throw new Error(`ENOENT: ${filePath}`);
    }

    return file.content;
  }) as never);
  jest.spyOn(LocalFile, "write").mockImplementation((async (
    filePath: string,
    content: string,
    options?: { mode?: number },
  ): Promise<void> => {
    files.set(filePath, { content: content, mode: options?.mode ?? 0o644 });
  }) as never);

  if (set === "primary-host") {
    expect(await WriteServerCertToDiskJob.writePrimaryHostCertificate()).toBe(
      true,
    );
  } else {
    expect(await WriteCustomCertsToDiskJob.writeAllUploadedCertificates()).toBe(
      true,
    );
    expect(await AcmeWriteCertificatesJob.writeAllCertificates()).toBe(true);
  }

  const written: Record<string, WrittenFile> = {};

  for (const [filePath, file] of files) {
    written[path.relative(DATABASE_CERTS_DIRECTORY, filePath)] = file;
  }

  return written;
}

// The files under a folder, by path under it.
function filesUnder(directory: string): Record<string, WrittenFile> {
  const written: Record<string, WrittenFile> = {};

  const visit: (folder: string) => void = (folder: string): void => {
    for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
      const entryPath: string = path.join(folder, entry.name);

      if (entry.isDirectory()) {
        visit(entryPath);
        continue;
      }

      written[path.relative(directory, entryPath)] = {
        content: fs.readFileSync(entryPath, "utf8"),
        mode: fs.statSync(entryPath).mode & 0o777,
      };
    }
  };

  if (fs.existsSync(directory)) {
    visit(directory);
  }

  return written;
}

describe("the ingress's certificates, from the app", () => {
  let server: Server;
  let origin: string = "";
  let CertificateFetch: AnyModule;
  let folder: string = "";
  let tables: Tables = installation();
  let reads: Reads = { uploads: 0, acmeBatches: [] };
  let errors: Array<string> = [];

  beforeAll(async () => {
    lendNodeGlobals();

    const app: ExpressApplication = createExpressApp();
    app.use(ExpressJson());
    // Where App/Index.ts mounts it.
    app.use("/api/ingress", IngressCertificatesAPI);
    app.use(expressErrorHandler);

    server = createServer(app);
    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;

    // The ingress, as run.sh starts it: the app's address and the key.
    process.env["SERVER_APP_HOSTNAME"] = "127.0.0.1";
    process.env["APP_PORT"] = String((server.address() as AddressInfo).port);
    process.env["ONEUPTIME_SECRET"] = KEY;

    jest.isolateModules(() => {
      // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
      CertificateFetch = require("../../../../../Nginx/CertificateFetch.js");
    });
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
      // A request a failed test left unanswered must not hold the suite open.
      server.closeAllConnections();
    });

    takeNodeGlobalsBack();
  });

  beforeEach(() => {
    tables = installation();
    reads = { uploads: 0, acmeBatches: [] };
    errors = [];
    folder = fs.mkdtempSync(path.join(os.tmpdir(), "ingress-certificates-"));
    jest.spyOn(logger, "error").mockImplementation((() => {}) as never);
    jest.spyOn(logger, "warn").mockImplementation((() => {}) as never);
    jest.spyOn(logger, "info").mockImplementation((() => {}) as never);
    jest.spyOn(logger, "debug").mockImplementation((() => {}) as never);
    standInForTables(tables, reads);
  });

  afterEach(() => {
    jest.restoreAllMocks();
    fs.rmSync(folder, { recursive: true, force: true });
  });

  // The ingress's fetch, writing into this test's folder, with nginx's commands standing in.
  function ingressState(): AnyModule {
    const defaultConf: string = path.join(folder, "default.conf");

    fs.writeFileSync(
      defaultConf,
      `ssl_certificate ${path.join(folder, "certs", "ServerCerts", `${PRIMARY_HOSTNAME}.crt`)};\n`,
    );

    return CertificateFetch.createState({
      certificatesDirectory: path.join(folder, "certs"),
      defaultConfPath: defaultConf,
      envsubstScript: "true",
      logDirectory: path.join(folder, "log"),
      nginx: "true",
      nginxConfPath: path.join(folder, "nginx.conf"),
      pidFile: path.join(folder, "nginx.pid"),
      provisionSsl: true,
      log: (): void => {},
      logError: (message: string): void => {
        errors.push(message);
      },
    });
  }

  test("the custom domains' certificates: the files the database sidecar writes from the same rows, with the same modes", async () => {
    const state: AnyModule = ingressState();

    await CertificateFetch.copySet(state, CertificateFetch.CUSTOM_DOMAINS);

    const fromTheApp: Record<string, WrittenFile> = filesUnder(
      path.join(folder, "certs"),
    );
    const fromTheDatabase: Record<string, WrittenFile> =
      await databaseSidecarFiles("custom-domains");

    expect(fromTheApp).toEqual(fromTheDatabase);

    // What the rows above make of it, spelled out.
    expect(Object.keys(fromTheApp).sort()).toEqual(
      [
        "dash.acme.com",
        "form.acme.com",
        "le.acme.com",
        "le2.acme.com",
        "mixed.acme.com",
        PRIMARY_HOSTNAME,
        "shared.acme.com",
        "status.acme.com",
      ]
        .flatMap((domain: string) => {
          return [
            `StatusPageCerts/${domain}.crt`,
            `StatusPageCerts/${domain}.key`,
          ];
        })
        .sort(),
    );
    expect(fromTheApp["StatusPageCerts/shared.acme.com.crt"]!.content).toBe(
      uploaded("shared.acme.com", "a dashboard").customCertificate,
    );
    expect(fromTheApp["StatusPageCerts/status.acme.com.key"]!.content).toBe(
      uploaded("status.acme.com", "a status page").customCertificateKey,
    );
    expect(fromTheApp["StatusPageCerts/le.acme.com.key"]!.mode).toBe(0o600);
    expect(fromTheApp["StatusPageCerts/le.acme.com.crt"]!.mode).toBe(0o644);
    expect(errors).toEqual([]);
  });

  test("the primary host's certificate: the files the database sidecar writes, with the same modes", async () => {
    const state: AnyModule = ingressState();

    await CertificateFetch.copySet(state, CertificateFetch.PRIMARY_HOST);

    const fromTheApp: Record<string, WrittenFile> = filesUnder(
      path.join(folder, "certs"),
    );

    expect(fromTheApp).toEqual(await databaseSidecarFiles("primary-host"));
    expect(Object.keys(fromTheApp).sort()).toEqual([
      `ServerCerts/${PRIMARY_HOSTNAME}.crt`,
      `ServerCerts/${PRIMARY_HOSTNAME}.key`,
    ]);
    expect(errors).toEqual([]);
  });

  test("the primary host's certificate not issued yet: neither writes anything, and the set is copied", async () => {
    tables.acme = tables.acme.filter((row: AcmeRow) => {
      return row.domain !== PRIMARY_HOSTNAME;
    });
    const state: AnyModule = ingressState();

    expect(
      await CertificateFetch.copySet(state, CertificateFetch.PRIMARY_HOST),
    ).toEqual({ certificates: 0, filesWritten: 0, unchanged: false });
    expect(filesUnder(path.join(folder, "certs"))).toEqual({});
    expect(await databaseSidecarFiles("primary-host")).toEqual({});
  });

  test("asked again with the set's ETag: the last line alone; after a renewal, every line again and a new ETag, and only the renewed files written", async () => {
    const state: AnyModule = ingressState();

    const first: AnyModule = await CertificateFetch.copySet(
      state,
      CertificateFetch.CUSTOM_DOMAINS,
    );
    const etag: string = state.etags.get(CertificateFetch.CUSTOM_DOMAINS);

    // shared.acme.com once: the dashboard's, as the database sidecar's files end.
    expect(first).toEqual({
      certificates: 8,
      filesWritten: 16,
      unchanged: false,
    });
    expect(etag).toMatch(/^[0-9a-f]{64}$/);

    expect(
      await CertificateFetch.copySet(state, CertificateFetch.CUSTOM_DOMAINS),
    ).toEqual({ certificates: 0, filesWritten: 0, unchanged: true });
    expect(state.etags.get(CertificateFetch.CUSTOM_DOMAINS)).toBe(etag);

    // le.acme.com renewed.
    tables.acme[2]!.certificate = `-----BEGIN CERTIFICATE-----\nle.acme.com renewed\n-----END CERTIFICATE-----\n`;

    expect(
      await CertificateFetch.copySet(state, CertificateFetch.CUSTOM_DOMAINS),
    ).toEqual({ certificates: 8, filesWritten: 1, unchanged: false });
    expect(state.etags.get(CertificateFetch.CUSTOM_DOMAINS)).not.toBe(etag);
    expect(
      fs.readFileSync(
        path.join(folder, "certs", "StatusPageCerts", "le.acme.com.crt"),
        "utf8",
      ),
    ).toBe(tables.acme[2]!.certificate);
  });

  test("the Let's Encrypt certificates are read a batch at a time, and every one is sent", async () => {
    tables.acme = Array.from(
      { length: ACME_CERTIFICATES_PER_BATCH * 2 + 3 },
      (_: unknown, index: number) => {
        return letsEncrypt(`site-${index}.acme.com`, index);
      },
    );
    const state: AnyModule = ingressState();

    const copied: AnyModule = await CertificateFetch.copySet(
      state,
      CertificateFetch.CUSTOM_DOMAINS,
    );

    // The four uploaded names, and every Let's Encrypt one.
    expect(copied.certificates).toBe(4 + ACME_CERTIFICATES_PER_BATCH * 2 + 3);
    expect(ACME_CERTIFICATES_PER_BATCH).toBe(500);
    expect(
      reads.acmeBatches.every((limit: number) => {
        return limit === ACME_CERTIFICATES_PER_BATCH;
      }),
    ).toBe(true);
    expect(reads.acmeBatches.length).toBeGreaterThanOrEqual(3);
  });

  test("a read that fails before the first line is an error answer; one that fails after it ends the answer before its last line; neither counts", async () => {
    const state: AnyModule = ingressState();

    tables.failingKind = "statusPages";
    await expect(
      CertificateFetch.copySet(state, CertificateFetch.CUSTOM_DOMAINS),
    ).rejects.toThrow(/the app answered HTTP 500/);

    tables.failingKind = undefined;
    tables.failingAcmeBatch = 1;
    reads.acmeBatches.length = 0;
    await expect(
      CertificateFetch.copySet(state, CertificateFetch.CUSTOM_DOMAINS),
    ).rejects.toThrow();
    expect(state.etags.get(CertificateFetch.CUSTOM_DOMAINS)).toBeUndefined();
  });

  test("the route reads nothing for a caller without the installation's key, and answers it as for any route that takes the key", async () => {
    for (const headers of [
      {},
      { clusterkey: encodeURIComponent("another installation's key") },
      { clusterkey: "please-change-this-to-random-value" },
    ]) {
      const response: Response = await fetch(
        `${origin}/api/ingress/certificates`,
        {
          method: "POST",
          headers: { "content-type": "application/json", ...headers },
          body: JSON.stringify({ set: "custom-domains", etag: "" }),
        },
      );

      expect({ headers, status: response.status }).toEqual({
        headers,
        status: 400,
      });
    }

    expect(reads).toEqual({ uploads: 0, acmeBatches: [] });
  });

  test("answers with one JSON object a line, kept by nothing on the way, and refuses a set it does not know", async () => {
    const asked: Response = await fetch(`${origin}/api/ingress/certificates`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        clusterkey: encodeURIComponent(KEY),
      },
      body: JSON.stringify({ set: "primary-host", etag: "" }),
    });

    expect(asked.status).toBe(200);
    expect(asked.headers.get("content-type")).toBe(
      "application/x-ndjson; charset=utf-8",
    );
    expect(asked.headers.get("cache-control")).toBe("no-store");

    const lines: Array<Record<string, unknown>> = (await asked.text())
      .split("\n")
      .filter(Boolean)
      .map((line: string) => {
        return JSON.parse(line) as Record<string, unknown>;
      });

    expect(lines).toHaveLength(2);
    expect(lines[0]).toEqual({
      domain: PRIMARY_HOSTNAME,
      certificate: tables.acme[0]!.certificate,
      key: tables.acme[0]!.certificateKey,
    });
    expect(lines[1]).toEqual({
      end: true,
      etag: expect.stringMatching(/^[0-9a-f]{64}$/),
      unchanged: false,
      count: 1,
    });

    for (const body of [{}, { set: "everything" }, { set: ["primary-host"] }]) {
      const refused: Response = await fetch(
        `${origin}/api/ingress/certificates`,
        {
          method: "POST",
          headers: {
            "content-type": "application/json",
            clusterkey: encodeURIComponent(KEY),
          },
          body: JSON.stringify(body),
        },
      );

      expect({ body, status: refused.status }).toEqual({ body, status: 400 });
      // In `error`: the route hands it on to the app's error handler (StartServer).
      expect(((await refused.json()) as { error: string }).error).toBe(
        "Name the set of certificates: primary-host or custom-domains.",
      );
    }
  });
});
