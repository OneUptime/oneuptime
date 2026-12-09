import { describe, expect, test } from "@jest/globals";
import PostgresDiskUtil, {
  getPostgresDiskUsedBytes,
  INSTALLATION_HEALTH_POSTGRES_DISK_FIXES,
  INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX,
  INSTALLATION_HEALTH_POSTGRES_DISK_WORDS,
  INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_FIX,
  InstallationHealthPostgresDisk,
  parsePostgresVolumeSize,
  POSTGRES_DISK_FIX_PERCENT,
  POSTGRES_DISK_WARN_PERCENT,
  POSTGRES_IDLE_SLOT_FIX_BYTES,
  POSTGRES_IDLE_SLOT_WARN_BYTES,
  PostgresDiskVerdict,
  PostgresVolumeSource,
  readPostgresVolume,
} from "../../../Types/InstallationHealth/PostgresDisk";
import { InstallationHealthDatastoreErrorKind } from "../../../Types/InstallationHealth/DatastoreErrors";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * HOW FULL POSTGRESQL'S DISK IS, AND WHAT FILLS IT (#12766).
 *
 * The chart tells the size of PostgreSQL's volume (POSTGRES_VOLUME_SIZE_BYTES),
 * the doctor reads what its databases and WAL take, and a replication slot
 * nothing uses that keeps WAL is named with the command that drops it. A
 * write PostgreSQL refused for its disk is said on any install.
 */

const GI: number = 1024 * 1024 * 1024;
const GB: number = 1000 * 1000 * 1000;

const chartDisk: (usedBytes: number) => InstallationHealthPostgresDisk = (
  usedBytes: number,
): InstallationHealthPostgresDisk => {
  return {
    sizeBytes: 25 * GI,
    source: PostgresVolumeSource.Chart,
    databasesBytes: usedBytes - GI,
    walBytes: GI,
  };
};

const REFUSED: { at: string; error: string } = {
  at: "2026-12-05T09:58:00.000Z",
  error: 'could not extend file "base/16384/2619": No space left on device.',
};

describe("the size of PostgreSQL's volume", () => {
  test.each([
    ["26843545600", 26843545600],
    ["25Gi", 25 * GI],
    ["500G", 500 * GB],
    ["500GB", 500 * GB],
    [" 1.5Ti ", Math.floor(1.5 * 1024 * GI)],
    [26843545600, 26843545600],
  ])("%s is %d bytes", (value: string | number, bytes: number) => {
    expect(parsePostgresVolumeSize(value)).toBe(bytes);
  });

  test.each([[""], ["0"], ["big"], ["-5Gi"], [undefined], [null]])(
    "%s is not one",
    (value: unknown) => {
      expect(parsePostgresVolumeSize(value)).toBeNull();
    },
  );

  test("read from the environment, with where the volume is from the value that sets it", () => {
    expect(
      readPostgresVolume({
        POSTGRES_VOLUME_SIZE_BYTES: "26843545600",
        POSTGRES_VOLUME_SIZE_SETTING: "postgresql.primary.persistence.size",
      }),
    ).toEqual({ sizeBytes: 25 * GI, source: PostgresVolumeSource.Chart });
    expect(
      readPostgresVolume({
        POSTGRES_VOLUME_SIZE_BYTES: "53687091200",
        POSTGRES_VOLUME_SIZE_SETTING: "postgresOperator.cnpg.persistence.size",
      })?.source,
    ).toBe(PostgresVolumeSource.Cnpg);
    // Set by hand in config.env, or externalPostgres.volumeSize.
    expect(
      readPostgresVolume({ POSTGRES_VOLUME_SIZE_BYTES: "500G" })?.source,
    ).toBe(PostgresVolumeSource.External);
    // A stock Docker Compose install sets none: its disk is ClickHouse's check's.
    expect(readPostgresVolume({ POSTGRES_VOLUME_SIZE_BYTES: "" })).toBeNull();
    expect(readPostgresVolume({})).toBeNull();
  });

  test("used is the databases and the WAL; WAL a role may not read counts as none", () => {
    expect(getPostgresDiskUsedBytes(chartDisk(21 * GI))).toBe(21 * GI);
    expect(
      getPostgresDiskUsedBytes({ ...chartDisk(21 * GI), walBytes: null }),
    ).toBe(20 * GI);
    expect(
      getPostgresDiskUsedBytes({ ...chartDisk(21 * GI), databasesBytes: null }),
    ).toBeNull();
  });
});

describe("the disk's finding", () => {
  test("21Gi of a 25Gi volume is worth a look, naming the Helm value that grows it", () => {
    const verdict: PostgresDiskVerdict | null = PostgresDiskUtil.getDisk({
      disk: chartDisk(21 * GI),
      idleSlot: null,
      diskFullWrite: null,
      installKind: ServerInstallKind.Kubernetes,
    });

    expect(verdict).toEqual({
      isFix: false,
      words: INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.usage,
      fix: INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.chart,
      values: {
        percent: "84",
        setting: "postgresql.primary.persistence.size",
      },
      sizes: { used: 21 * GI, total: 25 * GI },
      isSlotNamed: false,
    });
    expect(verdict?.fix).toContain("helm upgrade");
  });

  test("from 80% worth a look, from 90% something to fix, below 80% nothing", () => {
    const at: (percent: number) => PostgresDiskVerdict | null = (
      percent: number,
    ): PostgresDiskVerdict | null => {
      return PostgresDiskUtil.getDisk({
        disk: chartDisk((25 * GI * percent) / 100),
        idleSlot: null,
        diskFullWrite: null,
        installKind: undefined,
      });
    };

    expect([POSTGRES_DISK_WARN_PERCENT, POSTGRES_DISK_FIX_PERCENT]).toEqual([
      80, 90,
    ]);
    expect(at(79.9)).toBeNull();
    expect(at(80)?.isFix).toBe(false);
    // Rounded down: 89.9% is never said to be 90%.
    expect(at(89.9)?.values["percent"]).toBe("89");
    expect(at(90)?.isFix).toBe(true);
  });

  test("CloudNativePG's volume names its own value", () => {
    const verdict: PostgresDiskVerdict | null = PostgresDiskUtil.getDisk({
      disk: { ...chartDisk(24 * GI), source: PostgresVolumeSource.Cnpg },
      idleSlot: null,
      diskFullWrite: null,
      installKind: ServerInstallKind.Kubernetes,
    });

    expect(verdict?.fix).toBe(INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.cnpg);
    expect(verdict?.values["setting"]).toBe(
      "postgresOperator.cnpg.persistence.size",
    );
  });

  test("an operator-sized disk names the setting of this install", () => {
    const disk: InstallationHealthPostgresDisk = {
      ...chartDisk(24 * GI),
      source: PostgresVolumeSource.External,
    };

    expect(
      PostgresDiskUtil.getDisk({
        disk,
        idleSlot: null,
        diskFullWrite: null,
        installKind: ServerInstallKind.Kubernetes,
      })?.values["setting"],
    ).toBe("externalPostgres.volumeSize");
    expect(
      PostgresDiskUtil.getDisk({
        disk,
        idleSlot: null,
        diskFullWrite: null,
        installKind: ServerInstallKind.DockerCompose,
      }),
    ).toMatchObject({
      fix: INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.external.byInstallKind[
        ServerInstallKind.DockerCompose
      ],
      values: { setting: "POSTGRES_VOLUME_SIZE_BYTES" },
    });
  });

  test("where the size of the volume is not known, nothing is said: not unknown", () => {
    expect(
      PostgresDiskUtil.getDisk({
        disk: null,
        idleSlot: {
          name: "old_standby",
          type: "physical",
          retainedBytes: 2 * GB,
        },
        diskFullWrite: null,
        installKind: ServerInstallKind.DockerCompose,
      }),
    ).toBeNull();
  });

  test("a slot nothing uses that keeps enough to fix is named in it, with the command that drops it", () => {
    const verdict: PostgresDiskVerdict | null = PostgresDiskUtil.getDisk({
      disk: chartDisk(22 * GI),
      idleSlot: {
        name: "old_standby",
        type: "physical",
        retainedBytes: 12 * GB,
      },
      diskFullWrite: null,
      installKind: ServerInstallKind.Kubernetes,
    });

    expect(verdict).toMatchObject({
      isFix: true,
      words: INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.usageWithSlot,
      fix: INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_FIX,
      values: { slot: "old_standby" },
      sizes: { retained: 12 * GB },
      isSlotNamed: true,
    });
  });

  test("a write PostgreSQL refused for its disk is something to fix, on any install", () => {
    const verdict: PostgresDiskVerdict | null = PostgresDiskUtil.getDisk({
      disk: null,
      idleSlot: null,
      diskFullWrite: REFUSED,
      installKind: ServerInstallKind.DockerCompose,
    });

    expect(verdict).toEqual({
      isFix: true,
      words: INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.refused,
      fix: INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX.byInstallKind[
        ServerInstallKind.DockerCompose
      ],
      values: {
        error:
          'could not extend file "base/16384/2619": No space left on device',
      },
      sizes: {},
      times: { time: REFUSED.at },
      isSlotNamed: false,
    });
  });
});

describe("a replication slot nothing uses", () => {
  test.each([
    [0.5 * GB, null],
    [2 * GB, false],
    [POSTGRES_IDLE_SLOT_FIX_BYTES + 1, true],
  ])(
    "keeping %d bytes: something to fix is %s",
    (retainedBytes: number, isFix: boolean | null) => {
      const verdict: PostgresDiskVerdict | null = PostgresDiskUtil.getIdleSlot({
        idleSlot: { name: "debezium", type: "logical", retainedBytes },
        disk: null,
      });

      expect(verdict ? verdict.isFix : null).toBe(isFix);
    },
  );

  test("2 GB is worth a look, naming the slot", () => {
    expect(POSTGRES_IDLE_SLOT_WARN_BYTES).toBe(GB);
    expect(
      PostgresDiskUtil.getIdleSlot({
        idleSlot: {
          name: "old_standby",
          type: "physical",
          retainedBytes: 2 * GB,
        },
        disk: null,
      }),
    ).toEqual({
      isFix: false,
      values: { slot: "old_standby" },
      sizes: { retained: 2 * GB },
    });
  });

  test("past a fifth of the volume is something to fix, under 10 GB too", () => {
    expect(
      PostgresDiskUtil.getIdleSlot({
        idleSlot: {
          name: "old_standby",
          type: "physical",
          retainedBytes: 6 * GB,
        },
        disk: chartDisk(10 * GI),
      })?.isFix,
    ).toBe(true);
  });

  test("a name the drop command could not quote is never put in it", () => {
    expect(
      PostgresDiskUtil.getIdleSlot({
        idleSlot: {
          name: "x'); DROP TABLE users; --",
          type: "physical",
          retainedBytes: 20 * GB,
        },
        disk: null,
      }),
    ).toBeNull();
  });
});

describe("PostgreSQL stopped by its disk", () => {
  test("a write refused for its disk says why it does not answer", () => {
    expect(
      PostgresDiskUtil.getStopped({
        errorKind: InstallationHealthDatastoreErrorKind.Refused,
        diskFullWrite: REFUSED,
        installKind: ServerInstallKind.Kubernetes,
      }),
    ).toEqual({
      isFix: true,
      words: INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.stopped,
      fix: INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX.byInstallKind[
        ServerInstallKind.Kubernetes
      ],
      values: {
        error:
          'could not extend file "base/16384/2619": No space left on device',
      },
      sizes: {},
      times: { time: REFUSED.at },
    });
    // Its ping not said, as one that took too long.
    expect(
      PostgresDiskUtil.getStopped({
        errorKind: null,
        diskFullWrite: REFUSED,
        installKind: undefined,
      })?.fix,
    ).toBe(INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX.both);
  });

  test("not when its error says what a full disk does not explain, or none was refused", () => {
    expect(
      PostgresDiskUtil.getStopped({
        errorKind: InstallationHealthDatastoreErrorKind.Authentication,
        diskFullWrite: REFUSED,
        installKind: undefined,
      }),
    ).toBeNull();
    expect(
      PostgresDiskUtil.getStopped({
        errorKind: InstallationHealthDatastoreErrorKind.Refused,
        diskFullWrite: null,
        installKind: undefined,
      }),
    ).toBeNull();
  });
});
