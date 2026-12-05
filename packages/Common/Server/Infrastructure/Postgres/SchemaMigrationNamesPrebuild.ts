import SchemaMigrationList, {
  PREBUILT_SCHEMA_MIGRATION_NAMES_PATH,
} from "./SchemaMigrationList";
import { gitCheckoutOf } from "../../Utils/TsNode/Precompile";
import fs from "fs";
import path from "path";

/*
 * Writes the names of every schema migration, in the order TypeORM runs
 * them, where the processes that never apply them read them:
 * PREBUILT_SCHEMA_MIGRATION_NAMES_PATH (SchemaMigrationList.ts, #12145).
 *
 * The build of each image whose program connects to Postgres runs it after
 * TsNode/Precompile.js, on the JavaScript that compiled
 * (packages/App/Dockerfile.tpl, for each edition, and
 * packages/Nginx/Dockerfile.tpl):
 *
 *   node /usr/src/Common/Server/Infrastructure/Postgres/SchemaMigrationNamesPrebuild.js
 *
 * so the names are those of the classes that image's migrate Job runs.
 *
 * It refuses to write into a git checkout: a dev server runs the checkout's
 * TypeScript, and would wait on these names while migrations are added under
 * it. To look at them, write them elsewhere:
 *
 *   --out <file>
 */

export interface PrebuiltSchemaMigrationNamesFile {
  filePath: string;
  migrations: number;
}

export async function writePrebuiltSchemaMigrationNames(
  filePath: string,
): Promise<PrebuiltSchemaMigrationNamesFile> {
  const names: Array<string> = SchemaMigrationList.namesOfClasses(
    await SchemaMigrationList.loadClasses(),
  );

  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, `${JSON.stringify(names, null, 1)}\n`);

  return { filePath: filePath, migrations: names.length };
}

/*
 * The file to write for these arguments: --out's, or where the processes
 * read it if that is not in a git checkout.
 */
export function prebuiltSchemaMigrationNamesPathFor(
  args: ReadonlyArray<string>,
): string {
  const outAt: number = args.indexOf("--out");
  const out: string | undefined = outAt >= 0 ? args[outAt + 1] : undefined;

  if (outAt >= 0 && !out) {
    throw new Error("--out needs the file to write.");
  }

  if (out) {
    return path.resolve(out);
  }

  const checkout: string | null = gitCheckoutOf(
    path.dirname(PREBUILT_SCHEMA_MIGRATION_NAMES_PATH),
  );

  if (checkout !== null) {
    throw new Error(
      `${PREBUILT_SCHEMA_MIGRATION_NAMES_PATH} is in a git checkout (${checkout}). A dev server there would wait on these names while migrations are added to the code it runs. It is for an image's build stage. To look at them, pass --out <file> outside the checkout.`,
    );
  }

  return PREBUILT_SCHEMA_MIGRATION_NAMES_PATH;
}

async function main(args: ReadonlyArray<string>): Promise<void> {
  const written: PrebuiltSchemaMigrationNamesFile =
    await writePrebuiltSchemaMigrationNames(
      prebuiltSchemaMigrationNamesPathFor(args),
    );

  // eslint-disable-next-line no-console
  console.log(
    `Wrote the names of ${written.migrations} schema migrations to ${written.filePath}.`,
  );
}

if (require.main === module) {
  main(process.argv.slice(2)).catch((error: unknown) => {
    // eslint-disable-next-line no-console
    console.error(error instanceof Error ? error.message : error);
    process.exit(1);
  });
}
