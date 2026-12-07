import InsightScanner from "../../../../../Server/Utils/AI/SRE/Insights/InsightScanner";
import InsightDetectors from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/Index";
import MetricDriftDetector from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/MetricDriftDetector";
import DataDriftDetector from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/DataDriftDetector";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import { Results } from "../../../../../Server/Services/AnalyticsDatabaseService";
import MetricBaselineService from "../../../../../Server/Services/MetricBaselineService";
import MetricService from "../../../../../Server/Services/MetricService";
import Project from "../../../../../Models/DatabaseModels/Project";
import OneUptimeDate from "../../../../../Types/Date";
import ObjectID from "../../../../../Types/ObjectID";
import InsightScanCacheFake from "./InsightScanCacheFake";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * THE WEEK-OVER-WEEK DRIFT LOOKS RUN ONCE A DAY FOR EVERY PROJECT (#12253,
 * #12349).
 *
 * Metric Drift and Data Drift compare a project's last seven days with the
 * seven before. The weeks move by the day, so each reads once a day - Metric
 * Drift from 05:00 UTC, Data Drift from 06:00 - and not on the scanner's
 * other 95 runs of the day. Which scan gives a project its look is the
 * scanner's to decide: the project's first scan from that hour, claimed in
 * Valkey, at whatever minute a long run reaches it. Without Valkey, the
 * scanner's first run of the hour gives every project it reaches the look,
 * judged by when the run began.
 *
 * The real detectors run here; their ClickHouse statements are counted.
 */

const MINUTE: number = 60 * 1000;

let nowMs: number = 0;
let cache: InsightScanCacheFake;
let metricDriftStatements: jest.SpyInstance;
let dataDriftStatements: jest.SpyInstance;

// Every statement answers with no rows: the tests count statements.
function answerWithNoRows(): Promise<Results> {
  return Promise.resolve({
    json: () => {
      return Promise.resolve({ data: [] });
    },
  } as unknown as Results);
}

function aProject(): Project {
  const id: ObjectID = ObjectID.generate();

  return {
    _id: id.toString(),
    id: id,
    enableAiInsights: true,
    enableInsightFixTasks: false,
    enableAi: true,
  } as unknown as Project;
}

// The scanner's runs of one UTC day, as Workers stagger its cron: minute 5, second 59.
function runsOfDay(day: string): Array<string> {
  const runs: Array<string> = [];
  const midnight: number = Date.parse(`${day}T00:00:59.000Z`);

  for (let minuteOfDay: number = 5; minuteOfDay < 24 * 60; minuteOfDay += 15) {
    runs.push(new Date(midnight + minuteOfDay * MINUTE).toISOString());
  }

  return runs;
}

interface Reads {
  metricDrift: number;
  dataDrift: number;
}

// One scan of the project, by the run that began at `runStartedAt`, reaching it at `reachedAt`.
async function scan(data: {
  project: Project;
  runStartedAt: string;
  reachedAt?: string | undefined;
}): Promise<Reads> {
  const metricBefore: number = metricDriftStatements.mock.calls.length;
  const dataBefore: number = dataDriftStatements.mock.calls.length;

  nowMs = Date.parse(data.reachedAt || data.runStartedAt);
  await InsightScanner.scanProjectForInsights(
    data.project,
    new Date(data.runStartedAt),
  );

  return {
    metricDrift: metricDriftStatements.mock.calls.length - metricBefore,
    dataDrift: dataDriftStatements.mock.calls.length - dataBefore,
  };
}

// The runs of the day that read, per detector.
async function scanOnEveryRunOf(
  project: Project,
  day: string,
): Promise<{ metricDrift: Array<string>; dataDrift: Array<string> }> {
  const runsThatRead: { metricDrift: Array<string>; dataDrift: Array<string> } =
    { metricDrift: [], dataDrift: [] };

  for (const run of runsOfDay(day)) {
    const reads: Reads = await scan({ project, runStartedAt: run });

    if (reads.metricDrift > 0) {
      runsThatRead.metricDrift.push(run);
    }

    if (reads.dataDrift > 0) {
      runsThatRead.dataDrift.push(run);
    }
  }

  return runsThatRead;
}

beforeEach(() => {
  nowMs = Date.parse("2026-12-02T00:00:00.000Z");
  cache = new InsightScanCacheFake(() => {
    return nowMs;
  });
  cache.install();

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(nowMs);
  });

  // Nothing stranded: the self-heal sweep reads nothing.
  jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);

  jest.spyOn(InsightDetectors, "getAllDetectors").mockImplementation(() => {
    return [new MetricDriftDetector(), new DataDriftDetector()];
  });

  metricDriftStatements = jest
    .spyOn(MetricBaselineService, "executeQuery")
    .mockImplementation(answerWithNoRows);
  dataDriftStatements = jest
    .spyOn(MetricService, "executeQuery")
    .mockImplementation(answerWithNoRows);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("with Valkey: each project's first scan of the day from the look's hour", () => {
  test("scanned on all 96 runs of a day, a project gets each look on one run only: Metric Drift's from 05:00, Data Drift's from 06:00", async () => {
    const project: Project = aProject();

    // The day before: the looks of that day are taken.
    await scanOnEveryRunOf(project, "2026-12-02");

    const statementsBefore: Reads = {
      metricDrift: metricDriftStatements.mock.calls.length,
      dataDrift: dataDriftStatements.mock.calls.length,
    };

    expect(await scanOnEveryRunOf(project, "2026-12-03")).toEqual({
      metricDrift: ["2026-12-03T05:05:59.000Z"],
      dataDrift: ["2026-12-03T06:05:59.000Z"],
    });

    // Both of Metric Drift's weeks, and Data Drift's one read, once in the day.
    expect(
      metricDriftStatements.mock.calls.length - statementsBefore.metricDrift,
    ).toBe(2);
    expect(
      dataDriftStatements.mock.calls.length - statementsBefore.dataDrift,
    ).toBe(1);
  });

  test("a project a long run reaches after the hour's first fifteen minutes still gets its look - and only once that day", async () => {
    const project: Project = aProject();

    // Yesterday's looks taken.
    await scan({ project, runStartedAt: "2026-12-02T06:05:59.000Z" });

    expect(
      await scan({
        project,
        runStartedAt: "2026-12-03T05:05:59.000Z",
        reachedAt: "2026-12-03T05:31:00.000Z",
      }),
    ).toEqual({ metricDrift: 2, dataDrift: 0 });

    expect(
      await scan({
        project,
        runStartedAt: "2026-12-03T05:20:59.000Z",
        reachedAt: "2026-12-03T05:44:00.000Z",
      }),
    ).toEqual({ metricDrift: 0, dataDrift: 0 });
  });

  test("a project the scan does not reach until the evening gets that day's looks then", async () => {
    const project: Project = aProject();

    await scan({ project, runStartedAt: "2026-12-02T06:05:59.000Z" });

    expect(
      await scan({
        project,
        runStartedAt: "2026-12-03T17:05:59.000Z",
        reachedAt: "2026-12-03T17:12:00.000Z",
      }),
    ).toEqual({ metricDrift: 2, dataDrift: 1 });

    expect(
      await scan({ project, runStartedAt: "2026-12-03T17:20:59.000Z" }),
    ).toEqual({ metricDrift: 0, dataDrift: 0 });
  });

  test("a run that began before the hour and reaches the project inside it gives the look, and the hour's first run does not give it again", async () => {
    const project: Project = aProject();

    await scan({ project, runStartedAt: "2026-12-02T06:05:59.000Z" });

    expect(
      await scan({
        project,
        runStartedAt: "2026-12-03T04:50:59.000Z",
        reachedAt: "2026-12-03T05:03:00.000Z",
      }),
    ).toEqual({ metricDrift: 2, dataDrift: 0 });

    expect(
      await scan({
        project,
        runStartedAt: "2026-12-03T05:05:59.000Z",
        reachedAt: "2026-12-03T05:06:30.000Z",
      }),
    ).toEqual({ metricDrift: 0, dataDrift: 0 });
  });

  test("each project has its own look: one project's look does not take another's", async () => {
    const first: Project = aProject();
    const second: Project = aProject();

    await scan({ project: first, runStartedAt: "2026-12-02T06:05:59.000Z" });
    await scan({ project: second, runStartedAt: "2026-12-02T06:05:59.000Z" });

    expect(
      await scan({ project: first, runStartedAt: "2026-12-03T05:05:59.000Z" }),
    ).toEqual({ metricDrift: 2, dataDrift: 0 });
    expect(
      await scan({
        project: second,
        runStartedAt: "2026-12-03T05:05:59.000Z",
        reachedAt: "2026-12-03T05:40:00.000Z",
      }),
    ).toEqual({ metricDrift: 2, dataDrift: 0 });
  });
});

describe("without Valkey: the hour's first run, by when the run began", () => {
  beforeEach(() => {
    cache.isDown = true;
  });

  test("scanned on all 96 runs of a day, a project gets each look on one run only: the first of the look's hour", async () => {
    const project: Project = aProject();

    expect(await scanOnEveryRunOf(project, "2026-12-03")).toEqual({
      metricDrift: ["2026-12-03T05:05:59.000Z"],
      dataDrift: ["2026-12-03T06:05:59.000Z"],
    });
  });

  test("a project the hour's first run reaches after its first fifteen minutes still gets the look", async () => {
    expect(
      await scan({
        project: aProject(),
        runStartedAt: "2026-12-03T05:05:59.000Z",
        reachedAt: "2026-12-03T05:31:00.000Z",
      }),
    ).toEqual({ metricDrift: 2, dataDrift: 0 });
  });

  test("a run that began before the hour gives no look, though it reaches the project inside the hour's first fifteen minutes", async () => {
    expect(
      await scan({
        project: aProject(),
        runStartedAt: "2026-12-03T04:50:59.000Z",
        reachedAt: "2026-12-03T05:02:00.000Z",
      }),
    ).toEqual({ metricDrift: 0, dataDrift: 0 });
  });

  test("a project scanned on its own, with no run's start, goes by its own clock", async () => {
    const project: Project = aProject();

    nowMs = Date.parse("2026-12-03T05:20:59.000Z");
    await InsightScanner.scanProjectForInsights(project);
    expect(metricDriftStatements).not.toHaveBeenCalled();

    nowMs = Date.parse("2026-12-03T05:05:59.000Z");
    await InsightScanner.scanProjectForInsights(project);
    expect(metricDriftStatements).toHaveBeenCalledTimes(2);
  });
});
