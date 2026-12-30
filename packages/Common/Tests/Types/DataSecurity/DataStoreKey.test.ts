import { describe, expect, test } from "@jest/globals";
import {
  cloudDataStoreKey,
  databaseServerDataStoreKey,
  getDataStoreNameInCloud,
  readTelemetryDataStoreKeyOwnerId,
  telemetryDataStoreKey,
  tracedDatabaseDataStoreKey,
} from "../../../Types/DataSecurity/DataStoreKey";
import { DataStoreKind } from "../../../Types/DataSecurity/DataStoreKind";

/*
 * ONE KEY PER STORE, HOWEVER IT WAS FOUND.
 */

describe("getDataStoreNameInCloud", () => {
  // The server reads an id the same way (ou-domain-platform's kinds.rs).
  const stores: ReadonlyArray<
    [DataStoreKind, string | undefined, string | null]
  > = [
    [
      DataStoreKind.AwsS3Bucket,
      "arn:aws:s3:::acme-prod-7f3a",
      "acme-prod-7f3a",
    ],
    [
      DataStoreKind.AwsRdsInstance,
      "arn:aws:rds:eu-west-1:111122223333:db:orders",
      "orders",
    ],
    [
      DataStoreKind.AwsRdsSnapshot,
      "arn:aws:rds:eu-west-1:111122223333:snapshot:rds:orders-2026-12-01",
      "rds:orders-2026-12-01",
    ],
    [
      DataStoreKind.AwsRdsSnapshot,
      "arn:aws:rds:eu-west-1:111122223333:cluster-snapshot:ledger-copy",
      "ledger-copy",
    ],
    [
      DataStoreKind.AwsRdsSnapshot,
      "rds:orders-2026-12-01",
      "rds:orders-2026-12-01",
    ],
    [
      DataStoreKind.AwsDynamoDbTable,
      "arn:aws:dynamodb:eu-west-1:111122223333:table/sessions",
      "sessions",
    ],
    [
      DataStoreKind.AzureStorageAccount,
      "/subscriptions/0000/resourceGroups/Data/providers/Microsoft.Storage/storageAccounts/acmestore",
      "acmestore",
    ],
    [
      DataStoreKind.AzureSqlDatabase,
      "/subscriptions/0000/resourceGroups/Data/providers/Microsoft.Sql/Servers/acme-sql/databases/orders",
      "acme-sql",
    ],
    [
      DataStoreKind.GcpStorageBucket,
      "//storage.googleapis.com/acme-exports",
      "acme-exports",
    ],
    [
      DataStoreKind.GcpCloudSqlInstance,
      "//cloudsql.googleapis.com/projects/acme/instances/orders",
      "orders",
    ],
    [DataStoreKind.AwsS3Bucket, "acme-prod-7f3a", "acme-prod-7f3a"],
    [DataStoreKind.AwsS3Bucket, "", null],
    [DataStoreKind.PostgreSql, undefined, null],
  ];

  test.each(stores)(
    "reads what a cloud calls a store: %s, %s",
    (
      kind: DataStoreKind,
      providerResourceId: string | undefined,
      name: string | null,
    ) => {
      expect(getDataStoreNameInCloud({ kind, providerResourceId })).toBe(name);
    },
  );
});

describe("cloudDataStoreKey", () => {
  test("keys a store by its provider, its kind and its provider's id", () => {
    expect(
      cloudDataStoreKey({
        provider: "aws",
        kind: DataStoreKind.AwsS3Bucket,
        providerResourceId: "arn:aws:s3:::Acme-Exports",
      }),
    ).toBe("cloud:aws:AWS S3 Bucket:arn:aws:s3:::Acme-Exports");
  });

  test("lower-cases Azure ids, which Azure treats without case", () => {
    const id: string =
      "/subscriptions/0000/resourceGroups/Data/providers/Microsoft.Storage/storageAccounts/AcmeStore";

    expect(
      cloudDataStoreKey({
        provider: "azure",
        kind: DataStoreKind.AzureStorageAccount,
        providerResourceId: id,
      }),
    ).toBe(`cloud:azure:Azure Storage Account:${id.toLowerCase()}`);
    expect(
      cloudDataStoreKey({
        provider: "azure",
        kind: DataStoreKind.AzureStorageAccount,
        providerResourceId: id,
      }),
    ).toBe(
      cloudDataStoreKey({
        provider: "azure",
        kind: DataStoreKind.AzureStorageAccount,
        providerResourceId: id.toUpperCase(),
      }),
    );
  });

  test("keeps the case of other providers' ids, and tells kinds apart", () => {
    const bucket: string = cloudDataStoreKey({
      provider: "gcp",
      kind: DataStoreKind.GcpStorageBucket,
      providerResourceId: "projects/_/buckets/Acme",
    });

    expect(bucket).toContain("Acme");
    expect(bucket).not.toBe(
      cloudDataStoreKey({
        provider: "gcp",
        kind: DataStoreKind.GcpBigQueryDataset,
        providerResourceId: "projects/_/buckets/Acme",
      }),
    );
  });

  test("is at most 500 characters", () => {
    expect(
      cloudDataStoreKey({
        provider: "aws",
        kind: DataStoreKind.AwsS3Bucket,
        providerResourceId: "x".repeat(1_000),
      }),
    ).toHaveLength(500);
  });
});

describe("telemetryDataStoreKey and databaseServerDataStoreKey", () => {
  test("key telemetry by service and signal, and monitored databases by their row", () => {
    expect(
      telemetryDataStoreKey({
        serviceId: "svc-1",
        kind: DataStoreKind.TelemetryLogs,
      }),
    ).toBe("telemetry:svc-1:Logs");
    expect(
      telemetryDataStoreKey({
        serviceId: "svc-1",
        kind: DataStoreKind.TelemetryTraces,
      }),
    ).not.toBe(
      telemetryDataStoreKey({
        serviceId: "svc-1",
        kind: DataStoreKind.TelemetryLogs,
      }),
    );
    expect(databaseServerDataStoreKey("db-row-7")).toBe("database:db-row-7");
  });
});

describe("readTelemetryDataStoreKeyOwnerId", () => {
  test("reads back the service, or RUM application, a telemetry store's key names", () => {
    for (const kind of [
      DataStoreKind.TelemetryLogs,
      DataStoreKind.TelemetrySessionReplays,
      DataStoreKind.TelemetryAiConversations,
    ]) {
      expect(
        readTelemetryDataStoreKeyOwnerId(
          telemetryDataStoreKey({ serviceId: "owner-1", kind }),
        ),
      ).toBe("owner-1");
    }
  });

  test("any other key, or none, names no owner", () => {
    expect(
      readTelemetryDataStoreKeyOwnerId(databaseServerDataStoreKey("db-1")),
    ).toBe(null);
    expect(
      readTelemetryDataStoreKeyOwnerId(
        cloudDataStoreKey({
          provider: "aws",
          kind: DataStoreKind.AwsS3Bucket,
          providerResourceId: "arn:aws:s3:::a",
        }),
      ),
    ).toBe(null);
    expect(readTelemetryDataStoreKeyOwnerId("telemetry::Logs")).toBe(null);
    expect(readTelemetryDataStoreKeyOwnerId("telemetry:a:b:c")).toBe(null);
    expect(readTelemetryDataStoreKeyOwnerId("")).toBe(null);
    expect(readTelemetryDataStoreKeyOwnerId(null)).toBe(null);
    expect(readTelemetryDataStoreKeyOwnerId(undefined)).toBe(null);
  });
});

describe("tracedDatabaseDataStoreKey", () => {
  test("keys a traced database by engine, address and name, in lower case", () => {
    expect(
      tracedDatabaseDataStoreKey({
        system: "PostgreSQL",
        address: "DB.internal:5432",
        namespace: "Orders",
      }),
    ).toBe("traced:postgresql:db.internal:5432:orders");
    expect(
      tracedDatabaseDataStoreKey({ system: "redis", address: "cache:6379" }),
    ).toBe("traced:redis:cache:6379:");
  });

  test("is at most 500 characters", () => {
    expect(
      tracedDatabaseDataStoreKey({ system: "mysql", address: "a".repeat(600) }),
    ).toHaveLength(500);
  });
});
