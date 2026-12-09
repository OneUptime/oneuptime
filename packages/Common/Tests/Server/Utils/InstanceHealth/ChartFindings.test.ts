import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import fs from "fs";
import os from "os";
import path from "path";
import {
  CHART_FINDINGS_FILE_SETTING,
  readChartFindings,
} from "../../../../Server/Utils/InstanceHealth/ChartFindings";
import { InstallationHealthChartFinding } from "../../../../Types/InstallationHealth/ChartFindings";

/*
 * The Helm chart's findings, read where the chart says it mounted them
 * (#12860): CHART_FINDINGS_FILE, set by the chart only. Read on every ask,
 * and never throwing: unset is no chart, and a file it cannot read is said
 * on the Health page, never taken for nothing to say.
 */

type ReadFile = (path: string) => Promise<string>;

const FILE: string = "/etc/oneuptime/chart-findings/findings.json";

const RENDERED: string = JSON.stringify({
  findings: [
    {
      fix: "Rename them to VALKEY_* and run helm upgrade.",
      id: "legacy-cache-extra-env",
      setting: "extraEnv",
      severity: "fix",
      words: "extraEnv sets REDIS_HOST, which no longer reach the cache.",
    },
  ],
  version: 1,
});

describe("readChartFindings", () => {
  test("is the setting the chart sets", () => {
    expect(CHART_FINDINGS_FILE_SETTING).toBe("CHART_FINDINGS_FILE");
  });

  test("reads nothing where no chart says it wrote them: Docker Compose, or a chart from before them", async () => {
    const readFile: Mock<ReadFile> = jest.fn<ReadFile>(
      async (): Promise<string> => {
        return RENDERED;
      },
    );

    for (const env of [{}, { CHART_FINDINGS_FILE: "  " }]) {
      expect(await readChartFindings({ env, readFile })).toBe(undefined);
    }
    expect(readFile).not.toHaveBeenCalled();
  });

  test("reads the file the chart mounted, where it says", async () => {
    const readFile: Mock<ReadFile> = jest.fn<ReadFile>(
      async (): Promise<string> => {
        return RENDERED;
      },
    );
    const findings: Array<InstallationHealthChartFinding> | null | undefined =
      await readChartFindings({
        env: { CHART_FINDINGS_FILE: ` ${FILE} ` },
        readFile,
      });

    expect(readFile).toHaveBeenCalledWith(FILE);
    expect(findings).toEqual([
      {
        id: "legacy-cache-extra-env",
        level: "fix",
        words: "extraEnv sets REDIS_HOST, which no longer reach the cache.",
        fix: "Rename them to VALKEY_* and run helm upgrade.",
        setting: "extraEnv",
        covers: null,
      },
    ]);
  });

  test("a file it cannot read, or that is not the chart's, is null - said, never taken for none - and never throws", async () => {
    const env: NodeJS.ProcessEnv = { CHART_FINDINGS_FILE: FILE };

    for (const readFile of [
      async (): Promise<string> => {
        throw new Error("ENOENT: no such file or directory");
      },
      async (): Promise<string> => {
        return "not json";
      },
      async (): Promise<string> => {
        return JSON.stringify({ something: "else" });
      },
    ]) {
      expect(await readChartFindings({ env, readFile })).toBe(null);
    }
  });

  test("reads the file from disk, and the process's environment, by default", async () => {
    const dir: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "chart-findings-"),
    );
    const file: string = path.join(dir, "findings.json");
    const original: string | undefined = process.env["CHART_FINDINGS_FILE"];

    try {
      fs.writeFileSync(file, RENDERED);
      process.env["CHART_FINDINGS_FILE"] = file;

      expect(await readChartFindings()).toHaveLength(1);

      fs.rmSync(file);

      // The ConfigMap gone from the mount: said, not taken for none.
      expect(await readChartFindings()).toBe(null);
    } finally {
      if (original === undefined) {
        delete process.env["CHART_FINDINGS_FILE"];
      } else {
        process.env["CHART_FINDINGS_FILE"] = original;
      }
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
