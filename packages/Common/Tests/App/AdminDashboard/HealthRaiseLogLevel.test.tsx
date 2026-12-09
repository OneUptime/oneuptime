import { describe, expect, test } from "@jest/globals";
import {
  SERVICE_DESCRIPTIONS_ON,
  getRaiseLogLevelServiceOptions,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/RaiseLogLevel";
import { RaisedLogLevelService } from "../../../Types/AdminDashboard/RaisedLogLevel";
import { InstallKindWords } from "../../../Types/InstallationHealth/InstallKindWords";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { DropdownOption } from "../../../UI/Components/Dropdown/Dropdown";
import {
  ADMIN_DASHBOARD_CODES,
  ADMIN_DASHBOARD_ENGLISH,
  readAdminDashboardLocale,
} from "../../Helpers/AdminDashboardLocales";

/*
 * RAISE LOG LEVEL'S KINDS OF SERVICE, AS EACH INSTALL RUNS THEM (#13405).
 *
 * The worker and the telemetry writer were described as the Helm chart's
 * pods on every install. They are pods only on Kubernetes: on Docker
 * Compose they are the scale overlay's containers, and the standalone
 * quickstart runs neither - its app runs the background jobs and writes
 * the telemetry, so its admin is never sent to a Helm chart, a pod or a
 * container it does not have.
 */

// What each kind of service said on every install before #13405.
const BEFORE: Record<RaisedLogLevelService, string> = {
  [RaisedLogLevelService.App]:
    "The API and the dashboards: on Docker Compose, everything but the probes and the Runner.",
  [RaisedLogLevelService.Worker]:
    "The background jobs: the Helm chart's worker pods, or the app where it runs them.",
  [RaisedLogLevelService.TelemetryWriter]:
    "The Helm chart's telemetry writer pods.",
  [RaisedLogLevelService.Probe]:
    "The probes this install runs, from their next check-in, within a minute. Never a project's own probes.",
  [RaisedLogLevelService.Runner]:
    "The Runner this install runs, from its next heartbeat. Never a project's own Runners.",
};

const QUICKSTART_TELEMETRY_WRITER: string =
  "The quickstart runs no telemetry-writer containers: its app writes the telemetry, so raise App instead.";

// Each kind of service's description, as the page offers it on `installKind`.
const descriptionsOn: (
  installKind: ServerInstallKind | null | undefined,
) => Record<string, string> = (
  installKind: ServerInstallKind | null | undefined,
): Record<string, string> => {
  const descriptions: Record<string, string> = {};

  for (const option of getRaiseLogLevelServiceOptions(installKind)) {
    descriptions[String(option.value)] = option.description as string;
  }

  return descriptions;
};

describe("Raise Log Level's kinds of service, by install (#13405)", () => {
  test("offers every kind of service on every install, in the same order", () => {
    for (const installKind of [
      ...Object.values(ServerInstallKind),
      undefined,
    ]) {
      expect(
        getRaiseLogLevelServiceOptions(installKind).map(
          (option: DropdownOption): unknown => {
            return option.value;
          },
        ),
      ).toEqual(Object.keys(BEFORE));
    }
  });

  test("on Kubernetes, and on a server that cannot tell or a page that was not told, each reads what it read before", () => {
    for (const installKind of [
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      null,
      undefined,
    ]) {
      expect(descriptionsOn(installKind)).toEqual(BEFORE);
    }
  });

  test("on Docker Compose, the worker and the telemetry writer are the scale overlay's containers, and nothing names Helm or a pod", () => {
    const descriptions: Record<string, string> = descriptionsOn(
      ServerInstallKind.DockerCompose,
    );

    expect(descriptions).toEqual({
      ...BEFORE,
      [RaisedLogLevelService.Worker]:
        "The background jobs: the scale overlay's worker and critical-worker containers, or the app where it runs them.",
      [RaisedLogLevelService.TelemetryWriter]:
        "The scale overlay's telemetry-writer containers.",
    });

    for (const description of Object.values(descriptions)) {
      expect(description).not.toMatch(/\bHelm\b|\bpods?\b|kubectl/);
    }
  });

  test("on the quickstart, its app runs the background jobs and writes the telemetry, and nothing names config.env, npm, Helm, a pod or the scale overlay", () => {
    const descriptions: Record<string, string> = descriptionsOn(
      ServerInstallKind.DockerComposeQuickstart,
    );

    expect(descriptions).toEqual({
      ...BEFORE,
      [RaisedLogLevelService.Worker]:
        "The background jobs, which the app runs on the quickstart: the whole app logs at this level.",
      [RaisedLogLevelService.TelemetryWriter]: QUICKSTART_TELEMETRY_WRITER,
    });

    for (const description of Object.values(descriptions)) {
      expect(description).not.toMatch(
        /config\.env|\bnpm\b|\bHelm\b|\bpods?\b|kubectl|scale overlay/,
      );
    }
  });

  test("every Admin Dashboard language has each install's description, translated, and the quickstart's sends the reader to App by the name it has there", () => {
    const sentences: Array<string> = Object.values(
      SERVICE_DESCRIPTIONS_ON,
    ).flatMap((words: InstallKindWords | undefined): Array<string> => {
      return Object.values(words || {}) as Array<string>;
    });

    expect(sentences).toHaveLength(6);

    for (const language of ADMIN_DASHBOARD_CODES) {
      const locale: Record<string, unknown> = readAdminDashboardLocale(
        language,
      ) as unknown as Record<string, unknown>;

      for (const sentence of sentences) {
        const translated: unknown = locale[sentence];

        expect({ language, sentence, isText: typeof translated }).toEqual({
          language,
          sentence,
          isText: "string",
        });

        if (language !== ADMIN_DASHBOARD_ENGLISH) {
          expect({
            language,
            sentence,
            isEnglish: translated === sentence,
          }).toEqual({ language, sentence, isEnglish: false });
        }
      }

      expect({
        language,
        namesApp: (locale[QUICKSTART_TELEMETRY_WRITER] as string).includes(
          locale["App"] as string,
        ),
      }).toEqual({ language, namesApp: true });
    }
  });
});
