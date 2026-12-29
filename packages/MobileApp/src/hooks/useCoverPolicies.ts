import { useQuery, UseQueryResult } from "@tanstack/react-query";
import {
  fetchCoverPolicies,
  fetchOverrideAddAccess,
  type CoverPolicy,
  type OverrideAddAccess,
} from "../api/onCallOverrides";

/*
 * - not-asked: nothing to ask (the person may arrange cover for every
 *   policy, or may arrange none);
 * - checking: the server has not answered yet;
 * - offered: whether they may cover the shift on its own schedule, and the
 *   policies they may cover, of the ones asked about - neither, and the
 *   sheet stays locked for someone whose permission covers only some;
 * - unavailable: the server is older than the question, or could not
 *   answer - the sheet works as it did before it was asked.
 */
export type CoverPoliciesState =
  | { status: "not-asked" }
  | { status: "checking" }
  | { status: "offered"; policies: CoverPolicy[]; isOnSchedule: boolean }
  | { status: "unavailable" };

const sameId: (a: string, b: string) => boolean = (
  a: string,
  b: string,
): boolean => {
  return a.trim().toLowerCase() === b.trim().toLowerCase();
};

// The policies, each once, in the order first named.
function distinct(policies: CoverPolicy[]): CoverPolicy[] {
  const seen: CoverPolicy[] = [];

  policies.forEach((policy: CoverPolicy) => {
    if (
      policy.policyId &&
      !seen.some((kept: CoverPolicy): boolean => {
        return sameId(kept.policyId, policy.policyId);
      })
    ) {
      seen.push(policy);
    }
  });

  return seen;
}

/**
 * Where the cover sheet may arrange cover, as the server says it
 * (api/onCallOverrides, fetchOverrideAddAccess): on `shiftScheduleId`, the
 * schedule of the shift "Get cover" was tapped on - asked for everybody, as
 * only a server that answers it can keep cover to one schedule - and on
 * which of `shiftPolicies`, the policies that page through it. Opened from
 * "Cover for me" or "I'll take over", on which of the project's policies the
 * person can see. Asked only while `enabled`.
 */
export function useCoverPolicies(data: {
  projectId: string | null;
  enabled: boolean;
  shiftPolicies?: CoverPolicy[] | undefined;
  shiftScheduleId?: string | null | undefined;
}): CoverPoliciesState {
  const shiftPolicyIds: string = (data.shiftPolicies ?? [])
    .map((policy: CoverPolicy): string => {
      return policy.policyId;
    })
    .join(",");

  const query: UseQueryResult<CoverPoliciesState, Error> = useQuery({
    queryKey: [
      "oncall",
      "cover-policies",
      data.projectId ?? "none",
      data.shiftPolicies ? `shift:${shiftPolicyIds}` : "project",
      data.shiftScheduleId ?? "none",
    ],
    enabled: data.enabled && Boolean(data.projectId),
    queryFn: async (): Promise<CoverPoliciesState> => {
      const projectId: string = data.projectId as string;
      const candidates: CoverPolicy[] = distinct(
        data.shiftPolicies ?? (await fetchCoverPolicies(projectId)),
      );

      const scheduleId: string = data.shiftScheduleId ?? "";

      if (candidates.length === 0 && !scheduleId) {
        return { status: "offered", policies: [], isOnSchedule: false };
      }

      const access: OverrideAddAccess | null = await fetchOverrideAddAccess(
        projectId,
        {
          onCallDutyPolicyIds: candidates.map((policy: CoverPolicy): string => {
            return policy.policyId;
          }),
          onCallDutyPolicyScheduleIds: scheduleId ? [scheduleId] : [],
        },
      );

      if (!access) {
        return { status: "unavailable" };
      }

      return {
        status: "offered",
        policies: candidates.filter((policy: CoverPolicy): boolean => {
          return access.onCallDutyPolicyIds.some((id: string): boolean => {
            return sameId(id, policy.policyId);
          });
        }),
        isOnSchedule: (access.onCallDutyPolicyScheduleIds ?? []).some(
          (id: string): boolean => {
            return sameId(id, scheduleId);
          },
        ),
      };
    },
  });

  if (!data.enabled || !data.projectId) {
    return { status: "not-asked" };
  }

  if (query.isError) {
    return { status: "unavailable" };
  }

  return query.data ?? { status: "checking" };
}
