import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertService from "../../../Server/Services/AlertService";
import CallLogService from "../../../Server/Services/CallLogService";
import EmailLogService from "../../../Server/Services/EmailLogService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentService from "../../../Server/Services/IncidentService";
import LabelService from "../../../Server/Services/LabelService";
import ProjectService from "../../../Server/Services/ProjectService";
import { describe, expect, test } from "@jest/globals";

describe("DatabaseService.supportsParallelListCount defaults and opt-ins (#11748)", () => {
  test.each([
    ["IncidentService", IncidentService],
    ["AlertService", AlertService],
    ["IncidentEpisodeService", IncidentEpisodeService],
    ["AlertEpisodeService", AlertEpisodeService],
    ["EmailLogService", EmailLogService],
    ["CallLogService", CallLogService],
    ["IncidentFeedService", IncidentFeedService],
    ["AlertFeedService", AlertFeedService],
  ])(
    "%s opts into supportsParallelListCount = true",
    (_name: string, service: { supportsParallelListCount: boolean }) => {
      expect(service.supportsParallelListCount).toBe(true);
    },
  );

  test("services inheriting stock onBeforeFind default to supportsParallelListCount = true", () => {
    expect(LabelService.supportsParallelListCount).toBe(true);
  });

  test("services overriding onBeforeFind without opting in default to supportsParallelListCount = false", () => {
    expect(ProjectService.supportsParallelListCount).toBe(false);
  });
});
