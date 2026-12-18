import { describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import {
  assertDatabaseConnectionAllowed,
  getDatabaseConnectionHosts,
} from "../../../../Server/Utils/DataObservability/DatabaseConnectionGuard";

/*
 * A connection string is a tenant's input, and a driver opens its own
 * socket. So before OneUptime's servers connect, every host the string can
 * reach - as the driver itself reads it, query-string overrides and host
 * lists included - is held to the guard every HTTP data source is.
 */

describe("the hosts a connection string can reach", () => {
  test("PostgreSQL's, as its driver reads them: a host in the query counts", () => {
    expect(
      getDatabaseConnectionHosts({
        engine: "postgresql",
        connectionString: "postgres://reader:pw@db.example.com:5432/orders",
      }),
    ).toEqual(["db.example.com"]);
    expect(
      getDatabaseConnectionHosts({
        engine: "postgresql",
        connectionString: "postgres://reader:pw@/orders?host=10.0.0.5",
      }),
    ).toEqual(["10.0.0.5"]);
    expect(() => {
      return getDatabaseConnectionHosts({
        engine: "postgresql",
        connectionString:
          "postgres://reader:pw@/orders?host=/var/run/postgresql",
      });
    }).toThrow(/local socket/);
  });

  test("MySQL's: its driver takes options from the query, so host and socketPath count", () => {
    expect(
      getDatabaseConnectionHosts({
        engine: "mysql",
        connectionString: "mysql://reader:pw@db.example.com:3306/orders",
      }),
    ).toEqual(["db.example.com"]);
    expect(
      getDatabaseConnectionHosts({
        engine: "mysql",
        connectionString:
          "mariadb://reader:pw@db.example.com:3306/orders?host=169.254.169.254",
      }),
    ).toEqual(["169.254.169.254"]);
    expect(() => {
      return getDatabaseConnectionHosts({
        engine: "mysql",
        connectionString:
          "mysql://reader:pw@db.example.com/orders?socketPath=/tmp/mysql.sock",
      });
    }).toThrow(/local socket/);
  });

  test("SQL Server's, in each form it is written", () => {
    expect(
      getDatabaseConnectionHosts({
        engine: "sqlserver",
        connectionString: "mssql://reader:pw@db.example.com:1433/orders",
      }),
    ).toEqual(["db.example.com"]);
    expect(
      getDatabaseConnectionHosts({
        engine: "sqlserver",
        connectionString:
          "Server=db.example.com,1433;Database=orders;User Id=reader;Password=pw;",
      })[0],
    ).toContain("db.example.com");
  });

  test("Oracle's: Easy Connect's list, and every host of a full descriptor", () => {
    expect(
      getDatabaseConnectionHosts({
        engine: "oracle",
        connectionString: "oracle://reader:pw@db.example.com:1521/ORCLPDB1",
      }),
    ).toEqual(["db.example.com"]);
    expect(
      getDatabaseConnectionHosts({
        engine: "oracle",
        connectionString: JSON.stringify({
          user: "reader",
          password: "pw",
          connectString:
            "(DESCRIPTION=(ADDRESS_LIST=(ADDRESS=(PROTOCOL=TCP)(HOST=a.example.com)(PORT=1521))(ADDRESS=(PROTOCOL=TCP)(HOST=10.0.0.9)(PORT=1521)))(CONNECT_DATA=(SERVICE_NAME=X)))",
        }),
      }),
    ).toEqual(["a.example.com", "10.0.0.9"]);
  });

  test("every host of a MongoDB replica set; nothing for an engine that guards each request", () => {
    expect(
      getDatabaseConnectionHosts({
        engine: "mongodb",
        connectionString:
          "mongodb://reader:pw@a.example.com:27017,b.example.com:27018/shop",
      }),
    ).toEqual(["a.example.com", "b.example.com"]);
    expect(
      getDatabaseConnectionHosts({
        engine: "clickhouse",
        connectionString: "clickhouse://reader:pw@c.example.com:8443/x",
      }),
    ).toEqual([]);
  });
});

describe("what OneUptime's servers refuse", () => {
  test.each([
    ["postgres://reader:pw@127.0.0.1:5432/orders", "postgresql"],
    ["postgres://reader:pw@/orders?host=169.254.169.254", "postgresql"],
    ["mysql://reader:pw@public.example.com/o?host=127.0.0.1", "mysql"],
    ["mssql://reader:pw@169.254.169.254:1433/orders", "sqlserver"],
    ["oracle://reader:pw@127.0.0.1:1521/X", "oracle"],
    ["mongodb://reader:pw@8.8.8.8:27017,127.0.0.1:27017/shop", "mongodb"],
  ] as Array<[string, "postgresql"]>)(
    "%s",
    async (connectionString: string, engine: "postgresql") => {
      await expect(
        assertDatabaseConnectionAllowed({ engine, connectionString }),
      ).rejects.toThrow(/not allowed/);
    },
  );

  test("a public address passes", async () => {
    await expect(
      assertDatabaseConnectionAllowed({
        engine: "postgresql",
        connectionString: "postgres://reader:pw@8.8.8.8:5432/orders",
      }),
    ).resolves.toBeUndefined();
  });
});

/*
 * Some drivers read files, or sign in as the machine they run on, when a
 * connection string asks. On OneUptime's servers that machine is
 * OneUptime's, so each is refused before the string is parsed.
 */
describe("what a connection string may not ask of the machine that connects", () => {
  const hosts: (
    engine: "postgresql" | "redshift" | "mongodb" | "oracle" | "sqlserver",
    connectionString: string,
  ) => Array<string> = (
    engine: "postgresql" | "redshift" | "mongodb" | "oracle" | "sqlserver",
    connectionString: string,
  ): Array<string> => {
    return getDatabaseConnectionHosts({ engine, connectionString });
  };

  test.each([
    "postgres://reader:pw@db.example.com:5432/orders?sslmode=verify-full&sslrootcert=/no/such/root.crt",
    "postgres://reader:pw@db.example.com/orders?sslcert=/no/such/client.crt&sslkey=/no/such/client.key",
    "postgres://reader:pw@db.example.com/orders?ssl%72ootcert=/no/such/root.crt",
    "postgres://reader:pw@db.example.com/orders?SSLKEY=/no/such/client.key",
    "postgres://reader:pw@/orders?host=db.example.com&sslkey=/no/such/client.key",
    "  postgres://reader:pw@db.example.com/orders?sslrootcert= /no/such/root.crt  ",
  ])(
    "PostgreSQL's certificate files are refused before the parser can read them: %s",
    (connectionString: string) => {
      for (const engine of ["postgresql", "redshift"] as const) {
        expect(() => {
          return hosts(engine, connectionString);
        }).toThrow(/name files on the machine that connects/);
      }
    },
  );

  test("a PostgreSQL certificate file that exists is not read either", () => {
    const directory: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "connection-guard-"),
    );
    const file: string = path.join(directory, "root.crt");

    fs.writeFileSync(file, "not a certificate");

    const reads: ReturnType<typeof jest.spyOn> = jest.spyOn(fs, "readFileSync");

    try {
      expect(() => {
        return hosts(
          "postgresql",
          `postgres://reader:pw@db.example.com/orders?sslrootcert=${file}`,
        );
      }).toThrow(/name files on the machine that connects/);
      expect(
        reads.mock.calls.some((call: Array<unknown>) => {
          return call[0] === file;
        }),
      ).toBe(false);
    } finally {
      reads.mockRestore();
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("PostgreSQL's TLS without files still passes", () => {
    expect(
      hosts(
        "postgresql",
        "postgres://reader:pw@db.example.com:5432/orders?sslmode=verify-full",
      ),
    ).toEqual(["db.example.com"]);
  });

  test.each([
    "mongodb://reader:pw@db.example.com:27017/shop?tls=true&tlsCAFile=/no/such/ca.pem",
    "mongodb://reader:pw@db.example.com/shop?TLSCERTIFICATEKEYFILE=/no/such/client.pem",
    "mongodb://reader:pw@db.example.com/shop?tlsCRLFile=/no/such/crl.pem",
    "mongodb://reader:p?w/x@db.example.com/shop?tlsCAFile=/no/such/ca.pem",
  ])(
    "MongoDB's certificate files are refused: %s",
    (connectionString: string) => {
      expect(() => {
        return hosts("mongodb", connectionString);
      }).toThrow(/name files on the machine that connects/);
    },
  );

  test.each([
    "mongodb://db.example.com/shop?authMechanism=MONGODB-OIDC&authMechanismProperties=ENVIRONMENT:k8s",
    "mongodb://db.example.com/shop?authMechanism=oidc",
    "mongodb://db.example.com/shop?authMechanism=MONGODB-AWS",
    "mongodb://reader@db.example.com/shop?authMechanism=GSSAPI",
    "mongodb://db.example.com/shop?authMechanism=.*",
    "mongodb://reader:pw@db.example.com/shop?authMechanismProperties=SERVICE_NAME:mongodb",
  ])(
    "MongoDB sign-ins as the machine itself are refused: %s",
    (connectionString: string) => {
      expect(() => {
        return hosts("mongodb", connectionString);
      }).toThrow(/only with a user name and password/);
    },
  );

  test.each([
    "mongodb://reader:pw@db.example.com/shop?proxyHost=10.0.0.5&proxyPort=1080",
    "mongodb+srv://reader:pw@cluster.example.com/shop?srvServiceName=other",
  ])(
    "a MongoDB proxy or SRV service the guard has not checked is refused: %s",
    (connectionString: string) => {
      expect(() => {
        return hosts("mongodb", connectionString);
      }).toThrow(/cannot set proxyHost or srvServiceName/);
    },
  );

  test("MongoDB's password sign-ins still pass", () => {
    for (const mechanism of ["SCRAM-SHA-256", "scram-sha-1", "PLAIN"]) {
      expect(
        hosts(
          "mongodb",
          `mongodb://reader:pw@db.example.com/shop?authSource=admin&tls=true&authMechanism=${mechanism}`,
        ),
      ).toEqual(["db.example.com"]);
    }
  });

  test.each([
    "db.example.com:1521/ORCLPDB1?wallet_location=/srv/wallet",
    'db.example.com:1521/ORCLPDB1?"wallet" _location = /srv/wallet',
    "db.example.com:1521/ORCLPDB1?https_proxy=proxy.example.com&https_proxy_port=80",
    "(DESCRIPTION=(ADDRESS=(PROTOCOL=TCPS)(HOST=db.example.com)(PORT=2484))(CONNECT_DATA=(SERVICE_NAME=X))(SECURITY=(MY_WALLET_DIRECTORY=/srv/wallet)))",
    "(DESCRIPTION=(ADDRESS=(PROTOCOL=TCPS)(HOST=db.example.com)(PORT=2484)(HTTPS_PROXY=proxy.example.com)(HTTPS_PROXY_PORT=80))(CONNECT_DATA=(SERVICE_NAME=X)))",
  ])("an Oracle wallet or proxy is refused: %s", (connectString: string) => {
    expect(() => {
      return hosts(
        "oracle",
        JSON.stringify({ user: "reader", password: "pw", connectString }),
      );
    }).toThrow(/wallet_location or https_proxy/);
  });

  test("an Oracle URL cannot slip a proxy in through its path", () => {
    expect(() => {
      return hosts(
        "oracle",
        "oracle://reader:pw@db.example.com:1521/ORCLPDB1%3Fhttps_proxy%3Dproxy.example.com",
      );
    }).toThrow(/wallet_location or https_proxy/);
    expect(
      hosts(
        "oracle",
        JSON.stringify({
          user: "reader",
          password: "pw",
          connectString: "db.example.com:1521/ORCLPDB1?ssl_server_dn_match=yes",
        }),
      ),
    ).toEqual(["db.example.com"]);
  });

  test.each([
    "Server=db.example.com;Database=orders;Authentication=Active Directory Integrated;",
    "Server=db.example.com;Database=orders;Authentication=Active Directory Integrated;Client Id=00000000-0000-0000-0000-000000000000;Msi Endpoint=http://identity.example.com/token;",
  ])(
    "SQL Server sign-ins as the machine itself are refused: %s",
    (connectionString: string) => {
      expect(() => {
        return hosts("sqlserver", connectionString);
      }).toThrow(/sign in as the machine that connects/);
    },
  );

  test("SQL Server sign-ins with the string's own credentials still pass", () => {
    for (const connectionString of [
      "Server=db.example.com;Database=orders;User Id=reader;Password=pw;",
      "Server=db.example.com;Database=orders;Authentication=Active Directory Password;User Id=reader@example.com;Password=pw;",
      "Server=db.example.com;Database=orders;Authentication=Active Directory Integrated;Client Id=00000000-0000-0000-0000-000000000000;Client Secret=s;Tenant Id=example.com;",
      "Server=db.example.com;Database=orders;Authentication=Active Directory Integrated;Token=t;",
    ]) {
      expect(hosts("sqlserver", connectionString)[0]).toContain(
        "db.example.com",
      );
    }
  });
});
