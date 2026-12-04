import fs from "fs";
import path from "path";
import { DataSourceOptions, MigrationInterface } from "typeorm";

/*
 * THE SCHEMA MIGRATIONS, LOADED ONLY WHERE THEY ARE APPLIED (#12145).
 *
 * SchemaMigrations/Index lists every schema migration: over 1,300 modules,
 * 6 MB of TypeScript. The app's DataSource options listed them, so every
 * process that connects to Postgres loaded them all, and kept them for its
 * whole life. Compiled, as the image runs them, they cost a runtime pod's start
 * about 0.27 s of CPU, and held 13.5 MB of heap (16 MB of RSS) from then
 * on. Only a process that applies them needs them:
 *
 *   - the migrate Job (App/Migrate.ts) and any process with
 *     RUN_DATABASE_MIGRATIONS_ON_BOOT on (Docker Compose's App), through
 *     SchemaMigrationRunner;
 *   - a restore, which brings the restored database up to this release
 *     (ee/Server/Backup/RestoreRunner.ts), through SchemaMigrationRunner too;
 *   - the TypeORM CLI (LocalMigrationGenerationDataSource.ts).
 *
 * Every other process - each runtime pod of the Helm chart, the ingress's
 * sidecar - needs only their names: it waits until the database has recorded
 * every one (SchemaMigrationWait), and the admin's health page lists the ones
 * it has not. So the app's options list none (DataSourceOptions.ts), and:
 *
 *   - loadClasses() loads them, for what applies them;
 *   - getNames() gives their names, in the order TypeORM runs them. An
 *     image's build writes them from the classes it compiled, to
 *     PREBUILT_SCHEMA_MIGRATION_NAMES_PATH (SchemaMigrationNamesPrebuild.ts),
 *     so they are the names of the very classes its migrate Job runs. Where
 *     no build wrote them - the TypeScript sources, in development and tests -
 *     they come from the classes.
 *
 * Nothing changes for a migration's author: it is still registered in
 * SchemaMigrations/Index.ts.
 */

export type SchemaMigrationClass = new () => MigrationInterface;

/*
 * Where an image keeps the names: Common/build/schema-migrations, beside
 * Common's other build output. A source checkout has none (.gitignore).
 */
export const PREBUILT_SCHEMA_MIGRATION_NAMES_PATH: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "build",
  "schema-migrations",
  "names.json",
);

export default class SchemaMigrationList {
  private static names: Promise<Array<string>> | null = null;

  /* Every schema migration class, as SchemaMigrations/Index lists them. */
  public static async loadClasses(): Promise<Array<SchemaMigrationClass>> {
    return (await import("./SchemaMigrations/Index"))
      .default as Array<SchemaMigrationClass>;
  }

  /*
   * The names TypeORM gives these migrations, in the order it runs them
   * (MigrationExecutor.getMigrations): a migration's `name`, or its class's,
   * ending in its timestamp, by timestamp, and in the order given where two
   * share one. Throws as TypeORM does on a name without a timestamp or a name
   * given twice: the migrate Job would refuse to run them.
   */
  public static namesOf(
    migrations: ReadonlyArray<MigrationInterface>,
  ): Array<string> {
    const named: Array<{ name: string; timestamp: number }> = migrations.map(
      (migration: MigrationInterface): { name: string; timestamp: number } => {
        const name: string = migration.name || migration.constructor.name;
        const timestamp: number = parseInt(name.slice(-13), 10);

        if (!timestamp || isNaN(timestamp)) {
          throw new Error(
            `${name} migration name is wrong. Migration class name should have a JavaScript timestamp appended.`,
          );
        }

        return { name: name, timestamp: timestamp };
      },
    );

    const seen: Set<string> = new Set();
    const duplicates: Set<string> = new Set();

    for (const migration of named) {
      if (seen.has(migration.name)) {
        duplicates.add(migration.name);
      }
      seen.add(migration.name);
    }

    if (duplicates.size > 0) {
      throw new Error(
        `Duplicate migrations: ${Array.from(duplicates).join(", ")}`,
      );
    }

    // Array.prototype.sort is stable, as TypeORM's own sort relies on.
    return named
      .sort(
        (
          a: { name: string; timestamp: number },
          b: { name: string; timestamp: number },
        ): number => {
          return a.timestamp - b.timestamp;
        },
      )
      .map((migration: { name: string; timestamp: number }): string => {
        return migration.name;
      });
  }

  /* The names of these classes' migrations, in the order they run. */
  public static namesOfClasses(
    classes: ReadonlyArray<SchemaMigrationClass>,
  ): Array<string> {
    return this.namesOf(
      classes.map(
        (MigrationClass: SchemaMigrationClass): MigrationInterface => {
          return new MigrationClass();
        },
      ),
    );
  }

  /*
   * The names of every schema migration this code has, in the order they
   * run: the image's, or, where it has none, its classes'. Read once.
   */
  public static async getNames(): Promise<Array<string>> {
    if (!this.names) {
      this.names = this.readNames(PREBUILT_SCHEMA_MIGRATION_NAMES_PATH);
      // A read that failed is tried again by the next call.
      this.names.catch(() => {
        this.names = null;
      });
    }

    return [...(await this.names)];
  }

  public static async readNames(filePath: string): Promise<Array<string>> {
    const prebuilt: Array<string> | null =
      await this.readPrebuiltNames(filePath);

    if (prebuilt) {
      return prebuilt;
    }

    return this.namesOfClasses(await this.loadClasses());
  }

  /* The names an image's build wrote to filePath, or null when it wrote none. */
  public static async readPrebuiltNames(
    filePath: string,
  ): Promise<Array<string> | null> {
    let text: string;

    try {
      text = await fs.promises.readFile(filePath, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        return null;
      }
      throw error;
    }

    const names: unknown = JSON.parse(text);

    if (
      !Array.isArray(names) ||
      names.length === 0 ||
      !names.every((name: unknown): boolean => {
        return typeof name === "string" && name.length > 0;
      })
    ) {
      throw new Error(
        `${filePath} should hold the names of the schema migrations, as a JSON array of strings (SchemaMigrationNamesPrebuild.ts writes it), but does not.`,
      );
    }

    return names as Array<string>;
  }

  /*
   * Whether these options list the migrations their DataSource runs. The
   * app's own list none: theirs are this code's, which only what applies
   * them loads (loadClasses).
   */
  public static listsMigrations(options: DataSourceOptions): boolean {
    const migrations: unknown = options.migrations;

    if (!migrations) {
      return false;
    }

    return Array.isArray(migrations)
      ? migrations.length > 0
      : Object.keys(migrations as Record<string, unknown>).length > 0;
  }

  /* The migration classes these options list (not files a glob names). */
  public static classesListedIn(
    options: DataSourceOptions,
  ): Array<SchemaMigrationClass> {
    const migrations: unknown = options.migrations;

    if (!migrations) {
      return [];
    }

    const listed: Array<unknown> = Array.isArray(migrations)
      ? migrations
      : Object.values(migrations as Record<string, unknown>);

    return listed.filter((migration: unknown): boolean => {
      return typeof migration === "function";
    }) as Array<SchemaMigrationClass>;
  }

  /* For tests: forget the names read. */
  public static forgetNames(): void {
    this.names = null;
  }
}
