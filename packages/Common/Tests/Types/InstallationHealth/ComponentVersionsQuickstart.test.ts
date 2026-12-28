import { describe, expect, test } from "@jest/globals";
import ComponentVersionsUtil, {
  GLOBAL_PROBE_RELEASE_FIXES,
  GLOBAL_RUNNER_RELEASE_FIX,
  GLOBAL_RUNNER_RELEASE_FIX_ON,
} from "../../../Types/InstallationHealth/ComponentVersions";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";

/*
 * A GLOBAL PROBE OR RUNNER ON ANOTHER RELEASE, IN THE STANDALONE
 * QUICKSTART'S OWN WORDS (#13059).
 *
 * The quickstart (compose.quickstart.yml) runs one global probe, probe-1,
 * and one global Runner, global-runner, and has no npm run update and no
 * Helm chart: its update downloads compose.quickstart.yml and
 * compose.quickstart.seccomp.json again, then pulls and starts them. A
 * probe or Runner started elsewhere is pulled and started again, as on
 * every install.
 */

const QUICKSTART: string = ServerInstallKind.DockerComposeQuickstart;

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

const VALUES: Record<string, string> = { serverRelease: "18.4.0" };

describe("a global probe or Runner on another release, on the standalone quickstart (#13059)", () => {
  test("the probe's fix is the quickstart's update of probe-1, and a probe started elsewhere is pulled again", () => {
    const fix: string =
      ComponentVersionsUtil.getGlobalProbeReleaseFix(QUICKSTART);
    const filled: string = fillTemplate(fix, VALUES);

    expect(fix).toBe(GLOBAL_PROBE_RELEASE_FIXES.quickstart);
    expect(NOT_THE_QUICKSTARTS.exec(filled)?.[0]).toBeUndefined();
    expect(filled).not.toContain("{{");
    expect(filled.toLowerCase()).toContain(QUICKSTART_UPDATE.toLowerCase());
    expect(filled).toContain("probe-1");
    expect(filled).toContain(
      "A probe you started yourself: pull oneuptime/probe:18.4.0 and start it again.",
    );
    expect(getTemplatePlaceholders(fix).sort()).toEqual(
      getTemplatePlaceholders(GLOBAL_PROBE_RELEASE_FIXES.dockerCompose).sort(),
    );
  });

  test("the Runner's fix is the quickstart's update of global-runner, and a Runner started elsewhere is pulled again", () => {
    const fix: string =
      ComponentVersionsUtil.getGlobalRunnerReleaseFix(QUICKSTART);
    const filled: string = fillTemplate(fix, VALUES);

    expect(fix).toBe(
      (
        GLOBAL_RUNNER_RELEASE_FIX_ON as Readonly<
          Partial<Record<ServerInstallKind, string>>
        >
      )[ServerInstallKind.DockerComposeQuickstart],
    );
    expect(NOT_THE_QUICKSTARTS.exec(filled)?.[0]).toBeUndefined();
    expect(filled).not.toContain("{{");
    expect(filled).toContain(QUICKSTART_UPDATE);
    expect(filled).toContain("global-runner");
    expect(filled).toContain(
      "pull oneuptime/runner:18.4.0 and start it again.",
    );
    expect(getTemplatePlaceholders(fix).sort()).toEqual(
      getTemplatePlaceholders(GLOBAL_RUNNER_RELEASE_FIX).sort(),
    );
  });
});

describe("the other installs read what they read before", () => {
  test("Docker Compose, Kubernetes and a server that cannot tell keep their probe's fix", () => {
    expect(
      ComponentVersionsUtil.getGlobalProbeReleaseFix(
        ServerInstallKind.DockerCompose,
      ),
    ).toBe(GLOBAL_PROBE_RELEASE_FIXES.dockerCompose);
    expect(
      ComponentVersionsUtil.getGlobalProbeReleaseFix(
        ServerInstallKind.Kubernetes,
      ),
    ).toBe(GLOBAL_PROBE_RELEASE_FIXES.kubernetes);
    expect(
      ComponentVersionsUtil.getGlobalProbeReleaseFix(ServerInstallKind.Unknown),
    ).toBe(GLOBAL_PROBE_RELEASE_FIXES.unknown);
    expect(ComponentVersionsUtil.getGlobalProbeReleaseFix("")).toBe(
      GLOBAL_PROBE_RELEASE_FIXES.unknown,
    );
  });

  test("and the Runner's fix for both", () => {
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      "",
      "something-else",
    ]) {
      expect(ComponentVersionsUtil.getGlobalRunnerReleaseFix(installKind)).toBe(
        GLOBAL_RUNNER_RELEASE_FIX,
      );
    }
  });
});
