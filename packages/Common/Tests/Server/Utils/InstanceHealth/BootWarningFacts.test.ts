import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { BootWarningFacts } from "../../../../Server/Utils/InstanceHealth/BootWarningFacts";
import type {
  InstallationHealthFacts,
  InstallationHealthFinding,
} from "../../../../Types/InstallationHealth/InstallationHealth";

/*
 * What the app says once at boot of its secrets and incoming email, on the
 * Health page too (#12774): from the environment, as EnvironmentConfig reads
 * it at start, to the findings the card shows - by the setting's name, and
 * never with a value.
 *
 * EnvironmentConfig reads process.env at module load, so every case sets the
 * environment, resets the module registry and imports afresh.
 */

interface Loaded {
  facts: BootWarningFacts;
  findings: Array<InstallationHealthFinding>;
}

const MANAGED_KEYS: Array<string> = [
  "REGISTER_PROBE_KEY",
  "ONEUPTIME_SECRET",
  "DATABASE_PASSWORD",
  "CLICKHOUSE_PASSWORD",
  "VALKEY_PASSWORD",
  "REDIS_PASSWORD",
  "INBOUND_EMAIL_DOMAIN",
  "INBOUND_EMAIL_WEBHOOK_SECRET",
];

// Values that are each recognisable, and each a value OneUptime refuses.
const SHIPPED: Record<string, string> = {
  REGISTER_PROBE_KEY: "probe-please-change-this-7f3a91",
  ONEUPTIME_SECRET: "cluster-please-change-this-0b2c44",
  DATABASE_PASSWORD: "database-please-change-this-5d6e17",
  CLICKHOUSE_PASSWORD: "clickhouse-please-change-this-8a9b20",
  INBOUND_EMAIL_DOMAIN: "inbound.example.com",
  // A placeholder the setup guide prints, in another case.
  INBOUND_EMAIL_WEBHOOK_SECRET: "Replace-With-A-Strong-Random-Secret",
};

// Long random values of an operator's own.
const OWN: Record<string, string> = {
  REGISTER_PROBE_KEY: "1f0e3d2c5b4a69788796a5b4c3d2e1f0",
  ONEUPTIME_SECRET: "2e1f0d3c4b5a69788796a5b4c3d2e1f0",
  DATABASE_PASSWORD: "3d2e1f0c4b5a69788796a5b4c3d2e1f0",
  CLICKHOUSE_PASSWORD: "4c3d2e1f0b5a69788796a5b4c3d2e1f0",
  VALKEY_PASSWORD: "5b4c3d2e1f0a69788796a5b4c3d2e1f0",
  INBOUND_EMAIL_DOMAIN: "inbound.example.com",
  INBOUND_EMAIL_WEBHOOK_SECRET: "6a5b4c3d2e1f0978869a5b4c3d2e1f0",
};

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

async function load(env: Record<string, string>): Promise<Loaded> {
  for (const key of MANAGED_KEYS) {
    delete process.env[key];
  }

  Object.assign(process.env, env);
  jest.resetModules();

  const { readBootWarningFacts } = await import(
    "../../../../Server/Utils/InstanceHealth/BootWarningFacts"
  );
  const { default: InstallationHealthUtil } = await import(
    "../../../../Types/InstallationHealth/InstallationHealth"
  );

  const facts: BootWarningFacts = readBootWarningFacts();

  // Everything else answers; only what the app says at boot is read.
  const health: InstallationHealthFacts = {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    runtimeConfig: facts,
    version: {
      current: "18.1.0",
      latest: "18.1.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
  };

  return { facts: facts, findings: InstallationHealthUtil.evaluate(health) };
}

afterEach(() => {
  for (const key of MANAGED_KEYS) {
    delete process.env[key];

    if (originalEnv[key] !== undefined) {
      process.env[key] = originalEnv[key];
    }
  }

  jest.resetModules();
});

describe("what the app says at boot, on the Health page (#12774)", () => {
  test("a refused REGISTER_PROBE_KEY says no global probe can register, and refused incoming email says so, naming the settings", async () => {
    const loaded: Loaded = await load(SHIPPED);

    expect(loaded.facts).toEqual({
      isRegisterProbeKeyShipped: true,
      isClusterKeyShipped: true,
      shippedDatastorePasswords: ["DATABASE_PASSWORD", "CLICKHOUSE_PASSWORD"],
      isInboundEmailSecretMissing: true,
    });

    const byId: Record<string, InstallationHealthFinding> = {};

    for (const finding of loaded.findings) {
      byId[finding.id] = finding;
    }

    expect(Object.keys(byId).sort()).toEqual([
      "inbound-email-secret-missing",
      "shipped-cluster-key",
      "shipped-datastore-password",
      "shipped-probe-key",
    ]);
    expect(byId["shipped-probe-key"]!.sentence).toContain("REGISTER_PROBE_KEY");
    expect(byId["shipped-probe-key"]!.sentence).toContain(
      "no probe can register as a global probe",
    );
    expect(byId["inbound-email-secret-missing"]!.sentence).toContain(
      "OneUptime refuses every email delivered to the inbound domain",
    );
    expect(byId["shipped-datastore-password"]!.sentence).toContain(
      "DATABASE_PASSWORD, CLICKHOUSE_PASSWORD",
    );
  });

  test("no finding holds a secret's value", async () => {
    const loaded: Loaded = await load(SHIPPED);
    const said: string = JSON.stringify(loaded.findings);

    for (const [key, value] of Object.entries(SHIPPED)) {
      if (key !== "INBOUND_EMAIL_DOMAIN") {
        expect({ key, said: said.includes(value) }).toEqual({
          key,
          said: false,
        });
      }
    }
  });

  test("an install with values of its own has nothing to say", async () => {
    const loaded: Loaded = await load(OWN);

    expect(loaded.facts).toEqual({
      isRegisterProbeKeyShipped: false,
      isClusterKeyShipped: false,
      shippedDatastorePasswords: [],
      isInboundEmailSecretMissing: false,
    });
    expect(loaded.findings).toEqual([]);
  });

  test("incoming email turned off needs no secret, and a blank datastore password is the operator's own choice", async () => {
    const loaded: Loaded = await load({
      ...OWN,
      INBOUND_EMAIL_DOMAIN: "",
      INBOUND_EMAIL_WEBHOOK_SECRET: "",
      VALKEY_PASSWORD: "",
    });

    expect(loaded.facts.isInboundEmailSecretMissing).toBe(false);
    expect(loaded.facts.shippedDatastorePasswords).toEqual([]);
    expect(loaded.findings).toEqual([]);
  });
});
