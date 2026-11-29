import ActiveTelemetryProjects from "Common/Server/Utils/Telemetry/ActiveTelemetryProjects";
import SpanService from "Common/Server/Services/SpanService";
import MetricService from "Common/Server/Services/MetricService";
import { findProjectsWithRecentTelemetry } from "../../../../FeatureSet/Workers/Jobs/TelemetryEntity/ComputeServiceDependencies";

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const PROJECT_A: string = "8a4c5b1e-2b3f-4c1d-9e8f-1a2b3c4d5e6f";
const PROJECT_B: string = "0b1c2d3e-4f50-4617-8829-3a4b5c6d7e8f";

describe("ComputeServiceDependencies.findProjectsWithRecentTelemetry", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("uses ActiveTelemetryProjects fast path without running ClickHouse project scans", async () => {
    const startTime: Date = new Date("2026-04-01T10:00:00.000Z");
    const endTime: Date = new Date("2026-04-01T10:15:00.000Z");

    const trackerSpy: jest.SpyInstance = jest
      .spyOn(ActiveTelemetryProjects, "getActiveProjectIds")
      .mockResolvedValue([PROJECT_A, PROJECT_B]);
    const spanSpy: jest.SpyInstance = jest
      .spyOn(SpanService, "executeQuery")
      .mockResolvedValue({
        json: async () => {
          return { data: [] };
        },
      } as never);
    const metricSpy: jest.SpyInstance = jest
      .spyOn(MetricService, "executeQuery")
      .mockResolvedValue({
        json: async () => {
          return { data: [] };
        },
      } as never);

    const projects: Array<string> = await findProjectsWithRecentTelemetry({
      startTime,
      endTime,
      startSql: "parseDateTime64BestEffort('2026-04-01T10:00:00.000Z', 9)",
      endSql: "parseDateTime64BestEffort('2026-04-01T10:15:00.000Z', 9)",
    });

    expect(projects).toEqual([PROJECT_A, PROJECT_B]);
    expect(trackerSpy).toHaveBeenCalledTimes(1);
    expect(trackerSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        startTime,
        endTime,
      }),
    );
    expect(spanSpy).not.toHaveBeenCalled();
    expect(metricSpy).not.toHaveBeenCalled();
  });

  it("falls back to ClickHouse scans when ActiveTelemetryProjects returns null", async () => {
    const startTime: Date = new Date("2026-04-01T10:00:00.000Z");
    const endTime: Date = new Date("2026-04-01T10:15:00.000Z");

    jest
      .spyOn(ActiveTelemetryProjects, "getActiveProjectIds")
      .mockResolvedValue(null);
    const spanSpy: jest.SpyInstance = jest
      .spyOn(SpanService, "executeQuery")
      .mockResolvedValue({
        json: async () => {
          return { data: [{ projectId: PROJECT_A }] };
        },
      } as never);
    const metricSpy: jest.SpyInstance = jest
      .spyOn(MetricService, "executeQuery")
      .mockResolvedValueOnce({
        json: async () => {
          return { data: [{ projectId: PROJECT_B }] };
        },
      } as never)
      .mockResolvedValueOnce({
        json: async () => {
          return { data: [{ projectId: PROJECT_A }] };
        },
      } as never);

    const projects: Array<string> = await findProjectsWithRecentTelemetry({
      startTime,
      endTime,
      startSql: "parseDateTime64BestEffort('2026-04-01T10:00:00.000Z', 9)",
      endSql: "parseDateTime64BestEffort('2026-04-01T10:15:00.000Z', 9)",
    });

    expect(projects).toEqual([PROJECT_A, PROJECT_B]);
    expect(spanSpy).toHaveBeenCalledTimes(1);
    expect(metricSpy).toHaveBeenCalledTimes(2);
  });
});
