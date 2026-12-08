import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import InstallationHealthUtil, {
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import PostgresDiskUtil, {
  INSTALLATION_HEALTH_POSTGRES_DISK_FIXES,
  INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX,
  INSTALLATION_HEALTH_POSTGRES_DISK_SENTENCES,
  InstallationHealthPostgresDisk,
  POSTGRES_VOLUME_SETTINGS,
  POSTGRES_VOLUME_SIZE_ENVIRONMENT_KEY,
  POSTGRES_VOLUME_SIZE_SETTING_ENVIRONMENT_KEY,
  PostgresDiskVerdict,
  PostgresVolumeSource,
  readPostgresVolume,
} from "../../../Types/InstallationHealth/PostgresDisk";
import { InstallationHealthDatastoreErrorKind } from "../../../Types/InstallationHealth/DatastoreErrors";
import { getInstallKindWords } from "../../../Types/InstallationHealth/InstallKindWords";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";

/*
 * POSTGRESQL'S DISK, IN THE STANDALONE QUICKSTART'S OWN WORDS (#13059).
 *
 * The quickstart's PostgreSQL keeps its data in the postgres volume on the
 * server's disk, as on Docker Compose, so a full disk reads as it does
 * there. A disk an operator sized is told with POSTGRES_VOLUME_SIZE_BYTES
 * in the .env beside compose.quickstart.yml, which docker compose -f
 * compose.quickstart.yml up -d applies: never config.env, nor a Helm value.
 */

const QUICKSTART: ServerInstallKind = ServerInstallKind.DockerComposeQuickstart;

/*
 * What the quickstart has none of: config.env, npm, the full install's
 * compose files, profiles and diagnose.sh, Helm and kubectl, a bare docker
 * compose that does not name its file, and a Helm value's camelCase or
 * dotted path.
 */
const NOT_THE_QUICKSTARTS: RegExp =
  /config\.env|\bnpm\b|docker-compose\.|diagnose\.sh|COMPOSE_PROFILES|COMPOSE_FILE|--profile|\bHelm\b|\bhelm\b|kubectl|values\.yaml|docker compose (?!-f compose\.quickstart\.yml)|\b[a-z]+[A-Z][A-Za-z]*\b|\b[a-z]+\.(?!env\b|yml\b|json\b|tar\b|dump\b|quickstart\b|seccomp\b)[a-z][A-Za-z]*/;

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

const COMPOSE_QUICKSTART: string = fs.readFileSync(
  path.join(REPOSITORY_ROOT, "compose.quickstart.yml"),
  "utf8",
);

const GB: number = 1000 * 1000 * 1000;

// A disk of its own, sized by its operator, 92% full.
const SIZED_DISK: InstallationHealthPostgresDisk = {
  sizeBytes: 100 * GB,
  source: PostgresVolumeSource.External,
  databasesBytes: 85 * GB,
  walBytes: 7 * GB,
};

const REFUSED: { at: string; error: string } = {
  at: "2026-12-05T09:58:00.000Z",
  error: 'could not extend file "base/16384/2619": No space left on device.',
};

// Docker Compose's words for a full disk, which the quickstart reads too.
const SERVERS_DISK: string =
  "Free space on the disk of the server Docker Compose runs on, or grow it: PostgreSQL keeps its data there, in the postgres volume. An external PostgreSQL's disk is grown where it runs.";

describe("PostgreSQL's disk, on the standalone quickstart (#13059)", () => {
  test("a disk its operator sized grows, then POSTGRES_VOLUME_SIZE_BYTES says so in the quickstart's .env", () => {
    const verdict: PostgresDiskVerdict | null = PostgresDiskUtil.getDisk({
      disk: SIZED_DISK,
      idleSlot: null,
      diskFullWrite: null,
      installKind: QUICKSTART,
    });

    expect(verdict).toMatchObject({
      isFix: true,
      fix: INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.external.byInstallKind[
        ServerInstallKind.DockerComposeQuickstart
      ],
      values: { percent: "92", setting: "POSTGRES_VOLUME_SIZE_BYTES" },
    });
    expect(fillTemplate(verdict!.fix!, verdict!.values)).toBe(
      "Grow the disk PostgreSQL keeps its data on, then set POSTGRES_VOLUME_SIZE_BYTES in .env beside compose.quickstart.yml to its new size, then run docker compose -f compose.quickstart.yml up -d.",
    );
    // The quickstart hands it to the app from its .env.
    expect(COMPOSE_QUICKSTART).toContain(
      `${POSTGRES_VOLUME_SIZE_ENVIRONMENT_KEY}: "\${${POSTGRES_VOLUME_SIZE_ENVIRONMENT_KEY}:-}"`,
    );
  });

  test("a write refused for a full disk, and PostgreSQL stopped by it, read as on Docker Compose: the server's disk, where the postgres volume is", () => {
    const refused: PostgresDiskVerdict | null = PostgresDiskUtil.getDisk({
      disk: null,
      idleSlot: null,
      diskFullWrite: REFUSED,
      installKind: QUICKSTART,
    });
    const stopped: PostgresDiskVerdict | null = PostgresDiskUtil.getStopped({
      errorKind: InstallationHealthDatastoreErrorKind.Refused,
      diskFullWrite: REFUSED,
      installKind: QUICKSTART,
    });

    expect(refused?.fix).toBe(SERVERS_DISK);
    expect(stopped?.fix).toBe(SERVERS_DISK);
    // The quickstart's PostgreSQL keeps its data in the postgres volume.
    expect(COMPOSE_QUICKSTART).toContain("- postgres:/var/lib/postgresql/data");
    // So does the catalogue's postgres-disk finding, by its fixOn.
    expect(
      InstallationHealthUtil.getFix(
        InstallationHealthFindingId.PostgresDisk,
        QUICKSTART,
      ),
    ).toBe(SERVERS_DISK);
  });

  test("its volume is never the chart's or CloudNativePG's, whose fixes name the Helm values", () => {
    // Only the chart says where its volume is from: the quickstart passes no such setting.
    expect(COMPOSE_QUICKSTART).not.toContain(
      POSTGRES_VOLUME_SIZE_SETTING_ENVIRONMENT_KEY,
    );
    expect(
      readPostgresVolume({ [POSTGRES_VOLUME_SIZE_ENVIRONMENT_KEY]: "500G" }),
    ).toEqual({ sizeBytes: 500 * GB, source: PostgresVolumeSource.External });
    expect(
      PostgresDiskUtil.getGrowFix({
        volume: { sizeBytes: 500 * GB, source: PostgresVolumeSource.External },
        installKind: QUICKSTART,
      }).values,
    ).toEqual({ setting: POSTGRES_VOLUME_SETTINGS.compose });
  });

  test("every fix it can show names none of config.env, npm, Helm and kubectl, with the placeholders of the words for both", () => {
    // The setting the quickstart's fix names: POSTGRES_VOLUME_SIZE_BYTES.
    const setting: string = PostgresDiskUtil.getGrowFix({
      volume: SIZED_DISK,
      installKind: QUICKSTART,
    }).values["setting"]!;

    for (const fix of [
      INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.external,
      INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX,
    ]) {
      const quickstart: string = getInstallKindWords({
        installKind: QUICKSTART,
        both: fix.both,
        byInstallKind: fix.byInstallKind,
      });
      const filled: string = fillTemplate(quickstart, { setting: setting });

      expect(quickstart).not.toBe(fix.both);
      expect(getTemplatePlaceholders(quickstart).sort()).toEqual(
        getTemplatePlaceholders(fix.both).sort(),
      );
      expect({
        quickstart,
        named: NOT_THE_QUICKSTARTS.exec(filled)?.[0],
        unfilled: filled.includes("{{"),
      }).toEqual({ quickstart, named: undefined, unfilled: false });
      expect(INSTALLATION_HEALTH_POSTGRES_DISK_SENTENCES).toContain(quickstart);
    }

    // Each sentence once, the one Docker Compose and the quickstart share too.
    expect(new Set(INSTALLATION_HEALTH_POSTGRES_DISK_SENTENCES).size).toBe(
      INSTALLATION_HEALTH_POSTGRES_DISK_SENTENCES.length,
    );
  });
});

describe("the other installs read what they read before", () => {
  test("a disk an operator sized: config.env on Docker Compose, the Helm values on Kubernetes, both where the server cannot tell", () => {
    const grow: (installKind: ServerInstallKind | null | undefined) => {
      fix: string;
      values: Record<string, string>;
    } = (
      installKind: ServerInstallKind | null | undefined,
    ): { fix: string; values: Record<string, string> } => {
      return PostgresDiskUtil.getGrowFix({
        volume: { sizeBytes: 500 * GB, source: PostgresVolumeSource.External },
        installKind: installKind,
      });
    };

    expect(grow(ServerInstallKind.DockerCompose)).toEqual({
      fix: "Grow the disk PostgreSQL keeps its data on, then set {{setting}} in config.env to its new size.",
      values: { setting: "POSTGRES_VOLUME_SIZE_BYTES" },
    });
    expect(grow(ServerInstallKind.Kubernetes)).toEqual({
      fix: "Grow your PostgreSQL's disk where it runs, then set {{setting}} in your Helm values to its new size and run helm upgrade.",
      values: { setting: "externalPostgres.volumeSize" },
    });

    for (const installKind of [ServerInstallKind.Unknown, undefined, null]) {
      expect(grow(installKind)).toEqual({
        fix: "Grow the disk PostgreSQL keeps its data on, then set {{setting}} to its new size.",
        values: { setting: "POSTGRES_VOLUME_SIZE_BYTES" },
      });
    }
  });

  test("a full disk whose size is not known: the server's disk on Docker Compose, the Helm values on Kubernetes, both where the server cannot tell", () => {
    const full: (
      installKind: ServerInstallKind | null | undefined,
    ) => string = (
      installKind: ServerInstallKind | null | undefined,
    ): string => {
      return PostgresDiskUtil.getGrowFix({
        volume: null,
        installKind: installKind,
      }).fix;
    };

    expect(full(ServerInstallKind.DockerCompose)).toBe(SERVERS_DISK);
    expect(full(ServerInstallKind.Kubernetes)).toBe(
      "Raise postgresql.primary.persistence.size in your Helm values (postgresOperator.cnpg.persistence.size with CloudNativePG) and run helm upgrade: the volume grows in place when its StorageClass allows volume expansion. An external PostgreSQL's disk is grown where it runs.",
    );

    for (const installKind of [ServerInstallKind.Unknown, undefined, null]) {
      expect(full(installKind)).toBe(
        "Give PostgreSQL's disk more room: on Kubernetes, raise postgresql.primary.persistence.size in your Helm values (postgresOperator.cnpg.persistence.size with CloudNativePG) and run helm upgrade; on Docker Compose, free space on the server's disk or grow it. An external PostgreSQL's disk is grown where it runs.",
      );
    }
  });

  test("the chart's and CloudNativePG's volumes keep their Helm values", () => {
    expect(
      PostgresDiskUtil.getGrowFix({
        volume: { sizeBytes: 500 * GB, source: PostgresVolumeSource.Chart },
        installKind: ServerInstallKind.Kubernetes,
      }),
    ).toEqual({
      fix: INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.chart,
      values: { setting: "postgresql.primary.persistence.size" },
    });
    expect(
      PostgresDiskUtil.getGrowFix({
        volume: { sizeBytes: 500 * GB, source: PostgresVolumeSource.Cnpg },
        installKind: ServerInstallKind.Kubernetes,
      }),
    ).toEqual({
      fix: INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.cnpg,
      values: { setting: "postgresOperator.cnpg.persistence.size" },
    });
  });
});
