import { Alert, Linking, Share } from "react-native";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  type DashboardRecordKind,
  buildDashboardRecordUrl,
  openRecordInWeb,
  shareRecord,
} from "./webRecordLink";
import {
  DEFAULT_SERVER_URL,
  clearServerUrl,
  setServerUrl,
} from "../storage/serverUrl";

describe("webRecordLink", () => {
  beforeEach(async () => {
    await clearServerUrl();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each<[DashboardRecordKind, string, string, string, string]>([
    [
      "incident",
      "https://oneuptime.com",
      "proj-1",
      "inc-1",
      "https://oneuptime.com/dashboard/proj-1/incidents/inc-1",
    ],
    [
      "alert",
      "https://oneuptime.acme.internal/",
      "proj-2",
      "alt-2",
      "https://oneuptime.acme.internal/dashboard/proj-2/alerts/alt-2",
    ],
    [
      "monitor",
      "https://acme.internal/oneuptime///",
      "proj-3",
      "mon-3",
      "https://acme.internal/oneuptime/dashboard/proj-3/monitors/mon-3",
    ],
    [
      "incident-episode",
      "https://oneuptime.com",
      "proj-1",
      "ep-1",
      "https://oneuptime.com/dashboard/proj-1/incidents/episodes/ep-1",
    ],
    [
      "alert-episode",
      "https://oneuptime.com/",
      "proj-2",
      "aep-2",
      "https://oneuptime.com/dashboard/proj-2/alerts/episodes/aep-2",
    ],
    [
      "security-case",
      "https://oneuptime.com",
      "proj-4",
      "case-9",
      "https://oneuptime.com/dashboard/proj-4/security-events/cases/case-9",
    ],
    [
      "scheduled-maintenance",
      "https://oneuptime.com",
      "proj-5",
      "sm-12",
      "https://oneuptime.com/dashboard/proj-5/scheduled-maintenance-events/sm-12",
    ],
  ])(
    "builds dashboard URL for %s",
    (
      kind: DashboardRecordKind,
      serverUrl: string,
      projectId: string,
      recordId: string,
      expected: string,
    ) => {
      expect(
        buildDashboardRecordUrl({ serverUrl, kind, projectId, recordId }),
      ).toBe(expected);
    },
  );

  test("openRecordInWeb opens the configured server URL in the browser", async () => {
    await setServerUrl("https://ops.example.com");
    const openUrlSpy: jest.SpyInstance = jest
      .spyOn(Linking, "openURL")
      .mockResolvedValue(true);

    await openRecordInWeb({
      kind: "incident",
      projectId: "proj-1",
      recordId: "inc-42",
    });

    expect(openUrlSpy).toHaveBeenCalledWith(
      "https://ops.example.com/dashboard/proj-1/incidents/inc-42",
    );
  });

  test("opens a page of the record, such as an incident's postmortem", async () => {
    await setServerUrl("https://ops.example.com/");
    const openUrlSpy: jest.SpyInstance = jest
      .spyOn(Linking, "openURL")
      .mockResolvedValue(true);

    await openRecordInWeb({
      kind: "incident",
      projectId: "proj-1",
      recordId: "inc-42",
      page: "postmortem",
    });

    expect(openUrlSpy).toHaveBeenCalledWith(
      "https://ops.example.com/dashboard/proj-1/incidents/inc-42/postmortem",
    );
  });

  test("openRecordInWeb shows an alert when Linking.openURL rejects", async () => {
    jest.spyOn(Linking, "openURL").mockRejectedValue(new Error("blocked"));
    const alertSpy: jest.SpyInstance = jest
      .spyOn(Alert, "alert")
      .mockImplementation(() => {
        return undefined;
      });

    await openRecordInWeb({
      kind: "monitor",
      projectId: "proj-1",
      recordId: "mon-1",
    });

    expect(alertSpy).toHaveBeenCalledWith(
      "Could not open in browser",
      "Unable to open this link in your browser right now.",
    );
  });

  test("shareRecord invokes Share.share with headline and dashboard URL", async () => {
    const shareSpy: jest.SpyInstance = jest
      .spyOn(Share, "share")
      .mockResolvedValue({ action: Share.sharedAction });

    await shareRecord({
      kind: "alert",
      projectId: "proj-1",
      recordId: "alt-9",
      title: "High CPU",
      number: "ALT-9",
    });

    const expectedUrl: string = `${DEFAULT_SERVER_URL}/dashboard/proj-1/alerts/alt-9`;
    expect(shareSpy).toHaveBeenCalledWith({
      title: "ALT-9: High CPU",
      message: `ALT-9: High CPU\n${expectedUrl}`,
      url: expectedUrl,
    });
  });
});
