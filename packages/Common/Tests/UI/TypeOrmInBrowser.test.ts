import { afterAll, describe, expect, jest, test } from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import vm from "vm";
import * as TypeOrm from "typeorm";
import * as TypeOrmInBrowser from "../../UI/TypeOrmInBrowser";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  buildFirstLoad,
  FirstLoadBuild,
  inputsOfPackage,
  inputsUnder,
} from "../Helpers/FirstLoadBuild";

/*
 * A BROWSER BUILD LOADS TYPEORM'S DECORATORS, NOT TYPEORM (#13475).
 *
 * Every model declares its table with typeorm's decorators, and every
 * frontend draws models, so every page of every frontend loaded typeorm's
 * whole browser build before it could draw: about 38 KiB of brotli, and
 * the packages it brings, none of which a browser ran. The frontends'
 * builds answer "typeorm" with Common/UI/TypeOrmInBrowser.ts now
 * (Common/UI/esbuild-typeorm.js), and Node.js loads typeorm itself.
 *
 * What a browser runs of typeorm is what these hold the module to: the
 * decorators the models use, recording nothing; BaseEntity, which every
 * model extends, with none of typeorm's members, none of which a browser
 * calls; FindOperator, for an instanceof that nothing in a browser
 * satisfies; and what typeorm's browser build did as it loaded, which code
 * a browser runs relies on - reflect-metadata, and the global Buffer. Every
 * model is the model the server loads but for typeorm's own store, and a
 * browser build of every module of Common's that imports typeorm finds
 * each name it runs here, and nothing of typeorm.
 */

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");
const COMMON_MODULES: string = path.join(COMMON_ROOT, "node_modules");
const ESBUILD_CONFIG: string = path.join(
  COMMON_ROOT,
  "UI",
  "esbuild-config.js",
);
const TYPEORM_IN_BROWSER: string = path.join(
  COMMON_ROOT,
  "UI",
  "TypeOrmInBrowser.ts",
);

interface TypeormPluginModule {
  TYPEORM_IN_BROWSER: string;
  describeSubpathImport: (specifier: string) => string;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const TypeormPlugin: TypeormPluginModule = require(
  path.join(COMMON_ROOT, "UI", "esbuild-typeorm.js"),
) as TypeormPluginModule;

// The decorators the models use: what a browser build runs of typeorm's.
const DECORATORS: ReadonlyArray<string> = [
  "BeforeInsert",
  "Check",
  "Column",
  "CreateDateColumn",
  "DeleteDateColumn",
  "Entity",
  "Index",
  "JoinColumn",
  "JoinTable",
  "ManyToMany",
  "ManyToOne",
  "PrimaryGeneratedColumn",
  "UpdateDateColumn",
  "VersionColumn",
  "VirtualColumn",
];

type ModelType = { new (): BaseModel };

// Models/DatabaseModels/Index: every model.
type ModelIndex = { default: Array<ModelType> };

const temporaryRoots: Array<string> = [];

afterAll(() => {
  for (const root of temporaryRoots) {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

describe("what a browser build loads for typeorm", () => {
  test("is the decorators the models use, BaseEntity and FindOperator, each a name of typeorm's: nothing more", () => {
    expect(Object.keys(TypeOrmInBrowser).sort()).toEqual(
      [...DECORATORS, "BaseEntity", "FindOperator"].sort(),
    );

    for (const name of Object.keys(TypeOrmInBrowser)) {
      expect([name, typeof (TypeOrm as Record<string, unknown>)[name]]).toEqual(
        [name, "function"],
      );
    }
  });

  test("each decorator records nothing, and leaves the class, field or method it decorates as it was", () => {
    for (const name of DECORATORS) {
      const decoratorOf: (...args: Array<unknown>) => unknown = (
        TypeOrmInBrowser as unknown as Record<
          string,
          (...args: Array<unknown>) => unknown
        >
      )[name]!;

      class Decorated {
        public field: string = "field";

        public method(): string {
          return "method";
        }
      }

      const methodDescriptor: PropertyDescriptor | undefined =
        Object.getOwnPropertyDescriptor(Decorated.prototype, "method");
      const decorate: (...args: Array<unknown>) => unknown = decoratorOf(
        { type: "text", nullable: true },
        "a second argument",
      ) as (...args: Array<unknown>) => unknown;

      expect([name, typeof decorate]).toEqual([name, "function"]);
      expect([name, decorate(Decorated)]).toEqual([name, undefined]);
      expect([name, decorate(Decorated.prototype, "field")]).toEqual([
        name,
        undefined,
      ]);
      expect([
        name,
        decorate(Decorated.prototype, "method", methodDescriptor),
      ]).toEqual([name, undefined]);
      expect(Object.getOwnPropertyNames(Decorated.prototype)).toEqual([
        "constructor",
        "method",
      ]);
      expect(
        Object.getOwnPropertyDescriptor(Decorated.prototype, "method"),
      ).toEqual(methodDescriptor);
      expect(new Decorated()).toEqual({ field: "field" });
    }
  });

  test("BaseEntity has none of typeorm's members: each asks a DataSource, which a browser never has", () => {
    expect(
      Object.getOwnPropertyNames(TypeOrmInBrowser.BaseEntity.prototype),
    ).toEqual(["constructor"]);
    expect(
      Object.getOwnPropertyNames(TypeOrmInBrowser.BaseEntity).sort(),
    ).toEqual(["length", "name", "prototype"]);
    // typeorm's own: what a browser build no longer carries.
    expect(Object.getOwnPropertyNames(TypeOrm.BaseEntity.prototype)).toEqual(
      expect.arrayContaining(["hasId", "save", "remove", "reload"]),
    );
    expect(() => {
      return TypeOrm.BaseEntity.getRepository();
    }).toThrow("DataSource is not set for this entity.");
  });

  test("FindOperator is a class that nothing a browser makes is, so a column's transformer reads a value as a value", () => {
    expect(typeof TypeOrmInBrowser.FindOperator).toBe("function");
    expect({} instanceof TypeOrmInBrowser.FindOperator).toBe(false);
    expect(TypeOrm.Equal("a") instanceof TypeOrmInBrowser.FindOperator).toBe(
      false,
    );
  });
});

/*
 * Every model, loaded once with typeorm and once with the module a browser
 * build loads in its place: what a page reads of it, read from both. A
 * model's class and its prototypes down to BaseEntity - each own name, and
 * each value OneUptime's own decorators put there (its table's names,
 * permissions, API path) - its statics, the fields of a new record, and
 * the metadata of each field (TableColumn, ColumnAccessControl ...).
 */
interface ModelShape {
  name: string;
  fields: Array<string>;
  prototypes: Array<string>;
  statics: Array<string>;
  fieldMetadata: Array<string>;
}

const describeValue: (value: unknown) => string = (value: unknown): string => {
  if (typeof value === "function") {
    return `function ${(value as { name: string }).name}`;
  }

  try {
    return JSON.stringify(value) ?? String(value);
  } catch {
    return "not JSON";
  }
};

// A prototype or a class, as its own names are read.
type Holder = Record<string, unknown>;

const describeOwn: (holder: Holder) => string = (holder: Holder): string => {
  return Object.getOwnPropertyNames(holder)
    .sort()
    .map((key: string): string => {
      const descriptor: PropertyDescriptor = Object.getOwnPropertyDescriptor(
        holder,
        key,
      )!;

      return descriptor.get || descriptor.set
        ? `${key}: accessor`
        : `${key}: ${describeValue(descriptor.value)}`;
    })
    .join("; ");
};

const shapeOf: (model: ModelType) => ModelShape = (
  model: ModelType,
): ModelShape => {
  const prototypes: Array<string> = [];
  const statics: Array<string> = [];
  const fieldMetadata: Array<string> = [];
  const fields: Array<string> = Object.keys(new model());

  for (
    let prototype: Holder = model.prototype as unknown as Holder;
    (prototype["constructor"] as { name: string }).name !== "BaseEntity";
    prototype = Object.getPrototypeOf(prototype) as Holder
  ) {
    prototypes.push(describeOwn(prototype));
    statics.push(describeOwn(prototype["constructor"] as Holder));

    for (const field of fields) {
      for (const key of Reflect.getOwnMetadataKeys(prototype, field)) {
        fieldMetadata.push(
          `${field} ${String(key)}: ${describeValue(
            Reflect.getOwnMetadata(key, prototype, field),
          )}`,
        );
      }
    }
  }

  return {
    name: model.name,
    fields: fields,
    prototypes: prototypes,
    statics: statics,
    fieldMetadata: fieldMetadata.sort(),
  };
};

const loadEveryModel: (
  typeorm: "itself" | "as a browser build has it",
) => Array<ModelType> = (
  typeorm: "itself" | "as a browser build has it",
): Array<ModelType> => {
  const loaded: { models: Array<ModelType> } = { models: [] };

  jest.isolateModules(() => {
    if (typeorm === "as a browser build has it") {
      jest.doMock("typeorm", () => {
        return jest.requireActual("../../UI/TypeOrmInBrowser");
      });
    }

    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    const index: ModelIndex = require("../../Models/DatabaseModels/Index");

    loaded.models = index.default;
  });

  jest.dontMock("typeorm");

  return loaded.models;
};

describe("every model, as a browser build loads it", () => {
  test("is the model the server loads, but for typeorm's own store: its table, fields, statics and each field's metadata", () => {
    const withTypeorm: Array<ModelType> = loadEveryModel("itself");
    const inBrowser: Array<ModelType> = loadEveryModel(
      "as a browser build has it",
    );

    // Loaded apart: the browser's models extend the module's BaseEntity.
    expect(withTypeorm.length).toBeGreaterThan(600);
    expect(inBrowser.length).toBe(withTypeorm.length);
    expect(
      Object.getPrototypeOf(
        Object.getPrototypeOf(inBrowser[0]!.prototype).constructor,
      ),
    ).not.toBe(TypeOrm.BaseEntity);

    for (let index: number = 0; index < withTypeorm.length; index++) {
      const server: ModelShape = shapeOf(withTypeorm[index]!);
      const browser: ModelShape = shapeOf(inBrowser[index]!);

      expect(browser).toEqual(server);
      expect(server.prototypes.length).toBeGreaterThan(1);
    }
  }, 300000);
});

interface BrowserBuild {
  inputs: Array<string>;
  errors: Array<string>;
  code: string;
}

/*
 * A browser build of an entry, as the frontends build (the shared esbuild
 * config, for production), in one file to run: what it bundled, the errors
 * it stopped on, and the code. The entry sits outside Common, as a
 * frontend's own code does. withTypeorm builds it as it was built before
 * #13475, with typeorm's own browser build.
 */
const buildInBrowser: (data: {
  entry: string;
  withTypeorm?: boolean;
}) => BrowserBuild = (data: {
  entry: string;
  withTypeorm?: boolean;
}): BrowserBuild => {
  const root: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-typeorm-in-browser-"),
  );
  temporaryRoots.push(root);
  fs.symlinkSync(COMMON_MODULES, path.join(root, "node_modules"), "dir");

  const entry: string = path.join(root, "Entry.ts");

  fs.writeFileSync(entry, data.entry);

  const script: string = `
    const configModule = require(${JSON.stringify(ESBUILD_CONFIG)});
    const esbuild = require(require.resolve("esbuild", {
      paths: [${JSON.stringify(COMMON_MODULES)}],
    }));
    const config = configModule.createConfig({
      serviceName: "Dashboard",
      publicPath: "/dashboard/dist/",
      entryPoint: ${JSON.stringify(entry)},
    });
    if (${JSON.stringify(Boolean(data.withTypeorm))}) {
      config.plugins = config.plugins.filter((plugin) => {
        return plugin.name !== "oneuptime-typeorm-in-browser";
      });
    }
    config.write = false;
    config.splitting = false;
    config.format = "iife";
    config.sourcemap = false;
    config.metafile = true;
    config.logLevel = "silent";

    esbuild.build(config).then((result) => {
      console.log(JSON.stringify({
        inputs: Object.keys(result.metafile.inputs),
        errors: [],
        code: result.outputFiles[0].text,
      }));
    }).catch((error) => {
      console.log(JSON.stringify({
        inputs: [],
        errors: (error.errors || []).map((each) => each.text),
        code: "",
      }));
    });
  `;

  return JSON.parse(
    childProcess.execFileSync(process.execPath, ["-e", script], {
      cwd: COMMON_ROOT,
      env: { ...process.env, NODE_ENV: "production" },
      encoding: "utf8",
      timeout: 120000,
      maxBuffer: 64 * 1024 * 1024,
    }),
  ) as BrowserBuild;
};

// The inputs a build took from typeorm's package.
const typeormInputs: (inputs: ReadonlyArray<string>) => Array<string> = (
  inputs: ReadonlyArray<string>,
): Array<string> => {
  return inputsOfPackage(inputs, "typeorm");
};

/*
 * What a page's globals are after a build's code ran, as a page with
 * neither a Buffer nor reflect-metadata of its own: whether there is a
 * global Buffer, and what it makes of some bytes; and whether Reflect reads
 * metadata.
 */
const globalsAfterRunning: (code: string) => {
  buffer: string;
  readsMetadata: boolean;
} = (code: string): { buffer: string; readsMetadata: boolean } => {
  const page: vm.Context = vm.createContext({ console: console });

  vm.runInContext(code, page);

  return vm.runInContext(
    `({
      buffer: typeof Buffer === "function" ? Buffer.from("OneUptime").toString("base64") : "no Buffer",
      readsMetadata: typeof Reflect.getMetadata === "function",
    })`,
    page,
  ) as { buffer: string; readsMetadata: boolean };
};

describe("a browser build", () => {
  test("answers typeorm with the module, from a frontend's own code too, and bundles nothing of typeorm's", () => {
    const built: BrowserBuild = buildInBrowser({
      entry: `
        import { Column, Entity } from "typeorm";

        @Entity({ name: "Example" })
        export class Example {
          @Column({ type: "text" })
          public name?: string = undefined;
        }
      `,
    });

    expect(built.errors).toEqual([]);
    expect(inputsUnder(built.inputs, "UI/TypeOrmInBrowser.ts")).toHaveLength(1);
    expect(typeormInputs(built.inputs)).toEqual([]);
  });

  test("sets the global Buffer and loads reflect-metadata as it loads, as typeorm's own browser build does", () => {
    const entry: string = `import "typeorm";`;
    const before: BrowserBuild = buildInBrowser({
      entry: entry,
      withTypeorm: true,
    });
    const after: BrowserBuild = buildInBrowser({ entry: entry });

    expect(before.errors).toEqual([]);
    expect(after.errors).toEqual([]);
    // Before: typeorm's browser build, which set them.
    expect(typeormInputs(before.inputs).length).toBeGreaterThan(100);
    expect(globalsAfterRunning(before.code)).toEqual({
      buffer: "T25lVXB0aW1l",
      readsMetadata: true,
    });
    // Now: the module, which sets them the same, from the same packages.
    expect(typeormInputs(after.inputs)).toEqual([]);
    expect(globalsAfterRunning(after.code)).toEqual({
      buffer: "T25lVXB0aW1l",
      readsMetadata: true,
    });
    expect(inputsOfPackage(after.inputs, "buffer").length).toBeGreaterThan(0);
    expect(
      inputsOfPackage(after.inputs, "reflect-metadata").length,
    ).toBeGreaterThan(0);
  }, 240000);

  test("fails on a module inside typeorm that it would have to load, saying why", () => {
    const specifier: string = "typeorm/find-options/FindOperator";
    const built: BrowserBuild = buildInBrowser({
      entry: `
        import { FindOperator } from "${specifier}";

        export const isOperator = (value: unknown): boolean => {
          return value instanceof FindOperator;
        };
      `,
    });

    expect(built.errors).toEqual([
      TypeormPlugin.describeSubpathImport(specifier),
    ]);
    expect(TypeormPlugin.describeSubpathImport(specifier)).toContain(
      "Common/UI/TypeOrmInBrowser.ts",
    );
  });

  test("builds an import of a type alone from inside typeorm, which TypeScript leaves out of the code", () => {
    const built: BrowserBuild = buildInBrowser({
      entry: `
        import { ValueTransformer } from "typeorm/decorator/options/ValueTransformer";

        export const asIs: ValueTransformer = {
          to: (value: unknown) => value,
          from: (value: unknown) => value,
        };
      `,
    });

    expect(built.errors).toEqual([]);
    expect(typeormInputs(built.inputs)).toEqual([]);
  });

  test("is answered with the file the plugin names", () => {
    expect(TypeormPlugin.TYPEORM_IN_BROWSER).toBe(TYPEORM_IN_BROWSER);
  });
});

/*
 * Every module of Common's but the server's that imports typeorm: each
 * model, and the Types that name a decorator, an operator or a transformer.
 */
const IMPORTS_TYPEORM: RegExp = /from "typeorm(?:\/[^"]*)?"/;
const TYPESCRIPT_FILE: RegExp = /\.tsx?$/;

const modulesImportingTypeorm: () => Array<string> = (): Array<string> => {
  const found: Array<string> = [];

  const walk: (directory: string) => void = (directory: string): void => {
    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      const full: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        walk(full);
      } else if (
        TYPESCRIPT_FILE.test(entry.name) &&
        !entry.name.endsWith(".d.ts") &&
        IMPORTS_TYPEORM.test(fs.readFileSync(full, "utf8"))
      ) {
        found.push(full);
      }
    }
  };

  for (const directory of ["Models", "Types", "UI", "Utils"]) {
    walk(path.join(COMMON_ROOT, directory));
  }

  return found.sort();
};

describe("a browser build of every module of Common's that imports typeorm", () => {
  test("builds: each name the code runs is the module's, and it bundles nothing of typeorm's, nor what typeorm brought", () => {
    const modules: Array<string> = modulesImportingTypeorm();

    // The models, and the Types that import a name of typeorm's.
    expect(modules.length).toBeGreaterThan(700);

    const built: FirstLoadBuild = buildFirstLoad({
      entryLines: modules.map((module: string, index: number): string => {
        return `export * as Module${index} from ${JSON.stringify(module)};`;
      }),
      serviceName: "Dashboard",
      publicPath: "/dashboard/dist/",
    });

    const inputs: Array<string> = [...built.firstLoad, ...built.loadedLater];

    expect(inputsUnder(inputs, "UI/TypeOrmInBrowser.ts")).toHaveLength(1);
    expect(typeormInputs(inputs)).toEqual([]);

    // What typeorm's browser build brought with it, for its query builders and its drivers.
    for (const name of ["sha.js", "safe-buffer", "to-buffer", "debug"]) {
      expect([name, inputsOfPackage(inputs, name)]).toEqual([name, []]);
    }

    // The global Buffer, which the module sets as typeorm's browser build did.
    expect(inputsOfPackage(inputs, "buffer").length).toBeGreaterThan(0);
  }, 300000);
});
