import { describe, expect, test } from "@jest/globals";
import AppRole, {
  APP_FEATURE_SETS,
  APP_ROLE_FEATURE_SETS,
  AppFeatureSetName,
  AppRoleSettings,
} from "../../Utils/AppRole";

/*
 * WHICH FEATURE SETS AN APP PROCESS STARTS (AppRole, #12135).
 *
 * Every tier of the server runs the App image, and APP_ROLE says which tier
 * a process is. The worker role starts the three feature sets whose queues
 * it consumes, and the telemetry writer the one that mounts its insert
 * endpoint: before, both tiers started all twelve - the API's routes, MCP's
 * tools for every model, the frontends, the docs, and gRPC and MQTT
 * listeners nothing connects to on them.
 */

function enabledFor(env: Record<string, string | undefined>): Array<string> {
  const settings: AppRoleSettings = AppRole.read(env);

  return APP_FEATURE_SETS.filter((feature: AppFeatureSetName): boolean => {
    return AppRole.isFeatureSetEnabled(settings, feature);
  });
}

describe("AppRole.read", () => {
  test("an unset or blank APP_ROLE is all, and ENABLED_FEATURES leaves it to the role", () => {
    expect(AppRole.read({})).toEqual({ role: "all", enabledFeatures: null });
    expect(AppRole.read({ APP_ROLE: "", ENABLED_FEATURES: "" })).toEqual({
      role: "all",
      enabledFeatures: null,
    });
    expect(AppRole.read({ APP_ROLE: "   ", ENABLED_FEATURES: "  " })).toEqual({
      role: "all",
      enabledFeatures: null,
    });
  });

  test("APP_ROLE is trimmed and lower-cased", () => {
    expect(AppRole.read({ APP_ROLE: " Worker " }).role).toBe("worker");
    expect(AppRole.read({ APP_ROLE: "TELEMETRY-WRITER" }).role).toBe(
      "telemetry-writer",
    );
  });

  test("ENABLED_FEATURES names are trimmed, lower-cased, and empty ones dropped", () => {
    expect(
      Array.from(
        AppRole.read({ ENABLED_FEATURES: " Workers, workflow ,,RUNBOOK " })
          .enabledFeatures || [],
      ),
    ).toEqual(["workers", "workflow", "runbook"]);
  });

  /*
   * As App/Index.ts read it before AppRole: a value with only commas names
   * no feature set, and the process starts none rather than fall back to
   * its role.
   */
  test("an ENABLED_FEATURES of only commas starts no feature set", () => {
    expect(enabledFor({ APP_ROLE: "all", ENABLED_FEATURES: " , " })).toEqual(
      [],
    );
  });
});

describe("AppRole.isFeatureSetEnabled", () => {
  test("all, unset, and a role it does not know start every feature set", () => {
    expect(enabledFor({})).toEqual(APP_FEATURE_SETS);
    expect(enabledFor({ APP_ROLE: "all" })).toEqual(APP_FEATURE_SETS);
    expect(enabledFor({ APP_ROLE: "api" })).toEqual(APP_FEATURE_SETS);
  });

  test("a role named like an Object property is a role it does not know", () => {
    for (const role of [
      "constructor",
      "toString",
      "__proto__",
      "hasOwnProperty",
    ]) {
      expect(enabledFor({ APP_ROLE: role })).toEqual(APP_FEATURE_SETS);
    }
  });

  test("the worker role starts Workers, Workflow and Runbook, and nothing that serves requests", () => {
    expect(enabledFor({ APP_ROLE: "worker" })).toEqual([
      "workers",
      "workflow",
      "runbook",
    ]);

    for (const feature of [
      "identity",
      "notification",
      "base-api",
      "mcp",
      "frontend",
      "docs",
      "install",
      "api-reference",
      "telemetry",
    ]) {
      expect({
        feature,
        enabled: AppRole.isFeatureSetEnabled(
          AppRole.read({ APP_ROLE: "worker" }),
          feature,
        ),
      }).toEqual({ feature, enabled: false });
    }
  });

  test("the telemetry writer and ingest start Telemetry alone", () => {
    expect(enabledFor({ APP_ROLE: "telemetry-writer" })).toEqual(["telemetry"]);
    expect(enabledFor({ APP_ROLE: "ingest" })).toEqual(["telemetry"]);
  });

  test("the status pages start Identity, the base API and the frontends", () => {
    expect(enabledFor({ APP_ROLE: "status-page" })).toEqual([
      "identity",
      "base-api",
      "frontend",
    ]);
  });

  test("ENABLED_FEATURES wins over the role", () => {
    expect(
      enabledFor({ APP_ROLE: "worker", ENABLED_FEATURES: "workers,docs" }),
    ).toEqual(["docs", "workers"]);
    expect(
      enabledFor({ APP_ROLE: "all", ENABLED_FEATURES: "telemetry" }),
    ).toEqual(["telemetry"]);
  });

  test("feature set names are matched whatever their case", () => {
    expect(
      AppRole.isFeatureSetEnabled(
        AppRole.read({ APP_ROLE: "worker" }),
        "Workers",
      ),
    ).toBe(true);
    expect(
      AppRole.isFeatureSetEnabled(
        AppRole.read({ ENABLED_FEATURES: "base-api" }),
        "BASE-API",
      ),
    ).toBe(true);
  });

  test("every role names only feature sets App/Index.ts starts", () => {
    for (const [role, featureSets] of Object.entries(APP_ROLE_FEATURE_SETS)) {
      for (const feature of featureSets) {
        expect({
          role,
          feature,
          known: APP_FEATURE_SETS.includes(feature),
        }).toEqual({ role, feature, known: true });
      }
    }

    expect(Object.keys(APP_ROLE_FEATURE_SETS).sort()).toEqual([
      "critical-worker",
      "ingest",
      "status-page",
      "telemetry-writer",
      "worker",
    ]);
  });

  test("the critical worker starts Workers alone, for the critical queues' consumers (#12914)", () => {
    expect(enabledFor({ APP_ROLE: "critical-worker" })).toEqual(["workers"]);
    expect(enabledFor({ APP_ROLE: " Critical-Worker " })).toEqual(["workers"]);
  });
});

describe("what a process that runs the jobs without a feature set installs itself", () => {
  test("the worker role installs Notification's hooks and the docs reader", () => {
    const worker: AppRoleSettings = AppRole.read({ APP_ROLE: "worker" });

    expect(AppRole.needsNotificationHooks(worker)).toBe(true);
    expect(AppRole.needsDocsReader(worker)).toBe(true);
  });

  test("so does a process that names the jobs without them in ENABLED_FEATURES", () => {
    const settings: AppRoleSettings = AppRole.read({
      ENABLED_FEATURES: "workers,workflow,runbook",
    });

    expect(AppRole.needsNotificationHooks(settings)).toBe(true);
    expect(AppRole.needsDocsReader(settings)).toBe(true);
  });

  test("a process that starts Notification or Docs has them from those feature sets", () => {
    for (const env of [{}, { APP_ROLE: "all" }, { APP_ROLE: "api" }]) {
      expect(AppRole.needsNotificationHooks(AppRole.read(env))).toBe(false);
      expect(AppRole.needsDocsReader(AppRole.read(env))).toBe(false);
    }

    const withBoth: AppRoleSettings = AppRole.read({
      ENABLED_FEATURES: "workers,notification,docs",
    });

    expect(AppRole.needsNotificationHooks(withBoth)).toBe(false);
    expect(AppRole.needsDocsReader(withBoth)).toBe(false);
  });

  test("a process that runs no jobs installs neither", () => {
    for (const role of ["ingest", "telemetry-writer", "status-page"]) {
      const settings: AppRoleSettings = AppRole.read({ APP_ROLE: role });

      expect({ role, hooks: AppRole.needsNotificationHooks(settings) }).toEqual(
        { role, hooks: false },
      );
      expect({ role, reader: AppRole.needsDocsReader(settings) }).toEqual({
        role,
        reader: false,
      });
      expect({ role, runbook: AppRole.needsRunbookHooks(settings) }).toEqual({
        role,
        runbook: false,
      });
    }
  });

  test("the critical worker installs Runbook's hooks too: its jobs create incidents, which start runbooks (#12914)", () => {
    const critical: AppRoleSettings = AppRole.read({
      APP_ROLE: "critical-worker",
    });

    expect(AppRole.needsRunbookHooks(critical)).toBe(true);
    expect(AppRole.needsNotificationHooks(critical)).toBe(true);
  });

  test("a process that starts the Runbook feature set has its hooks from it", () => {
    for (const env of [
      {},
      { APP_ROLE: "all" },
      { APP_ROLE: "worker" },
      { ENABLED_FEATURES: "workers,runbook" },
    ]) {
      expect(AppRole.needsRunbookHooks(AppRole.read(env))).toBe(false);
    }

    expect(
      AppRole.needsRunbookHooks(AppRole.read({ ENABLED_FEATURES: "workers" })),
    ).toBe(true);
  });
});

describe("AppRole.isClickhouseConnectNonFatal", () => {
  test("ingest and the status pages boot without ClickHouse, and so does any role that asks to", () => {
    expect(
      AppRole.isClickhouseConnectNonFatal(
        AppRole.read({ APP_ROLE: "ingest" }),
        {},
      ),
    ).toBe(true);
    expect(
      AppRole.isClickhouseConnectNonFatal(
        AppRole.read({ APP_ROLE: "status-page" }),
        {},
      ),
    ).toBe(true);
    expect(
      AppRole.isClickhouseConnectNonFatal(
        AppRole.read({ APP_ROLE: "worker" }),
        {
          CLICKHOUSE_CONNECT_NON_FATAL: "true",
        },
      ),
    ).toBe(true);
  });

  test("the worker, the critical worker, the telemetry writer and all need it, as they did", () => {
    for (const role of [
      "worker",
      "critical-worker",
      "telemetry-writer",
      "all",
    ]) {
      expect({
        role,
        nonFatal: AppRole.isClickhouseConnectNonFatal(
          AppRole.read({ APP_ROLE: role }),
          { CLICKHOUSE_CONNECT_NON_FATAL: "false" },
        ),
      }).toEqual({ role, nonFatal: false });
    }
  });
});
