import { describe, expect, jest, test } from "@jest/globals";
import { postgresStartupOptions } from "../../../Server/Infrastructure/Postgres/DataSourceOptions";

/*
 * Every connection turns Postgres's JIT compiler off.
 *
 * Postgres compiles a statement to machine code once its estimated cost
 * passes jit_above_cost, and the reads behind incident and alert rules pass
 * it on empty tables: 170-270 ms compiling each, against 4 ms planning and
 * running it, seven of them for every incident or alert created. Creating
 * incidents and alerts through the API took Postgres 3.7 to 4.8 cores with
 * JIT on and 0.7 to 0.8 with it off (Scripts/Perf, 2026-10-27).
 *
 * jit=off rides in the libpq `options` startup parameter on EVERY connection,
 * even when DATABASE_IDLE_SESSION_TIMEOUT_MS=0 disables idle_session_timeout
 * (#11747), so turning off the idle session timeout never silently re-enables
 * JIT. Any caller-supplied PGOPTIONS (such as a test harness's search_path)
 * is preserved alongside it. PostgresJitOffPostgres.test.ts holds a real
 * Postgres to it.
 *
 * The module reads env at import time, so each case re-imports it in isolation.
 */

interface DataSourceExtra {
  options?: string;
}

/* Runs `load` on fresh module instances, with `env` set for its duration. */
function withEnv(
  env: Record<string, string | undefined>,
  load: () => void,
): void {
  jest.isolateModules(() => {
    const previous: Record<string, string | undefined> = {};

    for (const [key, value] of Object.entries(env)) {
      previous[key] = process.env[key];
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }

    try {
      load();
    } finally {
      for (const [key, value] of Object.entries(previous)) {
        if (value === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = value;
        }
      }
    }
  });
}

function loadExtra(env: Record<string, string | undefined>): DataSourceExtra {
  let extra: DataSourceExtra = {};

  withEnv(env, () => {
    /* eslint-disable @typescript-eslint/no-var-requires */
    const options: {
      default: { extra: DataSourceExtra };
      // eslint-disable-next-line @typescript-eslint/no-require-imports
    } = require("../../../Server/Infrastructure/Postgres/DataSourceOptions");
    /* eslint-enable @typescript-eslint/no-var-requires */

    extra = options.default.extra;
  });

  return extra;
}

// The settings a libpq `options` string sets, in order.
function settingsOf(options: string | undefined): Array<string> {
  return (options || "")
    .split(" -c ")
    .map((part: string) => {
      return part.replace(/^-c /, "").trim();
    })
    .filter((part: string) => {
      return part.length > 0;
    });
}

describe("Postgres's JIT compiler is off on every connection", () => {
  test("the default connection sends jit=off beside idle_session_timeout", () => {
    const extra: DataSourceExtra = loadExtra({
      DATABASE_IDLE_SESSION_TIMEOUT_MS: undefined,
      PGOPTIONS: undefined,
    });

    expect(settingsOf(extra.options)).toEqual([
      "idle_session_timeout=300000",
      "jit=off",
    ]);
  });

  test("a configured idle_session_timeout is still sent as it is", () => {
    const extra: DataSourceExtra = loadExtra({
      DATABASE_IDLE_SESSION_TIMEOUT_MS: "900000",
      PGOPTIONS: undefined,
    });

    expect(settingsOf(extra.options)).toEqual([
      "idle_session_timeout=900000",
      "jit=off",
    ]);
  });

  /*
   * Disabling idle_session_timeout (DATABASE_IDLE_SESSION_TIMEOUT_MS=0) must
   * NOT silently re-enable Postgres JIT (#11747).
   */
  test("with idle_session_timeout off, jit=off is still emitted", () => {
    const extra: DataSourceExtra = loadExtra({
      DATABASE_IDLE_SESSION_TIMEOUT_MS: "0",
      PGOPTIONS: undefined,
    });

    expect(settingsOf(extra.options)).toEqual(["jit=off"]);
  });

  test("preserves caller-supplied PGOPTIONS without duplicating jit=off", () => {
    const withSearchPath: DataSourceExtra = loadExtra({
      DATABASE_IDLE_SESSION_TIMEOUT_MS: "0",
      PGOPTIONS: "-c search_path=fleet,public",
    });

    expect(settingsOf(withSearchPath.options)).toEqual([
      "search_path=fleet,public",
      "jit=off",
    ]);

    const alreadyHasJitOff: DataSourceExtra = loadExtra({
      DATABASE_IDLE_SESSION_TIMEOUT_MS: "0",
      PGOPTIONS: "-c search_path=fleet,public -c jit=off",
    });

    expect(settingsOf(alreadyHasJitOff.options)).toEqual([
      "search_path=fleet,public",
      "jit=off",
    ]);
  });

  test("the options are libpq's -c form, always emitting jit=off", () => {
    expect(postgresStartupOptions(300000)).toEqual({
      options: "-c idle_session_timeout=300000 -c jit=off",
    });
    expect(postgresStartupOptions(0)).toEqual({
      options: "-c jit=off",
    });
    expect(postgresStartupOptions(-1)).toEqual({
      options: "-c jit=off",
    });
    expect(postgresStartupOptions(0, "-c search_path=custom")).toEqual({
      options: "-c search_path=custom -c jit=off",
    });
    expect(
      postgresStartupOptions(300000, "-c search_path=custom -c jit=off"),
    ).toEqual({
      options:
        "-c search_path=custom -c jit=off -c idle_session_timeout=300000",
    });
    expect(postgresStartupOptions(0, undefined, false)).toEqual({});
    expect(postgresStartupOptions(300000, undefined, false)).toEqual({
      options: "-c idle_session_timeout=300000",
    });
  });

  test("honors DATABASE_DISABLE_JIT=false while keeping jit=off enabled by default and when true", () => {
    const explicitTrue: DataSourceExtra = loadExtra({
      DATABASE_IDLE_SESSION_TIMEOUT_MS: "0",
      DATABASE_DISABLE_JIT: "true",
      PGOPTIONS: undefined,
    });
    expect(settingsOf(explicitTrue.options)).toEqual(["jit=off"]);

    const disabled: DataSourceExtra = loadExtra({
      DATABASE_IDLE_SESSION_TIMEOUT_MS: "0",
      DATABASE_DISABLE_JIT: "false",
      PGOPTIONS: undefined,
    });
    expect(disabled.options).toBeUndefined();
  });
});
