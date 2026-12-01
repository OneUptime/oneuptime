import { beforeAll, describe, expect, test } from "@jest/globals";
import { SpawnSyncReturns } from "child_process";
import path from "path";
import {
  lastJsonLine,
  runTranspileOnlyNode,
} from "../Helpers/TranspileOnlyNode";

/*
 * COMMON/UI/CONFIG LOADS IN NODE, AND READS THE PROCESS'S SETTINGS.
 *
 * Its settings are read as it loads (HTTP_PROTOCOL, HOST and the rest),
 * through getAllEnvVars, which read `window?.process?.env || process?.env`.
 * Optional chaining guards a value that is null or undefined, not a name
 * that was never declared: in Node, where there is no window, that line
 * threw "ReferenceError: window is not defined" instead of falling back to
 * process.env, so no module that imports this one - API, ModelAPI,
 * ProjectUtil, the Dashboard's RouteMap - could be loaded in Node at all
 * (#11575).
 *
 * Common's jest environment is jsdom, whose window is the global object, so
 * this runs the modules in a fresh Node instead (Helpers/TranspileOnlyNode),
 * each file transpiled as a server or a script loads it: no window, no
 * jest. Run against the line before the fix, the config and each importer
 * below threw "window is not defined".
 */

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");

// A fresh Node needs a few seconds to transpile what these modules import.
const NODE_TIMEOUT_IN_MS: number = 120000;

interface NodeLoad {
  windowType: string;
  error: string | null;
  config: {
    HOST: string;
    HTTP_PROTOCOL: string;
    BILLING_ENABLED: boolean;
    APP_API_URL: string;
    probeBeforeSet: string;
    probeAfterSet: string;
  } | null;
  loaded: Record<string, boolean>;
}

// The modules the issue named, which import Common/UI/Config.
const IMPORTERS: ReadonlyArray<string> = [
  "UI/Utils/API/API",
  "UI/Utils/ModelAPI/ModelAPI",
  "UI/Utils/Project",
];

// Loads Common/UI/Config, then each importer, in a fresh Node with this env.
const loadInNode: (env: Record<string, string>) => NodeLoad = (
  env: Record<string, string>,
): NodeLoad => {
  /*
   * ModelAPI imports the forms it opens, which are .tsx; they are compiled
   * as .ts files are, with React's JSX, and a stylesheet - the bundler's to
   * load - is skipped.
   */
  const script: string = `
    const fs = require("fs");
    const path = require("path");
    const typescript = require(${JSON.stringify(require.resolve("typescript"))});
    require.extensions[".tsx"] = (module, filename) => {
      const output = typescript.transpileModule(fs.readFileSync(filename, "utf8"), {
        fileName: filename,
        compilerOptions: {
          module: typescript.ModuleKind.CommonJS,
          target: typescript.ScriptTarget.ES2018,
          jsx: typescript.JsxEmit.React,
          esModuleInterop: true,
          experimentalDecorators: true,
          emitDecoratorMetadata: true,
        },
      }).outputText;
      module._compile(output, filename);
    };
    for (const stylesheet of [".css", ".scss"]) {
      require.extensions[stylesheet] = () => {};
    }
    const root = ${JSON.stringify(COMMON_ROOT)};
    const settings = ${JSON.stringify(env)};
    for (const key of ["HOST", "HTTP_PROTOCOL", "BILLING_ENABLED", "CONFIG_LOADS_IN_NODE_PROBE"]) {
      delete process.env[key];
    }
    Object.assign(process.env, settings);

    const result = { windowType: typeof window, error: null, config: null, loaded: {} };

    try {
      const config = require(path.join(root, "UI/Config"));
      const probeBeforeSet = config.env("CONFIG_LOADS_IN_NODE_PROBE");
      process.env["CONFIG_LOADS_IN_NODE_PROBE"] = "read-late";
      result.config = {
        HOST: config.HOST,
        HTTP_PROTOCOL: config.HTTP_PROTOCOL.toString(),
        BILLING_ENABLED: config.BILLING_ENABLED,
        APP_API_URL: config.APP_API_URL.toString(),
        probeBeforeSet,
        probeAfterSet: config.env("CONFIG_LOADS_IN_NODE_PROBE"),
      };
      for (const importer of ${JSON.stringify(IMPORTERS)}) {
        result.loaded[importer] = Boolean(require(path.join(root, importer)).default);
      }
    } catch (error) {
      result.error = String(error && error.stack ? error.stack.split("\\n")[0] : error);
    }

    console.log(JSON.stringify(result));
  `;

  const run: SpawnSyncReturns<string> = runTranspileOnlyNode(script, {
    cwd: COMMON_ROOT,
    timeoutMs: NODE_TIMEOUT_IN_MS,
  });

  return lastJsonLine<NodeLoad>(run);
};

describe("Common/UI/Config in Node", () => {
  let configured: NodeLoad;
  let unconfigured: NodeLoad;

  beforeAll(() => {
    configured = loadInNode({
      HOST: "oneuptime.example.com",
      HTTP_PROTOCOL: "https",
      BILLING_ENABLED: "true",
    });
    unconfigured = loadInNode({});
  }, 2 * NODE_TIMEOUT_IN_MS);

  test("runs where there is no window, and loads instead of throwing that window is not defined", () => {
    expect(configured.windowType).toBe("undefined");
    expect(configured.error).toBeNull();
    expect(unconfigured.error).toBeNull();
  });

  test("reads the settings it loads with from the process's env", () => {
    expect(configured.config).toMatchObject({
      HOST: "oneuptime.example.com",
      HTTP_PROTOCOL: "https://",
      BILLING_ENABLED: true,
      APP_API_URL: "https://oneuptime.example.com/api",
    });
  });

  test("reads a setting set after it loaded, as env() is asked", () => {
    expect(configured.config?.probeBeforeSet).toBe("");
    expect(configured.config?.probeAfterSet).toBe("read-late");
  });

  test.each(
    IMPORTERS.map((importer: string): [string] => {
      return [importer];
    }),
  )("%s, which imports it, loads in Node too", (importer: string) => {
    expect(configured.loaded[importer]).toBe(true);
  });

  test("falls back to its defaults for what the process's env does not set", () => {
    expect(unconfigured.config).toMatchObject({
      HOST: "",
      HTTP_PROTOCOL: "http://",
      BILLING_ENABLED: false,
    });
  });
});
