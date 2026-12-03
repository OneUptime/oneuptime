import apiClient from "./client";
import {
  addRecordTeamOwner,
  addRecordUserOwner,
  createIncidentEpisodePublicNote,
  executeOnCallPolicyForRecord,
  fetchAlertEpisodeMembers,
  fetchIncidentEpisodeMembers,
  fetchIncidentEpisodePublicNotes,
  fetchRecordTeamOwnerRows,
  fetchRecordUserOwnerRows,
  updateEpisodeRootCauseAndRemediation,
  updateRecordLabels,
  updateRecordSeverity,
} from "./incidentCommander";
import { beforeEach, describe, expect, test } from "@jest/globals";

jest.mock("./client", () => {
  return {
    __esModule: true,
    default: {
      post: jest.fn(),
      put: jest.fn(),
      delete: jest.fn(),
    },
  };
});

const postMock: jest.Mock = apiClient.post as unknown as jest.Mock;
const putMock: jest.Mock = apiClient.put as unknown as jest.Mock;

describe("Episode commander APIs (#11956)", () => {
  beforeEach(() => {
    postMock.mockReset();
    putMock.mockReset();
    postMock.mockResolvedValue({ data: { data: [] } });
    putMock.mockResolvedValue({ data: {} });
  });

  test("routes episode severity, labels, owners, and root cause updates to episode endpoints", async () => {
    await updateRecordSeverity("proj-1", "incident-episode", "ep-1", "sev-1");
    expect(putMock).toHaveBeenLastCalledWith(
      "/api/incident-episode/ep-1",
      { data: { incidentSeverityId: "sev-1" } },
      { headers: { tenantid: "proj-1" } },
    );

    await updateRecordSeverity("proj-1", "alert-episode", "aep-1", "asev-2");
    expect(putMock).toHaveBeenLastCalledWith(
      "/api/alert-episode/aep-1",
      { data: { alertSeverityId: "asev-2" } },
      { headers: { tenantid: "proj-1" } },
    );

    await updateRecordLabels("proj-1", "incident-episode", "ep-1", ["lbl-1"]);
    expect(putMock).toHaveBeenLastCalledWith(
      "/api/incident-episode/ep-1",
      { data: { labels: [{ _id: "lbl-1" }] } },
      { headers: { tenantid: "proj-1" } },
    );

    await addRecordUserOwner("proj-1", "incident-episode", "ep-1", "user-1");
    expect(postMock).toHaveBeenLastCalledWith(
      "/api/incident-episode-owner-user",
      {
        data: {
          projectId: "proj-1",
          incidentEpisodeId: "ep-1",
          userId: "user-1",
        },
      },
      { headers: { tenantid: "proj-1" } },
    );

    await addRecordTeamOwner("proj-1", "alert-episode", "aep-1", "team-1");
    expect(postMock).toHaveBeenLastCalledWith(
      "/api/alert-episode-owner-team",
      {
        data: {
          projectId: "proj-1",
          alertEpisodeId: "aep-1",
          teamId: "team-1",
        },
      },
      { headers: { tenantid: "proj-1" } },
    );

    await fetchRecordUserOwnerRows("proj-1", "incident-episode", "ep-1");
    expect(postMock).toHaveBeenLastCalledWith(
      "/api/incident-episode-owner-user/get-list?skip=0&limit=100",
      expect.objectContaining({ query: { incidentEpisodeId: "ep-1" } }),
      { headers: { tenantid: "proj-1" } },
    );

    await fetchRecordTeamOwnerRows("proj-1", "alert-episode", "aep-1");
    expect(postMock).toHaveBeenLastCalledWith(
      "/api/alert-episode-owner-team/get-list?skip=0&limit=100",
      expect.objectContaining({ query: { alertEpisodeId: "aep-1" } }),
      { headers: { tenantid: "proj-1" } },
    );

    await updateEpisodeRootCauseAndRemediation(
      "proj-1",
      "incident-episode",
      "ep-1",
      {
        rootCause: "Bad deploy",
      },
    );
    expect(putMock).toHaveBeenLastCalledWith(
      "/api/incident-episode/ep-1",
      { data: { rootCause: "Bad deploy" } },
      { headers: { tenantid: "proj-1" } },
    );
  });

  test("triggers on-call policies using episode execution log columns and event types", async () => {
    await executeOnCallPolicyForRecord("proj-1", {
      kind: "incident-episode",
      recordId: "ep-1",
      onCallDutyPolicyId: "pol-1",
    });
    expect(postMock).toHaveBeenLastCalledWith(
      "/api/on-call-duty-policy-execution-log",
      {
        data: {
          projectId: "proj-1",
          onCallDutyPolicyId: "pol-1",
          triggeredByIncidentEpisodeId: "ep-1",
          userNotificationEventType: "Incident Episode Created",
        },
      },
      { headers: { tenantid: "proj-1" } },
    );

    await executeOnCallPolicyForRecord("proj-1", {
      kind: "alert-episode",
      recordId: "aep-1",
      onCallDutyPolicyId: "pol-2",
      isObserverPage: true,
    });
    expect(postMock).toHaveBeenLastCalledWith(
      "/api/on-call-duty-policy-execution-log",
      {
        data: {
          projectId: "proj-1",
          onCallDutyPolicyId: "pol-2",
          triggeredByAlertEpisodeId: "aep-1",
          userNotificationEventType: "Alert Episode Created",
          isObserverPage: true,
        },
      },
      { headers: { tenantid: "proj-1" } },
    );
  });

  test("fetches episode members and soft-fails on 403/404", async () => {
    postMock.mockResolvedValueOnce({
      data: {
        data: [
          {
            _id: "row-1",
            incidentId: "inc-1",
            incident: {
              _id: "inc-1",
              title: "Checkout 502",
              incidentNumberWithPrefix: "INC-9",
              currentIncidentState: {
                _id: "st-1",
                name: "Created",
                color: { r: 239, g: 68, b: 68 },
              },
              incidentSeverity: {
                _id: "sev-1",
                name: "Critical",
                color: { r: 220, g: 38, b: 38 },
              },
            },
          },
        ],
      },
    });
    const incMembers: Awaited<ReturnType<typeof fetchIncidentEpisodeMembers>> =
      await fetchIncidentEpisodeMembers("proj-1", "ep-1");
    expect(incMembers).toHaveLength(1);
    expect(incMembers[0]!.recordId).toBe("inc-1");
    expect(incMembers[0]!.number).toBe("INC-9");

    postMock.mockRejectedValueOnce({
      isAxiosError: true,
      response: { status: 403 },
    });
    expect(await fetchAlertEpisodeMembers("proj-1", "aep-1")).toEqual([]);
  });

  test("reads and creates incident episode public status page notes", async () => {
    postMock.mockResolvedValueOnce({
      data: {
        data: [
          {
            _id: "pn-1",
            note: "Investigating",
            createdAt: "2026-11-30T10:00:00Z",
            createdByUser: null,
          },
        ],
      },
    });
    const notes: Awaited<ReturnType<typeof fetchIncidentEpisodePublicNotes>> =
      await fetchIncidentEpisodePublicNotes("proj-1", "ep-1");
    expect(notes).toHaveLength(1);

    await createIncidentEpisodePublicNote("proj-1", "ep-1", "Fixed", {
      shouldStatusPageSubscribersBeNotifiedOnNoteCreated: false,
    });
    expect(postMock).toHaveBeenLastCalledWith(
      "/api/incident-episode-public-note",
      {
        data: {
          incidentEpisodeId: "ep-1",
          note: "Fixed",
          projectId: "proj-1",
          shouldStatusPageSubscribersBeNotifiedOnNoteCreated: false,
        },
      },
      { headers: { tenantid: "proj-1" } },
    );
  });
});
