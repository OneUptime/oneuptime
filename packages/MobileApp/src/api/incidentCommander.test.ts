import { beforeEach, describe, expect, test } from "@jest/globals";
import apiClient from "./client";
import {
  createIncident,
  DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS,
  fetchIncidentVideoCalls,
  fetchProjectDeclareIncidentSettings,
  fetchProjectOnCallPolicies,
  INCIDENT_DECLARED_BY_HAND_KEY,
  isForbiddenError,
} from "./incidentCommander";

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

function postSpy(): jest.SpyInstance {
  return apiClient.post as unknown as jest.SpyInstance;
}

function makeAxiosError(status: number): Error {
  const err: Error & {
    isAxiosError: boolean;
    response: { status: number };
  } = Object.assign(new Error(`Request failed with status code ${status}`), {
    isAxiosError: true,
    response: { status },
  });
  return err;
}

describe("incidentCommander API", () => {
  beforeEach(() => {
    jest.clearAllMocks();
  });

  describe("createIncident", () => {
    test("sends miscDataProps.declaredByHand=true with trimmed fields, monitors, and policies", async () => {
      postSpy().mockResolvedValue({
        data: { _id: "inc-42", title: "API outage" },
      } as never);

      const created: { _id: string; title?: string } = await createIncident(
        "proj-1",
        {
          title: "  API outage  ",
          description: "  503 errors on /checkout  ",
          incidentSeverityId: "sev-1",
          monitorIds: ["mon-1", "mon-2"],
          onCallDutyPolicyIds: ["pol-1"],
        },
      );

      expect(created).toEqual({ _id: "inc-42", title: "API outage" });
      expect(postSpy()).toHaveBeenCalledWith(
        "/api/incident",
        {
          data: {
            projectId: "proj-1",
            title: "API outage",
            description: "503 errors on /checkout",
            incidentSeverityId: "sev-1",
            monitors: [{ _id: "mon-1" }, { _id: "mon-2" }],
            onCallDutyPolicies: [{ _id: "pol-1" }],
          },
          miscDataProps: {
            [INCIDENT_DECLARED_BY_HAND_KEY]: true,
          },
        },
        {
          headers: { tenantid: "proj-1" },
        },
      );
    });

    test("omits empty monitor and policy lists while still marking the incident declared by hand", async () => {
      postSpy().mockResolvedValue({
        data: { data: { _id: "inc-43", title: "Cache lag" } },
      } as never);

      const created: { _id: string; title?: string } = await createIncident(
        "proj-1",
        {
          title: "Cache lag",
          description: "",
          incidentSeverityId: "sev-2",
          monitorIds: [],
          onCallDutyPolicyIds: [],
        },
      );

      expect(created).toEqual({ _id: "inc-43", title: "Cache lag" });
      expect(postSpy()).toHaveBeenCalledWith(
        "/api/incident",
        {
          data: {
            projectId: "proj-1",
            title: "Cache lag",
            description: "",
            incidentSeverityId: "sev-2",
          },
          miscDataProps: {
            declaredByHand: true,
          },
        },
        {
          headers: { tenantid: "proj-1" },
        },
      );
    });
  });

  describe("fetchProjectDeclareIncidentSettings", () => {
    test("reads both declare-by-hand settings in a single get-item request", async () => {
      postSpy().mockResolvedValue({
        data: {
          _id: "proj-1",
          requireOnCallPolicyWhenDeclaringIncident: true,
          startIncidentsDeclaredByHandAcknowledged: true,
        },
      } as never);

      const settings: {
        isOnCallPolicyRequired: boolean;
        isDeclaredByHandAcknowledged: boolean;
      } = await fetchProjectDeclareIncidentSettings("proj-1");

      expect(settings).toEqual({
        isOnCallPolicyRequired: true,
        isDeclaredByHandAcknowledged: true,
      });
      expect(postSpy()).toHaveBeenCalledTimes(1);
      expect(postSpy()).toHaveBeenCalledWith(
        "/api/project/proj-1/get-item",
        {
          select: {
            _id: true,
            requireOnCallPolicyWhenDeclaringIncident: true,
            startIncidentsDeclaredByHandAcknowledged: true,
          },
        },
        {
          headers: { tenantid: "proj-1" },
        },
      );
    });

    test("unwraps nested data envelopes and defaults missing flags to false", async () => {
      postSpy().mockResolvedValue({
        data: {
          data: {
            _id: "proj-1",
            requireOnCallPolicyWhenDeclaringIncident: false,
          },
        },
      } as never);

      await expect(
        fetchProjectDeclareIncidentSettings("proj-1"),
      ).resolves.toEqual({
        isOnCallPolicyRequired: false,
        isDeclaredByHandAcknowledged: false,
      });
    });

    test("falls back to reading startIncidentsDeclaredByHandAcknowledged alone on older servers (HTTP 400)", async () => {
      postSpy()
        .mockRejectedValueOnce(makeAxiosError(400) as never)
        .mockResolvedValueOnce({
          data: {
            _id: "proj-1",
            startIncidentsDeclaredByHandAcknowledged: true,
          },
        } as never);

      const settings: {
        isOnCallPolicyRequired: boolean;
        isDeclaredByHandAcknowledged: boolean;
      } = await fetchProjectDeclareIncidentSettings("proj-1");

      expect(settings).toEqual({
        isOnCallPolicyRequired: false,
        isDeclaredByHandAcknowledged: true,
      });
      expect(postSpy()).toHaveBeenCalledTimes(2);
      expect(postSpy().mock.calls[1]![1]).toEqual({
        select: {
          _id: true,
          startIncidentsDeclaredByHandAcknowledged: true,
        },
      });
    });

    test("fails open to both false when an even older server rejects both columns", async () => {
      postSpy()
        .mockRejectedValueOnce(makeAxiosError(400) as never)
        .mockRejectedValueOnce(makeAxiosError(400) as never);

      await expect(
        fetchProjectDeclareIncidentSettings("proj-1"),
      ).resolves.toEqual(DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS);
      expect(postSpy()).toHaveBeenCalledTimes(2);
    });

    test("fails open without retrying on non-400 errors (network, 500, 404)", async () => {
      postSpy().mockRejectedValueOnce(new Error("Network Error") as never);

      await expect(
        fetchProjectDeclareIncidentSettings("proj-1"),
      ).resolves.toEqual(DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS);
      expect(postSpy()).toHaveBeenCalledTimes(1);
    });
  });

  describe("fetchProjectOnCallPolicies", () => {
    test("queries only unarchived policies for the project", async () => {
      postSpy().mockResolvedValue({
        data: {
          data: [{ _id: "pol-1", name: "Primary" }],
        },
      } as never);

      const policies: Array<{ _id: string; name: string }> =
        await fetchProjectOnCallPolicies("proj-1");

      expect(policies).toEqual([{ _id: "pol-1", name: "Primary" }]);
      expect(postSpy()).toHaveBeenCalledWith(
        "/api/on-call-duty-policy/get-list?skip=0&limit=100",
        {
          query: { isArchived: false },
          select: {
            _id: true,
            name: true,
            description: true,
          },
          sort: { name: "ASC" },
        },
        {
          headers: { tenantid: "proj-1" },
        },
      );
    });
  });

  describe("isForbiddenError", () => {
    test("matches only Axios 403 responses", () => {
      expect(isForbiddenError(makeAxiosError(403))).toBe(true);
      expect(isForbiddenError(makeAxiosError(400))).toBe(false);
      expect(isForbiddenError(makeAxiosError(401))).toBe(false);
      expect(isForbiddenError(makeAxiosError(500))).toBe(false);
      expect(isForbiddenError(new Error("Forbidden"))).toBe(false);
      expect(isForbiddenError(null)).toBe(false);
    });
  });

  describe("fetchIncidentVideoCalls", () => {
    test("drops non-http(s) and whitespace-bearing joinUrls before returning video calls", async () => {
      postSpy().mockResolvedValue({
        data: {
          data: [
            { _id: "ok-https", joinUrl: "https://meet.example.com/abc" },
            { _id: "ok-http", joinUrl: "http://meet.internal/room" },
            { _id: "bad-tel", joinUrl: "tel:+15551234567" },
            { _id: "bad-intent", joinUrl: "intent://evil/#Intent;end" },
            { _id: "bad-js", joinUrl: "javascript:alert(1)" },
            { _id: "bad-space", joinUrl: "https://meet.example.com/a b" },
          ],
        },
      } as never);

      const calls: Array<{ _id: string; joinUrl: string }> =
        await fetchIncidentVideoCalls("proj-1", "inc-1");
      expect(
        calls.map((c: { _id: string }): string => {
          return c._id;
        }),
      ).toEqual(["ok-https", "ok-http"]);
    });
  });
});
