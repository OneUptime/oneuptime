import React from "react";
import { cleanup, renderHook, waitFor } from "@testing-library/react-native";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest as jestGlobal,
  test,
} from "@jest/globals";
import { useCoverPolicies, type CoverPoliciesState } from "./useCoverPolicies";
import * as overridesApi from "../api/onCallOverrides";
import type { CoverPolicy, OverrideAddAccess } from "../api/onCallOverrides";

/*
 * For someone whose permission to add user overrides covers only some
 * policies, the cover sheet offers the policies the server says they may
 * cover. The hook asks about the shift's policies when "Get cover" opened
 * the sheet, and about the project's otherwise; it never offers a policy
 * the answer does not name, and a server too old to answer (404) leaves the
 * sheet locked, as before.
 *
 * Opened from a schedule, it asks about that schedule as well (#16273): an
 * override for one is sent only to a server that says it may be added
 * there, as an older one would save it for every schedule.
 */

jest.mock("../api/onCallOverrides", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../api/onCallOverrides",
  ) as Record<string, unknown>;

  return {
    ...actual,
    fetchCoverPolicies: jest.fn(),
    fetchOverrideAddAccess: jest.fn(),
  };
});

const PAYMENTS: CoverPolicy = {
  policyId: "policy-payments",
  policyName: "Payments",
};
const CHECKOUT: CoverPolicy = {
  policyId: "policy-checkout",
  policyName: "Checkout",
};
const PLATFORM: CoverPolicy = {
  policyId: "policy-platform",
  policyName: "Platform",
};

function listSpy(): jest.Mock {
  return overridesApi.fetchCoverPolicies as unknown as jest.Mock;
}

function accessSpy(): jest.Mock {
  return overridesApi.fetchOverrideAddAccess as unknown as jest.Mock;
}

async function renderCoverPolicies(data: {
  projectId: string | null;
  enabled: boolean;
  shiftPolicies?: CoverPolicy[];
  shiftScheduleId?: string;
}): Promise<{ result: { current: CoverPoliciesState } }> {
  const client: QueryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: 0 } },
  });

  return await renderHook(
    () => {
      return useCoverPolicies(data);
    },
    {
      wrapper: ({ children }: { children: React.ReactNode }) => {
        return (
          <QueryClientProvider client={client}>{children}</QueryClientProvider>
        );
      },
    },
  );
}

// The policies and schedules they may cover; null schedules from a server older than those.
function answering(
  mayCover: string[],
  mayCoverSchedules: string[] | null = [],
): void {
  accessSpy().mockImplementation(
    async (
      _projectId: string,
      asked: {
        onCallDutyPolicyIds: string[];
        onCallDutyPolicyScheduleIds: string[];
      },
    ): Promise<OverrideAddAccess | null> => {
      return {
        global: false,
        onCallDutyPolicyIds: asked.onCallDutyPolicyIds.filter(
          (id: string): boolean => {
            return mayCover.includes(id);
          },
        ),
        onCallDutyPolicyScheduleIds: mayCoverSchedules
          ? asked.onCallDutyPolicyScheduleIds.filter((id: string): boolean => {
              return mayCoverSchedules.includes(id);
            })
          : null,
      };
    },
  );
}

beforeEach(() => {
  listSpy().mockReset();
  accessSpy().mockReset();
  listSpy().mockResolvedValue([PAYMENTS, CHECKOUT, PLATFORM] as never);
});

afterEach(() => {
  cleanup();
  jestGlobal.restoreAllMocks();
});

describe("useCoverPolicies", () => {
  test("asks nothing while it is not enabled", async () => {
    const { result } = await renderCoverPolicies({
      projectId: "project-1",
      enabled: false,
    });

    expect(result.current).toEqual({ status: "not-asked" });
    expect(listSpy()).not.toHaveBeenCalled();
    expect(accessSpy()).not.toHaveBeenCalled();
  });

  test("checks, then offers the project's policies the server lets them cover, in the project's order", async () => {
    let answer: (access: OverrideAddAccess) => void = (): void => {};

    // Held until the hook has been seen checking.
    accessSpy().mockImplementation((): Promise<OverrideAddAccess | null> => {
      return new Promise<OverrideAddAccess | null>(
        (resolve: (access: OverrideAddAccess | null) => void) => {
          answer = resolve;
        },
      );
    });

    const { result } = await renderCoverPolicies({
      projectId: "project-1",
      enabled: true,
    });

    expect(result.current).toEqual({ status: "checking" });

    await waitFor(() => {
      expect(accessSpy()).toHaveBeenCalled();
    });

    answer({
      global: false,
      onCallDutyPolicyIds: [PLATFORM.policyId, PAYMENTS.policyId],
      onCallDutyPolicyScheduleIds: [],
    });

    await waitFor(() => {
      expect(result.current).toEqual({
        status: "offered",
        policies: [PAYMENTS, PLATFORM],
        isOnSchedule: false,
      });
    });

    expect(listSpy()).toHaveBeenCalledWith("project-1");
    expect(accessSpy()).toHaveBeenCalledWith("project-1", {
      onCallDutyPolicyIds: [
        PAYMENTS.policyId,
        CHECKOUT.policyId,
        PLATFORM.policyId,
      ],
      onCallDutyPolicyScheduleIds: [],
    });
  });

  test("from Get cover, asks about the shift's own policies, each once, and lists none of the project's", async () => {
    answering([CHECKOUT.policyId]);

    const { result } = await renderCoverPolicies({
      projectId: "project-2",
      enabled: true,
      shiftPolicies: [PAYMENTS, CHECKOUT, PAYMENTS],
    });

    await waitFor(() => {
      expect(result.current).toEqual({
        status: "offered",
        policies: [CHECKOUT],
        isOnSchedule: false,
      });
    });

    expect(listSpy()).not.toHaveBeenCalled();
    expect(accessSpy()).toHaveBeenCalledWith("project-2", {
      onCallDutyPolicyIds: [PAYMENTS.policyId, CHECKOUT.policyId],
      onCallDutyPolicyScheduleIds: [],
    });
  });

  test("asks about the shift's schedule too, and says whether it may be covered alone", async () => {
    answering([CHECKOUT.policyId], ["schedule-secondary"]);

    const { result } = await renderCoverPolicies({
      projectId: "project-2",
      enabled: true,
      shiftPolicies: [PAYMENTS, CHECKOUT],
      shiftScheduleId: "schedule-secondary",
    });

    await waitFor(() => {
      expect(result.current).toEqual({
        status: "offered",
        policies: [CHECKOUT],
        isOnSchedule: true,
      });
    });

    expect(accessSpy()).toHaveBeenCalledWith("project-2", {
      onCallDutyPolicyIds: [PAYMENTS.policyId, CHECKOUT.policyId],
      onCallDutyPolicyScheduleIds: ["schedule-secondary"],
    });
  });

  test("a schedule no policy pages through yet can still be covered alone", async () => {
    answering([], ["schedule-secondary"]);

    const { result } = await renderCoverPolicies({
      projectId: "project-2",
      enabled: true,
      shiftPolicies: [],
      shiftScheduleId: "schedule-secondary",
    });

    await waitFor(() => {
      expect(result.current).toEqual({
        status: "offered",
        policies: [],
        isOnSchedule: true,
      });
    });

    expect(listSpy()).not.toHaveBeenCalled();
  });

  test("not when the answer leaves the schedule out, nor when the server knows of no such override", async () => {
    answering([PAYMENTS.policyId], []);

    const refused: { result: { current: CoverPoliciesState } } =
      await renderCoverPolicies({
        projectId: "project-2",
        enabled: true,
        shiftPolicies: [PAYMENTS],
        shiftScheduleId: "schedule-secondary",
      });

    await waitFor(() => {
      expect(refused.result.current).toEqual({
        status: "offered",
        policies: [PAYMENTS],
        isOnSchedule: false,
      });
    });

    answering([PAYMENTS.policyId], null);

    const older: { result: { current: CoverPoliciesState } } =
      await renderCoverPolicies({
        projectId: "project-2",
        enabled: true,
        shiftPolicies: [PAYMENTS],
        shiftScheduleId: "schedule-secondary",
      });

    await waitFor(() => {
      expect(older.result.current).toEqual({
        status: "offered",
        policies: [PAYMENTS],
        isOnSchedule: false,
      });
    });
  });

  test("a shift no policy pages through offers nothing, and asks the server nothing", async () => {
    const { result } = await renderCoverPolicies({
      projectId: "project-2",
      enabled: true,
      shiftPolicies: [],
    });

    await waitFor(() => {
      expect(result.current).toEqual({
        status: "offered",
        policies: [],
        isOnSchedule: false,
      });
    });

    expect(accessSpy()).not.toHaveBeenCalled();
  });

  test("an answer that names no policy offers none", async () => {
    answering([]);

    const { result } = await renderCoverPolicies({
      projectId: "project-1",
      enabled: true,
    });

    await waitFor(() => {
      expect(result.current).toEqual({
        status: "offered",
        policies: [],
        isOnSchedule: false,
      });
    });
  });

  test("a server older than the question (404) is unavailable: the sheet keeps its lock", async () => {
    accessSpy().mockResolvedValue(null as never);

    const { result } = await renderCoverPolicies({
      projectId: "project-1",
      enabled: true,
    });

    await waitFor(() => {
      expect(result.current).toEqual({ status: "unavailable" });
    });
  });

  test("a failed answer is unavailable too: nothing is offered on a guess", async () => {
    accessSpy().mockRejectedValue(new Error("Network Error") as never);

    const { result } = await renderCoverPolicies({
      projectId: "project-1",
      enabled: true,
    });

    await waitFor(() => {
      expect(result.current).toEqual({ status: "unavailable" });
    });
  });

  test("no project: nothing to ask", async () => {
    const { result } = await renderCoverPolicies({
      projectId: null,
      enabled: true,
    });

    expect(result.current).toEqual({ status: "not-asked" });
    expect(listSpy()).not.toHaveBeenCalled();
  });
});
