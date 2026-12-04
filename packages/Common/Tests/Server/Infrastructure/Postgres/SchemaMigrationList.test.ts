import SchemaMigrationList, {
  PREBUILT_SCHEMA_MIGRATION_NAMES_PATH,
  SchemaMigrationClass,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrationList";
import {
  prebuiltSchemaMigrationNamesPathFor,
  writePrebuiltSchemaMigrationNames,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrationNamesPrebuild";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import {
  DataSource,
  DataSourceOptions,
  Migration,
  MigrationExecutor,
  MigrationInterface,
} from "typeorm";

/*
 * THE SCHEMA MIGRATIONS, LOADED ONLY WHERE THEY ARE APPLIED (#12145).
 *
 * Every process that connects to Postgres loaded over 1,300 migration modules,
 * because the app's DataSource options listed them; one that never applies
 * them needs only their names, to wait until the database has recorded every
 * one. SchemaMigrationList gives both: the classes, loaded by what applies
 * them, and the names, in the order TypeORM runs them - from the file an
 * image's build wrote (SchemaMigrationNamesPrebuild.ts), or from the classes
 * where there is none. These pin that:
 *
 *  - the names are TypeORM's own, in its order, for the real list: a process
 *    that waits on them waits for exactly what the migrate Job applies;
 *  - a process reads an image's names, and loads no migration to do it;
 *    where there are none (the sources, development, tests) it reads the
 *    classes';
 *  - a file that is not a list of names is an error, not an empty list;
 *  - the image's build step writes them, and refuses a git checkout, where a
 *    dev server would wait on names that no longer match its code.
 *
 * The app's options list no migrations, which is what tells the runner, the
 * wait and the failure log to use this code's (SchemaMigrationRunner.test.ts,
 * SchemaMigrationWait.test.ts, MigrationFailureLog.test.ts); the compiled
 * tree and the image's step are in App/Tests/PrecompiledServer.test.ts.
 */

const MIGRATIONS_FOLDER: string = path.resolve(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

function migration(name: string): SchemaMigrationClass {
  return class implements MigrationInterface {
    public name: string = name;
    public async up(): Promise<void> {
      return undefined;
    }
    public async down(): Promise<void> {
      return undefined;
    }
  };
}

// TypeORM's runner, its reading of a data source's migrations let out.
class MigrationReader extends MigrationExecutor {
  public readMigrations(): Array<Migration> {
    return this.getMigrations();
  }
}

// What TypeORM's own runner makes of these migrations, and in which order.
function typeOrmNamesOf(migrations: Array<MigrationInterface>): Array<string> {
  const dataSource: DataSource = {
    options: { migrationsTableName: "migrations" },
    driver: {
      options: { type: "postgres" },
      database: "oneuptimedb",
      buildTableName: (table: string): string => {
        return table;
      },
    },
    migrations: migrations,
  } as unknown as DataSource;

  return new MigrationReader(dataSource)
    .readMigrations()
    .map((each: Migration): string => {
      return each.name;
    });
}

function instancesOf(
  classes: Array<SchemaMigrationClass>,
): Array<MigrationInterface> {
  return classes.map(
    (MigrationClass: SchemaMigrationClass): MigrationInterface => {
      return new MigrationClass();
    },
  );
}

let folder: string = "";

beforeAll(() => {
  folder = fs.mkdtempSync(path.join(os.tmpdir(), "schema-migration-names-"));
});

afterAll(() => {
  fs.rmSync(folder, { recursive: true, force: true });
});

afterEach(() => {
  jest.restoreAllMocks();
  SchemaMigrationList.forgetNames();
});

describe("the names TypeORM gives migrations", () => {
  test("by timestamp, ties in the order given, as TypeORM runs them", () => {
    const migrations: Array<MigrationInterface> = instancesOf([
      migration("AddLater1790000000300"),
      migration("AddFirst1790000000100"),
      migration("TieB1790000000200"),
      migration("TieA1790000000200"),
    ]);

    expect(SchemaMigrationList.namesOf(migrations)).toEqual([
      "AddFirst1790000000100",
      "TieB1790000000200",
      "TieA1790000000200",
      "AddLater1790000000300",
    ]);
    expect(SchemaMigrationList.namesOf(migrations)).toEqual(
      typeOrmNamesOf(migrations),
    );
  });

  test("a migration without a `name` goes by its class's", () => {
    class NamedByItsClass1790000000400 implements MigrationInterface {
      public async up(): Promise<void> {
        return undefined;
      }
      public async down(): Promise<void> {
        return undefined;
      }
    }
    const migrations: Array<MigrationInterface> = [
      new NamedByItsClass1790000000400(),
    ];

    expect(SchemaMigrationList.namesOf(migrations)).toEqual([
      "NamedByItsClass1790000000400",
    ]);
    expect(typeOrmNamesOf(migrations)).toEqual([
      "NamedByItsClass1790000000400",
    ]);
  });

  test("refuses what TypeORM refuses: a name without a timestamp, or one given twice", () => {
    const untimed: Array<MigrationInterface> = instancesOf([
      migration("AddSomething"),
    ]);
    const twice: Array<MigrationInterface> = instancesOf([
      migration("AddTwice1790000000500"),
      migration("AddOnce1790000000600"),
      migration("AddTwice1790000000500"),
    ]);

    expect(() => {
      return SchemaMigrationList.namesOf(untimed);
    }).toThrow(/AddSomething migration name is wrong/);
    expect(() => {
      return typeOrmNamesOf(untimed);
    }).toThrow(/AddSomething migration name is wrong/);
    expect(() => {
      return SchemaMigrationList.namesOf(twice);
    }).toThrow("Duplicate migrations: AddTwice1790000000500");
    expect(() => {
      return typeOrmNamesOf(twice);
    }).toThrow("Duplicate migrations: AddTwice1790000000500");
  });
});

describe("this code's migrations", () => {
  test("are every migration file, and their names are TypeORM's, in its order", async () => {
    const classes: Array<SchemaMigrationClass> =
      await SchemaMigrationList.loadClasses();
    const files: Array<string> = fs
      .readdirSync(MIGRATIONS_FOLDER)
      .filter((name: string): boolean => {
        // eslint-disable-next-line wrap-regex -- Parentheses conflict with Prettier.
        return /^\d{13}-.*\.ts$/.test(name);
      });

    expect(files.length).toBeGreaterThan(1300);
    expect(classes).toHaveLength(files.length);
    expect(SchemaMigrationList.namesOfClasses(classes)).toEqual(
      typeOrmNamesOf(instancesOf(classes)),
    );
  }, 300000);

  test("a source checkout has no names an image's build wrote, so it reads its own classes'", () => {
    /*
     * The build step refuses a git checkout. A file left there by hand would
     * be read in place of the code's own migrations: delete it.
     */
    expect({
      file: PREBUILT_SCHEMA_MIGRATION_NAMES_PATH,
      there: fs.existsSync(PREBUILT_SCHEMA_MIGRATION_NAMES_PATH),
    }).toEqual({ file: PREBUILT_SCHEMA_MIGRATION_NAMES_PATH, there: false });
  });

  test("with none written, the names are the classes', loaded for it", async () => {
    const load: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SchemaMigrationList, "loadClasses")
      .mockResolvedValue([
        migration("AddSecond1790000000200"),
        migration("AddFirst1790000000100"),
      ]);

    await expect(
      SchemaMigrationList.readNames(path.join(folder, "none.json")),
    ).resolves.toEqual(["AddFirst1790000000100", "AddSecond1790000000200"]);
    expect(load).toHaveBeenCalledTimes(1);
  });

  test("with names written, those, and no migration is loaded", async () => {
    const file: string = path.join(folder, "names.json");
    fs.writeFileSync(
      file,
      JSON.stringify(["AddFirst1790000000100", "AddSecond1790000000200"]),
    );
    const load: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SchemaMigrationList,
      "loadClasses",
    );

    await expect(SchemaMigrationList.readNames(file)).resolves.toEqual([
      "AddFirst1790000000100",
      "AddSecond1790000000200",
    ]);
    expect(load).not.toHaveBeenCalled();
  });

  test("are read once, and each caller gets a list of its own", async () => {
    const read: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SchemaMigrationList, "readNames")
      .mockResolvedValue(["AddFirst1790000000100"]);

    const first: Array<string> = await SchemaMigrationList.getNames();
    first.push("Changed1790000000999");

    await expect(SchemaMigrationList.getNames()).resolves.toEqual([
      "AddFirst1790000000100",
    ]);
    expect(read).toHaveBeenCalledTimes(1);
    expect(read).toHaveBeenCalledWith(PREBUILT_SCHEMA_MIGRATION_NAMES_PATH);
  });

  test("a read that failed is tried again", async () => {
    const failure: Error = new Error("EACCES");
    const read: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SchemaMigrationList, "readNames")
      .mockRejectedValueOnce(failure)
      .mockResolvedValueOnce(["AddFirst1790000000100"]);

    await expect(SchemaMigrationList.getNames()).rejects.toBe(failure);
    await expect(SchemaMigrationList.getNames()).resolves.toEqual([
      "AddFirst1790000000100",
    ]);
    expect(read).toHaveBeenCalledTimes(2);
  });
});

describe("the names an image's build wrote", () => {
  test("none there: null", async () => {
    await expect(
      SchemaMigrationList.readPrebuiltNames(path.join(folder, "missing.json")),
    ).resolves.toBeNull();
  });

  test.each([
    ["an object", JSON.stringify({ names: ["AddFirst1790000000100"] })],
    ["an empty list", "[]"],
    ["a list with something else in it", '["AddFirst1790000000100", 7]'],
    ["a list with an empty name", '["AddFirst1790000000100", ""]'],
  ])(
    "%s is an error, not an empty list",
    async (_case: string, text: string) => {
      const file: string = path.join(folder, "bad.json");
      fs.writeFileSync(file, text);

      await expect(SchemaMigrationList.readPrebuiltNames(file)).rejects.toThrow(
        /should hold the names of the schema migrations/,
      );
    },
  );

  test("a file that is not JSON is an error", async () => {
    const file: string = path.join(folder, "truncated.json");
    fs.writeFileSync(file, '["AddFirst1790000000100", "AddSe');

    await expect(SchemaMigrationList.readPrebuiltNames(file)).rejects.toThrow();
  });
});

describe("options that list migrations", () => {
  const BASE: DataSourceOptions = { type: "postgres" } as DataSourceOptions;

  test("the app's own list none: theirs are this code's", () => {
    expect(SchemaMigrationList.listsMigrations(BASE)).toBe(false);
    expect(
      SchemaMigrationList.listsMigrations({
        ...BASE,
        migrations: [],
      } as DataSourceOptions),
    ).toBe(false);
    expect(SchemaMigrationList.classesListedIn(BASE)).toEqual([]);
  });

  test("a DataSource of a test's own, or the TypeORM CLI's, lists them", () => {
    const listed: SchemaMigrationClass = migration("AddFirst1790000000100");

    for (const migrations of [[listed], { listed: listed }]) {
      const options: DataSourceOptions = {
        ...BASE,
        migrations: migrations,
      } as DataSourceOptions;

      expect(SchemaMigrationList.listsMigrations(options)).toBe(true);
      expect(SchemaMigrationList.classesListedIn(options)).toEqual([listed]);
    }
    // A glob names files, not classes.
    expect(
      SchemaMigrationList.classesListedIn({
        ...BASE,
        migrations: ["dist/migrations/*.js", listed],
      } as DataSourceOptions),
    ).toEqual([listed]);
  });
});

describe("the image's build step", () => {
  test("writes every migration's name, in the order they run, as the processes read them", async () => {
    const file: string = path.join(folder, "written", "names.json");

    const written: { filePath: string; migrations: number } =
      await writePrebuiltSchemaMigrationNames(file);

    const names: Array<string> | null =
      await SchemaMigrationList.readPrebuiltNames(file);
    expect(names).toEqual(
      SchemaMigrationList.namesOfClasses(
        await SchemaMigrationList.loadClasses(),
      ),
    );
    expect(written).toEqual({ filePath: file, migrations: names!.length });
    expect(names!.length).toBeGreaterThan(1300);
  }, 300000);

  // Whether these tests run in a git checkout, as a dev server does.
  function inGitCheckout(): boolean {
    for (
      let current: string = __dirname;
      path.dirname(current) !== current;
      current = path.dirname(current)
    ) {
      if (fs.existsSync(path.join(current, ".git"))) {
        return true;
      }
    }
    return false;
  }

  (inGitCheckout() ? test : test.skip)(
    "writes where the processes read them only outside a git checkout: elsewhere with --out",
    () => {
      expect(() => {
        return prebuiltSchemaMigrationNamesPathFor([]);
      }).toThrow(/git checkout/);
      expect(
        prebuiltSchemaMigrationNamesPathFor([
          "--out",
          path.join(folder, "names.json"),
        ]),
      ).toBe(path.join(folder, "names.json"));
      expect(() => {
        return prebuiltSchemaMigrationNamesPathFor(["--out"]);
      }).toThrow(/--out needs the file/);
    },
  );
});
