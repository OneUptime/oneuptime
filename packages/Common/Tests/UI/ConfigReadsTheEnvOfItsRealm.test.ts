import { afterEach, describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";
import vm from "vm";

/*
 * COMMON/UI/CONFIG READS A BROWSER'S SETTINGS IN A BROWSER, AND THE
 * PROCESS'S IN NODE, AND LOADS IN BOTH.
 *
 * A page's server writes its settings into /env.js as window.process.env
 * (Server/Utils/FrontendEnvironment); Node has its process.env. The config
 * read `window?.process?.env || process?.env || {}`, and optional chaining
 * guards a value that is null or undefined, not a name never declared: in
 * Node, where `window` is not declared, the line threw "window is not
 * defined" instead of falling back to process.env (#11575), and in a
 * browser without a `process` and without env.js it would have thrown that
 * `process` is not. Each is now looked up with typeof.
 *
 * jest's jsdom environment cannot tell the two apart: its window is the
 * global object, so window.process is Node's process. So the module is also
 * run here as each realm runs it: compiled as the servers compile it and
 * evaluated in a V8 context of its own, whose globals are only those that
 * realm declares - a browser's window and no process, Node's process and no
 * window. Its imports are loaded as usual.
 */

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");
const UI_DIR: string = path.join(COMMON_ROOT, "UI");
const CONFIG_FILE: string = path.join(UI_DIR, "Config.ts");

type Env = Record<string, string>;

interface RealmConfig {
  getAllEnvVars: () => Env;
  env: (key: string) => string;
  HOST: string;
  BILLING_ENABLED: boolean;
}

// The globals a realm declares besides the language's own.
interface RealmGlobals {
  window?: { process?: { env?: Env } } | undefined;
  process?: { env: Env } | undefined;
}

const compiledConfig: string = ts.transpileModule(
  fs.readFileSync(CONFIG_FILE, "utf8"),
  {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2018,
      jsx: ts.JsxEmit.React,
      esModuleInterop: true,
    },
    fileName: CONFIG_FILE,
  },
).outputText;

/*
 * Common/UI/Config, evaluated in a context that declares exactly these
 * globals. Its imports (routes, URL, Hostname) are this test's modules.
 */
const loadInRealm: (globals: RealmGlobals) => RealmConfig = (
  globals: RealmGlobals,
): RealmConfig => {
  const moduleObject: { exports: Record<string, unknown> } = { exports: {} };

  const sandbox: Record<string, unknown> = {
    module: moduleObject,
    exports: moduleObject.exports,
    require: (specifier: string): unknown => {
      return jest.requireActual(path.resolve(UI_DIR, specifier));
    },
  };

  if ("window" in globals) {
    sandbox["window"] = globals.window;
  }

  if ("process" in globals) {
    sandbox["process"] = globals.process;
  }

  vm.runInContext(compiledConfig, vm.createContext(sandbox), {
    filename: CONFIG_FILE,
  });

  return moduleObject.exports as unknown as RealmConfig;
};

// What the config read before the fix, run in a realm of these globals.
const readAsBefore: (globals: RealmGlobals) => unknown = (
  globals: RealmGlobals,
): unknown => {
  return vm.runInContext(
    "window?.process?.env || process?.env || {}",
    vm.createContext({ ...globals }),
  );
};

describe("Common/UI/Config in a browser, after env.js", () => {
  const browser: () => RealmGlobals = (): RealmGlobals => {
    return {
      window: {
        process: {
          env: { HOST: "status.example.com", BILLING_ENABLED: "true" },
        },
      },
    };
  };

  test("is a realm with a window and no process", () => {
    expect(() => {
      vm.runInContext("process", vm.createContext({ ...browser() }));
    }).toThrow("process is not defined");
  });

  test("reads the settings the page's server wrote", () => {
    const config: RealmConfig = loadInRealm(browser());

    expect(config.HOST).toBe("status.example.com");
    expect(config.BILLING_ENABLED).toBe(true);
    expect(config.env("HOST")).toBe("status.example.com");
  });

  test("prefers them to a process a bundler gives the page", () => {
    const config: RealmConfig = loadInRealm({
      ...browser(),
      process: { env: { HOST: "bundled.example.com" } },
    });

    expect(config.HOST).toBe("status.example.com");
  });
});

describe("Common/UI/Config in a browser without env.js", () => {
  test("loads with its defaults, where it would have thrown that process is not defined", () => {
    expect(() => {
      readAsBefore({ window: {} });
    }).toThrow("process is not defined");

    const config: RealmConfig = loadInRealm({ window: {} });

    expect(config.HOST).toBe("");
    expect(config.BILLING_ENABLED).toBe(false);
    expect(config.getAllEnvVars()).toEqual({});
  });

  test("reads a bundler's process when the page has one", () => {
    const config: RealmConfig = loadInRealm({
      window: {},
      process: { env: { HOST: "bundled.example.com" } },
    });

    expect(config.HOST).toBe("bundled.example.com");
  });
});

describe("Common/UI/Config in Node", () => {
  const node: () => RealmGlobals = (): RealmGlobals => {
    return {
      process: { env: { HOST: "api.example.com", BILLING_ENABLED: "true" } },
    };
  };

  test("is a realm with a process and no window, where the old read threw", () => {
    expect(() => {
      readAsBefore(node());
    }).toThrow("window is not defined");
  });

  test("loads, and reads the process's settings", () => {
    const config: RealmConfig = loadInRealm(node());

    expect(config.HOST).toBe("api.example.com");
    expect(config.BILLING_ENABLED).toBe(true);
  });
});

describe("Common/UI/Config where neither is declared", () => {
  test("loads with its defaults instead of throwing", () => {
    const config: RealmConfig = loadInRealm({});

    expect(config.HOST).toBe("");
    expect(config.getAllEnvVars()).toEqual({});
    expect(config.env("HOST")).toBe("");
  });
});

/*
 * jest's own browser-like environment, where the window is the global
 * object and window.process is the process: the module loads, and reads the
 * env the page and Node share.
 */
describe("Common/UI/Config in jsdom", () => {
  const savedHost: string | undefined = process.env["HOST"];

  afterEach(() => {
    if (savedHost === undefined) {
      delete process.env["HOST"];
    } else {
      process.env["HOST"] = savedHost;
    }
  });

  test("loads, and reads the env window.process holds", () => {
    expect(typeof window).toBe("object");

    process.env["HOST"] = "jsdom.example.com";

    let config: RealmConfig | undefined;

    jest.isolateModules(() => {
      config = jest.requireActual(CONFIG_FILE) as RealmConfig;
    });

    expect(config!.HOST).toBe("jsdom.example.com");
    expect(config!.getAllEnvVars()["HOST"]).toBe("jsdom.example.com");
  });
});
