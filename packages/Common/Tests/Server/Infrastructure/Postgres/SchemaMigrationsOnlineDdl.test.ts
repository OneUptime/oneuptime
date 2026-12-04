import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * No new migration may build an index, validate a foreign key or drop an
 * index on a table that already exists while blocking that table's readers
 * or writers.
 *
 * WHY
 *
 * A migration holds every lock it takes until it commits, and what
 * `npm run generate-postgres-migration` writes for an existing table holds
 * strong ones:
 *
 *   CREATE INDEX ... ON "Monitor"           SHARE on "Monitor", for the build
 *   ALTER TABLE "Monitor" ADD CONSTRAINT    SHARE ROW EXCLUSIVE on "Monitor"
 *     ... FOREIGN KEY ... REFERENCES "User" and "User", while every row of
 *                                           "Monitor" is checked
 *   DROP INDEX "public"."IDX_..."           ACCESS EXCLUSIVE on the index's
 *     (what an @Index taken off a model     table - no reads either - from
 *     generates)                            the moment it asks for it
 *
 * 1797200000000-AddArchiveToMoreResources (14.0.13) did the first two, on
 * "Monitor" and four more tables, inside one transaction that also held
 * ACCESS EXCLUSIVE on all five - on the table every probe result, heartbeat
 * and cron tick writes. SchemaMigrationRunner now bounds how long a migration
 * WAITS for its locks; nothing but the migration itself can bound how long it
 * HOLDS them. A plain DROP INDEX is quick once it has its lock, but it waits
 * behind every transaction using the table, every read and write that comes
 * after it queues behind it, and in a migration's transaction it then keeps
 * the table unreadable until the migration commits: through every slow
 * statement after it.
 *
 * WHAT TO DO INSTEAD
 *
 * Move those statements into a migration of their own with
 * `public transaction: boolean = false;`, and pass each, exactly as
 * generated, to OnlineDdl (Server/Infrastructure/Postgres/OnlineDdl.ts):
 *
 *   OnlineDdl.createIndex(queryRunner, `CREATE INDEX ...`)
 *     builds it with CREATE INDEX CONCURRENTLY;
 *   OnlineDdl.addForeignKey(queryRunner, `ALTER TABLE ... FOREIGN KEY ...`)
 *     adds it NOT VALID and validates it separately;
 *   OnlineDdl.replaceForeignKey(queryRunner, `ALTER TABLE ... FOREIGN KEY ...`)
 *     changes an existing key (its ON DELETE, say): the generator's DROP and
 *     this ADD swapped in one statement, NOT VALID, then validated;
 *   OnlineDdl.dropIndex(queryRunner, `DROP INDEX "public"."IDX_..."`)
 *     drops it with DROP INDEX CONCURRENTLY.
 *
 * None of them blocks reads or writes. A table created in the same migration
 * is empty, so building on it is instant and needs nothing of this. Nor does
 * an index dropped from a table that the same migration's transaction locks
 * ACCESS EXCLUSIVE anyway (an ALTER TABLE of it, as the generator writes when
 * the index goes with its column; DROP TABLE): dropping it online would
 * change nothing.
 *
 * Each of those needs `transaction = false`: createIndex and addForeignKey
 * refuse to run in a transaction, CONCURRENTLY cannot, and dropIndex, which
 * TypeORM's down() needs inside one, drops the index with a plain DROP INDEX
 * there - so a new migration whose up() runs one without it is flagged too.
 *
 * HOW IT IS CHECKED
 *
 * Statically: every SQL string literal in a migration's up() (and in the
 * helpers up() calls - everything in the file but down()) is read, except
 * the ones handed to OnlineDdl, and the shapes above are flagged when their
 * table is not CREATEd in the same file. A DROP INDEX names only its index:
 * its table is the one the CREATE INDEX of that name in any migration file
 * (its own down() included) builds it on, and one that no migration builds is
 * flagged, as is one whose name a template fills in. Migrations registered
 * up to NEWEST_MIGRATION_BEFORE_THE_RULE are history, not checked; the cases
 * at the bottom show what the rule would have said about some of them.
 *
 * REWRITES AND SCANS UNDER THE TABLE'S LOCK (#12731)
 *
 * An index or a key is not the only thing that reads a whole table. These
 * ALTER TABLE forms take ACCESS EXCLUSIVE on an existing table - no reads or
 * writes - and then rewrite every row, or read every row to check it, before
 * they let go:
 *
 *   ALTER COLUMN "c" TYPE <type>      rewrites the table, unless the new type
 *                                     is binary-compatible with the old one -
 *                                     a character varying made no shorter, or
 *                                     turned into text - and a USING only
 *                                     casts the column to it. The old type is
 *                                     read off down(), which changes it back.
 *                                     Made shorter, or text given a limit,
 *                                     every value is checked against the new
 *                                     length as the table is rewritten
 *   ALTER COLUMN "c" SET NOT NULL     reads every row to check it
 *   ADD CONSTRAINT ... CHECK (...)    reads every row to check it, unless
 *                                     NOT VALID
 *   ADD CONSTRAINT ... UNIQUE,        builds its index, unless USING INDEX one
 *     PRIMARY KEY or EXCLUDE          already built (EXCLUDE cannot)
 *   ADD "c" ... DEFAULT <volatile>    rewrites the table, filling each row's
 *     (gen_random_uuid(), a serial,   value in turn; a constant or now() is
 *     an identity, a stored           kept once, in the catalogue, and rewrites
 *     generated column)               nothing
 *
 * A migration keeps that lock until it commits, so on a large table each is
 * an outage for as long as the rewrite or the scan takes. findRewritesAndScans
 * flags them in up() when their table is not created in the same file, in
 * the migrations registered after NEWEST_MIGRATION_BEFORE_THE_REWRITE_RULE,
 * and says what to do instead.
 *
 * A DELIBERATE EXCEPTION
 *
 * Some are fine: a table that holds a handful of rows on every install, a
 * SET NOT NULL that a validated CHECK ("c" IS NOT NULL) lets Postgres skip.
 * Name the statement in ALLOWED, with the migration, the reason by name
 * (ALLOWED_REASONS) and a sentence of why. An entry that no longer matches a
 * statement the rules flag fails, so none outlives its migration.
 */

const MIGRATION_DIRECTORY: string = path.join(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

/*
 * The newest migration registered when this rule was added. Everything up to
 * it has shipped, or is about to, as written. (The DROP INDEX half came
 * later, and flags none of the migrations after this one.)
 */
const NEWEST_MIGRATION_BEFORE_THE_RULE: number = 1798700000000;

/*
 * The newest migration registered before the epic's (#12129) when the
 * rewrite and scan rule was added (#12731). The 67 registered after it then,
 * the epic's, are held to it, and pass; the ones up to it have shipped, as
 * written.
 */
const NEWEST_MIGRATION_BEFORE_THE_REWRITE_RULE: number = 1809188410000;

/*
 * Why a migration may run a statement the rules flag, by name: what makes
 * it hold its lock no longer than an instant.
 */
type AllowedReason =
  | "smallTable"
  | "binaryCompatibleType"
  | "validatedNotNullCheck";

const ALLOWED_REASONS: Record<AllowedReason, string> = {
  smallTable:
    "the table holds a handful of rows on every install - settings, a catalogue - so the rewrite or scan is over before anything queues behind it",
  binaryCompatibleType:
    "the new type is binary-compatible with the old one in a way this check cannot read (a numeric given more precision, say), so Postgres neither rewrites nor scans the table",
  validatedNotNullCheck:
    'a validated CHECK ("c" IS NOT NULL) on the column, added NOT VALID and validated without a transaction, lets SET NOT NULL skip its scan (Postgres 12 and later)',
};

interface AllowedBlockingDdl {
  migration: string;
  statement: RegExp;
  // The reason, by name.
  because: AllowedReason;
  // And in a sentence of its own: the table, the column, why.
  reason: string;
}

/*
 * New migrations allowed to break the rules anyway - say a table that holds a
 * handful of rows on every install - each with the statement it may run, the
 * reason by name and why. Keep it short; an entry that no longer matches
 * anything fails.
 */
const ALLOWED: ReadonlyArray<AllowedBlockingDdl> = [];

interface BlockingDdl {
  statement: string;
  problem: string;
}

const ONLINE_DDL_CALLS: ReadonlyArray<string> = [
  "OnlineDdl.createIndex",
  "OnlineDdl.addForeignKey",
  // Swaps a foreign key in one statement, NOT VALID, then validates it.
  "OnlineDdl.replaceForeignKey",
  "OnlineDdl.dropIndex",
];

interface MigrationSource {
  /* The SQL literals of up() and its helpers, minus OnlineDdl's own. */
  upLiterals: Array<string>;
  /* The SQL literals of down(): what each change of up() is changed back to. */
  downLiterals: Array<string>;
  /* Every SQL literal of the file: down() and OnlineDdl's arguments too. */
  everyLiteral: Array<string>;
  /* The OnlineDdl calls of up() and its helpers, as written. */
  onlineDdlCalls: Array<string>;
  /* Whether TypeORM runs its up() in a transaction: no `transaction = false`. */
  runsInTransaction: boolean;
}

function readMigration(source: string): MigrationSource {
  const file: ts.SourceFile = ts.createSourceFile(
    "migration.ts",
    source,
    ts.ScriptTarget.Latest,
    true,
  );
  const migration: MigrationSource = {
    upLiterals: [],
    downLiterals: [],
    everyLiteral: [],
    onlineDdlCalls: [],
    runsInTransaction: true,
  };

  function visit(node: ts.Node, inUp: boolean, inDown: boolean = false): void {
    if (ts.isMethodDeclaration(node) && node.name.getText(file) === "down") {
      ts.forEachChild(node, (child: ts.Node) => {
        visit(child, false, true);
      });
      return;
    }

    if (
      ts.isPropertyDeclaration(node) &&
      node.name.getText(file) === "transaction" &&
      node.initializer?.kind === ts.SyntaxKind.FalseKeyword
    ) {
      migration.runsInTransaction = false;
    }

    if (
      ts.isCallExpression(node) &&
      ONLINE_DDL_CALLS.includes(node.expression.getText(file))
    ) {
      if (inUp) {
        migration.onlineDdlCalls.push(node.getText(file));
      }
      // Its statements run online; whatever else the call holds does not.
      node.arguments.forEach((argument: ts.Expression) => {
        if (isSqlLiteral(argument)) {
          migration.everyLiteral.push(literalText(argument));
        } else {
          visit(argument, inUp);
        }
      });
      return;
    }

    if (isSqlLiteral(node)) {
      migration.everyLiteral.push(literalText(node));
      if (inUp) {
        migration.upLiterals.push(literalText(node));
      }
      if (inDown) {
        migration.downLiterals.push(literalText(node));
      }
      return;
    }

    ts.forEachChild(node, (child: ts.Node) => {
      visit(child, inUp, inDown);
    });
  }

  visit(file, true);

  return migration;
}

function isSqlLiteral(node: ts.Node): boolean {
  return (
    ts.isStringLiteral(node) ||
    ts.isNoSubstitutionTemplateLiteral(node) ||
    ts.isTemplateExpression(node)
  );
}

/* A template's substitutions read as ${...}: their value is not known here. */
function literalText(node: ts.Node): string {
  if (ts.isTemplateExpression(node)) {
    return (
      node.head.text +
      node.templateSpans
        .map((span: ts.TemplateSpan): string => {
          return "${...}" + span.literal.text;
        })
        .join("")
    );
  }

  return (node as ts.StringLiteral | ts.NoSubstitutionTemplateLiteral).text;
}

/* Each statement of the literals, on one line. */
function statementsOf(literals: Array<string>): Array<string> {
  return literals
    .flatMap((literal: string): Array<string> => {
      return literal.split(";");
    })
    .map((statement: string): string => {
      return statement.replace(/\s+/g, " ").trim();
    })
    .filter(Boolean);
}

const TABLE: string = `((?:"[^"]+"\\.)?"[^"]+"|\\$\\{\\.\\.\\.\\})`;

/* An index, as a DROP INDEX names it: "IDX_..." or "public"."IDX_...". */
const INDEX: string = `(?:"[^"]+"\\.)?"[^"]+"`;

const NOT_VALID: RegExp = /\bNOT VALID\b/i;

const DROP_INDEX: RegExp = /^DROP INDEX\b/i;

const READABLE_DROP_INDEX: RegExp = new RegExp(
  `^DROP INDEX (CONCURRENTLY )?(?:IF EXISTS )?(${INDEX}(?:, ?${INDEX})*)(?: CASCADE| RESTRICT)?$`,
  "i",
);

const NAMED_CREATE_INDEX: RegExp = new RegExp(
  `^CREATE (?:UNIQUE )?INDEX (?:CONCURRENTLY )?(?:IF NOT EXISTS )?("[^"]+") ON (?:ONLY )?${TABLE}`,
  "i",
);

const ONLINE_STATEMENT: RegExp =
  /^(?:CREATE (?:UNIQUE )?INDEX|DROP INDEX) CONCURRENTLY\b/i;

/*
 * Statements that take ACCESS EXCLUSIVE on their table, which a migration's
 * transaction then keeps until it commits: the ALTER TABLE forms the
 * generator writes for a column or a constraint (ADD "column", DROP COLUMN,
 * ALTER COLUMN, RENAME, DROP CONSTRAINT, ADD CONSTRAINT ... UNIQUE, PRIMARY
 * KEY or CHECK), DROP TABLE and TRUNCATE. Not the forms that take less:
 * ADD CONSTRAINT ... FOREIGN KEY (SHARE ROW EXCLUSIVE), VALIDATE CONSTRAINT,
 * SET STATISTICS, SET (...) and RESET (...) (SHARE UPDATE EXCLUSIVE).
 */
const LOCKS_TABLE: ReadonlyArray<RegExp> = [
  new RegExp(
    `^ALTER TABLE (?:ONLY )?${TABLE} (?:ADD (?:COLUMN )?(?:IF NOT EXISTS )?"|DROP COLUMN |RENAME |DROP CONSTRAINT |ADD CONSTRAINT "[^"]+" (?:UNIQUE|PRIMARY KEY|CHECK)\\b|ALTER COLUMN "[^"]+" (?!SET STATISTICS\\b|SET \\(|RESET \\())`,
    "i",
  ),
  new RegExp(`^DROP TABLE (?:IF EXISTS )?${TABLE}`, "i"),
  new RegExp(`^TRUNCATE (?:TABLE )?(?:ONLY )?${TABLE}`, "i"),
];

/*
 * "Monitor" for "Monitor" and "public"."Monitor"; "IDX_x" for
 * "public"."IDX_x"; ${...} for "${...}" (a template's substitution, whose
 * dots are not a schema's).
 */
function objectName(quoted: string): string {
  const last: RegExpMatchArray | null = quoted.match(/"([^"]+)"$/);
  return last && last[1] ? last[1] : quoted;
}

/* Index name -> the tables a CREATE INDEX of that name builds it on. */
type IndexTables = Map<string, Set<string>>;

function addIndexTables(tables: IndexTables, literals: Array<string>): void {
  for (const statement of statementsOf(literals)) {
    const match: RegExpMatchArray | null = statement.match(NAMED_CREATE_INDEX);

    if (
      !match ||
      !match[1] ||
      !match[2] ||
      match[1].includes("${...}") ||
      match[2].includes("${...}")
    ) {
      continue;
    }

    const name: string = objectName(match[1]);
    const built: Set<string> = tables.get(name) || new Set();
    built.add(objectName(match[2]));
    tables.set(name, built);
  }
}

const MIGRATION_FILE: RegExp = /^\d{13}-.+\.ts$/;

const MIGRATION_FILES: Array<string> = fs
  .readdirSync(MIGRATION_DIRECTORY)
  .filter((file: string): boolean => {
    return MIGRATION_FILE.test(file);
  });

/*
 * Every index any migration file builds, and on which table: what a DROP
 * INDEX of it, which names only the index, drops it from.
 */
const INDEX_TABLES: IndexTables = new Map();

for (const file of MIGRATION_FILES) {
  addIndexTables(INDEX_TABLES, readMigration(sourceOfFile(file)).everyLiteral);
}

function findBlockingDdl(
  source: string,
  indexTables: IndexTables = INDEX_TABLES,
): Array<BlockingDdl> {
  const migration: MigrationSource = readMigration(source);
  const statements: Array<string> = statementsOf(migration.upLiterals);

  const created: Set<string> = new Set();
  const locked: Set<string> = new Set();

  for (const statement of statements) {
    const match: RegExpMatchArray | null = statement.match(
      new RegExp(`^CREATE TABLE (?:IF NOT EXISTS )?${TABLE}`, "i"),
    );
    if (match && match[1]) {
      created.add(objectName(match[1]));
    }

    for (const locks of LOCKS_TABLE) {
      const lockedTable: RegExpMatchArray | null = statement.match(locks);
      if (lockedTable && lockedTable[1]) {
        locked.add(objectName(lockedTable[1]));
      }
    }
  }

  // This file's own CREATE INDEX statements first: its down() builds again what its up() drops.
  const ownIndexTables: IndexTables = new Map();
  addIndexTables(ownIndexTables, migration.everyLiteral);

  const tablesOfIndex: (name: string) => Set<string> = (
    name: string,
  ): Set<string> => {
    return ownIndexTables.get(name) || indexTables.get(name) || new Set();
  };

  const found: Array<BlockingDdl> = [];

  for (const statement of statements) {
    const index: RegExpMatchArray | null = statement.match(
      new RegExp(
        `^CREATE (?:UNIQUE )?INDEX (CONCURRENTLY )?(?:IF NOT EXISTS )?(?:"[^"]+" )?ON (?:ONLY )?${TABLE}`,
        "i",
      ),
    );

    if (index && !index[1] && index[2] && !created.has(objectName(index[2]))) {
      found.push({
        statement,
        problem: `builds an index on ${index[2]}, which already exists, holding SHARE on it - no writes - for the whole build. Use OnlineDdl.createIndex in a migration with transaction = false.`,
      });
      continue;
    }

    const foreignKey: RegExpMatchArray | null = statement.match(
      new RegExp(
        `^ALTER TABLE (?:ONLY )?${TABLE} ADD CONSTRAINT "[^"]+" FOREIGN KEY .*REFERENCES ${TABLE}`,
        "i",
      ),
    );

    if (
      foreignKey &&
      foreignKey[1] &&
      !NOT_VALID.test(statement) &&
      !created.has(objectName(foreignKey[1]))
    ) {
      found.push({
        statement,
        problem: `adds a foreign key to ${foreignKey[1]}, which already exists, checking every row of it while holding SHARE ROW EXCLUSIVE on it and on ${foreignKey[2]} - no writes to either. Use OnlineDdl.addForeignKey in a migration with transaction = false.`,
      });
      continue;
    }

    if (DROP_INDEX.test(statement)) {
      found.push(
        ...findBlockingDropIndex(statement, {
          created,
          locked,
          runsInTransaction: migration.runsInTransaction,
          tablesOfIndex,
        }),
      );
    }
  }

  if (migration.runsInTransaction) {
    const online: Array<string> = [
      ...migration.onlineDdlCalls,
      ...statements.filter((statement: string): boolean => {
        return ONLINE_STATEMENT.test(statement);
      }),
    ];

    for (const statement of online) {
      found.push({
        statement: statement.replace(/\s+/g, " "),
        problem: `runs this in up() in a transaction: OnlineDdl.createIndex and OnlineDdl.addForeignKey refuse to, CONCURRENTLY cannot, and OnlineDdl.dropIndex drops the index with a plain DROP INDEX there, holding ACCESS EXCLUSIVE on its table until the migration commits. Give the migration \`public transaction: boolean = false;\`.`,
      });
    }
  }

  return found;
}

const USE_DROP_INDEX: string =
  "Use OnlineDdl.dropIndex in a migration with transaction = false: it drops the index CONCURRENTLY.";

function findBlockingDropIndex(
  statement: string,
  migration: {
    created: Set<string>;
    locked: Set<string>;
    runsInTransaction: boolean;
    tablesOfIndex: (name: string) => Set<string>;
  },
): Array<BlockingDdl> {
  const drop: RegExpMatchArray | null = statement.match(READABLE_DROP_INDEX);

  if (!drop || !drop[2]) {
    return [
      {
        statement,
        problem: `drops an index in a form this check cannot read, so it cannot tell whether that blocks a table. Write the statement as the generator does - DROP INDEX "public"."IDX_..." - and ${USE_DROP_INDEX[0]!.toLowerCase()}${USE_DROP_INDEX.slice(1)}`,
      },
    ];
  }

  if (drop[1]) {
    // CONCURRENTLY: online (and outside a transaction, which the check of OnlineDdl's calls asks for).
    return [];
  }

  const found: Array<BlockingDdl> = [];

  for (const quotedIndex of drop[2].match(new RegExp(INDEX, "g")) || []) {
    const name: string = objectName(quotedIndex);

    if (name.includes("${...}")) {
      found.push({
        statement,
        problem: `drops an index whose name a template fills in, so this check cannot tell its table. ${USE_DROP_INDEX}`,
      });
      continue;
    }

    const tables: Set<string> = migration.tablesOfIndex(name);

    if (tables.size === 0) {
      found.push({
        statement,
        problem: `drops ${quotedIndex}, which no migration builds with a CREATE INDEX this check can read, so it cannot tell its table. ${USE_DROP_INDEX}`,
      });
      continue;
    }

    for (const table of tables) {
      const isNew: boolean = migration.created.has(table);
      // The migration's transaction keeps it ACCESS EXCLUSIVE until it commits anyway.
      const isLockedAnyway: boolean =
        migration.runsInTransaction && migration.locked.has(table);

      if (!isNew && !isLockedAnyway) {
        found.push({
          statement,
          problem: `drops ${quotedIndex} from "${table}", which already exists, taking ACCESS EXCLUSIVE on it - no reads or writes - while it waits for the lock, and ${
            migration.runsInTransaction
              ? "then until the migration commits"
              : "while it drops"
          }. ${USE_DROP_INDEX}`,
        });
      }
    }
  }

  return found;
}

/*
 * REWRITES AND SCANS UNDER THE TABLE'S LOCK (#12731): see the top of the
 * file. The generator gathers a table's changes into one ALTER TABLE, its
 * clauses joined by commas, so each clause is read on its own.
 */

// Where an ALTER TABLE's clause ends: before the next clause, or at the end.
const CLAUSE_END: string = `(?=, ?(?:ADD|ALTER|DROP|RENAME|SET|RESET|VALIDATE|OWNER|ENABLE|DISABLE|ATTACH|DETACH|CLUSTER|INHERIT|NO INHERIT|REPLICA|FORCE|NO FORCE)\\b|$)`;

const ALTER_TABLE_HEAD: RegExp = new RegExp(
  `^ALTER TABLE (?:IF EXISTS )?(?:ONLY )?${TABLE} `,
  "i",
);

interface TypeChange {
  column: string;
  type: string;
  using: string | undefined;
}

function typeChanges(statement: string): Array<TypeChange> {
  return Array.from(
    statement.matchAll(
      new RegExp(
        `ALTER COLUMN "([^"]+)" (?:SET DATA )?TYPE (.+?)(?: USING (.+?))?${CLAUSE_END}`,
        "gi",
      ),
    ),
    (match: RegExpMatchArray): TypeChange => {
      return {
        column: match[1]!,
        type: match[2]!.trim(),
        using: match[3]?.trim(),
      };
    },
  );
}

const UNLIMITED_STRING_TYPE: RegExp = /^(?:text|character varying|varchar)$/;

/*
 * The length a character varying holds; null for no limit (text, or
 * character varying without one); undefined for a type that is no string.
 */
function stringLength(type: string): number | null | undefined {
  const normalized: string = type.toLowerCase().replace(/\s+/g, " ").trim();

  if (UNLIMITED_STRING_TYPE.test(normalized)) {
    return null;
  }

  const limited: RegExpMatchArray | null = normalized.match(
    /^(?:character varying|varchar) ?\( ?(\d+) ?\)$/,
  );

  return limited ? Number(limited[1]) : undefined;
}

function sameType(one: string, other: string): boolean {
  return (
    one.toLowerCase().replace(/\s+/g, "") ===
    other.toLowerCase().replace(/\s+/g, "")
  );
}

const CAST: RegExp = /^"?([^"]+?)"?\s*::\s*(.+)$/;

/*
 * USING "c"::<the new type>: it costs what the change costs without it. (It
 * cuts a value too long for a shorter type, where no USING fails on it.)
 */
function castsOnly(change: TypeChange): boolean {
  const cast: RegExpMatchArray | null = (change.using || "").match(CAST);

  return Boolean(
    cast && cast[1] === change.column && sameType(cast[2]!, change.type),
  );
}

/*
 * Whether changing a column from `from` rewrites its table: not when the new
 * type is binary-compatible with the old one - a character varying made no
 * shorter, or turned into text - and USING, if any, only casts the column to
 * it. Made shorter, or text given a limit, every value is checked against
 * the new length as the table is rewritten.
 */
function rewritesTheTable(from: string, change: TypeChange): boolean {
  if (change.using && !castsOnly(change)) {
    return true;
  }

  const fromLength: number | null | undefined = stringLength(from);
  const toLength: number | null | undefined = stringLength(change.type);

  if (fromLength === undefined || toLength === undefined) {
    return !sameType(from, change.type);
  }

  const noShorter: boolean =
    toLength === null || (fromLength !== null && toLength >= fromLength);

  return !noShorter;
}

const SERIAL_TYPE: RegExp = /^(?:small|big)?serial\b/i;
const IDENTITY_COLUMN: RegExp =
  /\bGENERATED (?:ALWAYS|BY DEFAULT) AS IDENTITY\b/i;
const STORED_GENERATED_COLUMN: RegExp =
  /\bGENERATED ALWAYS AS \(.*\) STORED\b/i;
const USING_INDEX: RegExp = /\bUSING INDEX\b/i;

/*
 * Functions Postgres marks volatile, working out their value row by row: a
 * default of one rewrites the table. (now(), CURRENT_TIMESTAMP and
 * txid_current() are stable: worked out once.)
 */
const VOLATILE_DEFAULT: RegExp =
  /\bDEFAULT \(?(gen_random_uuid|uuid_generate_v1mc|uuid_generate_v1|uuid_generate_v4|random|clock_timestamp|timeofday|nextval) ?\(/i;

/*
 * Why a column added this way rewrites its table, or undefined when it
 * does not: a volatile default, a serial, an identity or a stored generated
 * column fills every existing row in turn.
 */
function rowByRowDefault(definition: string): string | undefined {
  const volatile: RegExpMatchArray | null = definition.match(VOLATILE_DEFAULT);

  if (volatile) {
    return `a default worked out row by row (${volatile[1]}())`;
  }

  if (SERIAL_TYPE.test(definition)) {
    return "a serial, whose default is nextval() of its sequence";
  }

  if (IDENTITY_COLUMN.test(definition)) {
    return "an identity, numbered row by row";
  }

  if (STORED_GENERATED_COLUMN.test(definition)) {
    return "a stored generated column, worked out for every row";
  }

  return undefined;
}

const ONE_CLAUSE_HOLDS: string =
  "holding ACCESS EXCLUSIVE on it - no reads or writes - until the migration commits";

function findRewritesAndScans(source: string): Array<BlockingDdl> {
  const migration: MigrationSource = readMigration(source);
  const statements: Array<string> = statementsOf(migration.upLiterals);

  const created: Set<string> = new Set();

  for (const statement of statements) {
    const match: RegExpMatchArray | null = statement.match(
      new RegExp(`^CREATE TABLE (?:IF NOT EXISTS )?${TABLE}`, "i"),
    );
    if (match && match[1]) {
      created.add(objectName(match[1]));
    }
  }

  // Each column's type as down() changes it back: its type before up().
  const typesBefore: Map<string, string> = new Map();

  for (const statement of statementsOf(migration.downLiterals)) {
    const head: RegExpMatchArray | null = statement.match(ALTER_TABLE_HEAD);
    if (!head || !head[1]) {
      continue;
    }
    for (const change of typeChanges(statement)) {
      typesBefore.set(`${objectName(head[1])}.${change.column}`, change.type);
    }
  }

  const found: Array<BlockingDdl> = [];

  for (const statement of statements) {
    const head: RegExpMatchArray | null = statement.match(ALTER_TABLE_HEAD);

    if (!head || !head[1] || created.has(objectName(head[1]))) {
      continue;
    }

    const table: string = head[1];

    for (const change of typeChanges(statement)) {
      const before: string | undefined = typesBefore.get(
        `${objectName(table)}.${change.column}`,
      );

      if (before === undefined) {
        found.push({
          statement,
          problem: `changes the type of "${change.column}" on ${table}, which already exists, to ${change.type}, and its down() does not say from what, so this check cannot tell whether Postgres rewrites the table ${ONE_CLAUSE_HOLDS}. Write down() as the generator does - the same ALTER COLUMN back to the old type - or add a column of the new type, fill it in batches in a data migration and move over to it.`,
        });
        continue;
      }

      if (rewritesTheTable(before, change)) {
        found.push({
          statement,
          problem: `changes the type of "${change.column}" on ${table}, which already exists, from ${before} to ${change.type}${change.using && !castsOnly(change) ? " USING a conversion" : ""}: Postgres rewrites every row ${ONE_CLAUSE_HOLDS}. Add a column of the new type, fill it in batches in a data migration and move over to it; a character varying made no shorter, or turned into text, costs nothing.`,
        });
      }
    }

    for (const notNull of statement.matchAll(
      /ALTER COLUMN "([^"]+)" SET NOT NULL/gi,
    )) {
      found.push({
        statement,
        problem: `sets "${notNull[1]}" NOT NULL on ${table}, which already exists: Postgres reads every row to check it ${ONE_CLAUSE_HOLDS}. Add CHECK ("${notNull[1]}" IS NOT NULL) NOT VALID, VALIDATE CONSTRAINT it in a migration without a transaction - SHARE UPDATE EXCLUSIVE, which no read or write waits for - and then SET NOT NULL skips its scan: name that statement in ALLOWED (validatedNotNullCheck).`,
      });
    }

    for (const constraint of statement.matchAll(
      new RegExp(
        `ADD CONSTRAINT ("[^"]+") (CHECK|UNIQUE|PRIMARY KEY|EXCLUDE)\\b(.*?)${CLAUSE_END}`,
        "gi",
      ),
    )) {
      const kind: string = constraint[2]!.toUpperCase();
      const rest: string = constraint[3] || "";

      if (kind === "CHECK" && !NOT_VALID.test(rest)) {
        found.push({
          statement,
          problem: `adds CHECK constraint ${constraint[1]} to ${table}, which already exists, reading every row to check it ${ONE_CLAUSE_HOLDS}. Add it NOT VALID, and VALIDATE CONSTRAINT it in a migration without a transaction: that checks the rows holding SHARE UPDATE EXCLUSIVE, which no read or write waits for.`,
        });
      }

      if (kind === "EXCLUDE") {
        found.push({
          statement,
          problem: `adds EXCLUDE constraint ${constraint[1]} to ${table}, which already exists, building its index ${ONE_CLAUSE_HOLDS}. No EXCLUDE constraint can take an index already built, so none goes on online: add one only to a table that holds a handful of rows, and name it in ALLOWED (smallTable).`,
        });
      }

      if (
        (kind === "UNIQUE" || kind === "PRIMARY KEY") &&
        !USING_INDEX.test(rest)
      ) {
        found.push({
          statement,
          problem: `adds ${kind} constraint ${constraint[1]} to ${table}, which already exists, building its index ${ONE_CLAUSE_HOLDS}. Build the unique index online first - OnlineDdl.createIndex, given its CREATE UNIQUE INDEX, in a migration without a transaction - then ADD CONSTRAINT ${constraint[1]} ${kind} USING INDEX "...", which takes it as it is${kind === "PRIMARY KEY" ? " (with its columns NOT NULL already: SET NOT NULL reads every row)" : ""}.`,
        });
      }
    }

    for (const column of statement.matchAll(
      new RegExp(
        `ADD (?:COLUMN )?(?:IF NOT EXISTS )?"([^"]+)" (.+?)${CLAUSE_END}`,
        "gi",
      ),
    )) {
      const why: string | undefined = rowByRowDefault(column[2]!);

      if (why) {
        found.push({
          statement,
          problem: `adds "${column[1]}" to ${table}, which already exists, with ${why}: Postgres rewrites every row ${ONE_CLAUSE_HOLDS}. Add it with no default, a constant or now() - kept once, in the catalogue - and fill the existing rows in batches in a data migration.`,
        });
      }
    }
  }

  return found;
}

function timestampOf(name: string): number {
  const match: RegExpMatchArray | null = name.match(/(\d{13})$/);
  return match ? Number(match[1]) : 0;
}

function sourceOf(className: string): string {
  const timestamp: number = timestampOf(className);
  const files: Array<string> = MIGRATION_FILES.filter(
    (file: string): boolean => {
      return file.startsWith(`${timestamp}-`);
    },
  );

  for (const file of files) {
    const source: string = sourceOfFile(file);
    if (new RegExp(`class ${className}\\b`).test(source)) {
      return source;
    }
  }

  throw new Error(`No file in SchemaMigrations declares ${className}.`);
}

function sourceOfFile(file: string): string {
  return fs.readFileSync(path.join(MIGRATION_DIRECTORY, file), "utf8");
}

const REGISTERED: Array<string> = SchemaMigrations.map(
  (migration: unknown): string => {
    return (migration as { name: string }).name;
  },
);

const NEW_MIGRATIONS: Array<string> = REGISTERED.filter(
  (className: string): boolean => {
    return timestampOf(className) > NEWEST_MIGRATION_BEFORE_THE_RULE;
  },
);

const REWRITE_RULE_MIGRATIONS: Array<string> = REGISTERED.filter(
  (className: string): boolean => {
    return timestampOf(className) > NEWEST_MIGRATION_BEFORE_THE_REWRITE_RULE;
  },
);

// What the rules flag in a migration that ALLOWED does not let it run.
function unallowed(
  className: string,
  found: Array<BlockingDdl>,
  allowed: ReadonlyArray<AllowedBlockingDdl> = ALLOWED,
): Array<BlockingDdl> {
  return found.filter((blocking: BlockingDdl): boolean => {
    return !allowed.some((entry: AllowedBlockingDdl): boolean => {
      return (
        entry.migration === className &&
        entry.statement.test(blocking.statement)
      );
    });
  });
}

// Everything the rules flag in a registered migration: both, from their lines on.
function flaggedIn(className: string): Array<BlockingDdl> {
  return [
    ...findBlockingDdl(sourceOf(className)),
    ...(REWRITE_RULE_MIGRATIONS.includes(className)
      ? findRewritesAndScans(sourceOf(className))
      : []),
  ];
}

function statementsFound(found: Array<BlockingDdl>): Array<string> {
  return found.map((blocking: BlockingDdl): string => {
    return blocking.statement;
  });
}

describe("New schema migrations keep existing tables writable", () => {
  test("no new migration builds an index, validates a foreign key or drops an index on an existing table while blocking it", () => {
    const violations: Array<string> = [];

    for (const className of NEW_MIGRATIONS) {
      for (const blocking of unallowed(
        className,
        findBlockingDdl(sourceOf(className)),
      )) {
        violations.push(
          `${className} ${blocking.problem}\n    ${blocking.statement}`,
        );
      }
    }

    expect(violations).toEqual([]);
  });

  test("no new migration rewrites or scans an existing table under its lock (#12731)", () => {
    const violations: Array<string> = [];

    for (const className of REWRITE_RULE_MIGRATIONS) {
      for (const blocking of unallowed(
        className,
        findRewritesAndScans(sourceOf(className)),
      )) {
        violations.push(
          `${className} ${blocking.problem}\n    ${blocking.statement}`,
        );
      }
    }

    expect(violations).toEqual([]);
    // The epic's migrations, every one of them held to it.
    expect(REWRITE_RULE_MIGRATIONS.length).toBeGreaterThanOrEqual(67);
  });

  test("every allowed exception names a new migration, a reason by name and a sentence, and still matches one of its statements", () => {
    for (const entry of ALLOWED) {
      expect(NEW_MIGRATIONS).toContain(entry.migration);
      expect(Object.keys(ALLOWED_REASONS)).toContain(entry.because);
      expect(entry.reason.trim()).not.toBe("");
      expect(
        flaggedIn(entry.migration).some((blocking: BlockingDdl) => {
          return entry.statement.test(blocking.statement);
        }),
      ).toBe(true);
    }
  });

  test("the lines between history and new migrations are registered migrations", () => {
    const timestamps: Array<number> = REGISTERED.map(
      (className: string): number => {
        return timestampOf(className);
      },
    );

    expect(timestamps).toContain(NEWEST_MIGRATION_BEFORE_THE_RULE);
    expect(timestamps).toContain(NEWEST_MIGRATION_BEFORE_THE_REWRITE_RULE);
  });

  test("every migration file it reads indexes from holds a migration: the index of their tables is read from all of them", () => {
    expect(MIGRATION_FILES.length).toBeGreaterThan(900);
    expect(MIGRATION_FILES.length).toBeGreaterThanOrEqual(REGISTERED.length);
    // From a generated down(), with the table schema-qualified as it wrote it.
    expect(INDEX_TABLES.get("IDX_fa102ae5073b428e514cc2ceea")).toEqual(
      new Set(["TelemetryException"]),
    );
    // From a statement handed to OnlineDdl.createIndex.
    expect(INDEX_TABLES.get("IDX_ab947ccdac955be166aa2c5a27")).toEqual(
      new Set(["AIAgentTaskPullRequest"]),
    );
  });

  describe("what the rule says", () => {
    /*
     * The migration of the incident: an index and a validated foreign key
     * on each of five tables people and probes write all day.
     */
    test("about 1797200000000-AddArchiveToMoreResources: ten blocking statements, two on Monitor", () => {
      const found: Array<BlockingDdl> = findBlockingDdl(
        sourceOfFile("1797200000000-AddArchiveToMoreResources.ts"),
      );

      expect(found).toHaveLength(10);
      expect(statementsFound(found)).toEqual(
        expect.arrayContaining([
          'CREATE INDEX "IDX_cdc971b41d78e4bed90a1d611b" ON "Monitor" ("projectId", "isArchived")',
          'ALTER TABLE "Monitor" ADD CONSTRAINT "FK_3e1a5a33af8c38b49ff26a08688" FOREIGN KEY ("archivedByUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION',
        ]),
      );
      expect(found[0]!.problem).toContain("OnlineDdl.createIndex");
    });

    /*
     * Its indexes and foreign keys are all on tables it creates: empty, so
     * instant. (Its foreign key to "Monitor" still takes SHARE ROW EXCLUSIVE
     * on "Monitor" - for an instant, and the wait for it is now bounded.)
     */
    test("about 1797500000000-AddRunbookRuleMatchCriteria: nothing, its tables are new", () => {
      expect(
        findBlockingDdl(
          sourceOfFile("1797500000000-AddRunbookRuleMatchCriteria.ts"),
        ),
      ).toEqual([]);
    });

    test("about 1798300000000-AddLlmLogProjectCreatedAtIndex: nothing, it builds online", () => {
      expect(
        findBlockingDdl(
          sourceOfFile("1798300000000-AddLlmLogProjectCreatedAtIndex.ts"),
        ),
      ).toEqual([]);
    });

    /*
     * An @Index taken off the exceptions table, which every telemetry
     * worker upserts into: its only statement, a plain DROP INDEX in a
     * transaction, queued those upserts behind it while it waited for
     * ACCESS EXCLUSIVE on the table. Its table is named only in its down().
     */
    test("about 1782500000000-OptimizeTelemetryExceptionWritePath: one blocking drop, from TelemetryException", () => {
      const found: Array<BlockingDdl> = findBlockingDdl(
        sourceOfFile("1782500000000-OptimizeTelemetryExceptionWritePath.ts"),
      );

      expect(statementsFound(found)).toEqual([
        'DROP INDEX IF EXISTS "public"."IDX_fa102ae5073b428e514cc2ceea"',
      ]);
      expect(found[0]!.problem).toContain('from "TelemetryException"');
      expect(found[0]!.problem).toContain("until the migration commits");
      expect(found[0]!.problem).toContain("OnlineDdl.dropIndex");
    });

    /*
     * The generator drops an index before it drops or changes the column
     * the index is on, and the ALTER TABLE takes ACCESS EXCLUSIVE on the
     * same table in the same transaction: the drop blocks nothing more.
     */
    test("about 1802850000000-WidenAIAgentTaskPullRequestId: nothing, its transaction recreates the indexed column", () => {
      expect(
        findBlockingDdl(
          sourceOfFile("1802850000000-WidenAIAgentTaskPullRequestId.ts"),
        ),
      ).toEqual([]);
    });

    test("about 1807200000000-AddSecurityCasePrioritiesAndStatuses: nothing, its three drops go with SecurityCase's columns", () => {
      expect(
        findBlockingDdl(
          sourceOfFile("1807200000000-AddSecurityCasePrioritiesAndStatuses.ts"),
        ),
      ).toEqual([]);
    });

    test("about 1809151100000-DropNetworkDeviceLastSeenAtAndProjectIdIndexes: nothing, it drops online", () => {
      expect(
        findBlockingDdl(
          sourceOfFile(
            "1809151100000-DropNetworkDeviceLastSeenAtAndProjectIdIndexes.ts",
          ),
        ),
      ).toEqual([]);
    });

    test("about the same statements handed to OnlineDdl: nothing, whatever down() does", () => {
      const source: string = `
        export class AddMonitorFooIndexes1799000000000 implements MigrationInterface {
          public name: string = "AddMonitorFooIndexes1799000000000";
          public transaction: boolean = false;

          public async up(queryRunner: QueryRunner): Promise<void> {
            await OnlineDdl.createIndex(
              queryRunner,
              \`CREATE INDEX "IDX_cdc971b41d78e4bed90a1d611b" ON "Monitor" ("projectId", "isArchived") \`,
            );
            await OnlineDdl.addForeignKey(
              queryRunner,
              \`ALTER TABLE "Monitor" ADD CONSTRAINT "FK_3e1a5a33af8c38b49ff26a08688" FOREIGN KEY ("archivedByUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION\`,
            );
          }

          public async down(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`CREATE INDEX "IDX_old" ON "Monitor" ("projectId")\`);
            await OnlineDdl.dropIndex(queryRunner, \`DROP INDEX "public"."IDX_cdc971b41d78e4bed90a1d611b"\`);
          }
        }`;

      expect(findBlockingDdl(source)).toEqual([]);
    });

    /*
     * A foreign key whose ON DELETE changes: the generator's DROP left out,
     * its ADD handed to OnlineDdl.replaceForeignKey, which swaps the two in
     * one statement NOT VALID and validates online
     * (1809182510000-KeepOnCallHistoryWhenItsSettingsAreDeleted).
     */
    test("about a foreign key's ON DELETE changed through OnlineDdl.replaceForeignKey without a transaction: nothing", () => {
      const source: string = `
        export class KeepFooHistory1810000000000 implements MigrationInterface {
          public name: string = "KeepFooHistory1810000000000";
          public transaction: boolean = false;

          public async up(queryRunner: QueryRunner): Promise<void> {
            await OnlineDdl.replaceForeignKey(
              queryRunner,
              \`ALTER TABLE "Monitor" ADD CONSTRAINT "FK_3e1a5a33af8c38b49ff26a08688" FOREIGN KEY ("archivedByUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION\`,
            );
          }

          public async down(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`ALTER TABLE "Monitor" DROP CONSTRAINT "FK_3e1a5a33af8c38b49ff26a08688"\`);
            await queryRunner.query(\`ALTER TABLE "Monitor" ADD CONSTRAINT "FK_3e1a5a33af8c38b49ff26a08688" FOREIGN KEY ("archivedByUserId") REFERENCES "User"("_id") ON DELETE CASCADE ON UPDATE NO ACTION\`);
          }
        }`;

      expect(findBlockingDdl(source)).toEqual([]);
    });

    test("about the same in a migration that runs in a transaction: flagged before it refuses to run", () => {
      const source: string = `
        export class M1810000000000 {
          public async up(queryRunner: QueryRunner): Promise<void> {
            await OnlineDdl.replaceForeignKey(queryRunner, \`ALTER TABLE "Monitor" ADD CONSTRAINT "FK_c" FOREIGN KEY ("fooId") REFERENCES "Foo"("_id") ON DELETE SET NULL ON UPDATE NO ACTION\`);
          }
        }`;

      expect(findBlockingDdl(source)).toEqual([
        {
          statement: expect.stringContaining("OnlineDdl.replaceForeignKey"),
          problem: expect.stringContaining(
            "Give the migration `public transaction: boolean = false;`",
          ),
        },
      ]);
    });

    test("about the generated DROP and ADD run as they are: the ADD is flagged, it checks every row under its lock", () => {
      const source: string = `
        export class M1810000000000 {
          public transaction: boolean = false;

          public async up(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`ALTER TABLE "Monitor" DROP CONSTRAINT "FK_c"\`);
            await queryRunner.query(\`ALTER TABLE "Monitor" ADD CONSTRAINT "FK_c" FOREIGN KEY ("fooId") REFERENCES "Foo"("_id") ON DELETE SET NULL ON UPDATE NO ACTION\`);
          }
        }`;

      expect(statementsFound(findBlockingDdl(source))).toEqual([
        'ALTER TABLE "Monitor" ADD CONSTRAINT "FK_c" FOREIGN KEY ("fooId") REFERENCES "Foo"("_id") ON DELETE SET NULL ON UPDATE NO ACTION',
      ]);
    });

    test("about a foreign key added NOT VALID: nothing; about its VALIDATE in the same file: nothing either", () => {
      const source: string = `
        export class M1799000000000 {
          public async up(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`ALTER TABLE "Monitor" ADD CONSTRAINT "FK_x" FOREIGN KEY ("fooId") REFERENCES "Foo"("_id") NOT VALID\`);
            await queryRunner.query(\`ALTER TABLE "Monitor" VALIDATE CONSTRAINT "FK_x"\`);
          }
        }`;

      expect(findBlockingDdl(source)).toEqual([]);
    });

    test("about statements built in a helper, or on a table it cannot name: it flags them", () => {
      const source: string = `
        export class M1799000000000 {
          public async up(queryRunner: QueryRunner): Promise<void> {
            for (const table of ["Monitor", "Incident"]) {
              await this.index(queryRunner, table);
            }
          }

          private async index(queryRunner: QueryRunner, table: string): Promise<void> {
            await queryRunner.query(\`CREATE UNIQUE INDEX "IDX_\${table}" ON "\${table}" ("slug")\`);
          }
        }`;

      expect(findBlockingDdl(source)).toEqual([
        expect.objectContaining({
          statement: 'CREATE UNIQUE INDEX "IDX_${...}" ON "${...}" ("slug")',
        }),
      ]);
    });
  });

  describe("what the rule says about dropping an index", () => {
    /*
     * What the generator writes when an @Index comes off the Monitor model:
     * the drop in up(), the build again in down(), which names the table.
     */
    interface GeneratedDropOptions {
      up?: string;
      transactionFalse?: boolean;
    }

    const generatedDrop: (options: GeneratedDropOptions) => string = (
      options: GeneratedDropOptions,
    ): string => {
      return `
        export class DropMonitorFooIndex1810000000000 implements MigrationInterface {
          public name: string = "DropMonitorFooIndex1810000000000";
          ${options.transactionFalse ? "public transaction: boolean = false;" : ""}

          public async up(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`DROP INDEX "public"."IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa"\`);
            ${options.up || ""}
          }

          public async down(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`CREATE INDEX "IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa" ON "Monitor" ("fooId") \`);
          }
        }`;
    };

    test("a plain DROP INDEX of an existing table's index: flagged, naming the table from down()", () => {
      const found: Array<BlockingDdl> = findBlockingDdl(generatedDrop({}));

      expect(found).toEqual([
        {
          statement: 'DROP INDEX "public"."IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa"',
          problem: expect.stringContaining(
            'from "Monitor", which already exists',
          ),
        },
      ]);
      expect(found[0]!.problem).toContain("until the migration commits");
      expect(found[0]!.problem).toContain(
        "Use OnlineDdl.dropIndex in a migration with transaction = false",
      );
    });

    test("the same in a migration without a transaction: still flagged, it queues the table's readers while it waits", () => {
      const found: Array<BlockingDdl> = findBlockingDdl(
        generatedDrop({ transactionFalse: true }),
      );

      expect(statementsFound(found)).toEqual([
        'DROP INDEX "public"."IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa"',
      ]);
      expect(found[0]!.problem).toContain("while it drops");
    });

    test("its table read from another migration's CREATE INDEX when its own down() does not build it", () => {
      const source: string = `
        export class M1810000000000 {
          public async up(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`DROP INDEX IF EXISTS "IDX_bbbbbbbbbbbbbbbbbbbbbbbbbb"\`);
          }
        }`;
      const elsewhere: IndexTables = new Map([
        ["IDX_bbbbbbbbbbbbbbbbbbbbbbbbbb", new Set(["Incident"])],
      ]);

      expect(findBlockingDdl(source, elsewhere)).toEqual([
        {
          statement: 'DROP INDEX IF EXISTS "IDX_bbbbbbbbbbbbbbbbbbbbbbbbbb"',
          problem: expect.stringContaining('from "Incident"'),
        },
      ]);
    });

    test("handed to OnlineDdl.dropIndex in a migration with transaction = false: nothing", () => {
      const source: string = `
        export class M1810000000000 {
          public transaction: boolean = false;

          public async up(queryRunner: QueryRunner): Promise<void> {
            await OnlineDdl.dropIndex(queryRunner, \`DROP INDEX "public"."IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa"\`);
          }

          public async down(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`CREATE INDEX "IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa" ON "Monitor" ("fooId") \`);
          }
        }`;

      expect(findBlockingDdl(source)).toEqual([]);
    });

    test("handed to OnlineDdl.dropIndex in a migration that runs in a transaction: flagged, it would drop it with a plain DROP INDEX", () => {
      const source: string = `
        export class M1810000000000 {
          public async up(queryRunner: QueryRunner): Promise<void> {
            await OnlineDdl.dropIndex(queryRunner, \`DROP INDEX "public"."IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa"\`);
          }
        }`;

      expect(findBlockingDdl(source)).toEqual([
        {
          statement:
            'OnlineDdl.dropIndex(queryRunner, `DROP INDEX "public"."IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa"`)',
          problem: expect.stringContaining(
            "Give the migration `public transaction: boolean = false;`",
          ),
        },
      ]);
    });

    test("createIndex and addForeignKey in a migration that runs in a transaction: flagged before they refuse to run", () => {
      const source: string = `
        export class M1810000000000 {
          public async up(queryRunner: QueryRunner): Promise<void> {
            await OnlineDdl.createIndex(queryRunner, \`CREATE INDEX "IDX_c" ON "Monitor" ("fooId")\`);
            await OnlineDdl.addForeignKey(queryRunner, \`ALTER TABLE "Monitor" ADD CONSTRAINT "FK_c" FOREIGN KEY ("fooId") REFERENCES "Foo"("_id")\`);
          }
        }`;

      expect(findBlockingDdl(source)).toHaveLength(2);
    });

    test("DROP INDEX CONCURRENTLY: nothing without a transaction, flagged in one (where Postgres refuses it)", () => {
      const drop: string = `await queryRunner.query(\`DROP INDEX CONCURRENTLY IF EXISTS "public"."IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa"\`);`;
      const migration: (transactionFalse: boolean) => string = (
        transactionFalse: boolean,
      ): string => {
        return `
          export class M1810000000000 {
            ${transactionFalse ? "public transaction = false;" : ""}
            public async up(queryRunner: QueryRunner): Promise<void> {
              ${drop}
            }
          }`;
      };

      expect(findBlockingDdl(migration(true))).toEqual([]);
      expect(statementsFound(findBlockingDdl(migration(false)))).toEqual([
        'DROP INDEX CONCURRENTLY IF EXISTS "public"."IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa"',
      ]);
    });

    test.each([
      `ALTER TABLE "Monitor" DROP COLUMN "fooId"`,
      `ALTER TABLE "Monitor" ADD "fooId" bigint`,
      `ALTER TABLE "public"."Monitor" ALTER COLUMN "fooId" TYPE bigint`,
      `ALTER TABLE "Monitor" ALTER COLUMN "fooId" SET NOT NULL`,
      `ALTER TABLE "Monitor" RENAME COLUMN "fooId" TO "barId"`,
      `ALTER TABLE "Monitor" DROP CONSTRAINT "FK_foo"`,
      `ALTER TABLE "Monitor" ADD CONSTRAINT "UQ_foo" UNIQUE ("fooId")`,
      `DROP TABLE "Monitor"`,
      `TRUNCATE "Monitor"`,
    ])(
      "in a transaction that also runs %s: nothing, the table is ACCESS EXCLUSIVE until it commits anyway",
      (statement: string) => {
        expect(
          findBlockingDdl(
            generatedDrop({
              up: `await queryRunner.query(\`${statement}\`);`,
            }),
          ),
        ).toEqual([]);
      },
    );

    test.each([
      `ALTER TABLE "Monitor" ALTER COLUMN "fooId" SET STATISTICS 500`,
      `ALTER TABLE "Monitor" ALTER COLUMN "fooId" SET (n_distinct = 100)`,
      `ALTER TABLE "Monitor" SET (fillfactor = 90)`,
      `ALTER TABLE "Monitor" VALIDATE CONSTRAINT "FK_foo"`,
      `ALTER TABLE "Incident" DROP COLUMN "fooId"`,
      `COMMENT ON TABLE "Monitor" IS 'Monitors'`,
    ])(
      "in a transaction that also runs %s, which takes less of it or another table: still flagged",
      (statement: string) => {
        expect(
          statementsFound(
            findBlockingDdl(
              generatedDrop({
                up: `await queryRunner.query(\`${statement}\`);`,
              }),
            ),
          ),
        ).toContain('DROP INDEX "public"."IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa"');
      },
    );

    test("a column dropped with its index in a migration without a transaction: flagged, nothing holds the table meanwhile", () => {
      expect(
        statementsFound(
          findBlockingDdl(
            generatedDrop({
              transactionFalse: true,
              up: 'await queryRunner.query(`ALTER TABLE "Monitor" DROP COLUMN "fooId"`);',
            }),
          ),
        ),
      ).toEqual(['DROP INDEX "public"."IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa"']);
    });

    test("an index of a table the same migration creates: nothing", () => {
      const source: string = `
        export class M1810000000000 {
          public async up(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`CREATE TABLE "Foo" ("_id" uuid NOT NULL, "barId" uuid)\`);
            await queryRunner.query(\`CREATE INDEX "IDX_foo_bar" ON "Foo" ("barId")\`);
            await queryRunner.query(\`DROP INDEX "public"."IDX_foo_bar"\`);
          }
        }`;

      expect(findBlockingDdl(source)).toEqual([]);
    });

    test("an index no migration builds: flagged, its table cannot be told", () => {
      const source: string = `
        export class M1810000000000 {
          public async up(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`DROP INDEX "public"."IDX_built_by_nothing"\`);
          }
        }`;

      expect(findBlockingDdl(source, new Map())).toEqual([
        {
          statement: 'DROP INDEX "public"."IDX_built_by_nothing"',
          problem: expect.stringContaining("which no migration builds"),
        },
      ]);
    });

    test("an index a template names, or a drop it cannot read: flagged", () => {
      const source: string = `
        export class M1810000000000 {
          public async up(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`DROP INDEX IF EXISTS "\${INDEX_NAME}"\`);
            await queryRunner.query("DROP INDEX idx_unquoted");
          }
        }`;
      const found: Array<BlockingDdl> = findBlockingDdl(source);

      expect(statementsFound(found)).toEqual([
        'DROP INDEX IF EXISTS "${...}"',
        "DROP INDEX idx_unquoted",
      ]);
      expect(found[0]!.problem).toContain("a template fills in");
      expect(found[1]!.problem).toContain("cannot read");
    });

    test("several indexes in one DROP INDEX: each is placed on its table", () => {
      const source: string = `
        export class M1810000000000 {
          public async up(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`ALTER TABLE "Monitor" DROP COLUMN "fooId"\`);
            await queryRunner.query(\`DROP INDEX "IDX_on_monitor", "public"."IDX_on_incident"\`);
          }
        }`;
      const elsewhere: IndexTables = new Map([
        ["IDX_on_monitor", new Set(["Monitor"])],
        ["IDX_on_incident", new Set(["Incident"])],
      ]);

      expect(findBlockingDdl(source, elsewhere)).toEqual([
        expect.objectContaining({
          problem: expect.stringContaining(
            'drops "public"."IDX_on_incident" from "Incident"',
          ),
        }),
      ]);
    });

    test("a DROP INDEX in down() only: nothing, TypeORM reverts in a transaction whatever the migration says", () => {
      const source: string = `
        export class M1810000000000 {
          public transaction: boolean = false;

          public async up(queryRunner: QueryRunner): Promise<void> {
            await OnlineDdl.createIndex(queryRunner, \`CREATE INDEX "IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa" ON "Monitor" ("fooId")\`);
          }

          public async down(queryRunner: QueryRunner): Promise<void> {
            await queryRunner.query(\`DROP INDEX "public"."IDX_aaaaaaaaaaaaaaaaaaaaaaaaaa"\`);
          }
        }`;

      expect(findBlockingDdl(source)).toEqual([]);
    });
  });

  describe("what the rewrite and scan rule says (#12731)", () => {
    // A migration whose up() runs `up`, and whose down() runs `down`.
    function migrationOf(up: Array<string>, down: Array<string> = []): string {
      const queries: (statements: Array<string>) => string = (
        statements: Array<string>,
      ): string => {
        return statements
          .map((statement: string): string => {
            return `await queryRunner.query(\`${statement}\`);`;
          })
          .join("\n");
      };

      return `
        export class M1810000000000 implements MigrationInterface {
          public name: string = "M1810000000000";

          public async up(queryRunner: QueryRunner): Promise<void> {
            ${queries(up)}
          }

          public async down(queryRunner: QueryRunner): Promise<void> {
            ${queries(down)}
          }
        }`;
    }

    function problemsOf(found: Array<BlockingDdl>): Array<string> {
      return found.map((blocking: BlockingDdl): string => {
        return blocking.problem;
      });
    }

    /*
     * Shipped before the rule: three uuid key columns of "Monitor" - the
     * table every probe result writes - turned into text with a USING cast,
     * a rewrite of the whole table under its lock.
     */
    test("about 1809182930000-MonitorKeysEncryptedColumns: three type changes, each a rewrite of Monitor", () => {
      const found: Array<BlockingDdl> = findRewritesAndScans(
        sourceOfFile("1809182930000-MonitorKeysEncryptedColumns.ts"),
      );

      expect(found).toHaveLength(3);
      for (const problem of problemsOf(found)) {
        expect(problem).toMatch(
          /^changes the type of "\w+SecretKey" on "Monitor", which already exists, from uuid to text: Postgres rewrites every row/,
        );
      }
    });

    test("about 1807200000000-AddSecurityCasePrioritiesAndStatuses: two SET NOT NULLs, each a scan of SecurityCase", () => {
      const found: Array<BlockingDdl> = findRewritesAndScans(
        sourceOfFile("1807200000000-AddSecurityCasePrioritiesAndStatuses.ts"),
      );

      expect(problemsOf(found)).toEqual([
        expect.stringMatching(
          /^sets "securityCaseStatusId" NOT NULL on "SecurityCase", which already exists: Postgres reads every row/,
        ),
        expect.stringMatching(
          /^sets "securityCasePriorityId" NOT NULL on "SecurityCase", which already exists: Postgres reads every row/,
        ),
      ]);
      expect(found[0]!.problem).toContain("validatedNotNullCheck");
    });

    test("about 1808992530000-WidenThingNameColumns and 1809182970000-WidenWorkspaceMessageIdColumns: nothing, each character varying is made longer", () => {
      expect(
        findRewritesAndScans(
          sourceOfFile("1808992530000-WidenThingNameColumns.ts"),
        ),
      ).toEqual([]);
      expect(
        findRewritesAndScans(
          sourceOfFile("1809182970000-WidenWorkspaceMessageIdColumns.ts"),
        ),
      ).toEqual([]);
    });

    test("a type change to a type that is no string: flagged, Postgres rewrites the table", () => {
      expect(
        problemsOf(
          findRewritesAndScans(
            migrationOf(
              [`ALTER TABLE "Monitor" ALTER COLUMN "checkCount" TYPE bigint`],
              [`ALTER TABLE "Monitor" ALTER COLUMN "checkCount" TYPE integer`],
            ),
          ),
        ),
      ).toEqual([
        expect.stringMatching(
          /^changes the type of "checkCount" on "Monitor", which already exists, from integer to bigint: Postgres rewrites every row holding ACCESS EXCLUSIVE/,
        ),
      ]);
    });

    test("a type change to text from a type that is no string, cast or not: flagged, a rewrite", () => {
      expect(
        problemsOf(
          findRewritesAndScans(
            migrationOf(
              [
                `ALTER TABLE "Monitor" ALTER COLUMN "secretKey" TYPE text USING "secretKey"::text`,
                `ALTER TABLE "Monitor" ALTER COLUMN "apiKey" TYPE character varying(255)`,
              ],
              [
                `ALTER TABLE "Monitor" ALTER COLUMN "apiKey" TYPE uuid USING "apiKey"::uuid`,
                `ALTER TABLE "Monitor" ALTER COLUMN "secretKey" TYPE uuid USING "secretKey"::uuid`,
              ],
            ),
          ),
        ),
      ).toEqual([
        expect.stringContaining(
          'changes the type of "secretKey" on "Monitor", which already exists, from uuid to text: Postgres rewrites every row',
        ),
        expect.stringContaining(
          'changes the type of "apiKey" on "Monitor", which already exists, from uuid to character varying(255): Postgres rewrites every row',
        ),
      ]);
    });

    test("a USING that converts the values, even into text: flagged, a rewrite; one that only casts the column to its new type: what the type change costs", () => {
      expect(
        problemsOf(
          findRewritesAndScans(
            migrationOf(
              [
                `ALTER TABLE "Probe" ALTER COLUMN "name" TYPE text USING lower("name")`,
                `ALTER TABLE "Probe" ALTER COLUMN "description" TYPE text USING "description"::text`,
              ],
              [
                `ALTER TABLE "Probe" ALTER COLUMN "description" TYPE character varying(500)`,
                `ALTER TABLE "Probe" ALTER COLUMN "name" TYPE character varying(50)`,
              ],
            ),
          ),
        ),
      ).toEqual([
        expect.stringContaining(
          'changes the type of "name" on "Probe", which already exists, from character varying(50) to text USING a conversion: Postgres rewrites every row',
        ),
      ]);
    });

    test("a character varying made longer, or turned into text: nothing, it is binary-compatible", () => {
      expect(
        findRewritesAndScans(
          migrationOf(
            [
              `ALTER TABLE "Probe" ALTER COLUMN "name" TYPE character varying(100)`,
              `ALTER TABLE "Probe" ALTER COLUMN "description" TYPE text`,
              `ALTER TABLE "Probe" ALTER COLUMN "key" SET DATA TYPE varchar`,
            ],
            [
              `ALTER TABLE "Probe" ALTER COLUMN "key" SET DATA TYPE character varying(100)`,
              `ALTER TABLE "Probe" ALTER COLUMN "description" TYPE character varying(500)`,
              `ALTER TABLE "Probe" ALTER COLUMN "name" TYPE character varying(50)`,
            ],
          ),
        ),
      ).toEqual([]);
    });

    test("a character varying made shorter, or text given a limit: flagged, Postgres rewrites the table, checking every value against the new length", () => {
      expect(
        problemsOf(
          findRewritesAndScans(
            migrationOf(
              [
                `ALTER TABLE "Probe" ALTER COLUMN "name" TYPE character varying(50)`,
                `ALTER TABLE "Probe" ALTER COLUMN "description" TYPE character varying(500)`,
              ],
              [
                `ALTER TABLE "Probe" ALTER COLUMN "description" TYPE text`,
                `ALTER TABLE "Probe" ALTER COLUMN "name" TYPE character varying(100)`,
              ],
            ),
          ),
        ),
      ).toEqual([
        expect.stringContaining(
          "from character varying(100) to character varying(50): Postgres rewrites every row",
        ),
        expect.stringContaining(
          "from text to character varying(500): Postgres rewrites every row",
        ),
      ]);
    });

    test("a type change whose down() does not say from what: flagged, the cost cannot be told", () => {
      expect(
        problemsOf(
          findRewritesAndScans(
            migrationOf([
              `ALTER TABLE "Probe" ALTER COLUMN "name" TYPE character varying(100)`,
            ]),
          ),
        ),
      ).toEqual([
        expect.stringContaining(
          "and its down() does not say from what, so this check cannot tell whether Postgres rewrites the table",
        ),
      ]);
    });

    test("SET NOT NULL on an existing table: flagged; on a table the migration creates: nothing", () => {
      expect(
        problemsOf(
          findRewritesAndScans(
            migrationOf([
              `ALTER TABLE "Monitor" ALTER COLUMN "probeId" SET NOT NULL`,
            ]),
          ),
        ),
      ).toEqual([
        expect.stringMatching(
          /^sets "probeId" NOT NULL on "Monitor", which already exists: Postgres reads every row to check it/,
        ),
      ]);

      expect(
        findRewritesAndScans(
          migrationOf([
            `CREATE TABLE "Foo" ("_id" uuid NOT NULL, "barId" uuid)`,
            `ALTER TABLE "Foo" ALTER COLUMN "barId" SET NOT NULL`,
          ]),
        ),
      ).toEqual([]);
    });

    test("a CHECK constraint: flagged unless NOT VALID; its VALIDATE CONSTRAINT: nothing", () => {
      expect(
        problemsOf(
          findRewritesAndScans(
            migrationOf([
              `ALTER TABLE "Monitor" ADD CONSTRAINT "CHK_monitor_interval" CHECK ("intervalInMinutes" > 0)`,
            ]),
          ),
        ),
      ).toEqual([
        expect.stringMatching(
          /^adds CHECK constraint "CHK_monitor_interval" to "Monitor", which already exists, reading every row to check it/,
        ),
      ]);

      expect(
        findRewritesAndScans(
          migrationOf([
            `ALTER TABLE "Monitor" ADD CONSTRAINT "CHK_monitor_interval" CHECK ("intervalInMinutes" > 0) NOT VALID`,
            `ALTER TABLE "Monitor" VALIDATE CONSTRAINT "CHK_monitor_interval"`,
          ]),
        ),
      ).toEqual([]);
    });

    test("a UNIQUE or PRIMARY KEY constraint: flagged unless it takes an index already built", () => {
      expect(
        problemsOf(
          findRewritesAndScans(
            migrationOf([
              `ALTER TABLE "Monitor" ADD CONSTRAINT "UQ_monitor_slug" UNIQUE ("projectId", "slug")`,
              `ALTER TABLE "MonitorProbe" ADD CONSTRAINT "PK_monitor_probe" PRIMARY KEY ("_id")`,
            ]),
          ),
        ),
      ).toEqual([
        expect.stringMatching(
          /^adds UNIQUE constraint "UQ_monitor_slug" to "Monitor", which already exists, building its index.* then ADD CONSTRAINT "UQ_monitor_slug" UNIQUE USING INDEX "\.\.\.", which takes it as it is\.$/,
        ),
        expect.stringMatching(
          /^adds PRIMARY KEY constraint "PK_monitor_probe" to "MonitorProbe".*USING INDEX "\.\.\.", which takes it as it is \(with its columns NOT NULL already: SET NOT NULL reads every row\)\.$/,
        ),
      ]);

      expect(
        findRewritesAndScans(
          migrationOf([
            `ALTER TABLE "Monitor" ADD CONSTRAINT "UQ_monitor_slug" UNIQUE USING INDEX "IDX_monitor_slug"`,
            `ALTER TABLE "MonitorProbe" ADD CONSTRAINT "PK_monitor_probe" PRIMARY KEY USING INDEX "IDX_monitor_probe_id"`,
          ]),
        ),
      ).toEqual([]);
    });

    test("an EXCLUDE constraint: flagged, it has no online form", () => {
      expect(
        problemsOf(
          findRewritesAndScans(
            migrationOf([
              `ALTER TABLE "OnCallDutyPolicySchedule" ADD CONSTRAINT "EX_schedule_layers" EXCLUDE USING gist ("layerId" WITH =, "period" WITH &&)`,
            ]),
          ),
        ),
      ).toEqual([
        expect.stringMatching(
          /^adds EXCLUDE constraint "EX_schedule_layers" to "OnCallDutyPolicySchedule", which already exists, building its index.* No EXCLUDE constraint can take an index already built/,
        ),
      ]);
    });

    test.each([
      [
        `"_key" uuid NOT NULL DEFAULT gen_random_uuid()`,
        "a default worked out row by row (gen_random_uuid())",
      ],
      [
        `"_key" uuid NOT NULL DEFAULT uuid_generate_v4()`,
        "a default worked out row by row (uuid_generate_v4())",
      ],
      [
        `"seenAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT clock_timestamp()`,
        "a default worked out row by row (clock_timestamp())",
      ],
      [
        `"weight" double precision DEFAULT random()`,
        "a default worked out row by row (random())",
      ],
      [`"position" SERIAL NOT NULL`, "a serial"],
      [`"position" bigint GENERATED ALWAYS AS IDENTITY`, "an identity"],
      [
        `"slugLower" character varying GENERATED ALWAYS AS (lower("slug")) STORED`,
        "a stored generated column",
      ],
    ])(
      "a column added with %s: flagged, Postgres rewrites the table",
      (definition: string, why: string) => {
        expect(
          problemsOf(
            findRewritesAndScans(
              migrationOf([`ALTER TABLE "Monitor" ADD ${definition}`]),
            ),
          ),
        ).toEqual([
          expect.stringContaining(
            `to "Monitor", which already exists, with ${why}`,
          ),
        ]);
      },
    );

    test("a column added with no default, a constant, now() or CURRENT_TIMESTAMP: nothing, the default is kept once", () => {
      expect(
        findRewritesAndScans(
          migrationOf([
            `ALTER TABLE "Monitor" ADD "probeMonitorSteps" jsonb`,
            `ALTER TABLE "Monitor" ADD "isPaused" boolean NOT NULL DEFAULT false`,
            `ALTER TABLE "Monitor" ADD "dueAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now()`,
            `ALTER TABLE "Monitor" ADD COLUMN IF NOT EXISTS "seenAt" TIMESTAMP WITH TIME ZONE DEFAULT CURRENT_TIMESTAMP`,
          ]),
        ),
      ).toEqual([]);
    });

    test("one ALTER TABLE of several clauses: each clause is read on its own", () => {
      const found: Array<BlockingDdl> = findRewritesAndScans(
        migrationOf(
          [
            `ALTER TABLE "Monitor" ALTER COLUMN "checkCount" TYPE bigint, ADD "seenAt" TIMESTAMP WITH TIME ZONE DEFAULT now(), ALTER COLUMN "probeId" SET NOT NULL, ADD "_key" uuid DEFAULT gen_random_uuid(), ALTER COLUMN "name" TYPE character varying(100)`,
          ],
          [
            `ALTER TABLE "Monitor" ALTER COLUMN "name" TYPE character varying(50), DROP COLUMN "_key", ALTER COLUMN "probeId" DROP NOT NULL, DROP COLUMN "seenAt", ALTER COLUMN "checkCount" TYPE integer`,
          ],
        ),
      );

      expect(problemsOf(found)).toEqual([
        expect.stringContaining(
          'changes the type of "checkCount" on "Monitor", which already exists, from integer to bigint',
        ),
        expect.stringContaining('sets "probeId" NOT NULL on "Monitor"'),
        expect.stringContaining(
          'adds "_key" to "Monitor", which already exists, with a default worked out row by row (gen_random_uuid())',
        ),
      ]);
    });

    test("the same statements in down() only: nothing, a revert is not an upgrade", () => {
      expect(
        findRewritesAndScans(
          migrationOf(
            [`ALTER TABLE "Monitor" ADD "probeMonitorSteps" jsonb`],
            [
              `ALTER TABLE "Monitor" ALTER COLUMN "probeId" SET NOT NULL`,
              `ALTER TABLE "Monitor" ADD CONSTRAINT "CHK_x" CHECK ("x" > 0)`,
              `ALTER TABLE "Monitor" ALTER COLUMN "checkCount" TYPE integer`,
            ],
          ),
        ),
      ).toEqual([]);
    });

    test("a statement on a table a template names: flagged, the check cannot tell it is new", () => {
      const source: string = `
        export class M1810000000000 {
          public async up(queryRunner: QueryRunner): Promise<void> {
            for (const table of TABLES) {
              await queryRunner.query(\`ALTER TABLE "\${table}" ALTER COLUMN "ownerId" SET NOT NULL\`);
            }
          }
        }`;

      expect(problemsOf(findRewritesAndScans(source))).toEqual([
        expect.stringMatching(/^sets "ownerId" NOT NULL on "\$\{\.\.\.\}"/),
      ]);
    });

    test("an exception in ALLOWED, with its reason by name, lets exactly its statement through", () => {
      const found: Array<BlockingDdl> = findRewritesAndScans(
        migrationOf([
          `ALTER TABLE "GlobalConfig" ALTER COLUMN "smtpHost" SET NOT NULL`,
          `ALTER TABLE "Monitor" ALTER COLUMN "probeId" SET NOT NULL`,
        ]),
      );
      const allowed: Array<AllowedBlockingDdl> = [
        {
          migration: "M1810000000000",
          statement:
            /^ALTER TABLE "GlobalConfig" ALTER COLUMN "smtpHost" SET NOT NULL$/,
          because: "smallTable",
          reason: "GlobalConfig holds the one row of the server's settings.",
        },
      ];

      expect(found).toHaveLength(2);
      expect(
        statementsFound(unallowed("M1810000000000", found, allowed)),
      ).toEqual(['ALTER TABLE "Monitor" ALTER COLUMN "probeId" SET NOT NULL']);
      // Named for another migration, it lets nothing through.
      expect(
        unallowed("M1810000000001", found, allowed).map(
          (blocking: BlockingDdl): string => {
            return blocking.statement;
          },
        ),
      ).toHaveLength(2);
      expect(Object.keys(ALLOWED_REASONS)).toContain(allowed[0]!.because);
    });
  });
});
