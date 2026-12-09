import Models from "../../../../Models/DatabaseModels/Index";
import RotationTables, {
  PENDING_REHASH_TABLE,
  quoteIdentifier,
  RehashedOnUseColumn,
  RehashedOnUseKind,
  RotationColumn,
  RotationTable,
  storedAsHashSql,
} from "../../../../Server/Utils/EncryptionSecretRotation/RotationTables";
import { getTableColumnNames } from "../../../../Types/Database/TableColumn";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { beforeAll, describe, expect, test } from "@jest/globals";
import { DataSource } from "typeorm";

/*
 * WHAT A ROTATION OF ENCRYPTION_SECRET WALKS (#12875), read from the models.
 *
 * Every column a model marks `encrypted: true` is re-encrypted, table by
 * table, with the column its lookup hash is kept in; and every credential
 * kept only as a hash keyed by ENCRYPTION_SECRET is listed until it is
 * presented and hashed again. A model that gains an encrypted column, or a
 * credential kept as a hash, is in the rotation without anyone listing it -
 * this pins that the ones OneUptime has today are found, under the names
 * Postgres gives their tables and columns.
 */

let dataSource: DataSource;
let tables: Array<RotationTable>;
let rehashed: Array<RehashedOnUseColumn>;

beforeAll(async () => {
  // The models' metadata, as initialize() builds it, without a connection.
  dataSource = new DataSource({ type: "postgres", entities: Models });

  await (
    dataSource as unknown as { buildMetadatas: () => Promise<void> }
  ).buildMetadatas();

  tables = RotationTables.findEncrypted(dataSource);
  rehashed = RotationTables.findRehashedOnUse(dataSource);
});

function tableOf(name: string): RotationTable | undefined {
  return tables.find((table: RotationTable): boolean => {
    return table.table === name;
  });
}

function columnOf(table: string, column: string): RotationColumn | undefined {
  return tableOf(table)?.columns.find((entry: RotationColumn): boolean => {
    return entry.column === column;
  });
}

function kindOf(table: string, column: string): RehashedOnUseKind | null {
  return (
    rehashed.find((entry: RehashedOnUseColumn): boolean => {
      return entry.table === table && entry.column === column;
    })?.kind || null
  );
}

describe("RotationTables.findEncrypted", () => {
  test("finds every column a model marks encrypted, and no other", () => {
    let expected: number = 0;

    for (const modelType of Models as Array<{ new (): BaseModel }>) {
      expected += getTableColumnNames(new modelType()).encrypted.length;
    }

    const found: number = tables.reduce(
      (count: number, table: RotationTable): number => {
        return count + table.columns.length;
      },
      0,
    );

    expect(found).toBe(expected);
    expect(expected).toBeGreaterThan(80);
  });

  test("finds the stored credentials the issue names: SMTP and SSO settings, and probe, runner, agent and ingestion keys", () => {
    for (const [table, column] of [
      ["GlobalConfig", "smtpPassword"],
      ["ProjectSMTPConfig", "password"],
      ["ProjectOIDC", "clientSecret"],
      ["Probe", "key"],
      ["Runner", "key"],
      ["AIAgent", "key"],
      ["TelemetryIngestionKey", "secretKey"],
    ] as Array<[string, string]>) {
      expect({
        table,
        column,
        found: Boolean(columnOf(table, column)),
      }).toEqual({ table, column, found: true });
    }
  });

  test("names each table and column as Postgres does, and a key's lookup hash column beside it", () => {
    for (const table of tables) {
      const entity: { tableName: string } = dataSource.entityMetadatas.find(
        (candidate: { tableName: string }): boolean => {
          return candidate.tableName === table.table;
        },
      )!;

      expect(entity).toBeDefined();
    }

    // An ingestion key is found by its hash: the rotation makes it again.
    const ingestionKey: RotationColumn = columnOf(
      "TelemetryIngestionKey",
      "secretKey",
    )!;

    expect(ingestionKey.metadata.presentedKey).toBe(true);
    expect(ingestionKey.lookupHashColumn).toBe("secretKeyHash");

    // A probe's key is checked on the probe its request names: no hash.
    const probeKey: RotationColumn = columnOf("Probe", "key")!;

    expect(probeKey.metadata.presentedKey).toBe(true);
    expect(probeKey.lookupHashColumn).toBeNull();
  });

  test("names the columns a row that does not decrypt is listed by: its name and its project, where it has them (#13026)", () => {
    const smtp: RotationTable = tableOf("ProjectSMTPConfig")!;

    expect(smtp.nameColumn).toBe("name");
    expect(smtp.projectIdColumn).toBe("projectId");

    // The server's own settings belong to no project, and have no name.
    const global: RotationTable = tableOf("GlobalConfig")!;

    expect(global.nameColumn).toBeNull();
    expect(global.projectIdColumn).toBeNull();
  });

  test("leaves out the key check and the list of credentials not hashed again: neither is encrypted by the services", () => {
    expect(tableOf("InstanceEncryptionKeyCheck")).toBeUndefined();
    expect(tableOf(PENDING_REHASH_TABLE)).toBeUndefined();
  });

  test("lists the tables in one order, by name, so every run walks them alike", () => {
    const names: Array<string> = tables.map((table: RotationTable): string => {
      return table.table;
    });

    expect(names).toEqual(
      [...names].sort((a: string, b: string): number => {
        return a.localeCompare(b);
      }),
    );
  });
});

describe("RotationTables.findRehashedOnUse", () => {
  test("finds every credential kept only as a hash of ENCRYPTION_SECRET, by kind", () => {
    expect(kindOf("ApiKey", "apiKey")).toBe(RehashedOnUseKind.ApiKey);
    expect(kindOf("GlobalConfig", "masterApiKey")).toBe(
      RehashedOnUseKind.ApiKey,
    );
    expect(kindOf("ProjectSCIM", "bearerToken")).toBe(RehashedOnUseKind.Token);
    expect(kindOf("StatusPageSCIM", "bearerToken")).toBe(
      RehashedOnUseKind.Token,
    );
    expect(kindOf("User", "password")).toBe(RehashedOnUseKind.Password);
    expect(kindOf("SecurityBlocklistFeed", "secret")).toBe(
      RehashedOnUseKind.Secret,
    );
  });

  test("takes no encrypted key for one kept only as a hash: those are re-encrypted, and their lookup hash made again", () => {
    for (const entry of rehashed) {
      expect({
        entry: `${entry.table}.${entry.column}`,
        encrypted: Boolean(columnOf(entry.table, entry.column)),
      }).toEqual({ entry: `${entry.table}.${entry.column}`, encrypted: false });
    }

    expect(kindOf("Probe", "key")).toBeNull();
    expect(kindOf("TelemetryIngestionKey", "secretKey")).toBeNull();
  });

  test("says whether a row can be listed by its name and project", () => {
    const apiKey: RehashedOnUseColumn = rehashed.find(
      (entry: RehashedOnUseColumn): boolean => {
        return entry.table === "ApiKey";
      },
    )!;

    expect(apiKey.hasName).toBe(true);
    expect(apiKey.hasProjectId).toBe(true);

    const masterKey: RehashedOnUseColumn = rehashed.find(
      (entry: RehashedOnUseColumn): boolean => {
        return entry.table === "GlobalConfig";
      },
    )!;

    expect(masterKey.hasProjectId).toBe(false);
  });
});

describe("storedAsHashSql and quoteIdentifier", () => {
  test("matches a hash as each kind stores it, and a key stored as written not", () => {
    expect(storedAsHashSql(RehashedOnUseKind.ApiKey, `"c"`)).toBe(
      `"c" ~ '^[0-9a-f]{64}$'`,
    );
    expect(storedAsHashSql(RehashedOnUseKind.Secret, `"c"`)).toBe(
      `"c" ~ '^[0-9a-f]{64}$'`,
    );
    expect(storedAsHashSql(RehashedOnUseKind.Token, `"c"`)).toBe(
      `"c" ~ '^sha256\\$[0-9a-f]{64}$'`,
    );
    expect(storedAsHashSql(RehashedOnUseKind.Password, `"c"`)).toBe(
      `"c" IS NOT NULL AND "c" <> ''`,
    );
  });

  test("quotes a name for Postgres, doubling a quote in it", () => {
    expect(quoteIdentifier("ApiKey")).toBe(`"ApiKey"`);
    expect(quoteIdentifier(`a"b`)).toBe(`"a""b"`);
  });
});
