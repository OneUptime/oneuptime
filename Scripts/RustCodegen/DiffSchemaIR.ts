import fs from "fs";
import path from "path";
import {
  DEFAULT_SCHEMA_IR_PATH,
  extractSchemaIR,
  readSchemaIRFile,
  SchemaIRChModel,
  SchemaIRDocument,
  SchemaIRPgModel,
} from "./ExtractSchemaIR";

export interface SchemaDiffSummary {
  hasChanges: boolean;
  addedPostgres: Array<string>;
  removedPostgres: Array<string>;
  changedPostgres: Array<string>;
  addedClickhouse: Array<string>;
  removedClickhouse: Array<string>;
  changedClickhouse: Array<string>;
}

function diffByName<T extends { tableName: string }>(
  before: ReadonlyArray<T>,
  after: ReadonlyArray<T>,
): { added: Array<string>; removed: Array<string>; changed: Array<string> } {
  const beforeMap: Map<string, string> = new Map(
    before.map((item: T): [string, string] => {
      return [item.tableName, JSON.stringify(item)];
    }),
  );
  const afterMap: Map<string, string> = new Map(
    after.map((item: T): [string, string] => {
      return [item.tableName, JSON.stringify(item)];
    }),
  );

  const added: Array<string> = [];
  const removed: Array<string> = [];
  const changed: Array<string> = [];

  for (const [name, serialized] of afterMap) {
    const prev: string | undefined = beforeMap.get(name);
    if (prev === undefined) {
      added.push(name);
    } else if (prev !== serialized) {
      changed.push(name);
    }
  }
  for (const name of beforeMap.keys()) {
    if (!afterMap.has(name)) {
      removed.push(name);
    }
  }

  return {
    added: added.sort(),
    removed: removed.sort(),
    changed: changed.sort(),
  };
}

export function diffSchemaIR(
  committed: SchemaIRDocument,
  current: SchemaIRDocument,
): SchemaDiffSummary {
  const pg: {
    added: Array<string>;
    removed: Array<string>;
    changed: Array<string>;
  } = diffByName<SchemaIRPgModel>(
    committed.postgresModels,
    current.postgresModels,
  );
  const ch: {
    added: Array<string>;
    removed: Array<string>;
    changed: Array<string>;
  } = diffByName<SchemaIRChModel>(
    committed.clickhouseModels,
    current.clickhouseModels,
  );

  const hasChanges: boolean =
    pg.added.length > 0 ||
    pg.removed.length > 0 ||
    pg.changed.length > 0 ||
    ch.added.length > 0 ||
    ch.removed.length > 0 ||
    ch.changed.length > 0;

  return {
    hasChanges,
    addedPostgres: pg.added,
    removedPostgres: pg.removed,
    changedPostgres: pg.changed,
    addedClickhouse: ch.added,
    removedClickhouse: ch.removed,
    changedClickhouse: ch.changed,
  };
}

function main(): void {
  const fileArgIndex: number = process.argv.indexOf("--committed");
  const committedPath: string =
    fileArgIndex >= 0 && process.argv[fileArgIndex + 1]
      ? path.resolve(process.argv[fileArgIndex + 1] as string)
      : DEFAULT_SCHEMA_IR_PATH;

  if (!fs.existsSync(committedPath)) {
    process.stderr.write(
      `Committed schema-ir.json not found at ${committedPath}\n`,
    );
    process.exit(2);
  }

  const committed: SchemaIRDocument = readSchemaIRFile(committedPath);
  const current: SchemaIRDocument = extractSchemaIR();
  const summary: SchemaDiffSummary = diffSchemaIR(committed, current);

  process.stdout.write(`${JSON.stringify(summary, null, 2)}\n`);
  if (summary.hasChanges && process.argv.includes("--fail-on-diff")) {
    process.exit(1);
  }
}

if (require.main === module) {
  main();
}
