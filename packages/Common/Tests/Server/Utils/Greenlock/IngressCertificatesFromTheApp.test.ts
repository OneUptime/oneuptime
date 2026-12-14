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
import logger from "../../../../Server/Utils/Logger";
import { expressErrorHandler } from "../../../../Server/Utils/StartServer";
import IngressCertificatesAPI, {
  ACME_CERTIFICATES_PER_BATCH,
} from "../../../../../App/API/IngressCertificates";

/*
 * THE INGRESS'S TLS CERTIFICATES, FROM THE APP (#12140)
 *
 * The ingress copies the certificates nginx serves in one of two ways: from
 * the app, with its ONEUPTIME_SECRET (App/API/IngressCertificates.ts), or
 * from the database, where it cannot. Both are its Rust certificate sidecar
 * (rust/crates/ou-ingress). Here the app's route answers over HTTP, as the
 * app mounts it, over an installation's rows; for the custom domains and the
 * primary host, its answer is the fixture in
 * rust/crates/ou-ingress/tests/fixtures/app_answers, to the byte. The
 * sidecar's tests (tests/ingress/app_answers.rs) copy each fixture as the app's
 * answer, and copy the same rows from the database, and hold both to the
 * same files, with the same modes: so the app's answers and the sidecar's
 * copies cannot drift apart, as they could not when the sidecar was Node.js
 * and this suite ran both.
 *
 * The tables are stand-ins. A change to what the route answers for these rows
 * changes a fixture: write the route's new answer there, and the sidecar's
 * tests say whether it still copies the files the database copy makes.
 */

// Where the sidecar's tests read the route's answers from.
const APP_ANSWERS: string = path.resolve(
  __dirname,
  "../../../../../..",
  "rust/crates/ou-ingress/tests/fixtures/app_answers",
);

/*
 * The requests go with Node's fetch, which sends a Blob, and jsdom, the
 * environment of Common's suites, has neither: no fetch, and a Blob nothing
 * can read. Nor has it setImmediate, with which Express's router hands an
 * error on. A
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

const KEY: string = "3b9f1c7e5a2d48f6-Ab+c/d=e@f&g%h";
const PRIMARY_HOSTNAME: string = "oneuptime.acme.com";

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
    customCertificate: `certificate of ${domain}, uploaded by ${by}\n`,
    customCertificateKey: `key of ${domain}, uploaded by ${by}\n`,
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
    certificate: `certificate of ${domain}, from Let's Encrypt\n`,
    certificateKey: `key of ${domain}, from Let's Encrypt\n`,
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

type AnswerLine = Record<string, unknown>;

// An answer's lines, each a JSON object; a line cut short is no line.
function linesOf(text: string): Array<AnswerLine> {
  return text
    .split("\n")
    .filter(Boolean)
    .flatMap((line: string): Array<AnswerLine> => {
      try {
        return [JSON.parse(line) as AnswerLine];
      } catch {
        return [];
      }
    });
}

// A fixture: the route's answer for installation(), to the byte.
function fixtureOf(
  answer: "custom-domains" | "primary-host" | "primary-host-not-issued",
): string {
  return fs.readFileSync(path.join(APP_ANSWERS, `${answer}.ndjson`), "utf8");
}

describe("the ingress's certificates, from the app", () => {
  let server: Server;
  let origin: string = "";
  let tables: Tables = installation();
  let reads: Reads = { uploads: 0, acmeBatches: [] };

  // The route, asked for a set as the ingress asks for it.
  async function ask(
    set: string,
    etag: string = "",
    key: string = KEY,
  ): Promise<Response> {
    return await fetch(`${origin}/api/ingress/certificates`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        clusterkey: encodeURIComponent(key),
      },
      body: JSON.stringify({ set: set, etag: etag }),
    });
  }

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
    jest.spyOn(logger, "error").mockImplementation((() => {}) as never);
    jest.spyOn(logger, "warn").mockImplementation((() => {}) as never);
    jest.spyOn(logger, "info").mockImplementation((() => {}) as never);
    jest.spyOn(logger, "debug").mockImplementation((() => {}) as never);
    standInForTables(tables, reads);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the custom domains' certificates: the answer the sidecar's tests copy, to the byte", async () => {
    const answered: Response = await ask("custom-domains");
    const text: string = await answered.text();

    expect(answered.status).toBe(200);
    expect(text).toBe(fixtureOf("custom-domains"));

    /*
     * What the rows above make of it, spelled out: each name with an
     * uploaded certificate once (shared.acme.com the dashboard's, whose
     * files the status page's would have been written over), then every
     * other name's Let's Encrypt one, named as the ingress names its files.
     */
    expect(
      linesOf(text).map((line: AnswerLine): unknown => {
        return line["domain"] ?? line;
      }),
    ).toEqual([
      "shared.acme.com",
      "status.acme.com",
      "dash.acme.com",
      "form.acme.com",
      PRIMARY_HOSTNAME,
      "le.acme.com",
      "mixed.acme.com",
      "le2.acme.com",
      {
        end: true,
        etag: expect.stringMatching(/^[0-9a-f]{64}$/),
        unchanged: false,
        count: 8,
      },
    ]);
    expect(linesOf(text)[0]!["certificate"]).toBe(
      uploaded("shared.acme.com", "a dashboard").customCertificate,
    );
  });

  test("the primary host's certificate: the answer the sidecar's tests copy, to the byte", async () => {
    const answered: Response = await ask("primary-host");
    const text: string = await answered.text();

    expect(answered.status).toBe(200);
    expect(text).toBe(fixtureOf("primary-host"));
    expect(linesOf(text)[0]).toEqual({
      domain: PRIMARY_HOSTNAME,
      certificate: tables.acme[0]!.certificate,
      key: tables.acme[0]!.certificateKey,
    });
  });

  test("the primary host's certificate not issued yet: the last line alone, counting none", async () => {
    tables.acme = tables.acme.filter((row: AcmeRow) => {
      return row.domain !== PRIMARY_HOSTNAME;
    });

    const text: string = await (await ask("primary-host")).text();

    expect(text).toBe(fixtureOf("primary-host-not-issued"));
    expect(linesOf(text)).toEqual([
      {
        end: true,
        etag: expect.stringMatching(/^[0-9a-f]{64}$/),
        unchanged: false,
        count: 0,
      },
    ]);
  });

  test("asked again with the set's ETag: the last line alone; after a renewal, every line again and a new ETag", async () => {
    const first: Array<AnswerLine> = linesOf(
      await (await ask("custom-domains")).text(),
    );
    const etag: string = first[first.length - 1]!["etag"] as string;

    expect(etag).toMatch(/^[0-9a-f]{64}$/);
    expect(linesOf(await (await ask("custom-domains", etag)).text())).toEqual([
      { end: true, etag: etag, unchanged: true, count: 0 },
    ]);

    // le.acme.com renewed.
    tables.acme[2]!.certificate = "certificate of le.acme.com, renewed\n";

    const renewed: Array<AnswerLine> = linesOf(
      await (await ask("custom-domains", etag)).text(),
    );

    expect(renewed).toHaveLength(first.length);
    expect(renewed[renewed.length - 1]!["etag"]).not.toBe(etag);
    expect(
      renewed.find((line: AnswerLine): boolean => {
        return line["domain"] === "le.acme.com";
      })!["certificate"],
    ).toBe(tables.acme[2]!.certificate);
  });

  test("the Let's Encrypt certificates are read a batch at a time, and every one is sent", async () => {
    tables.acme = Array.from(
      { length: ACME_CERTIFICATES_PER_BATCH * 2 + 3 },
      (_: unknown, index: number) => {
        return letsEncrypt(`site-${index}.acme.com`, index);
      },
    );

    const lines: Array<AnswerLine> = linesOf(
      await (await ask("custom-domains")).text(),
    );

    // The four uploaded names, and every Let's Encrypt one.
    expect(lines[lines.length - 1]!["count"]).toBe(
      4 + ACME_CERTIFICATES_PER_BATCH * 2 + 3,
    );
    expect(ACME_CERTIFICATES_PER_BATCH).toBe(500);
    expect(
      reads.acmeBatches.every((limit: number) => {
        return limit === ACME_CERTIFICATES_PER_BATCH;
      }),
    ).toBe(true);
    expect(reads.acmeBatches.length).toBeGreaterThanOrEqual(3);
  });

  test("a read that fails before the first line is an error answer; one that fails after it ends the answer before its last line", async () => {
    tables.failingKind = "statusPages";
    expect((await ask("custom-domains")).status).toBe(500);

    tables.failingKind = undefined;
    tables.failingAcmeBatch = 1;

    let text: string = "";

    try {
      text = await (await ask("custom-domains")).text();
    } catch {
      // The route ended the connection mid-answer, before its head or after.
    }

    expect(reads.acmeBatches).toEqual([ACME_CERTIFICATES_PER_BATCH]);
    expect(
      linesOf(text).some((line: AnswerLine): boolean => {
        return line["end"] === true;
      }),
    ).toBe(false);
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
