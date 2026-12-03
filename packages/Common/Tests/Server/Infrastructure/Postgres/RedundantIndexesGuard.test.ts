import Entities from "../../../../Models/DatabaseModels/Index";
import UNSYNCHRONIZED_INDEX from "../../../../Types/Database/UnsynchronizedIndex";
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
 * NO MODEL DECLARES AN INDEX WHOSE READS ANOTHER INDEX OF ITS TABLE ALREADY
 * SERVES (#12209).
 *
 * WHY
 *
 * A B-tree whose columns lead another B-tree of the same table serves no
 * read the longer one cannot: Postgres reads ("projectId", "name") for
 * "projectId" = $1 - the app's reads, the delete of a project (ON DELETE
 * CASCADE), a sort by it - and an index on the same columns as a unique key
 * is the unique key's own index a second time. Each still costs an entry
 * (and its WAL) on every insert and every update that is not HOT, vacuum
 * work, and room in shared buffers. #12209 dropped 334 of them.
 *
 * WHAT IS FLAGGED
 *
 * From the models' metadata (no database):
 *
 *   - an index whose columns lead another index, unique key or primary key
 *     of its table, or are the same as a unique key's - a unique index only
 *     beside the same uniqueness on the same columns, as a unique index on
 *     fewer columns enforces more;
 *   - an index declared twice (two @Index() on one property, say), which
 *     TypeORM builds once.
 *
 * Only what the models say counts as the longer index: one TypeORM builds
 * from its decorator (synchronized, named by TypeORM, without `where`), a
 * unique key, or the primary key. An index a migration owns
 * (UNSYNCHRONIZED_INDEX) or names by hand may be partial or on an
 * expression its decorator does not say, and TypeORM does not compare an
 * index's predicate with the database's:
 * IDX_INCOMING_CALL_POLICY_ROUTING_PHONE_UNIQUE is declared on
 * "routingPhoneNumber" alone and built WHERE "deletedAt" IS NULL AND
 * "routingPhoneNumber" IS NOT NULL, so IncomingCallPolicy keeps its plain
 * ("routingPhoneNumber") index. A partial index serves only the reads its
 * predicate covers, so it covers nothing here either.
 *
 * TypeORM's own junction tables (@ManyToMany) are left out: it builds an
 * index on each side of one - the first a prefix of the primary key - and
 * would build it again.
 *
 * A finding is fixed by taking the shorter index off the model and passing
 * the DROP INDEX the generator writes to OnlineDdl.dropIndex
 * (SchemaMigrationsOnlineDdl), once the plan of each read it served shows
 * the longer index (DropRedundantIndexesPostgres does that for #12209's).
 */

interface LongerKey {
  kind: "index" | "unique key" | "primary key";
  name: string;
  columns: Array<string>;
  unique: boolean;
}

interface Finding {
  table: string;
  index: string;
  columns: Array<string>;
  problem: "declared twice" | "leads" | "the same as";
  longer?: LongerKey | undefined;
}

/*
 * Indexes allowed to stay anyway, each with why. Keep it short: an entry
 * that no longer matches a finding fails.
 */
interface AllowedIndex {
  table: string;
  columns: Array<string>;
  reason: string;
}

const ALLOWED: ReadonlyArray<AllowedIndex> = [];

function columnsOf(columns: Array<ColumnMetadata>): Array<string> {
  return columns.map((column: ColumnMetadata): string => {
    return column.databaseName;
  });
}

function leads(shorter: Array<string>, longer: Array<string>): boolean {
  return (
    shorter.length <= longer.length &&
    shorter.every((column: string, position: number): boolean => {
      return longer[position] === column;
    })
  );
}

// An index whose definition the models give in full: TypeORM builds it as declared.
function isDeclaredAsBuilt(index: IndexMetadata): boolean {
  return index.synchronize !== false && !index.givenName && !index.where;
}

function findRedundantIndexes(
  metadatas: ReadonlyArray<EntityMetadata>,
): Array<Finding> {
  const findings: Array<Finding> = [];

  for (const metadata of metadatas) {
    // TypeORM's own @ManyToMany tables: it builds their indexes itself.
    if (metadata.tableType === "junction") {
      continue;
    }

    const longerKeys: Array<LongerKey> = [
      ...metadata.indices
        .filter(isDeclaredAsBuilt)
        .map((index: IndexMetadata): LongerKey => {
          return {
            kind: "index",
            name: index.name,
            columns: columnsOf(index.columns),
            unique: index.isUnique,
          };
        }),
      ...metadata.uniques.map((unique: UniqueMetadata): LongerKey => {
        return {
          kind: "unique key",
          name: unique.name,
          columns: columnsOf(unique.columns),
          unique: true,
        };
      }),
      {
        kind: "primary key",
        name: "primary key",
        columns: columnsOf(metadata.primaryColumns),
        unique: true,
      },
    ];

    const declared: Set<string> = new Set();

    for (const index of metadata.indices) {
      if (index.synchronize !== false && declared.has(index.name)) {
        findings.push({
          table: metadata.tableName,
          index: index.name,
          columns: columnsOf(index.columns),
          problem: "declared twice",
        });
      }

      declared.add(index.name);
    }

    for (const index of metadata.indices.filter(isDeclaredAsBuilt)) {
      const columns: Array<string> = columnsOf(index.columns);

      const longer: LongerKey | undefined = longerKeys.find(
        (key: LongerKey): boolean => {
          if (key.name === index.name || !leads(columns, key.columns)) {
            return false;
          }

          const same: boolean = columns.length === key.columns.length;

          if (index.isUnique) {
            // A unique index enforces itself: only the same key stands in.
            return same && key.unique;
          }

          // Two plain indexes on the same columns are one, declared twice.
          return !same || key.unique;
        },
      );

      if (longer) {
        findings.push({
          table: metadata.tableName,
          index: index.name,
          columns,
          problem:
            columns.length === longer.columns.length ? "the same as" : "leads",
          longer,
        });
      }
    }
  }

  return findings;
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

function isAllowed(finding: Finding, allowed: AllowedIndex): boolean {
  return (
    finding.table === allowed.table &&
    finding.columns.join(",") === allowed.columns.join(",")
  );
}

// "projectId: leads index", "slug: the same as unique key".
function summaryOf(finding: Finding): string {
  return `${finding.columns.join(",")}: ${finding.problem}${
    finding.longer ? ` ${finding.longer.kind}` : ""
  }`;
}

describe("no model declares an index another index of its table already serves (#12209)", () => {
  let metadatas: ReadonlyArray<EntityMetadata> = [];
  let findings: Array<Finding> = [];

  beforeAll(async () => {
    metadatas = await metadataOf(Entities);
    findings = findRedundantIndexes(metadatas);
    // Every model, compiled and read: over the 5 s default on a busy runner.
  }, 300_000);

  test("every index of every model serves a read no other index of its table serves", () => {
    expect(
      findings.filter((finding: Finding): boolean => {
        return !ALLOWED.some((allowed: AllowedIndex): boolean => {
          return isAllowed(finding, allowed);
        });
      }),
    ).toEqual([]);
  });

  test("every allowed index is still declared and still flagged", () => {
    expect(
      ALLOWED.filter((allowed: AllowedIndex): boolean => {
        return !findings.some((finding: Finding): boolean => {
          return isAllowed(finding, allowed);
        });
      }),
    ).toEqual([]);
  });

  test("the check reads the models: it sees their indexes, unique keys and junction tables", () => {
    const tables: Array<string> = metadatas.map(
      (metadata: EntityMetadata): string => {
        return metadata.tableName;
      },
    );

    expect(tables.length).toBeGreaterThan(500);
    expect(
      metadatas.some((metadata: EntityMetadata): boolean => {
        return metadata.tableType === "junction";
      }),
    ).toBe(true);
    expect(
      metadatas.some((metadata: EntityMetadata): boolean => {
        return metadata.uniques.length > 0;
      }),
    ).toBe(true);
  });

  test("IncomingCallPolicy keeps its plain routing phone number index: the unique one is partial in the database", () => {
    const policy: EntityMetadata | undefined = metadatas.find(
      (metadata: EntityMetadata): boolean => {
        return metadata.tableName === "IncomingCallPolicy";
      },
    );

    expect(
      policy!.indices
        .filter((index: IndexMetadata): boolean => {
          return columnsOf(index.columns).join(",") === "routingPhoneNumber";
        })
        .map((index: IndexMetadata): string => {
          return index.givenName || "named by TypeORM";
        })
        .sort(),
    ).toEqual([
      "IDX_INCOMING_CALL_POLICY_ROUTING_PHONE_UNIQUE",
      "named by TypeORM",
    ]);
  });
});

/*
 * WHAT THE CHECK SEES, on entities of its own.
 */

@Index(["projectId", "name"])
@Entity({ name: "RedundantIndexesGuardPrefix" })
class LeadsComposite {
  @PrimaryGeneratedColumn("uuid")
  public _id?: string;

  @Index()
  @Column({ type: "uuid" })
  public projectId?: string;

  @Column({ type: "varchar" })
  public name?: string;
}

@Index(["projectId", "name"], { unique: true })
@Entity({ name: "RedundantIndexesGuardPrefixOfUnique" })
class LeadsUniqueComposite {
  @PrimaryGeneratedColumn("uuid")
  public _id?: string;

  @Index()
  @Column({ type: "uuid" })
  public projectId?: string;

  @Column({ type: "varchar" })
  public name?: string;
}

@Unique(["projectId", "name"])
@Entity({ name: "RedundantIndexesGuardPrefixOfUniqueKey" })
class LeadsUniqueKey {
  @PrimaryGeneratedColumn("uuid")
  public _id?: string;

  @Index()
  @Column({ type: "uuid" })
  public projectId?: string;

  @Column({ type: "varchar" })
  public name?: string;
}

@Entity({ name: "RedundantIndexesGuardBesideUniqueColumn" })
class BesideUniqueColumn {
  @PrimaryGeneratedColumn("uuid")
  public _id?: string;

  // As fifteen slugs and a token had it.
  @Index()
  @Column({ type: "varchar", unique: true })
  public slug?: string;

  // As four session tables' refresh tokens and a license key had it.
  @Index({ unique: true })
  @Column({ type: "varchar", unique: true })
  public refreshToken?: string;
}

@Entity({ name: "RedundantIndexesGuardTwice" })
class DeclaredTwice {
  @PrimaryGeneratedColumn("uuid")
  public _id?: string;

  // As ScheduledMaintenance's next notification time had it.
  @Index()
  @Index()
  @Column({ type: "timestamptz" })
  public nextNotificationAt?: Date;
}

@Index("IDX_REDUNDANT_GUARD_BY_HAND", ["projectId", "name"])
@Index(
  "IDX_REDUNDANT_GUARD_MIGRATION_OWNED",
  ["teamId", "name"],
  UNSYNCHRONIZED_INDEX,
)
@Index(["ownerId", "name"], { where: `"deletedAt" IS NULL` })
@Index(["name", "groupId"])
@Index(["labelId", "name"])
@Entity({ name: "RedundantIndexesGuardKept" })
class Kept {
  @PrimaryGeneratedColumn("uuid")
  public _id?: string;

  // Its longer index is named by hand: the models may not say what it is.
  @Index()
  @Column({ type: "uuid" })
  public projectId?: string;

  // Its longer index is a migration's own.
  @Index()
  @Column({ type: "uuid" })
  public teamId?: string;

  // Its longer index is partial: it serves only the rows not deleted.
  @Index()
  @Column({ type: "uuid" })
  public ownerId?: string;

  // ("name", "groupId") does not lead with it.
  @Index()
  @Column({ type: "uuid" })
  public groupId?: string;

  // Unique on its own: ("labelId", "name") enforces less.
  @Index({ unique: true })
  @Column({ type: "uuid" })
  public labelId?: string;

  @Column({ type: "varchar" })
  public name?: string;

  @Column({ type: "timestamptz", nullable: true })
  public deletedAt?: Date;
}

describe("what the check flags, on entities of its own", () => {
  test.each([
    ["leads a composite index", LeadsComposite, "projectId: leads index"],
    [
      "leads a unique composite index",
      LeadsUniqueComposite,
      "projectId: leads index",
    ],
    ["leads a unique key", LeadsUniqueKey, "projectId: leads unique key"],
  ])(
    "an @Index() on a column that %s",
    async (_case: string, entity: unknown, summary: string) => {
      expect(
        findRedundantIndexes(await metadataOf([entity])).map(summaryOf),
      ).toEqual([summary]);
    },
  );

  test("an index on a unique column, plain or unique: the same as its unique key", async () => {
    expect(
      findRedundantIndexes(await metadataOf([BesideUniqueColumn]))
        .map(summaryOf)
        .sort(),
    ).toEqual([
      "refreshToken: the same as unique key",
      "slug: the same as unique key",
    ]);
  });

  test("an index declared twice", async () => {
    expect(
      findRedundantIndexes(await metadataOf([DeclaredTwice])).map(summaryOf),
    ).toEqual(["nextNotificationAt: declared twice"]);
  });

  test("not one whose longer index is named by hand, a migration's own or partial, nor one whose column does not lead, nor a unique one beside a longer key", async () => {
    expect(findRedundantIndexes(await metadataOf([Kept]))).toEqual([]);
  });
});
