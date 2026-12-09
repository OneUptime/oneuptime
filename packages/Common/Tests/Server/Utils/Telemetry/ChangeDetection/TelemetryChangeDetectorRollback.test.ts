import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import GlobalCache from "../../../../../Server/Infrastructure/GlobalCache";
import type { TelemetryServiceMetadata } from "../../../../../Server/Services/OpenTelemetryIngestService";
import logger from "../../../../../Server/Utils/Logger";
import TelemetryChangeDetector, {
  CHANGE_DETECTION_LATEST_NAMESPACE,
  MAX_CHANGES_PER_SCOPE_PER_HOUR,
  ObserveResourceData,
  ROLLBACK_ACTIVE_SILENCE_WINDOW_MS,
  ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS,
  parseActiveVersionState,
} from "../../../../../Server/Utils/Telemetry/ChangeDetection/TelemetryChangeDetector";
import { serviceVersionScopeKey } from "../../../../../Server/Utils/Telemetry/ChangeDetection/TelemetryChangeSignals";
import TelemetryFanInWriter from "../../../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import OneUptimeDate from "../../../../../Types/Date";
import Dictionary from "../../../../../Types/Dictionary";
import { JSONArray, JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import ServiceType from "../../../../../Types/Telemetry/ServiceType";
import {
  ChangeEventAttribute,
  ChangeEventType,
} from "../../../../../Utils/Telemetry/ChangeEventFields";

/*
 * Verifies the fix for the 30-day rollback blind spot in
 * TelemetryChangeDetector: active-version tracking + dominance/hysteresis
 * detection accurately catches v1 -> v2 -> v1 rollbacks (and Kubernetes
 * rollout undos) while suppressing concurrent rolling-deploy stragglers and
 * canary/blue-green flapping.
 */

const PROJECT_A: ObjectID = new ObjectID(
  "3b7f9c10-0000-4000-8000-000000000001",
);
const PROJECT_B: ObjectID = new ObjectID(
  "3b7f9c10-0000-4000-8000-000000000002",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "3b7f9c10-0000-4000-8000-000000000003",
);
const CLUSTER_ID: ObjectID = new ObjectID(
  "3b7f9c10-0000-4000-8000-000000000004",
);
const START_TIME: Date = new Date("2026-10-19T12:00:00.000Z");
const MINUTE: number = 60 * 1000;

interface StoredEntry {
  value: string;
  expiresAt: number;
}

interface Submission {
  rows: Array<JSONObject>;
  dedupToken: string | undefined;
}

let store: Map<string, StoredEntry>;
let submissions: Array<Submission>;
let now: Date;

function storeKey(namespace: string, key: string): string {
  return `${namespace}-${key}`;
}

function live(fullKey: string): StoredEntry | undefined {
  const entry: StoredEntry | undefined = store.get(fullKey);

  if (entry && entry.expiresAt <= now.getTime()) {
    store.delete(fullKey);
    return undefined;
  }

  return entry;
}

type CacheOptions = { expiresInSeconds?: number | undefined } | undefined;

function expiry(options?: CacheOptions): number {
  return (
    now.getTime() + (options?.expiresInSeconds ?? 30 * 24 * 60 * 60) * 1000
  );
}

function mockRedis(): void {
  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(async (namespace: string, key: string) => {
      const entry: StoredEntry | undefined = live(storeKey(namespace, key));
      return entry ? entry.value : null;
    });

  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: string,
        options?: CacheOptions,
      ) => {
        store.set(storeKey(namespace, key), {
          value,
          expiresAt: expiry(options),
        });
      },
    );

  jest
    .spyOn(GlobalCache, "setStringIfNotExists")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: string,
        options?: CacheOptions,
      ) => {
        const full: string = storeKey(namespace, key);

        if (live(full)) {
          return false;
        }

        store.set(full, { value, expiresAt: expiry(options) });
        return true;
      },
    );

  jest
    .spyOn(GlobalCache, "extendExpiry")
    .mockImplementation(
      async (namespace: string, key: string, options: CacheOptions) => {
        const entry: StoredEntry | undefined = live(storeKey(namespace, key));

        if (!entry) {
          return false;
        }

        entry.expiresAt = expiry(options);
        return true;
      },
    );

  jest
    .spyOn(GlobalCache, "incrementWithExpiry")
    .mockImplementation(
      async (namespace: string, key: string, options: CacheOptions) => {
        const full: string = storeKey(namespace, key);
        const entry: StoredEntry | undefined = live(full);
        const next: number = Number(entry?.value || "0") + 1;

        store.set(full, {
          value: String(next),
          expiresAt: entry ? entry.expiresAt : expiry(options),
        });
        return next;
      },
    );
}

function makeAttributes(values: Record<string, string>): JSONArray {
  return Object.keys(values).map((key: string) => {
    return { key, value: { stringValue: values[key]! } };
  });
}

function serviceMetadata(
  overrides: Partial<TelemetryServiceMetadata> = {},
): TelemetryServiceMetadata {
  return {
    serviceName: "checkout",
    primaryEntityId: SERVICE_ID,
    primaryEntityType: ServiceType.OpenTelemetry,
    dataRententionInDays: 15,
    serviceRetentionConfig: null,
    serviceRetentionInDays: null,
    projectRetentionConfig: null,
    projectRetentionInDays: 15,
    ...overrides,
  };
}

function versionAttrs(
  version: string,
  extra: Record<string, string> = {},
): Record<string, string> {
  return {
    "service.name": "checkout",
    "service.version": version,
    "deployment.environment.name": "production",
    ...extra,
  };
}

function k8sAttrs(
  replicaSet: string,
  extra: Record<string, string> = {},
): Record<string, string> {
  return {
    "telemetry.sdk.name": "opentelemetry",
    "k8s.cluster.name": "prod-eu",
    "k8s.namespace.name": "web",
    "k8s.deployment.name": "api",
    "k8s.replicaset.name": replicaSet,
    ...extra,
  };
}

async function observe(
  attrs: Record<string, string>,
  overrides: Partial<ObserveResourceData> = {},
): Promise<void> {
  await TelemetryChangeDetector.observe({
    projectId: PROJECT_A,
    metadata: serviceMetadata(),
    attributes: makeAttributes(attrs),
    observedAt: now,
    ...overrides,
  });
}

function advanceMs(ms: number): void {
  now = new Date(now.getTime() + ms);
}

function allRows(): Array<JSONObject> {
  return submissions.flatMap((submission: Submission) => {
    return submission.rows;
  });
}

function attrsOf(row: JSONObject): Dictionary<string> {
  return row["attributes"] as Dictionary<string>;
}

beforeEach(() => {
  store = new Map<string, StoredEntry>();
  submissions = [];
  now = START_TIME;
  TelemetryChangeDetector.resetMemo();
  mockRedis();
  jest.spyOn(TelemetryFanInWriter, "submit").mockImplementation((async (
    _target: unknown,
    rows: Array<JSONObject>,
    options?: { dedupToken?: string | undefined },
  ) => {
    submissions.push({ rows, dedupToken: options?.dedupToken });
    return { flushed: Promise.resolve() };
  }) as never);
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return now;
  });
  jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "debug").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("TelemetryChangeDetector rollback detection", () => {
  test("v1 -> v2 -> v1 detects and emits a rollback ChangeEvent with rollback metadata", async () => {
    // Baseline v1
    await observe(versionAttrs("1.0.0"));
    expect(allRows()).toHaveLength(0);

    // Forward deploy v1 -> v2
    advanceMs(MINUTE);
    await observe(versionAttrs("2.0.0"));
    expect(allRows()).toHaveLength(1);
    expect(allRows()[0]!["eventType"]).toBe(ChangeEventType.Deployment);
    expect(
      attrsOf(allRows()[0]!)[ChangeEventAttribute.IsRollback],
    ).toBeUndefined();

    // v2 stops reporting for >= ROLLBACK_ACTIVE_SILENCE_WINDOW_MS.
    advanceMs(ROLLBACK_ACTIVE_SILENCE_WINDOW_MS + 10_000);

    // Consecutive sightings of v1 confirm the rollback.
    for (
      let i: number = 0;
      i < ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS - 1;
      i++
    ) {
      advanceMs(5_000);
      await observe(versionAttrs("1.0.0"));
      expect(allRows()).toHaveLength(1);
    }

    advanceMs(5_000);
    await observe(
      versionAttrs("1.0.0", {
        "vcs.ref.head.revision": "deadbeef12345678",
      }),
    );

    expect(allRows()).toHaveLength(2);
    const rollbackRow: JSONObject = allRows()[1]!;

    expect(rollbackRow["eventType"]).toBe(ChangeEventType.Rollback);
    expect(rollbackRow["title"]).toBe("Rolled back checkout to 1.0.0");
    expect(rollbackRow["description"]).toContain("rolled back");
    expect(attrsOf(rollbackRow)).toEqual({
      "oneuptime.change.source": "service-version",
      "service.version": "1.0.0",
      "oneuptime.change.previous_version": "2.0.0",
      "oneuptime.change.is_rollback": "true",
      "deployment.environment.name": "production",
      "vcs.ref.head.revision": "deadbeef12345678",
    });
    expect(submissions[1]!.dedupToken).not.toBe(submissions[0]!.dedupToken);
  });

  test("rolling-deploy old-pod stragglers during rollout overlap do NOT fire a rollback", async () => {
    await observe(versionAttrs("1.0.0"));
    advanceMs(MINUTE);
    await observe(versionAttrs("2.0.0"));
    expect(allRows()).toHaveLength(1);

    // Interleaved traffic over 10 minutes: v1 stragglers + active v2 pods.
    for (let i: number = 0; i < 10; i++) {
      advanceMs(30_000);
      TelemetryChangeDetector.resetMemo();
      await observe(versionAttrs("1.0.0"));
      await observe(versionAttrs("1.0.0"));
      await observe(versionAttrs("1.0.0"));

      advanceMs(30_000);
      TelemetryChangeDetector.resetMemo();
      await observe(versionAttrs("2.0.0"));
    }

    expect(allRows()).toHaveLength(1);
  });

  test("intervening active-version sighting cancels a pending rollback candidate", async () => {
    await observe(versionAttrs("1.0.0"));
    advanceMs(MINUTE);
    await observe(versionAttrs("2.0.0"));

    // Silence elapses and 2 sightings of v1 accumulate (one short of confirmation).
    advanceMs(ROLLBACK_ACTIVE_SILENCE_WINDOW_MS + 10_000);
    await observe(versionAttrs("1.0.0"));
    advanceMs(5_000);
    await observe(versionAttrs("1.0.0"));
    expect(allRows()).toHaveLength(1);

    // v2 heartbeats -> cancels pending rollback.
    advanceMs(5_000);
    await observe(versionAttrs("2.0.0"));

    // Next v1 sighting is inside the fresh silence window -> still suppressed.
    advanceMs(30_000);
    await observe(versionAttrs("1.0.0"));
    expect(allRows()).toHaveLength(1);
  });

  test("concurrent workers confirming the same rollback emit exactly one ChangeEvent", async () => {
    await observe(versionAttrs("1.0.0"));
    advanceMs(MINUTE);
    await observe(versionAttrs("2.0.0"));

    advanceMs(ROLLBACK_ACTIVE_SILENCE_WINDOW_MS + 10_000);
    await observe(versionAttrs("1.0.0"));
    advanceMs(5_000);
    await observe(versionAttrs("1.0.0"));

    // Two workers race on the confirming observation simultaneously.
    advanceMs(5_000);
    TelemetryChangeDetector.resetMemo();
    await Promise.all([
      observe(versionAttrs("1.0.0")),
      observe(versionAttrs("1.0.0")),
    ]);

    const rollbackRows: Array<JSONObject> = allRows().filter(
      (row: JSONObject) => {
        return row["eventType"] === ChangeEventType.Rollback;
      },
    );
    expect(rollbackRows).toHaveLength(1);
  });

  test("supports roll-forward after rollback and repeated rollbacks within 30 days", async () => {
    await observe(versionAttrs("1.0.0"));
    advanceMs(MINUTE);
    await observe(versionAttrs("2.0.0")); // Deploy #1 (1.0.0 -> 2.0.0)

    // Rollback #1 (2.0.0 -> 1.0.0)
    advanceMs(ROLLBACK_ACTIVE_SILENCE_WINDOW_MS + MINUTE);
    for (let i: number = 0; i < ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS; i++) {
      advanceMs(1000);
      await observe(versionAttrs("1.0.0"));
    }

    // Roll forward (1.0.0 -> 2.0.0)
    advanceMs(ROLLBACK_ACTIVE_SILENCE_WINDOW_MS + MINUTE);
    for (let i: number = 0; i < ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS; i++) {
      advanceMs(1000);
      await observe(versionAttrs("2.0.0"));
    }

    // Rollback #2 (2.0.0 -> 1.0.0)
    advanceMs(ROLLBACK_ACTIVE_SILENCE_WINDOW_MS + MINUTE);
    for (let i: number = 0; i < ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS; i++) {
      advanceMs(1000);
      await observe(versionAttrs("1.0.0"));
    }

    expect(allRows()).toHaveLength(4);
    expect(
      allRows().map((row: JSONObject) => {
        return {
          eventType: row["eventType"],
          version: attrsOf(row)["service.version"],
          previousVersion: attrsOf(row)["oneuptime.change.previous_version"],
          isRollback: attrsOf(row)["oneuptime.change.is_rollback"],
        };
      }),
    ).toEqual([
      {
        eventType: ChangeEventType.Deployment,
        version: "2.0.0",
        previousVersion: "1.0.0",
        isRollback: undefined,
      },
      {
        eventType: ChangeEventType.Rollback,
        version: "1.0.0",
        previousVersion: "2.0.0",
        isRollback: "true",
      },
      {
        eventType: ChangeEventType.Deployment,
        version: "2.0.0",
        previousVersion: "1.0.0",
        isRollback: undefined,
      },
      {
        eventType: ChangeEventType.Rollback,
        version: "1.0.0",
        previousVersion: "2.0.0",
        isRollback: "true",
      },
    ]);
  });

  test("detects Kubernetes ReplicaSet rollback (kubectl rollout undo)", async () => {
    await observe(k8sAttrs("api-rs-1"), { kubernetesClusterId: CLUSTER_ID });
    advanceMs(MINUTE);
    await observe(k8sAttrs("api-rs-2"), { kubernetesClusterId: CLUSTER_ID });
    expect(allRows()).toHaveLength(1);
    expect(allRows()[0]!["eventType"]).toBe(ChangeEventType.Deployment);

    advanceMs(ROLLBACK_ACTIVE_SILENCE_WINDOW_MS + MINUTE);
    for (let i: number = 0; i < ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS; i++) {
      advanceMs(1000);
      await observe(k8sAttrs("api-rs-1"), { kubernetesClusterId: CLUSTER_ID });
    }

    expect(allRows()).toHaveLength(2);
    expect(allRows()[1]!["eventType"]).toBe(ChangeEventType.Rollback);
    expect(allRows()[1]!["title"]).toBe("Rolled back web/api");
    expect(attrsOf(allRows()[1]!)).toMatchObject({
      "k8s.replicaset.name": "api-rs-1",
      "oneuptime.change.previous_replicaset": "api-rs-2",
      "oneuptime.change.is_rollback": "true",
    });
  });

  test("isolates active-version rollback state across projects and environments", async () => {
    await observe(versionAttrs("1.0.0"), { projectId: PROJECT_A });
    await observe(versionAttrs("1.0.0"), { projectId: PROJECT_B });

    advanceMs(MINUTE);
    await observe(versionAttrs("2.0.0"), { projectId: PROJECT_A });
    await observe(versionAttrs("2.0.0"), { projectId: PROJECT_B });

    // Only PROJECT_A rolls back to 1.0.0; PROJECT_B remains on 2.0.0.
    advanceMs(ROLLBACK_ACTIVE_SILENCE_WINDOW_MS + MINUTE);
    for (let i: number = 0; i < ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS; i++) {
      advanceMs(1000);
      await observe(versionAttrs("1.0.0"), { projectId: PROJECT_A });
    }

    const rollbackRows: Array<JSONObject> = allRows().filter(
      (row: JSONObject) => {
        return row["eventType"] === ChangeEventType.Rollback;
      },
    );
    expect(rollbackRows).toHaveLength(1);
    expect(rollbackRows[0]!["projectId"]).toBe(PROJECT_A.toString());
  });

  test("upgrades legacy plain-string Redis latest values cleanly", async () => {
    const scopeKey: string = serviceVersionScopeKey({
      projectId: PROJECT_A,
      serviceId: SERVICE_ID,
      environment: "production",
    });

    // Simulate a legacy Redis key written before JSON state tracking shipped.
    store.set(storeKey(CHANGE_DETECTION_LATEST_NAMESPACE, scopeKey), {
      value: "1.0.0",
      expiresAt: now.getTime() + 10 * 24 * 60 * 60 * 1000,
    });

    await observe(versionAttrs("2.0.0"));

    expect(allRows()).toHaveLength(1);
    expect(attrsOf(allRows()[0]!)["oneuptime.change.previous_version"]).toBe(
      "1.0.0",
    );
    expect(attrsOf(allRows()[0]!)["service.version"]).toBe("2.0.0");

    expect(parseActiveVersionState(null, 1000)).toBeNull();
    expect(parseActiveVersionState("   ", 1000)).toBeNull();
    expect(parseActiveVersionState("legacy-1.2", 1000)?.activeVersion).toBe(
      "legacy-1.2",
    );
  });

  test("enforces hourly budget on repeated rollbacks", async () => {
    await observe(versionAttrs("1.0.0"), {
      rollbackConfig: {
        activeSilenceWindowMs: 1000,
        minConsecutiveObservations: 1,
      },
    });

    let current: string = "1.0.0";
    for (let i: number = 0; i < MAX_CHANGES_PER_SCOPE_PER_HOUR + 4; i++) {
      current = current === "1.0.0" ? "2.0.0" : "1.0.0";
      advanceMs(2000);
      await observe(versionAttrs(current), {
        rollbackConfig: {
          activeSilenceWindowMs: 1000,
          minConsecutiveObservations: 1,
        },
      });
    }

    expect(allRows()).toHaveLength(MAX_CHANGES_PER_SCOPE_PER_HOUR);
  });
});
