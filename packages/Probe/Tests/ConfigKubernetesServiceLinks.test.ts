import type { SpyInstance } from "jest-mock";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A PROBE IN A NAMESPACE WITH A SERVICE CALLED REDIS STARTS (#12961, #1720).
 *
 * For every Service in its namespace, Kubernetes gives a pod
 * <SERVICE>_PORT=tcp://<address>:<port>. The probe loads the server's
 * settings (OnlineCheck reads IsBillingEnabled from them), which read
 * REDIS_PORT, VALKEY_PORT, DATABASE_PORT, CLICKHOUSE_PORT, APP_PORT and
 * HOME_PORT, so a probe beside a Service called redis stopped before it
 * logged anything else:
 *
 *   BadDataException [Error]: Invalid number: NaN
 *       at new PositiveNumber (Common/Types/PositiveNumber.ts)
 *       at new Port (Common/Types/Port.ts)
 *       at Object.<anonymous> (Common/Server/EnvironmentConfig.ts)
 *
 * Now it loads, and its log names each such variable once.
 */

const SERVICE_LINKS: Record<string, string> = {
  REDIS_PORT: "tcp://10.0.0.1:6379",
  VALKEY_PORT: "tcp://10.0.0.2:6379",
  DATABASE_PORT: "tcp://10.0.0.3:5432",
  CLICKHOUSE_PORT: "tcp://10.0.0.4:8123",
  APP_PORT: "tcp://10.0.0.5:80",
  HOME_PORT: "tcp://10.0.0.6:80",
};

const ENVIRONMENT_KEYS: Array<string> = [
  "ONEUPTIME_URL",
  "PROBE_KEY",
  ...Object.keys(SERVICE_LINKS),
];

const ORIGINAL_ENVIRONMENT: Record<string, string | undefined> =
  Object.fromEntries(
    ENVIRONMENT_KEYS.map((key: string): [string, string | undefined] => {
      return [key, process.env[key]];
    }),
  );

let warn: SpyInstance<typeof console.warn>;

beforeEach(() => {
  warn = jest.spyOn(console, "warn").mockImplementation((): void => {});
  process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
  process.env["PROBE_KEY"] = "a-probe-key-of-its-own";
  Object.assign(process.env, SERVICE_LINKS);
});

afterEach(() => {
  warn.mockRestore();

  for (const key of ENVIRONMENT_KEYS) {
    const value: string | undefined = ORIGINAL_ENVIRONMENT[key];

    if (value === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = value;
    }
  }
});

function loadInIsolation(modulePath: string): unknown {
  let loaded: unknown = undefined;

  jest.isolateModules(() => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    loaded = require(modulePath);
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  });

  return loaded;
}

describe("a probe beside Services called redis, valkey, database, clickhouse, app and home", () => {
  test("loads its settings and the server's, instead of stopping with Invalid number: NaN", () => {
    expect(() => {
      loadInIsolation("../Config");
      // The import #1720's probe stopped at.
      loadInIsolation("../Utils/OnlineCheck");
    }).not.toThrow();
  });

  test("names each variable in its log as a Kubernetes service-link value it ignored", () => {
    loadInIsolation("../Utils/OnlineCheck");

    const lines: Array<string> = warn.mock.calls.map(
      (call: Array<unknown>): string => {
        return String(call[0]);
      },
    );

    for (const name of Object.keys(SERVICE_LINKS)) {
      const named: Array<string> = lines.filter((line: string): boolean => {
        return line.includes(`Ignoring ${name}="${SERVICE_LINKS[name]}"`);
      });

      expect({ name, lines: named.length }).toEqual({ name, lines: 1 });
      expect(named[0]).toContain("(a service link)");
    }
  });
});
