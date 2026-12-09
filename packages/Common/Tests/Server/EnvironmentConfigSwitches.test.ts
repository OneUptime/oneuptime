import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import type { EnvironmentConfigWarning } from "../../Server/EnvironmentConfig";
import type {
  InstallationHealthFacts,
  InstallationHealthFinding,
} from "../../Types/InstallationHealth/InstallationHealth";

/*
 * The settings EnvironmentConfig reads as switches, words and numbers
 * (#12876). A value it can read means what it says - TRUE is true, False is
 * false - and one it cannot read keeps the default, as it always did, but is
 * said: once in the log, and on the Health page's Environment configuration
 * finding, with a fix that names npm start and helm upgrade.
 *
 * EnvironmentConfig reads process.env at module load, so every case sets the
 * environment, resets the module registry and imports afresh.
 */

interface Loaded {
  config: typeof import("../../Server/EnvironmentConfig");
  warnings: Array<string>;
  logged: Array<string>;
}

const MANAGED_KEYS: Array<string> = [
  "DISABLE_INSTANCE_CHECK_IN",
  "RUN_DATABASE_MIGRATIONS_ON_BOOT",
  "DATABASE_SSL_REJECT_UNAUTHORIZED",
  "HTTP_PROTOCOL",
  "PROVISION_SSL",
  "VALKEY_DB",
  "REDIS_DB",
  "VALKEY_IP_FAMILY",
  "REDIS_IP_FAMILY",
  "AVERAGE_LOG_ROW_SIZE_IN_BYTES",
  "INBOUND_EMAIL_PROVIDER",
  "CLAMAV_PORT",
  "TRUSTED_PROXY_HOPS",
  "IS_ENTERPRISE_EDITION",
];

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

let warnSpy: SpyInstance<typeof console.warn> | null = null;

async function load(overrides: Record<string, string>): Promise<Loaded> {
  for (const key of MANAGED_KEYS) {
    delete process.env[key];
  }

  Object.assign(process.env, overrides);
  jest.resetModules();

  const spy: SpyInstance<typeof console.warn> = jest
    .spyOn(console, "warn")
    .mockImplementation((): void => {});
  warnSpy = spy;

  const config: typeof import("../../Server/EnvironmentConfig") = await import(
    "../../Server/EnvironmentConfig"
  );

  return {
    config: config,
    warnings: config
      .getEnvironmentConfigWarnings()
      .map((warning: EnvironmentConfigWarning): string => {
        return `${warning.envVar}=${warning.rawValue}`;
      })
      .filter((setting: string): boolean => {
        return MANAGED_KEYS.includes(setting.split("=")[0] || "");
      }),
    logged: spy.mock.calls.map((call: Array<unknown>): string => {
      return String(call[0]);
    }),
  };
}

afterEach(() => {
  warnSpy?.mockRestore();
  warnSpy = null;
  process.env = { ...originalEnv };
  jest.resetModules();
});

describe("DISABLE_INSTANCE_CHECK_IN", () => {
  test("TRUE turns the daily check-in off, without a word", async () => {
    const loaded: Loaded = await load({ DISABLE_INSTANCE_CHECK_IN: "TRUE" });

    expect(loaded.config.DisableInstanceCheckIn).toBe(true);
    expect(loaded.warnings).toEqual([]);
  });

  test("1 leaves it on, says so at boot, and the Health page's Environment configuration names it", async () => {
    const loaded: Loaded = await load({ DISABLE_INSTANCE_CHECK_IN: "1" });

    expect(loaded.config.DisableInstanceCheckIn).toBe(false);
    expect(loaded.warnings).toEqual(["DISABLE_INSTANCE_CHECK_IN=1"]);
    expect(
      loaded.logged.filter((line: string): boolean => {
        return line.includes('DISABLE_INSTANCE_CHECK_IN="1"');
      }),
    ).toHaveLength(1);

    const { default: InstallationHealthUtil } = await import(
      "../../Types/InstallationHealth/InstallationHealth"
    );

    // What AdminHealth hands the Health page (runtimeConfig.invalidEnvVars).
    const facts: InstallationHealthFacts = {
      isPostgresConnected: true,
      isClickhouseConnected: true,
      isValkeyConnected: true,
      migrations: { pending: 0, failure: null },
      clickhouseDisks: [],
      queues: [],
      runtimeConfig: {
        invalidEnvVars: loaded.config
          .getEnvironmentConfigWarnings()
          .map((warning: EnvironmentConfigWarning): string => {
            return warning.envVar;
          }),
      },
      version: {
        current: "18.1.0",
        latest: "18.1.0",
        isUpdateAvailable: false,
        isUpdateCheckDisabled: false,
      },
      serverSetup: null,
    };

    const finding: InstallationHealthFinding | undefined =
      InstallationHealthUtil.evaluate(facts).find(
        (candidate: InstallationHealthFinding): boolean => {
          return candidate.id === "invalid-environment-config";
        },
      );

    expect(finding?.sentence).toContain("DISABLE_INSTANCE_CHECK_IN");
    expect(finding?.fixSentence).toBe(
      "Fix them in config.env and run npm start (Docker Compose), or in your Helm values and run helm upgrade (Kubernetes).",
    );
  });
});

describe("a switch on by default", () => {
  test("False turns it off; 0 leaves it on, and is said", async () => {
    expect(
      (await load({ RUN_DATABASE_MIGRATIONS_ON_BOOT: "False" })).config
        .RunDatabaseMigrationsOnBoot,
    ).toBe(false);

    const loaded: Loaded = await load({ RUN_DATABASE_MIGRATIONS_ON_BOOT: "0" });

    expect(loaded.config.RunDatabaseMigrationsOnBoot).toBe(true);
    expect(loaded.warnings).toEqual(["RUN_DATABASE_MIGRATIONS_ON_BOOT=0"]);
  });
});

describe("a setting something else reads exactly as written", () => {
  test("HTTP_PROTOCOL=HTTPS is http, as the frontends read it, and is said", async () => {
    const loaded: Loaded = await load({ HTTP_PROTOCOL: "HTTPS" });

    expect(loaded.config.HttpProtocol.toString()).toBe("http://");
    expect(loaded.warnings).toEqual(["HTTP_PROTOCOL=HTTPS"]);

    expect(
      (await load({ HTTP_PROTOCOL: "https" })).config.HttpProtocol.toString(),
    ).toBe("https://");
  });

  test("PROVISION_SSL=True orders no certificate, as the ingress reads it, and is said", async () => {
    const loaded: Loaded = await load({ PROVISION_SSL: "True" });

    expect(loaded.config.ProvisionSsl).toBe(false);
    expect(loaded.warnings).toEqual(["PROVISION_SSL=True"]);
    expect((await load({ PROVISION_SSL: "true" })).config.ProvisionSsl).toBe(
      true,
    );
  });

  test("IS_ENTERPRISE_EDITION=TRUE is not a request for the Enterprise Edition, and is said", async () => {
    const loaded: Loaded = await load({ IS_ENTERPRISE_EDITION: "TRUE" });

    expect(loaded.config.IsEnterpriseEdition).toBe(false);
    expect(loaded.config.IsEnterpriseEditionRequested).toBe(false);
    expect(loaded.warnings).toEqual(["IS_ENTERPRISE_EDITION=TRUE"]);
  });
});

describe("a number or a word that cannot be read keeps its default, and is named", () => {
  test("VALKEY_DB=two, VALKEY_IP_FAMILY=ipv6, AVERAGE_LOG_ROW_SIZE_IN_BYTES=15m, CLAMAV_PORT=70000 and TRUSTED_PROXY_HOPS=-1", async () => {
    const loaded: Loaded = await load({
      VALKEY_DB: "two",
      VALKEY_IP_FAMILY: "ipv6",
      AVERAGE_LOG_ROW_SIZE_IN_BYTES: "15m",
      CLAMAV_PORT: "70000",
      TRUSTED_PROXY_HOPS: "-1",
    });

    expect(loaded.config.RedisDb).toBe(0);
    expect(loaded.config.RedisIPFamily).toBe(4);
    expect(loaded.config.AverageLogRowSizeInBytes).toBe(1024);
    expect(loaded.config.ClamAvPort).toBe(3310);
    expect(loaded.config.TrustedProxyHops).toBe(1);
    expect([...loaded.warnings].sort()).toEqual([
      "AVERAGE_LOG_ROW_SIZE_IN_BYTES=15m",
      "CLAMAV_PORT=70000",
      "TRUSTED_PROXY_HOPS=-1",
      "VALKEY_DB=two",
      "VALKEY_IP_FAMILY=ipv6",
    ]);
  });

  test("a deprecated REDIS_* name is named as it is set", async () => {
    const loaded: Loaded = await load({ REDIS_DB: "two" });

    expect(loaded.config.RedisDb).toBe(0);
    expect(loaded.warnings).toEqual(["REDIS_DB=two"]);
  });

  test("values that read today keep their meaning", async () => {
    const loaded: Loaded = await load({
      VALKEY_DB: "3",
      VALKEY_IP_FAMILY: "6",
      AVERAGE_LOG_ROW_SIZE_IN_BYTES: "512.5",
      CLAMAV_PORT: "3311",
      TRUSTED_PROXY_HOPS: "0",
      INBOUND_EMAIL_PROVIDER: "sendgrid",
      DATABASE_SSL_REJECT_UNAUTHORIZED: "true",
    });

    expect(loaded.config.RedisDb).toBe(3);
    expect(loaded.config.RedisIPFamily).toBe(6);
    expect(loaded.config.AverageLogRowSizeInBytes).toBe(512.5);
    expect(loaded.config.ClamAvPort).toBe(3311);
    expect(loaded.config.TrustedProxyHops).toBe(0);
    expect(loaded.config.InboundEmailProvider).toBe("SendGrid");
    expect(loaded.config.DatabaseRejectUnauthorized).toBe(true);
    expect(loaded.warnings).toEqual([]);
  });
});
