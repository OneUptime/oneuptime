import Entities from "../../../../Models/DatabaseModels/Index";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { TableColumnMetadata } from "../../../../Types/Database/TableColumn";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import { getNotEncryptedSql } from "../../../../Types/Database/EncryptedValue";
import { beforeAll, describe, expect, test } from "@jest/globals";
import {
  Column,
  DataSource,
  Entity,
  EntityMetadata,
  Index,
  PrimaryGeneratedColumn,
  Unique,
} from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";
import { IndexMetadata } from "typeorm/metadata/IndexMetadata";
import { UniqueMetadata } from "typeorm/metadata/UniqueMetadata";

/*
 * NO MODEL INDEXES TEXT A PERSON WRITES, OR A CIPHERTEXT (#12210).
 *
 * WHY
 *
 * Text a person writes - Markdown, HTML, JavaScript, CSS - can be any
 * length, and a B-tree cannot take any length: an entry holds at most 2,704
 * bytes once Postgres has compressed it, and a longer value fails its write
 * (SQLSTATE 54000, "index row size ... exceeds btree version 4 maximum
 * 2704"). A root cause, a note template or a status page's description of a
 * few kilobytes was refused so. And nothing reads such a column by its
 * value: a search is ILIKE '%...%', which no B-tree serves.
 *
 * A column kept encrypted at rest (TableColumn `encrypted: true`) holds a
 * ciphertext with a random salt, which nothing can find by its value: a key
 * a request presents is found by its lookup hash. An index of the ciphertext
 * only costs each write an entry. The one read by the stored value is
 * DatabaseService.findOneByPresentedKey's, of a key stored as written before
 * its column was encrypted, and an index of only those values serves it
 * (getNotEncryptedSql): one that is empty once PresentedKeys:ProtectAtRest
 * has protected every key.
 *
 * WHAT IS FLAGGED
 *
 * From the models' metadata (no database):
 *
 *   - an index or unique key on a column of text a person writes;
 *   - an index or unique key on an encrypted column that holds its
 *     ciphertext: any but a partial index whose WHERE says the column holds
 *     none (getNotEncryptedSql).
 *
 * A finding is fixed by taking the index off the model, or, for a key looked
 * up as written, by making it partial; then the DROP INDEX the generator
 * writes goes to OnlineDdl.dropIndex, and its CREATE INDEX to
 * OnlineDdl.createIndex (DropIndexesOnMarkdownAndCiphertext did both).
 */

// Text a person writes, of any length.
const FREE_FORM_TEXT: ReadonlyArray<TableColumnType> = [
  TableColumnType.Markdown,
  TableColumnType.HTML,
  TableColumnType.JavaScript,
  TableColumnType.CSS,
];

// What the models say of a column beyond TypeORM: its type, and whether it is kept encrypted.
interface ColumnTraits {
  type: TableColumnType | undefined;
  isEncrypted: boolean;
}

type TraitsOf = (
  metadata: EntityMetadata,
  column: ColumnMetadata,
) => ColumnTraits;

type Problem = "text a person writes" | "ciphertext";

interface Finding {
  table: string;
  column: string;
  kind: "index" | "unique key";
  name: string;
  problem: Problem;
}

/*
 * Keys allowed to stay anyway, each with why. Keep it short: an entry that
 * no longer matches a finding fails.
 */
interface AllowedKey {
  table: string;
  column: string;
  problem: Problem;
  reason: string;
}

const UNIQUE_KEY: string =
  "A unique key, which cannot be partial. Over a key stored as written - every key until PresentedKeys:ProtectAtRest protects it - it still refuses a second record with the same key; over a ciphertext it refuses nothing. #12210 left the unique keys on ciphertext as they are.";

const ALLOWED: ReadonlyArray<AllowedKey> = [
  {
    table: "AIAgent",
    column: "key",
    problem: "ciphertext",
    reason: UNIQUE_KEY,
  },
  { table: "Probe", column: "key", problem: "ciphertext", reason: UNIQUE_KEY },
  { table: "Runner", column: "key", problem: "ciphertext", reason: UNIQUE_KEY },
  {
    table: "Workflow",
    column: "incomingEmailSecretKey",
    problem: "ciphertext",
    reason: `${UNIQUE_KEY} Its index also serves the lookup of a key stored as written.`,
  },
];

interface Key {
  kind: "index" | "unique key";
  name: string;
  columns: Array<ColumnMetadata>;
  where: string | undefined;
}

function keysOf(metadata: EntityMetadata): Array<Key> {
  return [
    ...metadata.indices.map((index: IndexMetadata): Key => {
      return {
        kind: "index",
        name: index.name,
        columns: index.columns,
        where: index.where,
      };
    }),
    ...metadata.uniques.map((unique: UniqueMetadata): Key => {
      return {
        kind: "unique key",
        name: unique.name,
        columns: unique.columns,
        where: undefined,
      };
    }),
  ];
}

function findIndexedTextAndCiphertext(
  metadatas: ReadonlyArray<EntityMetadata>,
  traitsOf: TraitsOf,
): Array<Finding> {
  const findings: Array<Finding> = [];

  for (const metadata of metadatas) {
    for (const key of keysOf(metadata)) {
      for (const column of key.columns) {
        const traits: ColumnTraits = traitsOf(metadata, column);
        const finding: Omit<Finding, "problem"> = {
          table: metadata.tableName,
          column: column.databaseName,
          kind: key.kind,
          name: key.name,
        };

        if (traits.type && FREE_FORM_TEXT.includes(traits.type)) {
          findings.push({ ...finding, problem: "text a person writes" });
        }

        if (
          traits.isEncrypted &&
          !(key.where || "").includes(
            getNotEncryptedSql(`"${column.databaseName}"`),
          )
        ) {
          findings.push({ ...finding, problem: "ciphertext" });
        }
      }
    }
  }

  return findings;
}

// The models' own TableColumn metadata: one instance of each model, read for each column.
function traitsOfModels(): TraitsOf {
  const instances: Map<unknown, BaseModel | null> = new Map();

  return (metadata: EntityMetadata, column: ColumnMetadata): ColumnTraits => {
    if (!instances.has(metadata.target)) {
      instances.set(
        metadata.target,
        typeof metadata.target === "function"
          ? new (metadata.target as new () => BaseModel)()
          : null,
      );
    }

    const tableColumn: TableColumnMetadata | undefined = instances
      .get(metadata.target)
      ?.getTableColumnMetadata?.(column.propertyName);

    return {
      type: tableColumn?.type,
      isEncrypted: Boolean(tableColumn?.encrypted),
    };
  };
}

async function metadataOf(
  entities: Array<unknown>,
): Promise<ReadonlyArray<EntityMetadata>> {
  // Metadata is built without connecting to any database.
  const dataSource: DataSource = new DataSource({
    type: "postgres",
    entities: entities as Array<() => void>,
  });

  await (
    dataSource as unknown as { buildMetadatas: () => Promise<void> }
  ).buildMetadatas();

  return dataSource.entityMetadatas;
}

function isAllowed(finding: Finding, allowed: AllowedKey): boolean {
  return (
    finding.table === allowed.table &&
    finding.column === allowed.column &&
    finding.problem === allowed.problem
  );
}

// "StatusPage.overviewPageDescription: index (text a person writes)".
function summaryOf(finding: Finding): string {
  return `${finding.table}.${finding.column}: ${finding.kind} (${finding.problem})`;
}

describe("no model indexes text a person writes, or a ciphertext (#12210)", () => {
  let metadatas: ReadonlyArray<EntityMetadata> = [];
  let traitsOf: TraitsOf;
  let findings: Array<Finding> = [];

  beforeAll(async () => {
    metadatas = await metadataOf(Entities);
    traitsOf = traitsOfModels();
    findings = findIndexedTextAndCiphertext(metadatas, traitsOf);
    // Every model, compiled and read: over the 5 s default on a busy runner.
  }, 300_000);

  // Each column of the models whose traits hold, as "Table.column".
  const columnsWhere: (
    holds: (traits: ColumnTraits) => boolean,
  ) => Array<string> = (
    holds: (traits: ColumnTraits) => boolean,
  ): Array<string> => {
    return metadatas.flatMap((metadata: EntityMetadata): Array<string> => {
      return metadata.columns
        .filter((column: ColumnMetadata): boolean => {
          return holds(traitsOf(metadata, column));
        })
        .map((column: ColumnMetadata): string => {
          return `${metadata.tableName}.${column.databaseName}`;
        });
    });
  };

  test("no index or unique key holds text a person writes, or a ciphertext", () => {
    expect(
      findings
        .filter((finding: Finding): boolean => {
          return !ALLOWED.some((allowed: AllowedKey): boolean => {
            return isAllowed(finding, allowed);
          });
        })
        .map(summaryOf),
    ).toEqual([]);
  });

  test("every allowed key is still declared and still flagged", () => {
    expect(
      ALLOWED.filter((allowed: AllowedKey): boolean => {
        return !findings.some((finding: Finding): boolean => {
          return isAllowed(finding, allowed);
        });
      }),
    ).toEqual([]);
  });

  test("the check reads the models' own column types: it sees the Markdown columns #12210 unindexed, and the encrypted keys", () => {
    const markdown: Array<string> = columnsWhere(
      (traits: ColumnTraits): boolean => {
        return traits.type === TableColumnType.Markdown;
      },
    );
    const encrypted: Array<string> = columnsWhere(
      (traits: ColumnTraits): boolean => {
        return traits.isEncrypted;
      },
    );

    expect(markdown).toEqual(
      expect.arrayContaining([
        "AlertStateTimeline.rootCause",
        "AlertEpisodeStateTimeline.rootCause",
        "IncidentEpisodeStateTimeline.rootCause",
        "AlertNoteTemplate.note",
        "IncidentNoteTemplate.note",
        "ScheduledMaintenanceNoteTemplate.note",
        "IncidentPostmortemTemplate.postmortemNote",
        "StatusPage.overviewPageDescription",
      ]),
    );
    expect(encrypted).toEqual(
      expect.arrayContaining([
        "Monitor.serverMonitorSecretKey",
        "Monitor.incomingRequestSecretKey",
        "Monitor.incomingEmailSecretKey",
        "TelemetryIngestionKey.secretKey",
        "IoTDeviceCredential.secretKey",
        "StatusPage.embeddedOverallStatusToken",
        "Probe.key",
      ]),
    );
    expect(markdown.length).toBeGreaterThan(50);
    expect(encrypted.length).toBeGreaterThan(20);
  });

  test("a key looked up as written is indexed by itself, only while it is stored so: the partial index says the condition the lookup says", () => {
    const partial: Array<string> = metadatas.flatMap(
      (metadata: EntityMetadata): Array<string> => {
        return metadata.indices
          .filter((index: IndexMetadata): boolean => {
            return (
              index.columns.length === 1 &&
              index.where ===
                getNotEncryptedSql(`"${index.columns[0]!.databaseName}"`)
            );
          })
          .map((index: IndexMetadata): string => {
            return `${metadata.tableName}.${index.columns[0]!.databaseName}`;
          });
      },
    );

    expect(partial.sort()).toEqual([
      "Monitor.incomingEmailSecretKey",
      "Monitor.incomingRequestSecretKey",
      "Monitor.serverMonitorSecretKey",
      "TelemetryIngestionKey.secretKey",
    ]);
  });
});

/*
 * WHAT THE CHECK SEES, on entities of its own. Their traits are given here:
 * the check reads them from the models' TableColumn metadata.
 */

@Unique(["body"])
@Entity({ name: "IndexedTextGuardFreeText" })
class FreeText {
  @PrimaryGeneratedColumn("uuid")
  public _id?: string;

  @Index()
  @Column({ type: "text" })
  public note?: string;

  @Column({ type: "text" })
  public body?: string;

  @Index(["script", "name"])
  @Column({ type: "text" })
  public script?: string;

  // Short text, a person's or not, is no finding.
  @Index()
  @Column({ type: "varchar" })
  public name?: string;
}

@Entity({ name: "IndexedTextGuardCiphertext" })
class Ciphertext {
  @PrimaryGeneratedColumn("uuid")
  public _id?: string;

  // Every ciphertext in it.
  @Index()
  @Column({ type: "text" })
  public secret?: string;

  // Partial on something else: every ciphertext not deleted.
  @Index({ where: '"deletedAt" IS NULL' })
  @Column({ type: "text" })
  public token?: string;

  // A unique key cannot leave the ciphertext out.
  @Column({ type: "text", unique: true })
  public apiKey?: string;

  // Only the keys stored as written: no finding.
  @Index({ where: getNotEncryptedSql('"secretKey"') })
  @Column({ type: "text" })
  public secretKey?: string;

  // A lookup hash, not encrypted: no finding.
  @Index()
  @Column({ type: "varchar" })
  public secretKeyHash?: string;

  @Column({ type: "timestamptz", nullable: true })
  public deletedAt?: Date;
}

const FIXTURE_TRAITS: Record<string, ColumnTraits> = {
  "IndexedTextGuardFreeText.note": {
    type: TableColumnType.Markdown,
    isEncrypted: false,
  },
  "IndexedTextGuardFreeText.body": {
    type: TableColumnType.HTML,
    isEncrypted: false,
  },
  "IndexedTextGuardFreeText.script": {
    type: TableColumnType.JavaScript,
    isEncrypted: false,
  },
  "IndexedTextGuardFreeText.name": {
    type: TableColumnType.ShortText,
    isEncrypted: false,
  },
  "IndexedTextGuardCiphertext.secret": {
    type: TableColumnType.ObjectID,
    isEncrypted: true,
  },
  "IndexedTextGuardCiphertext.token": {
    type: TableColumnType.ShortText,
    isEncrypted: true,
  },
  "IndexedTextGuardCiphertext.apiKey": {
    type: TableColumnType.ShortText,
    isEncrypted: true,
  },
  "IndexedTextGuardCiphertext.secretKey": {
    type: TableColumnType.ObjectID,
    isEncrypted: true,
  },
  "IndexedTextGuardCiphertext.secretKeyHash": {
    type: TableColumnType.HashedString,
    isEncrypted: false,
  },
};

function fixtureTraits(
  metadata: EntityMetadata,
  column: ColumnMetadata,
): ColumnTraits {
  return (
    FIXTURE_TRAITS[`${metadata.tableName}.${column.databaseName}`] || {
      type: undefined,
      isEncrypted: false,
    }
  );
}

describe("what the check flags, on entities of its own", () => {
  test("an index or a unique key on text a person writes, whichever column of it the text is; not one on short text", async () => {
    expect(
      findIndexedTextAndCiphertext(await metadataOf([FreeText]), fixtureTraits)
        .map(summaryOf)
        .sort(),
    ).toEqual([
      "IndexedTextGuardFreeText.body: unique key (text a person writes)",
      "IndexedTextGuardFreeText.note: index (text a person writes)",
      "IndexedTextGuardFreeText.script: index (text a person writes)",
    ]);
  });

  test("an index or a unique key on an encrypted column, but for a partial index of the values stored as written; not one on a lookup hash", async () => {
    expect(
      findIndexedTextAndCiphertext(
        await metadataOf([Ciphertext]),
        fixtureTraits,
      )
        .map(summaryOf)
        .sort(),
    ).toEqual([
      "IndexedTextGuardCiphertext.apiKey: unique key (ciphertext)",
      "IndexedTextGuardCiphertext.secret: index (ciphertext)",
      "IndexedTextGuardCiphertext.token: index (ciphertext)",
    ]);
  });
});
