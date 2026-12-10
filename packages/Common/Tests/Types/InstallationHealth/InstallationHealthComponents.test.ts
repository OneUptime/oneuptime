import { describe, expect, test } from "@jest/globals";
import {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthCheck,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import InstallationHealthComponentsUtil, {
  INSTALLATION_HEALTH_CHECK_COMPONENTS,
  INSTALLATION_HEALTH_COMPONENTS,
  INSTALLATION_HEALTH_FINDING_COMPONENTS,
  INSTALLATION_HEALTH_SETUP_STEP_COMPONENTS,
  InstallationHealthComponent,
  InstallationHealthComponentState,
  InstallationHealthComponentStatus,
} from "../../../Types/InstallationHealth/InstallationHealthComponents";
import { ServerSetupCheckId } from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * WHICH PART OF ONEUPTIME A FINDING IS ABOUT (#13561).
 *
 * The Health landing page draws a tile for each part, coloured by the
 * findings about it. Which part that is is decided in Common, by the
 * finding's id, so every kind of the catalogue is placed - and a new one
 * fails here until it is.
 */

const findingOf: (
  id: string,
  level: InstallationHealthLevel,
  values?: Record<string, string>,
) => InstallationHealthFinding = (
  id: string,
  level: InstallationHealthLevel,
  values?: Record<string, string>,
): InstallationHealthFinding => {
  return {
    id: id,
    level: level,
    title: id,
    words: id,
    fix: null,
    values: values || {},
    adminPath: null,
    guidePath: null,
    sentence: id,
    fixSentence: null,
  };
};

const stateOf: (
  states: Array<InstallationHealthComponentState>,
  component: InstallationHealthComponent,
) => InstallationHealthComponentState = (
  states: Array<InstallationHealthComponentState>,
  component: InstallationHealthComponent,
): InstallationHealthComponentState => {
  const state: InstallationHealthComponentState | undefined = states.find(
    (candidate: InstallationHealthComponentState): boolean => {
      return candidate.component === component;
    },
  );

  expect(state).toBeDefined();

  return state!;
};

describe("every finding, step and check is placed", () => {
  test("the eight parts, in the landing page's order", () => {
    expect(INSTALLATION_HEALTH_COMPONENTS).toEqual([
      InstallationHealthComponent.Processes,
      InstallationHealthComponent.Postgres,
      InstallationHealthComponent.Clickhouse,
      InstallationHealthComponent.Valkey,
      InstallationHealthComponent.BackgroundQueues,
      InstallationHealthComponent.GlobalProbes,
      InstallationHealthComponent.Network,
      InstallationHealthComponent.Delivery,
    ]);
  });

  test("each kind of finding in the catalogue says its part, or that it is about none", () => {
    for (const id of Object.values(InstallationHealthFindingId)) {
      expect({
        id,
        placed: INSTALLATION_HEALTH_FINDING_COMPONENTS[id] !== undefined,
      }).toEqual({ id, placed: true });
    }
  });

  test("each step of the server setup checklist, and each check, says its part or none", () => {
    for (const step of Object.values(ServerSetupCheckId)) {
      expect({
        step,
        placed: INSTALLATION_HEALTH_SETUP_STEP_COMPONENTS[step] !== undefined,
      }).toEqual({ step, placed: true });
    }

    for (const check of Object.values(InstallationHealthCheck)) {
      expect({
        check,
        placed: INSTALLATION_HEALTH_CHECK_COMPONENTS[check] !== undefined,
      }).toEqual({ check, placed: true });
    }
  });

  /*
   * By the catalogue's words: a finding whose title names a datastore is
   * that datastore's, and one whose title names a probe or a Runner is
   * Global Probes'.
   */
  test.each([
    [/PostgreSQL/, InstallationHealthComponent.Postgres],
    [/ClickHouse/, InstallationHealthComponent.Clickhouse],
    [/Valkey/, InstallationHealthComponent.Valkey],
    [/probe|Runner/i, InstallationHealthComponent.GlobalProbes],
  ])(
    "a finding whose title matches %s is about %s",
    (title: RegExp, component: InstallationHealthComponent) => {
      const matched: Array<string> = [];

      for (const id of Object.values(InstallationHealthFindingId)) {
        if (!title.test(INSTALLATION_HEALTH_WORDS[id].title)) {
          continue;
        }

        matched.push(id);
        expect({
          id,
          component: INSTALLATION_HEALTH_FINDING_COMPONENTS[id],
        }).toEqual({ id, component });
      }

      expect(matched.length).toBeGreaterThan(0);
    },
  );

  // About no part: listed above the tiles, colouring none. Said on purpose.
  test("only these are about no part", () => {
    expect(
      Object.values(InstallationHealthFindingId)
        .filter((id: InstallationHealthFindingId): boolean => {
          return INSTALLATION_HEALTH_FINDING_COMPONENTS[id] === null;
        })
        .sort(),
    ).toEqual(
      [
        // Each datastore's, by the datastore it names.
        InstallationHealthFindingId.DatastoreVersionUnsupported,
        InstallationHealthFindingId.DatastoreVersionEndOfLife,
        InstallationHealthFindingId.DatastoreVersionUntested,
        // This server's secrets, its admins, its license and its release.
        InstallationHealthFindingId.ShippedEncryptionSecret,
        InstallationHealthFindingId.ShippedClusterKey,
        InstallationHealthFindingId.ShippedDatastorePassword,
        InstallationHealthFindingId.MasterAdminWithoutTwoFactor,
        InstallationHealthFindingId.EnterpriseLicenseExpiring,
        InstallationHealthFindingId.UpdateAvailable,
        // Its check's part, as Not checked.
        InstallationHealthFindingId.Unchecked,
      ].sort(),
    );
  });
});

describe("the part of a finding, by its id", () => {
  test.each([
    // One of many of its kind is its kind's.
    ["valkey-restarted-queue", InstallationHealthComponent.Valkey],
    ["queue-valkey", InstallationHealthComponent.Valkey],
    [
      "tls-certificate-expiry-status.example.com",
      InstallationHealthComponent.Network,
    ],
    ["global-probe-release-5f1c", InstallationHealthComponent.GlobalProbes],
    ["probe-clock-skew-5f1c", InstallationHealthComponent.GlobalProbes],
    ["clickhouse-inserts-refused-241", InstallationHealthComponent.Clickhouse],
    // What the doctor saw from the host and the cluster.
    ["host-check-disk-full", InstallationHealthComponent.Processes],
    ["cluster-check-pod-restarts", InstallationHealthComponent.Processes],
    ["host-checks-overdue", InstallationHealthComponent.Processes],
    ["chart-configuration-ingress", InstallationHealthComponent.Processes],
    // A step of the server setup checklist.
    ["setup-email", InstallationHealthComponent.Delivery],
    ["setup-https", InstallationHealthComponent.Network],
    ["setup-probes", InstallationHealthComponent.GlobalProbes],
    ["setup-backups", null],
    ["setup-a-step-of-a-newer-server", null],
    // A check that could not run is its check's part.
    ["unchecked-postgres-health", InstallationHealthComponent.Postgres],
    ["unchecked-queues", InstallationHealthComponent.BackgroundQueues],
    ["unchecked-version", null],
    // About no part.
    ["master-admin-without-2fa", null],
    ["update-available", null],
    ["a-kind-of-a-newer-server", null],
  ])(
    "%s is about %s",
    (id: string, component: InstallationHealthComponent | null) => {
      expect(
        InstallationHealthComponentsUtil.getComponentOfFinding(
          findingOf(id, InstallationHealthLevel.Warn),
        ),
      ).toBe(component);
    },
  );

  test("a datastore's version is that datastore's, by the datastore it names or its id's end", () => {
    expect(
      InstallationHealthComponentsUtil.getComponentOfFinding(
        findingOf(
          "datastore-version-end-of-life-clickhouse",
          InstallationHealthLevel.Warn,
          { datastore: "ClickHouse" },
        ),
      ),
    ).toBe(InstallationHealthComponent.Clickhouse);
    expect(
      InstallationHealthComponentsUtil.getComponentOfFinding(
        findingOf(
          "datastore-version-unsupported-postgresql",
          InstallationHealthLevel.Fix,
        ),
      ),
    ).toBe(InstallationHealthComponent.Postgres);
    expect(
      InstallationHealthComponentsUtil.getComponentOfFinding(
        findingOf(
          "datastore-version-untested-valkey",
          InstallationHealthLevel.Info,
        ),
      ),
    ).toBe(InstallationHealthComponent.Valkey);
  });
});

describe("how each part is doing", () => {
  test("with nothing found, every part is Healthy, in the landing page's order", () => {
    const states: Array<InstallationHealthComponentState> =
      InstallationHealthComponentsUtil.getStates({ findings: [] });

    expect(
      states.map((state: InstallationHealthComponentState): string => {
        return state.component;
      }),
    ).toEqual(INSTALLATION_HEALTH_COMPONENTS);

    for (const state of states) {
      expect(state).toEqual({
        component: state.component,
        status: InstallationHealthComponentStatus.Healthy,
        fixCount: 0,
        warnCount: 0,
      });
    }
  });

  test("its worst finding says how it is doing, and each is counted", () => {
    const states: Array<InstallationHealthComponentState> =
      InstallationHealthComponentsUtil.getStates({
        findings: [
          findingOf("valkey-evictions", InstallationHealthLevel.Fix),
          findingOf("valkey-memory", InstallationHealthLevel.Warn),
          findingOf("clickhouse-disk-forecast", InstallationHealthLevel.Warn),
          findingOf("queue-backlog", InstallationHealthLevel.Warn),
          findingOf("background-jobs-failing", InstallationHealthLevel.Warn),
        ],
      });

    expect(stateOf(states, InstallationHealthComponent.Valkey)).toEqual({
      component: InstallationHealthComponent.Valkey,
      status: InstallationHealthComponentStatus.NeedsFixing,
      fixCount: 1,
      warnCount: 1,
    });
    expect(stateOf(states, InstallationHealthComponent.Clickhouse).status).toBe(
      InstallationHealthComponentStatus.ToWatch,
    );
    expect(
      stateOf(states, InstallationHealthComponent.BackgroundQueues),
    ).toEqual({
      component: InstallationHealthComponent.BackgroundQueues,
      status: InstallationHealthComponentStatus.ToWatch,
      fixCount: 0,
      warnCount: 2,
    });
    expect(stateOf(states, InstallationHealthComponent.Postgres).status).toBe(
      InstallationHealthComponentStatus.Healthy,
    );
  });

  test("what is only worth knowing, and what is about no part, colour nothing", () => {
    const states: Array<InstallationHealthComponentState> =
      InstallationHealthComponentsUtil.getStates({
        findings: [
          findingOf(
            "datastore-version-untested-postgresql",
            InstallationHealthLevel.Info,
            { datastore: "PostgreSQL" },
          ),
          findingOf("master-admin-without-2fa", InstallationHealthLevel.Warn),
          findingOf("update-available", InstallationHealthLevel.Info),
        ],
      });

    for (const state of states) {
      expect({ component: state.component, status: state.status }).toEqual({
        component: state.component,
        status: InstallationHealthComponentStatus.Healthy,
      });
    }
  });

  test("a part is Not checked while one of its checks could not run, and nothing is found about it", () => {
    const states: Array<InstallationHealthComponentState> =
      InstallationHealthComponentsUtil.getStates({
        findings: [
          // A check whose read failed: a finding of its own.
          findingOf("unchecked-postgres-health", InstallationHealthLevel.Warn),
          findingOf("unchecked-processes", InstallationHealthLevel.Warn),
          findingOf("process-restarting", InstallationHealthLevel.Warn),
        ],
        // A check left out while Valkey does not answer: only listed.
        unchecked: [
          InstallationHealthCheck.Queues,
          InstallationHealthCheck.Version,
        ],
      });

    expect(stateOf(states, InstallationHealthComponent.Postgres)).toEqual({
      component: InstallationHealthComponent.Postgres,
      status: InstallationHealthComponentStatus.NotChecked,
      fixCount: 0,
      warnCount: 0,
    });
    expect(
      stateOf(states, InstallationHealthComponent.BackgroundQueues).status,
    ).toBe(InstallationHealthComponentStatus.NotChecked);
    // What is found outranks what could not be checked.
    expect(stateOf(states, InstallationHealthComponent.Processes)).toEqual({
      component: InstallationHealthComponent.Processes,
      status: InstallationHealthComponentStatus.ToWatch,
      fixCount: 0,
      warnCount: 1,
    });
    expect(stateOf(states, InstallationHealthComponent.Delivery).status).toBe(
      InstallationHealthComponentStatus.Healthy,
    );
  });
});
