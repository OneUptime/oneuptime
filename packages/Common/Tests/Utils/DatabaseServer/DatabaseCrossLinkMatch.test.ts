import { describe, expect, test } from "@jest/globals";
import {
  CloudDatabaseMatchCandidate,
  DatabaseServerMatchCandidate,
  DataStoreMatchCandidate,
  areDatabaseEnginesCompatible,
  extractCloudDatabaseShortName,
  findMatchingCloudDatabaseResource,
  findMatchingDatabaseServer,
  findMatchingDataStore,
  normalizeDatabaseEngine,
  normalizeDatabaseHost,
} from "../../../Utils/DatabaseServer/DatabaseCrossLinkMatch";

describe("DatabaseCrossLinkMatch (#11677)", () => {
  describe("normalizeDatabaseHost", () => {
    test("strips schemes, credentials, paths, query strings, and ports", () => {
      expect(
        normalizeDatabaseHost(
          "postgresql://app:secret@Orders-Prod.db.internal:5432/orders?sslmode=require",
        ),
      ).toBe("orders-prod.db.internal");
      expect(normalizeDatabaseHost("mysql.prod.local:3306")).toBe(
        "mysql.prod.local",
      );
      expect(normalizeDatabaseHost("[::1]:5432")).toBe("::1");
      expect(normalizeDatabaseHost("db.example.com.")).toBe("db.example.com");
      expect(normalizeDatabaseHost("")).toBe("");
      expect(normalizeDatabaseHost(null)).toBe("");
    });
  });

  describe("extractCloudDatabaseShortName", () => {
    test("extracts instance identifiers from managed cloud DB FQDNs", () => {
      expect(
        extractCloudDatabaseShortName(
          "orders-prod.c9akciq32.us-east-1.rds.amazonaws.com:5432",
        ),
      ).toBe("orders-prod");
      expect(
        extractCloudDatabaseShortName("billing-pg.postgres.database.azure.com"),
      ).toBe("billing-pg");
      expect(
        extractCloudDatabaseShortName("analytics-sql.database.windows.net"),
      ).toBe("analytics-sql");
      expect(extractCloudDatabaseShortName("db.internal.company.com")).toBe("");
    });
  });

  describe("engine normalization & compatibility", () => {
    test("maps OTel db.system, DataStoreKind, and CloudResourceType to canonical families", () => {
      expect(normalizeDatabaseEngine("postgresql")).toBe("postgresql");
      expect(normalizeDatabaseEngine("Azure PostgreSQL Server")).toBe(
        "postgresql",
      );
      expect(normalizeDatabaseEngine("AWS RDS Instance")).toBeNull();
      expect(normalizeDatabaseEngine("Google Cloud SQL Instance")).toBeNull();
      expect(normalizeDatabaseEngine("Azure SQL Database")).toBe("mssql");
      expect(normalizeDatabaseEngine("AWS DocumentDB Cluster")).toBe("mongodb");
    });

    test("treats generic cloud DB types as compatible and incompatible engines as distinct", () => {
      expect(
        areDatabaseEnginesCompatible("postgresql", "AWS RDS Instance"),
      ).toBe(true);
      expect(areDatabaseEnginesCompatible("mysql", "mariadb")).toBe(true);
      expect(areDatabaseEnginesCompatible("postgresql", "redis")).toBe(false);
      expect(areDatabaseEnginesCompatible("postgresql", "mysql")).toBe(false);
    });
  });

  describe("findMatchingDatabaseServer", () => {
    const servers: Array<DatabaseServerMatchCandidate> = [
      {
        id: "srv-pg",
        name: "Orders Postgres",
        dbSystem: "postgresql",
        serverAddress: "orders-prod.c9akciq32.us-east-1.rds.amazonaws.com",
        endpoints: ["orders-prod.c9akciq32.us-east-1.rds.amazonaws.com:5432"],
      },
      {
        id: "srv-redis",
        name: "orders-prod",
        dbSystem: "redis",
        serverAddress: "orders-prod.cache.internal",
      },
    ];

    test("prefers explicit foreign key over host/name heuristics", () => {
      expect(
        findMatchingDatabaseServer(
          {
            databaseServerId: "srv-pg",
            name: "unrelated-name",
            engine: "redis",
          },
          servers,
        )?.id,
      ).toBe("srv-pg");
    });

    test("matches by cloud short-name and respects engine compatibility", () => {
      expect(
        findMatchingDatabaseServer(
          {
            name: "orders-prod",
            engine: "PostgreSQL",
          },
          servers,
        )?.id,
      ).toBe("srv-pg");

      expect(
        findMatchingDatabaseServer(
          {
            name: "orders-prod",
            engine: "redis",
          },
          servers,
        )?.id,
      ).toBe("srv-redis");
    });
  });

  describe("findMatchingDataStore", () => {
    const stores: Array<DataStoreMatchCandidate> = [
      {
        id: "store-1",
        name: "orders-prod",
        kind: "AWS RDS Instance",
        databaseServerId: null,
        cloudResourceId: "cloud-rds-1",
        isTableHealthEnabled: false,
      },
      {
        id: "store-2",
        name: "orders-prod",
        kind: "PostgreSQL",
        databaseServerId: "srv-pg",
        isTableHealthEnabled: true,
      },
    ];

    test("prefers direct databaseServerId link and breaks ties toward table-health-enabled stores", () => {
      expect(
        findMatchingDataStore(
          {
            databaseServerId: "srv-pg",
            name: "Orders Postgres",
            engine: "postgresql",
            hosts: ["orders-prod.c9akciq32.us-east-1.rds.amazonaws.com"],
          },
          stores,
        )?.id,
      ).toBe("store-2");
    });

    test("matches by cloudResourceId when opened from Cloud", () => {
      expect(
        findMatchingDataStore(
          {
            cloudResourceId: "cloud-rds-1",
            name: "orders-prod",
          },
          stores,
        )?.id,
      ).toBe("store-1");
    });
  });

  describe("findMatchingCloudDatabaseResource", () => {
    const cloudDbs: Array<CloudDatabaseMatchCandidate> = [
      {
        id: "cloud-rds-1",
        name: "orders-prod",
        cloudResourceType: "AWS RDS Instance",
        providerResourceId: "arn:aws:rds:us-east-1:123456789012:db:orders-prod",
        cloudEndpoints: [
          "orders-prod.c9akciq32.us-east-1.rds.amazonaws.com:5432",
        ],
      },
    ];

    test("matches DatabaseServer to its underlying RDS CloudResource by endpoint host", () => {
      expect(
        findMatchingCloudDatabaseResource(
          {
            name: "Orders Primary",
            engine: "postgresql",
            hosts: ["orders-prod.c9akciq32.us-east-1.rds.amazonaws.com"],
          },
          cloudDbs,
        )?.id,
      ).toBe("cloud-rds-1");
    });

    test("matches DataStore to its CloudResource by providerResourceId", () => {
      expect(
        findMatchingCloudDatabaseResource(
          {
            providerResourceId:
              "arn:aws:rds:us-east-1:123456789012:db:orders-prod",
            name: "Some Alias",
          },
          cloudDbs,
        )?.id,
      ).toBe("cloud-rds-1");
    });
  });
});
