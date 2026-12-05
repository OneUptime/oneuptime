import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * What the Health page reads of TLS to PostgreSQL (#12856): whether OneUptime
 * reaches it over TLS (DATABASE_SSL_ENABLED, or a CA, or a client certificate
 * and key) without checking its certificate (DATABASE_SSL_REJECT_UNAUTHORIZED
 * not true). InstallationHealth turns that into the DatabaseTlsUnverified
 * warning. No TLS at all is not it: config.example.env ships
 * DATABASE_SSL_REJECT_UNAUTHORIZED=false, and a Docker Compose install on its
 * own PostgreSQL has nothing to check.
 *
 * EnvironmentConfig reads them once, as it loads, so the two settings are
 * live getters here, over a value on globalThis: the mock is built before
 * this file's own declarations exist.
 */

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual, __esModule: true };

  for (const name of [
    "ShouldDatabaseSslEnable",
    "DatabaseRejectUnauthorized",
  ]) {
    Object.defineProperty(mocked, name, {
      enumerable: true,
      get: (): unknown => {
        const settings: Record<string, boolean> | undefined = (
          globalThis as unknown as Record<
            string,
            Record<string, boolean> | undefined
          >
        )["__oneUptimeTestDatabaseTls"];

        return settings && name in settings ? settings[name] : actual[name];
      },
    });
  }

  return mocked;
});

import { DEFAULT_INSTALLATION_HEALTH_READERS } from "../../API/AdminHealth";
import InstanceEncryptionKeyCheckService from "Common/Server/Services/InstanceEncryptionKeyCheckService";
import { EncryptionKeyCheckVerdict } from "Common/Server/Utils/EncryptionKeyCheck";
import InstallationHealthUtil, {
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthRuntimeConfig,
} from "Common/Types/InstallationHealth/InstallationHealth";

async function readWith(settings: {
  ShouldDatabaseSslEnable: boolean;
  DatabaseRejectUnauthorized: boolean;
}): Promise<InstallationHealthRuntimeConfig> {
  (globalThis as unknown as Record<string, unknown>)[
    "__oneUptimeTestDatabaseTls"
  ] = settings;

  // The key check reads the database: not what is read here.
  jest
    .spyOn(InstanceEncryptionKeyCheckService, "readForHealth")
    .mockResolvedValue({
      verdict: EncryptionKeyCheckVerdict.Unknown,
      reason: "PostgreSQL is not connected",
    });

  return (await DEFAULT_INSTALLATION_HEALTH_READERS.runtimeConfig!())!;
}

function isWarned(runtimeConfig: InstallationHealthRuntimeConfig): boolean {
  return InstallationHealthUtil.evaluate({
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "18.4.0",
      latest: "18.4.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    runtimeConfig: runtimeConfig,
  }).some((finding: InstallationHealthFinding): boolean => {
    return finding.id === InstallationHealthFindingId.DatabaseTlsUnverified;
  });
}

afterEach(() => {
  delete (globalThis as unknown as Record<string, unknown>)[
    "__oneUptimeTestDatabaseTls"
  ];
  jest.restoreAllMocks();
});

describe("the Health page's runtime config, on TLS to PostgreSQL", () => {
  test("TLS with the certificate not checked: said, and warned of", async () => {
    const config: InstallationHealthRuntimeConfig = await readWith({
      ShouldDatabaseSslEnable: true,
      DatabaseRejectUnauthorized: false,
    });

    expect(config.isDatabaseTlsUnverified).toBe(true);
    expect(isWarned(config)).toBe(true);
  });

  test("TLS with the certificate checked, or no TLS: nothing", async () => {
    for (const settings of [
      { ShouldDatabaseSslEnable: true, DatabaseRejectUnauthorized: true },
      // config.example.env's DATABASE_SSL_REJECT_UNAUTHORIZED=false, no TLS.
      { ShouldDatabaseSslEnable: false, DatabaseRejectUnauthorized: false },
    ]) {
      const config: InstallationHealthRuntimeConfig = await readWith(settings);

      expect({ settings, said: config.isDatabaseTlsUnverified }).toEqual({
        settings,
        said: false,
      });
      expect({ settings, warned: isWarned(config) }).toEqual({
        settings,
        warned: false,
      });
    }
  });
});
