import { afterEach, describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import { DEFAULT_INSTALLATION_HEALTH_READERS } from "../../API/AdminHealth";
import InstanceEncryptionKeyCheckService from "Common/Server/Services/InstanceEncryptionKeyCheckService";
import { EncryptionKeyCheckVerdict } from "Common/Server/Utils/EncryptionKeyCheck";
import InstallationHealthUtil, {
  InstallationHealthFinding,
  InstallationHealthRuntimeConfig,
} from "Common/Types/InstallationHealth/InstallationHealth";

/*
 * What the Helm chart found wrong with its values as it rendered, on the
 * Health page and in POST /api/admin/health/doctor (#12860): the runtime
 * config carries the findings the chart mounted into the app pod, read
 * where CHART_FINDINGS_FILE says, live on every ask.
 */

const ORIGINAL: string | undefined = process.env["CHART_FINDINGS_FILE"];

afterEach(() => {
  jest.restoreAllMocks();

  if (ORIGINAL === undefined) {
    delete process.env["CHART_FINDINGS_FILE"];
  } else {
    process.env["CHART_FINDINGS_FILE"] = ORIGINAL;
  }
});

const readRuntimeConfig: () => Promise<InstallationHealthRuntimeConfig | null> =
  async (): Promise<InstallationHealthRuntimeConfig | null> => {
    jest
      .spyOn(InstanceEncryptionKeyCheckService, "readForHealth")
      .mockResolvedValue({ verdict: EncryptionKeyCheckVerdict.Matches });

    return await DEFAULT_INSTALLATION_HEALTH_READERS.runtimeConfig!();
  };

describe("the Health page's runtime config", () => {
  test("carries the chart's findings, which the Health page and the doctor list", async () => {
    const dir: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "chart-findings-"),
    );

    try {
      const file: string = path.join(dir, "findings.json");
      fs.writeFileSync(
        file,
        JSON.stringify({
          findings: [
            {
              fix: "Rename them to VALKEY_* and run helm upgrade.",
              id: "legacy-cache-extra-env",
              setting: "extraEnv",
              severity: "fix",
              words:
                "extraEnv sets REDIS_HOST, which no longer reach the cache.",
            },
          ],
          version: 1,
        }),
      );
      process.env["CHART_FINDINGS_FILE"] = file;

      const config: InstallationHealthRuntimeConfig | null =
        await readRuntimeConfig();

      expect(config?.chartFindings).toEqual([
        {
          id: "legacy-cache-extra-env",
          level: "fix",
          words: "extraEnv sets REDIS_HOST, which no longer reach the cache.",
          fix: "Rename them to VALKEY_* and run helm upgrade.",
          setting: "extraEnv",
          covers: null,
        },
      ]);

      const finding: InstallationHealthFinding | undefined =
        InstallationHealthUtil.runtimeConfigFindings({
          isPostgresConnected: true,
          isClickhouseConnected: true,
          isValkeyConnected: true,
          migrations: { pending: 0, failure: null },
          clickhouseDisks: [],
          queues: [],
          version: {
            current: "14.0.108",
            latest: "14.0.108",
            isUpdateAvailable: false,
            isUpdateCheckDisabled: false,
          },
          serverSetup: null,
          runtimeConfig: config,
        }).find((candidate: InstallationHealthFinding): boolean => {
          return candidate.id === "chart-configuration-legacy-cache-extra-env";
        });

      expect(finding?.sentence).toBe(
        "extraEnv sets REDIS_HOST, which no longer reach the cache.",
      );
      expect(finding?.fixSentence).toBe(
        "Rename them to VALKEY_* and run helm upgrade.",
      );
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("says they could not be read when the chart's file is gone, and nothing where no chart wrote them", async () => {
    process.env["CHART_FINDINGS_FILE"] = path.join(
      os.tmpdir(),
      "no-such-chart-findings",
      "findings.json",
    );

    expect((await readRuntimeConfig())?.chartFindings).toBe(null);

    delete process.env["CHART_FINDINGS_FILE"];

    expect((await readRuntimeConfig())?.chartFindings).toBe(undefined);
  });
});
