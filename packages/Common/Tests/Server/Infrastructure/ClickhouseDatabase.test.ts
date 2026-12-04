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
import type { Mock } from "jest-mock";
import { execFileSync } from "child_process";
import fs from "fs";
import http from "http";
import https from "https";
import { AddressInfo } from "net";
import os from "os";
import path from "path";
import timers from "timers";
import tls from "tls";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "../../../Server/Infrastructure/ClickhouseDatabase";
import {
  ClickHouseClientConfigOptions,
  migrationDataSourceOptions,
} from "../../../Server/Infrastructure/ClickhouseConfig";
import * as ClusterConfig from "../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import GracefulShutdown, {
  ShutdownPriority,
} from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";
import Sleep from "../../../Types/Sleep";
import API from "../../../Utils/API";

/*
 * Common's jest environment is jsdom, whose setTimeout returns a bare number
 * with no unref(); @clickhouse/client unrefs its socket timers. Lend it Node's
 * timers for the suite, matching ClickhouseQuerySpans.test.ts.
 */
const jsdomSetTimeout: typeof globalThis.setTimeout = globalThis.setTimeout;
const jsdomClearTimeout: typeof globalThis.clearTimeout =
  globalThis.clearTimeout;

interface MtlsMaterial {
  dir: string;
  caCert: Buffer;
  serverCert: Buffer;
  serverKey: Buffer;
  clientCert: Buffer;
  clientKey: Buffer;
}

function generateMtlsMaterial(): MtlsMaterial {
  const dir: string = fs.mkdtempSync(path.join(os.tmpdir(), "ch-mtls-test-"));
  const runOpenssl: (args: Array<string>) => void = (
    args: Array<string>,
  ): void => {
    execFileSync("openssl", args, { stdio: "pipe" });
  };

  const caKeyPath: string = path.join(dir, "ca.key");
  const caCertPath: string = path.join(dir, "ca.crt");
  const serverKeyPath: string = path.join(dir, "server.key");
  const serverCsrPath: string = path.join(dir, "server.csr");
  const serverCertPath: string = path.join(dir, "server.crt");
  const serverExtPath: string = path.join(dir, "server.ext");
  const clientKeyPath: string = path.join(dir, "client.key");
  const clientCsrPath: string = path.join(dir, "client.csr");
  const clientCertPath: string = path.join(dir, "client.crt");
  const clientExtPath: string = path.join(dir, "client.ext");

  fs.writeFileSync(
    serverExtPath,
    "subjectAltName=IP:127.0.0.1,DNS:localhost\nextendedKeyUsage=serverAuth\n",
  );
  fs.writeFileSync(clientExtPath, "extendedKeyUsage=clientAuth\n");

  runOpenssl([
    "req",
    "-x509",
    "-newkey",
    "rsa:2048",
    "-nodes",
    "-keyout",
    caKeyPath,
    "-out",
    caCertPath,
    "-days",
    "1",
    "-subj",
    "/CN=ClickHouse Test CA",
  ]);

  runOpenssl([
    "req",
    "-newkey",
    "rsa:2048",
    "-nodes",
    "-keyout",
    serverKeyPath,
    "-out",
    serverCsrPath,
    "-subj",
    "/CN=127.0.0.1",
  ]);
  runOpenssl([
    "x509",
    "-req",
    "-in",
    serverCsrPath,
    "-CA",
    caCertPath,
    "-CAkey",
    caKeyPath,
    "-CAcreateserial",
    "-out",
    serverCertPath,
    "-days",
    "1",
    "-extfile",
    serverExtPath,
  ]);

  runOpenssl([
    "req",
    "-newkey",
    "rsa:2048",
    "-nodes",
    "-keyout",
    clientKeyPath,
    "-out",
    clientCsrPath,
    "-subj",
    "/CN=oneuptime-clickhouse-client",
  ]);
  runOpenssl([
    "x509",
    "-req",
    "-in",
    clientCsrPath,
    "-CA",
    caCertPath,
    "-CAkey",
    caKeyPath,
    "-CAcreateserial",
    "-out",
    clientCertPath,
    "-days",
    "1",
    "-extfile",
    clientExtPath,
  ]);

  return {
    dir,
    caCert: fs.readFileSync(caCertPath),
    serverCert: fs.readFileSync(serverCertPath),
    serverKey: fs.readFileSync(serverKeyPath),
    clientCert: fs.readFileSync(clientCertPath),
    clientKey: fs.readFileSync(clientKeyPath),
  };
}

interface RecordedRequest {
  method: string;
  pathname: string;
  query: string;
  authHeader: string | undefined;
  clickhouseUser: string | undefined;
  clickhouseKey: string | undefined;
  clickhouseSslCertAuth: string | undefined;
  clientAuthorized: boolean;
}

describe("ClickhouseDatabase", () => {
  const originalClusterEnv: string | undefined =
    process.env["CLICKHOUSE_CLUSTER_NAME"];

  let httpServer: http.Server;
  let httpUrl: string;
  let httpRequests: Array<RecordedRequest>;
  let httpBehavior: {
    pingStatus: number;
    pingBody: string;
    failOnClusterWithCode?: string | undefined;
    failOnClusterWithMessage?: string | undefined;
    failAllExecWithStatus?: number | undefined;
    failAllExecWithMessage?: string | undefined;
    // The server's answer to a query, when it is not an empty 200.
    answer?:
      | ((query: string) => { status: number; body: string } | undefined)
      | undefined;
  };

  let mtlsMaterial: MtlsMaterial;
  let mtlsServer: https.Server;
  let mtlsUrl: string;
  let mtlsRequests: Array<RecordedRequest>;
  let mtlsPingHealthy: boolean;

  beforeAll(async () => {
    globalThis.setTimeout = timers.setTimeout as typeof globalThis.setTimeout;
    globalThis.clearTimeout =
      timers.clearTimeout as typeof globalThis.clearTimeout;

    httpRequests = [];
    httpBehavior = {
      pingStatus: 200,
      pingBody: "Ok.\n",
    };

    httpServer = http.createServer(
      (req: http.IncomingMessage, res: http.ServerResponse) => {
        let body: string = "";
        req.on("data", (chunk: Buffer) => {
          body += chunk.toString("utf8");
        });
        req.on("end", () => {
          const parsedUrl: URL = new URL(req.url || "/", "http://127.0.0.1");
          const query: string = parsedUrl.searchParams.get("query") || body;
          httpRequests.push({
            method: req.method || "",
            pathname: parsedUrl.pathname,
            query,
            authHeader: req.headers.authorization,
            clickhouseUser: req.headers["x-clickhouse-user"] as
              | string
              | undefined,
            clickhouseKey: req.headers["x-clickhouse-key"] as
              | string
              | undefined,
            clickhouseSslCertAuth: req.headers[
              "x-clickhouse-ssl-certificate-auth"
            ] as string | undefined,
            clientAuthorized: false,
          });

          if (parsedUrl.pathname === "/ping") {
            res.statusCode = httpBehavior.pingStatus;
            res.end(httpBehavior.pingBody);
            return;
          }

          if (httpBehavior.failAllExecWithStatus) {
            res.statusCode = httpBehavior.failAllExecWithStatus;
            res.end(httpBehavior.failAllExecWithMessage || "Server error\n");
            return;
          }

          const answer: { status: number; body: string } | undefined =
            httpBehavior.answer?.(query);

          if (answer) {
            res.statusCode = answer.status;
            res.end(answer.body);
            return;
          }

          if (
            httpBehavior.failOnClusterWithCode &&
            query.includes("ON CLUSTER")
          ) {
            res.statusCode = 500;
            res.setHeader(
              "X-ClickHouse-Exception-Code",
              httpBehavior.failOnClusterWithCode,
            );
            res.end(
              httpBehavior.failOnClusterWithMessage ||
                `Code: ${httpBehavior.failOnClusterWithCode}. DB::Exception: Requested cluster 'oneuptime' not found. (BAD_GET)\n`,
            );
            return;
          }

          res.statusCode = 200;
          res.end("");
        });
      },
    );

    await new Promise<void>((resolve: () => void) => {
      httpServer.listen(0, "127.0.0.1", resolve);
    });
    httpUrl = `http://127.0.0.1:${(httpServer.address() as AddressInfo).port}`;

    mtlsMaterial = generateMtlsMaterial();
    mtlsRequests = [];
    mtlsPingHealthy = true;

    mtlsServer = https.createServer(
      {
        ca: mtlsMaterial.caCert,
        cert: mtlsMaterial.serverCert,
        key: mtlsMaterial.serverKey,
        requestCert: true,
        rejectUnauthorized: true,
      },
      (req: http.IncomingMessage, res: http.ServerResponse) => {
        let body: string = "";
        req.on("data", (chunk: Buffer) => {
          body += chunk.toString("utf8");
        });
        req.on("end", () => {
          const socket: tls.TLSSocket = req.socket as tls.TLSSocket;
          const parsedUrl: URL = new URL(req.url || "/", "https://127.0.0.1");
          const query: string = parsedUrl.searchParams.get("query") || body;
          const clickhouseUser: string | undefined = req.headers[
            "x-clickhouse-user"
          ] as string | undefined;
          const clickhouseKey: string | undefined = req.headers[
            "x-clickhouse-key"
          ] as string | undefined;
          const clickhouseSslCertAuth: string | undefined = req.headers[
            "x-clickhouse-ssl-certificate-auth"
          ] as string | undefined;
          mtlsRequests.push({
            method: req.method || "",
            pathname: parsedUrl.pathname,
            query,
            authHeader: req.headers.authorization,
            clickhouseUser,
            clickhouseKey,
            clickhouseSslCertAuth,
            clientAuthorized: Boolean(socket.authorized),
          });

          if (
            !socket.authorized ||
            clickhouseUser !== "ch_user" ||
            clickhouseKey !== "ch_secret" ||
            clickhouseSslCertAuth !== "on"
          ) {
            res.statusCode = 401;
            res.end("Authentication failed\n");
            return;
          }

          if (parsedUrl.pathname === "/ping") {
            if (!mtlsPingHealthy) {
              res.statusCode = 503;
              res.end("Unavailable\n");
              return;
            }
            res.statusCode = 200;
            res.end("Ok.\n");
            return;
          }

          res.statusCode = 200;
          res.end("");
        });
      },
    );

    await new Promise<void>((resolve: () => void) => {
      mtlsServer.listen(0, "127.0.0.1", resolve);
    });
    mtlsUrl = `https://127.0.0.1:${(mtlsServer.address() as AddressInfo).port}`;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      httpServer.close(() => {
        resolve();
      });
    });
    await new Promise<void>((resolve: () => void) => {
      mtlsServer.close(() => {
        resolve();
      });
    });
    if (mtlsMaterial?.dir) {
      fs.rmSync(mtlsMaterial.dir, { recursive: true, force: true });
    }
    globalThis.setTimeout = jsdomSetTimeout;
    globalThis.clearTimeout = jsdomClearTimeout;
  });

  beforeEach(() => {
    httpRequests = [];
    httpBehavior = {
      pingStatus: 200,
      pingBody: "Ok.\n",
    };
    mtlsRequests = [];
    mtlsPingHealthy = true;
    delete process.env["CLICKHOUSE_CLUSTER_NAME"];

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }
    jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
    if (originalClusterEnv === undefined) {
      delete process.env["CLICKHOUSE_CLUSTER_NAME"];
    } else {
      process.env["CLICKHOUSE_CLUSTER_NAME"] = originalClusterEnv;
    }
  });

  describe("checkConnnectionStatus", () => {
    test("returns false without calling API.get when dataSource is not initialized", async () => {
      const apiGetSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(API, "get");
      const db: ClickhouseDatabase = new ClickhouseDatabase({
        url: httpUrl,
        database: "oneuptime",
      });

      const status: boolean = await db.checkConnnectionStatus();

      expect(status).toBe(false);
      expect(apiGetSpy).not.toHaveBeenCalled();
    });

    test("uses dataSource.ping() and returns true on { success: true }", async () => {
      const apiGetSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(API, "get");
      const ping: Mock<() => Promise<{ success: true }>> = jest.fn(async () => {
        return { success: true as const };
      });
      const db: ClickhouseDatabase = new ClickhouseDatabase({
        url: httpUrl,
        database: "oneuptime",
      });
      jest.spyOn(db, "getDataSource").mockReturnValue({
        ping,
      } as unknown as ClickhouseClient);

      const status: boolean = await db.checkConnnectionStatus();

      expect(status).toBe(true);
      expect(ping).toHaveBeenCalledTimes(1);
      expect(apiGetSpy).not.toHaveBeenCalled();
    });

    test("returns false and logs error when ping() returns { success: false, error }", async () => {
      const pingError: Error = new Error("TLS handshake failed");
      const ping: Mock<() => Promise<{ success: false; error: Error }>> =
        jest.fn(async () => {
          return { success: false as const, error: pingError };
        });
      const db: ClickhouseDatabase = new ClickhouseDatabase({
        url: httpUrl,
        database: "oneuptime",
      });
      jest.spyOn(db, "getDataSource").mockReturnValue({
        ping,
      } as unknown as ClickhouseClient);

      const status: boolean = await db.checkConnnectionStatus();

      expect(status).toBe(false);
      expect(logger.error).toHaveBeenCalledWith("Clickhouse Connection Lost");
      expect(logger.error).toHaveBeenCalledWith(pingError);
    });

    test("returns false when ping() returns { success: false } without error", async () => {
      const ping: Mock<() => Promise<{ success: false }>> = jest.fn(
        async () => {
          return { success: false as const };
        },
      );
      const db: ClickhouseDatabase = new ClickhouseDatabase({
        url: httpUrl,
        database: "oneuptime",
      });
      jest.spyOn(db, "getDataSource").mockReturnValue({
        ping,
      } as unknown as ClickhouseClient);

      const status: boolean = await db.checkConnnectionStatus();

      expect(status).toBe(false);
    });

    test("returns false when ping() rejects", async () => {
      const ping: Mock<() => Promise<never>> = jest.fn(async () => {
        throw new Error("ECONNREFUSED");
      });
      const db: ClickhouseDatabase = new ClickhouseDatabase({
        url: httpUrl,
        database: "oneuptime",
      });
      jest.spyOn(db, "getDataSource").mockReturnValue({
        ping,
      } as unknown as ClickhouseClient);

      const status: boolean = await db.checkConnnectionStatus();

      expect(status).toBe(false);
      expect(logger.error).toHaveBeenCalledWith("Clickhouse Connection Lost");
    });

    test("succeeds over real HTTPS + mTLS + ClickHouse auth headers via client.ping()", async () => {
      const apiGetSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(API, "get");
      const options: ClickHouseClientConfigOptions = {
        url: mtlsUrl,
        username: "ch_user",
        password: "ch_secret",
        database: "oneuptime",
        tls: {
          ca_cert: mtlsMaterial.caCert,
          cert: mtlsMaterial.clientCert,
          key: mtlsMaterial.clientKey,
        },
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options);

      await db.connect(options);
      mtlsRequests = [];

      const healthyStatus: boolean = await db.checkConnnectionStatus();
      expect(healthyStatus).toBe(true);
      expect(apiGetSpy).not.toHaveBeenCalled();
      expect(mtlsRequests).toHaveLength(1);
      expect(mtlsRequests[0]!.pathname).toBe("/ping");
      expect(mtlsRequests[0]!.clientAuthorized).toBe(true);
      expect(mtlsRequests[0]!.clickhouseUser).toBe("ch_user");
      expect(mtlsRequests[0]!.clickhouseKey).toBe("ch_secret");
      expect(mtlsRequests[0]!.clickhouseSslCertAuth).toBe("on");

      // Server returns 503 -> checkConnnectionStatus reports false cleanly.
      mtlsPingHealthy = false;
      const unhealthyStatus: boolean = await db.checkConnnectionStatus();
      expect(unhealthyStatus).toBe(false);

      await db.disconnect();
      // After disconnect, dataSource is null -> returns false without network call.
      mtlsRequests = [];
      expect(await db.checkConnnectionStatus()).toBe(false);
      expect(mtlsRequests).toHaveLength(0);
    });
  });

  describe("connect() CREATE DATABASE ON CLUSTER", () => {
    test("emits CREATE DATABASE IF NOT EXISTS with ON CLUSTER using CLICKHOUSE_CLUSTER_NAME", async () => {
      process.env["CLICKHOUSE_CLUSTER_NAME"] = "analytics-prod";
      const options: ClickHouseClientConfigOptions = {
        url: httpUrl,
        username: "default",
        password: "",
        database: "oneuptime_prod",
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options);

      await db.connect(options);
      await db.disconnect();

      const createReq: RecordedRequest | undefined = httpRequests.find(
        (req: RecordedRequest) => {
          return req.query.includes("CREATE DATABASE IF NOT EXISTS");
        },
      );
      expect(createReq).toBeDefined();
      expect(createReq!.query).toBe(
        "CREATE DATABASE IF NOT EXISTS oneuptime_prod ON CLUSTER 'analytics-prod'",
      );
    });

    test("emits no ON CLUSTER clause when onClusterClause() returns empty string", async () => {
      jest.spyOn(ClusterConfig, "onClusterClause").mockReturnValue("");
      const options: ClickHouseClientConfigOptions = {
        url: httpUrl,
        username: "default",
        password: "",
        database: "oneuptime_single",
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options);

      await db.connect(options);
      await db.disconnect();

      const createReq: RecordedRequest | undefined = httpRequests.find(
        (req: RecordedRequest) => {
          return req.query.includes("CREATE DATABASE IF NOT EXISTS");
        },
      );
      expect(createReq).toBeDefined();
      expect(createReq!.query).toBe(
        "CREATE DATABASE IF NOT EXISTS oneuptime_single",
      );
    });

    test("falls back to local CREATE DATABASE when server does not define the cluster (code 170)", async () => {
      httpBehavior.failOnClusterWithCode = "170";
      httpBehavior.failOnClusterWithMessage =
        "Code: 170. DB::Exception: Requested cluster 'oneuptime' not found. (BAD_GET)\n";
      const options: ClickHouseClientConfigOptions = {
        url: httpUrl,
        username: "default",
        password: "",
        database: "oneuptime_local",
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options);

      await db.connect(options);
      await db.disconnect();

      const createQueries: Array<string> = httpRequests
        .filter((req: RecordedRequest) => {
          return req.query.includes("CREATE DATABASE IF NOT EXISTS");
        })
        .map((req: RecordedRequest) => {
          return req.query;
        });

      expect(createQueries).toEqual([
        "CREATE DATABASE IF NOT EXISTS oneuptime_local ON CLUSTER 'oneuptime'",
        "CREATE DATABASE IF NOT EXISTS oneuptime_local",
      ]);
    });

    test("falls back to local CREATE DATABASE when server has no ZooKeeper/Keeper (code 225)", async () => {
      httpBehavior.failOnClusterWithCode = "225";
      httpBehavior.failOnClusterWithMessage =
        "Code: 225. DB::Exception: ZooKeeper is not configured. (NO_ZOOKEEPER)\n";
      const options: ClickHouseClientConfigOptions = {
        url: httpUrl,
        username: "default",
        password: "",
        database: "oneuptime_nokeepr",
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options);

      await db.connect(options);
      await db.disconnect();

      const createQueries: Array<string> = httpRequests
        .filter((req: RecordedRequest) => {
          return req.query.includes("CREATE DATABASE IF NOT EXISTS");
        })
        .map((req: RecordedRequest) => {
          return req.query;
        });

      expect(createQueries).toEqual([
        "CREATE DATABASE IF NOT EXISTS oneuptime_nokeepr ON CLUSTER 'oneuptime'",
        "CREATE DATABASE IF NOT EXISTS oneuptime_nokeepr",
      ]);
    });

    test("falls back to local CREATE DATABASE when server returns NO_ELEMENTS_IN_CONFIG (139) for missing Zookeeper configuration", async () => {
      process.env["CLICKHOUSE_CLUSTER_NAME"] = "default";
      httpBehavior.failOnClusterWithCode = "139";
      httpBehavior.failOnClusterWithMessage =
        "Code: 139. DB::Exception: There is no Zookeeper configuration in server config. (NO_ELEMENTS_IN_CONFIG)\n";
      const options: ClickHouseClientConfigOptions = {
        url: httpUrl,
        username: "default",
        password: "",
        database: "oneuptime_default_cluster_nokeeper",
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options);

      await db.connect(options);
      await db.disconnect();

      const createQueries: Array<string> = httpRequests
        .filter((req: RecordedRequest) => {
          return req.query.includes("CREATE DATABASE IF NOT EXISTS");
        })
        .map((req: RecordedRequest) => {
          return req.query;
        });

      expect(createQueries).toEqual([
        "CREATE DATABASE IF NOT EXISTS oneuptime_default_cluster_nokeeper ON CLUSTER 'default'",
        "CREATE DATABASE IF NOT EXISTS oneuptime_default_cluster_nokeeper",
      ]);
    });

    test("does NOT fall back on unrelated NO_ELEMENTS_IN_CONFIG (139) errors", async () => {
      httpBehavior.failOnClusterWithCode = "139";
      httpBehavior.failOnClusterWithMessage =
        "Code: 139. DB::Exception: Not found element 'storage_configuration' in config. (NO_ELEMENTS_IN_CONFIG)\n";
      const options: ClickHouseClientConfigOptions = {
        url: httpUrl,
        username: "default",
        password: "",
        database: "oneuptime_unrelated_139",
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options);

      await expect(db.connect(options)).rejects.toThrow();
      expect(db.isConnected()).toBe(false);

      const localFallback: RecordedRequest | undefined = httpRequests.find(
        (req: RecordedRequest) => {
          return (
            req.query ===
            "CREATE DATABASE IF NOT EXISTS oneuptime_unrelated_139"
          );
        },
      );
      expect(localFallback).toBeUndefined();
    });

    test("does NOT fall back to local CREATE DATABASE on auth/permission errors", async () => {
      httpBehavior.failAllExecWithStatus = 403;
      httpBehavior.failAllExecWithMessage =
        "Code: 497. DB::Exception: Not enough privileges. (ACCESS_DENIED)\n";
      const options: ClickHouseClientConfigOptions = {
        url: httpUrl,
        username: "default",
        password: "",
        database: "oneuptime_denied",
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options);

      await expect(db.connect(options)).rejects.toThrow();
      expect(db.isConnected()).toBe(false);

      const localFallback: RecordedRequest | undefined = httpRequests.find(
        (req: RecordedRequest) => {
          return req.query === "CREATE DATABASE IF NOT EXISTS oneuptime_denied";
        },
      );
      expect(localFallback).toBeUndefined();
    });

    describe("a database every host already has (#12138)", () => {
      /*
       * Each of the App's three pools connected with CREATE DATABASE IF NOT
       * EXISTS ... ON CLUSTER, on every start of every pod: a statement that
       * did nothing once the database existed, yet went through Keeper's DDL
       * queue and waited for every host. connect() now reads first whether
       * every host has the database. Here the server answers those reads as
       * a cluster of `hosts` hosts would, each with the databases given.
       */
      function serveCluster(data: {
        hosts: number;
        isLocal: boolean;
        databasesOnEveryHost: Array<string>;
        failReadWith?: string | undefined;
      }): void {
        httpBehavior.answer = (
          query: string,
        ): { status: number; body: string } | undefined => {
          if (query.includes("FROM system.clusters")) {
            // uniqExact is a UInt64, which JSONEachRow quotes.
            return {
              status: 200,
              body: `${JSON.stringify({
                hosts: String(data.hosts),
                isLocal: data.isLocal ? 1 : 0,
              })}\n`,
            };
          }

          if (query.includes("system.databases")) {
            if (data.failReadWith) {
              return { status: 500, body: data.failReadWith };
            }

            return {
              status: 200,
              body: data.databasesOnEveryHost
                .filter((name: string): boolean => {
                  return query.includes(`name = '${name}'`);
                })
                .map((name: string): string => {
                  return `${JSON.stringify({ name })}\n`;
                })
                .join(""),
            };
          }

          return undefined;
        };
      }

      // What connect() sent, in order, other than its pings.
      function statementsSent(): Array<string> {
        return httpRequests
          .filter((req: RecordedRequest): boolean => {
            return req.pathname !== "/ping";
          })
          .map((req: RecordedRequest): string => {
            return req.query.replace(/\s*FORMAT JSONEachRow\s*$/, "");
          });
      }

      async function connectTo(database: string): Promise<void> {
        const options: ClickHouseClientConfigOptions = {
          url: httpUrl,
          username: "default",
          password: "",
          database,
        };
        const db: ClickhouseDatabase = new ClickhouseDatabase(options);

        await db.connect(options);
        expect(db.isConnected()).toBe(true);
        await db.disconnect();
      }

      test("a cluster of one host that is this server, with the database: this server's databases are read, and no CREATE is sent", async () => {
        serveCluster({
          hosts: 1,
          isLocal: true,
          databasesOnEveryHost: ["oneuptime_prod"],
        });

        await connectTo("oneuptime_prod");

        expect(statementsSent()).toEqual([
          "SELECT uniqExact(host_name, port) AS hosts, max(is_local) AS isLocal FROM system.clusters WHERE cluster = 'oneuptime'",
          "SELECT name FROM system.databases WHERE name = 'oneuptime_prod'",
        ]);
      });

      test("a cluster of more than one host, every one with the database: every host is read through clusterAllReplicas, and no CREATE is sent", async () => {
        process.env["CLICKHOUSE_CLUSTER_NAME"] = "analytics-prod";
        serveCluster({
          hosts: 3,
          isLocal: true,
          databasesOnEveryHost: ["oneuptime_prod"],
        });

        await connectTo("oneuptime_prod");

        expect(statementsSent()).toEqual([
          "SELECT uniqExact(host_name, port) AS hosts, max(is_local) AS isLocal FROM system.clusters WHERE cluster = 'analytics-prod'",
          "SELECT name FROM clusterAllReplicas('analytics-prod', system.databases) WHERE name = 'oneuptime_prod' GROUP BY name HAVING count() >= 3",
        ]);
      });

      test("some host without the database, as a host new to the cluster is: CREATE DATABASE IF NOT EXISTS ... ON CLUSTER, as before", async () => {
        serveCluster({ hosts: 2, isLocal: true, databasesOnEveryHost: [] });

        await connectTo("oneuptime_prod");

        expect(statementsSent()).toEqual([
          "SELECT uniqExact(host_name, port) AS hosts, max(is_local) AS isLocal FROM system.clusters WHERE cluster = 'oneuptime'",
          "SELECT name FROM clusterAllReplicas('oneuptime', system.databases) WHERE name = 'oneuptime_prod' GROUP BY name HAVING count() >= 2",
          "CREATE DATABASE IF NOT EXISTS oneuptime_prod ON CLUSTER 'oneuptime'",
        ]);
      });

      test("a host that cannot be read: CREATE DATABASE IF NOT EXISTS ... ON CLUSTER, as before", async () => {
        serveCluster({
          hosts: 2,
          isLocal: true,
          databasesOnEveryHost: ["oneuptime_prod"],
          failReadWith:
            "Code: 279. DB::Exception: All connection tries failed. (ALL_CONNECTION_TRIES_FAILED)\n",
        });

        await connectTo("oneuptime_prod");

        expect(statementsSent().slice(-1)).toEqual([
          "CREATE DATABASE IF NOT EXISTS oneuptime_prod ON CLUSTER 'oneuptime'",
        ]);
      });

      test("a cluster this server does not define (no hosts): CREATE ... ON CLUSTER, then the local CREATE it falls back to, as before", async () => {
        serveCluster({
          hosts: 0,
          isLocal: false,
          databasesOnEveryHost: ["oneuptime_local"],
        });
        httpBehavior.failOnClusterWithCode = "170";

        await connectTo("oneuptime_local");

        expect(statementsSent()).toEqual([
          "SELECT uniqExact(host_name, port) AS hosts, max(is_local) AS isLocal FROM system.clusters WHERE cluster = 'oneuptime'",
          "CREATE DATABASE IF NOT EXISTS oneuptime_local ON CLUSTER 'oneuptime'",
          "CREATE DATABASE IF NOT EXISTS oneuptime_local",
        ]);
      });

      test("no ON CLUSTER clause: nothing is read first", async () => {
        jest.spyOn(ClusterConfig, "onClusterClause").mockReturnValue("");
        serveCluster({
          hosts: 1,
          isLocal: true,
          databasesOnEveryHost: ["oneuptime_single"],
        });

        await connectTo("oneuptime_single");

        expect(statementsSent()).toEqual([
          "CREATE DATABASE IF NOT EXISTS oneuptime_single",
        ]);
      });
    });

    test("leaves isConnected() false when initial ping fails", async () => {
      httpBehavior.pingStatus = 500;
      httpBehavior.pingBody = "Error\n";
      const options: ClickHouseClientConfigOptions = {
        url: httpUrl,
        username: "default",
        password: "",
        database: "oneuptime",
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options);

      await expect(db.connect(options)).rejects.toThrow(
        "Clickhouse Database is not connected",
      );
      expect(db.isConnected()).toBe(false);
      expect(db.getDataSource()).toBeNull();
    });
  });

  /*
   * #12920: each failed round says why, and what to check - the reason the
   * client gave, also when it is the cause of a failed ping.
   */
  describe("connect() says why it could not connect", () => {
    test("a wrong password: 'authentication failed', and the settings to check", async () => {
      httpBehavior.failAllExecWithStatus = 401;
      httpBehavior.failAllExecWithMessage =
        "Code: 516. DB::Exception: default: Authentication failed: password is incorrect, or there is no user with such name. (AUTHENTICATION_FAILED) (version 25.3.2.39 (official build))\n";
      const options: ClickHouseClientConfigOptions = {
        url: httpUrl,
        username: "default",
        password: "wrong",
        database: "oneuptime",
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options);

      await expect(db.connect(options)).rejects.toThrow(
        "Authentication failed",
      );

      const target: string = ClickhouseDatabase.describeTarget(options);
      expect(target).toBe(`127.0.0.1:${new URL(httpUrl).port}`);
      expect(logger.warn).toHaveBeenCalledWith(
        `Could not connect to ClickHouse at ${target}: authentication failed (AUTHENTICATION_FAILED). Trying again in 5 s.`,
      );
      expect(logger.error).toHaveBeenCalledWith(
        `Could not connect to ClickHouse at ${target}: authentication failed (AUTHENTICATION_FAILED). Check CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in config.env (Helm: clickhouse.auth.password, or externalClickhouse.username and externalClickhouse.password or its existingSecret).`,
      );
    });

    test("nothing listening: the reason the ping failed, with the read replica's settings", async () => {
      const closed: http.Server = http.createServer();
      await new Promise<void>((resolve: () => void) => {
        closed.listen(0, "127.0.0.1", resolve);
      });
      const port: number = (closed.address() as AddressInfo).port;
      await new Promise<void>((resolve: () => void) => {
        closed.close(() => {
          resolve();
        });
      });

      const options: ClickHouseClientConfigOptions = {
        url: `http://127.0.0.1:${port}`,
        username: "default",
        password: "",
        database: "oneuptime",
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options, {
        isReadReplica: true,
      });

      await expect(db.connect(options)).rejects.toThrow(
        "Clickhouse Database is not connected",
      );
      expect(logger.error).toHaveBeenCalledWith(
        `Could not connect to ClickHouse at 127.0.0.1:${port}: connection refused (ECONNREFUSED). Check that the ClickHouse read replica is running, and CLICKHOUSE_READ_HOST and CLICKHOUSE_READ_PORT (Helm: externalClickhouse.readReplica.host and externalClickhouse.readReplica.port).`,
      );
    });

    test("describeTarget: the host and port, never the credentials", () => {
      expect(
        ClickhouseDatabase.describeTarget({
          url: "https://user:secret@clickhouse.example.com",
        }),
      ).toBe("clickhouse.example.com:443");
      expect(
        ClickhouseDatabase.describeTarget({ url: "http://clickhouse:8123" }),
      ).toBe("clickhouse:8123");
    });
  });

  describe("ensureConnected() and graceful shutdown", () => {
    test("coalesces concurrent ensureConnected() calls into a single connect() and registers shutdown handler", async () => {
      const registerSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(GracefulShutdown, "registerHandler")
        .mockImplementation(() => {
          return undefined;
        });

      const options: ClickHouseClientConfigOptions = {
        url: httpUrl,
        username: "default",
        password: "",
        database: "oneuptime",
      };
      const db: ClickhouseDatabase = new ClickhouseDatabase(options, {
        poolRole: "migration",
      });
      const connectSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        db,
        "connect",
      );

      const [first, second]: [ClickhouseClient, ClickhouseClient] =
        await Promise.all([db.ensureConnected(), db.ensureConnected()]);

      expect(first).toBe(second);
      expect(connectSpy).toHaveBeenCalledTimes(1);
      expect(db.isConnected()).toBe(true);

      // Subsequent call returns cached client without calling connect() again.
      const third: ClickhouseClient = await db.ensureConnected();
      expect(third).toBe(first);
      expect(connectSpy).toHaveBeenCalledTimes(1);

      expect(registerSpy).toHaveBeenCalledWith(
        expect.stringMatching(/^ClickhouseDatabase#\d+$/),
        ShutdownPriority.DataStores,
        expect.any(Function),
      );

      // Invoking the registered shutdown callback cleanly closes the client.
      const shutdownCallback: () => Promise<void> = registerSpy.mock
        .calls[0]![2] as () => Promise<void>;
      await shutdownCallback();
      expect(db.isConnected()).toBe(false);
    });

    test("migrationDataSourceOptions caps max_open_connections at 2 with a 30-minute timeout floor", () => {
      expect(
        migrationDataSourceOptions.max_open_connections,
      ).toBeLessThanOrEqual(2);
      expect(
        migrationDataSourceOptions.max_open_connections,
      ).toBeGreaterThanOrEqual(1);
      expect(migrationDataSourceOptions.request_timeout).toBeGreaterThanOrEqual(
        30 * 60 * 1000,
      );
    });
  });

  /*
   * #12925: a pool that did not connect as the App started is tried again
   * one round at a time (ClickhouseReconnect), which says why itself, once.
   */
  describe("connectOnce()", () => {
    function options(): ClickHouseClientConfigOptions {
      return {
        url: httpUrl,
        username: "default",
        password: "",
        database: "oneuptime",
      };
    }

    test("one round: throws why it could not connect, without retrying or logging it", async () => {
      httpBehavior.pingStatus = 500;
      httpBehavior.pingBody = "Error\n";
      const db: ClickhouseDatabase = new ClickhouseDatabase(options());

      await expect(db.connectOnce()).rejects.toThrow(
        "Clickhouse Database is not connected",
      );

      expect(Sleep.sleep).not.toHaveBeenCalled();
      expect(
        httpRequests.filter((request: RecordedRequest) => {
          return request.pathname === "/ping";
        }),
      ).toHaveLength(1);
      expect(logger.warn).not.toHaveBeenCalled();
      expect(logger.error).not.toHaveBeenCalled();
      expect(db.isConnected()).toBe(false);
    });

    test("connects once ClickHouse answers, shares the round with ensureConnected(), and closes on shutdown", async () => {
      const registerSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(GracefulShutdown, "registerHandler")
        .mockImplementation(() => {
          return undefined;
        });
      httpBehavior.pingStatus = 500;
      httpBehavior.pingBody = "Error\n";
      const db: ClickhouseDatabase = new ClickhouseDatabase(options());

      await expect(db.connectOnce()).rejects.toThrow();
      expect(registerSpy).not.toHaveBeenCalled();

      httpBehavior.pingStatus = 200;
      httpBehavior.pingBody = "Ok.\n";
      const connectSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        db,
        "connect",
      );

      const [first, second]: [ClickhouseClient, ClickhouseClient] =
        await Promise.all([db.connectOnce(), db.ensureConnected()]);

      expect(first).toBe(second);
      expect(connectSpy).toHaveBeenCalledTimes(1);
      expect(db.isConnected()).toBe(true);
      expect(await db.connectOnce()).toBe(first);
      expect(connectSpy).toHaveBeenCalledTimes(1);
      expect(registerSpy).toHaveBeenCalledTimes(1);

      await db.disconnect();
    });
  });
});
