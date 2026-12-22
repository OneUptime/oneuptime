import { describe, expect, test } from "@jest/globals";
import UpgradeHealthUtil, {
  INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS,
  INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX,
  INSTALLATION_HEALTH_UPGRADE_STUCK_FIX,
  INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS,
  InstallationHealthUpgrade,
  InstallationHealthUpgradeState,
  UpgradeHealthSentence,
} from "../../../Types/InstallationHealth/UpgradeHealth";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";

/*
 * AN UPGRADE THAT HAS NOT FINISHED, IN THE STANDALONE QUICKSTART'S OWN
 * WORDS (#13059).
 *
 * The quickstart (compose.quickstart.yml) has no npm run update, no migrate
 * Job and no Helm chart: its app applies a new release's migrations as it
 * starts, its log is docker compose -f compose.quickstart.yml logs app, and
 * its update downloads compose.quickstart.yml and
 * compose.quickstart.seccomp.json again, then pulls and starts it. Docker
 * Compose, Kubernetes and a server that cannot tell read what they read
 * before.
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

// The quickstart's update, as update-available's fix says it.
const QUICKSTART_UPDATE: string =
  "download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml pull and docker compose -f compose.quickstart.yml up -d";

function upgrade(
  overrides: Partial<InstallationHealthUpgrade> = {},
): InstallationHealthUpgrade {
  return {
    targetVersion: "18.4.0",
    state: InstallationHealthUpgradeState.Failed,
    migrationName: "AddFooIndex1809270000000",
    reason: 'relation "Foo" does not exist',
    failedAt: "2026-12-08T11:00:00.000Z",
    ...overrides,
  };
}

// Every upgrade that stopped: failed in a migration or between two, refused, or silent.
const STOPPED_UPGRADES: ReadonlyArray<InstallationHealthUpgrade> = [
  upgrade(),
  upgrade({ migrationName: "" }),
  upgrade({ migrationName: "", isMajorVersionSkip: true }),
  upgrade({ isMajorVersionSkip: true }),
  upgrade({
    state: InstallationHealthUpgradeState.Stopped,
    silentForMs: 3 * 60 * 1000,
  }),
  upgrade({
    state: InstallationHealthUpgradeState.Stopped,
    migrationName: "",
    silentForMs: 3 * 60 * 1000,
  }),
];

const describeOn: (
  stopped: InstallationHealthUpgrade,
  installKind?: ServerInstallKind | undefined,
) => UpgradeHealthSentence = (
  stopped: InstallationHealthUpgrade,
  installKind?: ServerInstallKind | undefined,
): UpgradeHealthSentence => {
  return UpgradeHealthUtil.describe({
    upgrade: stopped,
    currentVersion: "18.3.0",
    installKind: installKind,
  });
};

describe("an upgrade that has not finished, on the standalone quickstart (#13059)", () => {
  test("every upgrade that stopped has the quickstart's own fix, which names none of npm, Helm, kubectl and the migrate Job", () => {
    for (const stopped of STOPPED_UPGRADES) {
      const sentence: UpgradeHealthSentence = describeOn(stopped, QUICKSTART);
      const fix: string = fillTemplate(sentence.fix || "", sentence.values);

      expect(sentence.isStuck).toBe(true);
      expect({
        stopped,
        named: NOT_THE_QUICKSTARTS.exec(fix)?.[0],
        unfilled: fix.includes("{{"),
        job: fix.includes("Job"),
      }).toEqual({ stopped, named: undefined, unfilled: false, job: false });
      expect(fix).toContain(QUICKSTART_UPDATE);
    }
  });

  test("a failed one is run again by the quickstart's update; a silent one first says where its log is", () => {
    expect(describeOn(upgrade(), QUICKSTART).fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.quickstart,
    );
    expect(INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.quickstart).toBe(
      "Fix what the error names, then run the update again: download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml pull and docker compose -f compose.quickstart.yml up -d. OneUptime runs the migration again when it starts.",
    );
    expect(
      describeOn(
        upgrade({ state: InstallationHealthUpgradeState.Stopped }),
        QUICKSTART,
      ).fix,
    ).toBe(INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.quickstart);
    expect(INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.quickstart).toContain(
      "See why OneUptime stopped in docker compose -f compose.quickstart.yml logs app, then run the update again: ",
    );
  });

  test("a run refused for skipping a major version, which only the chart's migrate Job refuses, reads as a failure: never the chart's words", () => {
    const refused: UpgradeHealthSentence = describeOn(
      upgrade({ migrationName: "", isMajorVersionSkip: true }),
      QUICKSTART,
    );

    expect(refused.words).toBe(
      INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS.failedBetweenMigrations,
    );
    expect(refused.words).not.toBe(
      INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS.words,
    );
    expect(refused.fix).toBe(INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.quickstart);
  });

  test("an upgrade being applied keeps the catalogue's fix, which names no install's steps", () => {
    const running: UpgradeHealthSentence = describeOn(
      upgrade({
        state: InstallationHealthUpgradeState.Running,
        runningForMs: 60 * 1000,
      }),
      QUICKSTART,
    );

    expect(running.isStuck).toBe(false);
    expect(running.fix).toBeNull();
  });

  test("each quickstart sentence has the placeholders of its Docker Compose sentence", () => {
    expect(
      getTemplatePlaceholders(
        INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.quickstart,
      ).sort(),
    ).toEqual(
      getTemplatePlaceholders(
        INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.dockerCompose,
      ).sort(),
    );
    expect(
      getTemplatePlaceholders(
        INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.quickstart,
      ).sort(),
    ).toEqual(
      getTemplatePlaceholders(
        INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.dockerCompose,
      ).sort(),
    );
  });
});

describe("the other installs read what they read before", () => {
  test("a failed upgrade: Docker Compose's, Kubernetes', and the catalogue's when the server cannot tell", () => {
    expect(describeOn(upgrade(), ServerInstallKind.DockerCompose).fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.dockerCompose,
    );
    expect(describeOn(upgrade(), ServerInstallKind.Kubernetes).fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.kubernetes,
    );
    expect(describeOn(upgrade(), ServerInstallKind.Unknown).fix).toBeNull();
    expect(describeOn(upgrade()).fix).toBeNull();
  });

  test("a silent upgrade: Docker Compose's, Kubernetes', and both ways when the server cannot tell", () => {
    const silent: InstallationHealthUpgrade = upgrade({
      state: InstallationHealthUpgradeState.Stopped,
    });

    expect(describeOn(silent, ServerInstallKind.DockerCompose).fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.dockerCompose,
    );
    expect(describeOn(silent, ServerInstallKind.Kubernetes).fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.kubernetes,
    );
    expect(describeOn(silent, ServerInstallKind.Unknown).fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.anyInstall,
    );
    expect(describeOn(silent).fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.anyInstall,
    );
  });

  test("a refused upgrade keeps the chart's words on every other install", () => {
    for (const installKind of [
      ServerInstallKind.Kubernetes,
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Unknown,
      undefined,
    ]) {
      const refused: UpgradeHealthSentence = describeOn(
        upgrade({ isMajorVersionSkip: true }),
        installKind,
      );

      expect(refused.words).toBe(
        INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS.words,
      );
      expect(refused.fix).toBe(INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS.fix);
    }
  });
});
