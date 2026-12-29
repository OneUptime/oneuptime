import type { AxiosResponse } from "axios";
import apiClient from "./client";
import { isRefusedSelect } from "./refusedSelect";
import { toPlainText } from "../utils/text";
import type { OnCallOverrideItem, OnCallUserRef } from "./types";

/*
 * Overrides are the only WRITE the on-call feature makes, and the only reason
 * the app can answer "I cannot take this page" with something other than a
 * phone call to a colleague.
 *
 * The server enforces the rules that matter (start strictly before end, and
 * the two users must differ); this module does not re-implement them, it just
 * makes sure the request it sends is the shape the server validates.
 */

interface CreateOnCallOverrideInput {
  projectId: string;

  /* Whose pages are being redirected - the person going off-grid. */
  overrideUserId: string;

  /* Who receives them instead, or null to skip to the next person in rotation. */
  routeAlertsToUserId: string | null;

  startsAt: Date;
  endsAt: Date;

  /*
   * One of the two, or - for a project-wide override, which is what "Cover
   * for me" creates - neither: covering someone on one policy and leaving
   * them paged by the rest is not what it means to the person asking for it.
   * The server takes a permission to add overrides over the whole project
   * for one; someone whose permission covers only some policies gets one
   * override on each policy they may cover instead (fetchOverrideAddAccess).
   * "Get cover" on a shift is for that shift's schedule (#16273).
   */
  onCallDutyPolicyId?: string;
  onCallDutyPolicyScheduleId?: string;
}

/*
 * Where the signed-in person may add a user override in a project: whether
 * a global one, and on which of the policies and schedules asked about. The
 * server's own answer (POST /api/on-call-duty-policy-user-override/
 * add-access), from running a create's checks on each - only the server can
 * tell what a permission limited to labels or to owned records reaches.
 */
export interface OverrideAddAccess {
  global: boolean;
  onCallDutyPolicyIds: string[];
  /*
   * Null from a server older than overrides for one schedule, which answers
   * nothing about them - and which would save one sent to it as a global
   * override. It is never sent one.
   */
  onCallDutyPolicyScheduleIds: string[] | null;
}

// An on-call policy cover can be arranged on, as the person sees it named.
export interface CoverPolicy {
  policyId: string;
  policyName: string;
}

// The ids a list in the answer holds, or null when it holds no such list.
function toIds(list: unknown): string[] | null {
  return Array.isArray(list)
    ? list.filter((id: unknown): id is string => {
        return typeof id === "string" && id.trim().length > 0;
      })
    : null;
}

// The answer, read so that nothing it does not plainly say grants anything.
export function toOverrideAddAccess(raw: unknown): OverrideAddAccess {
  const record: Record<string, unknown> =
    raw && typeof raw === "object" && !Array.isArray(raw)
      ? (raw as Record<string, unknown>)
      : {};

  return {
    global: record["global"] === true,
    onCallDutyPolicyIds: toIds(record["onCallDutyPolicyIds"]) ?? [],
    onCallDutyPolicyScheduleIds: toIds(record["onCallDutyPolicyScheduleIds"]),
  };
}

/**
 * Where the person may add an override in `projectId`, about the policies
 * and schedules in `asked` - or null from a server older than the question,
 * which answers 404: the sheet keeps its lock there, as before.
 */
export async function fetchOverrideAddAccess(
  projectId: string,
  asked: {
    onCallDutyPolicyIds: string[];
    onCallDutyPolicyScheduleIds: string[];
  },
): Promise<OverrideAddAccess | null> {
  try {
    const response: AxiosResponse = await apiClient.post(
      "/api/on-call-duty-policy-user-override/add-access",
      asked,
      {
        headers: { tenantid: projectId },
      },
    );

    return toOverrideAddAccess(response.data);
  } catch (err: unknown) {
    if (
      err &&
      typeof err === "object" &&
      (err as { isAxiosError?: unknown }).isAxiosError === true &&
      (err as { response?: { status?: unknown } }).response?.status === 404
    ) {
      return null;
    }

    throw err;
  }
}

/*
 * The project's on-call policies the person can see, by name: what cover
 * arranged from "Cover for me" or "I'll take over" may be added on, before
 * the server says which they may cover. At most as many as the server
 * answers about at once.
 */
export async function fetchCoverPolicies(
  projectId: string,
): Promise<CoverPolicy[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/on-call-duty-policy/get-list?skip=0&limit=100",
    {
      query: {},
      select: { _id: true, name: true },
      sort: { name: "ASC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );

  const rows: Array<unknown> = Array.isArray(response.data?.data)
    ? response.data.data
    : [];

  const policies: CoverPolicy[] = [];

  rows.forEach((row: unknown) => {
    if (!row || typeof row !== "object") {
      return;
    }

    const record: Record<string, unknown> = row as Record<string, unknown>;
    const policyId: string = toPlainText(record["_id"]);

    if (policyId) {
      policies.push({
        policyId,
        policyName: toPlainText(record["name"]) || policyId,
      });
    }
  });

  return policies;
}

/*
 * The policy or the schedule an override is for, as `idKey` and `relationKey`
 * hold it: its id whether or not the person may read its name - an edit and
 * a conflict are of one scope - and its name when they may.
 */
function toScopeRef(
  item: Record<string, unknown>,
  idKey: string,
  relationKey: string,
): { id: string | null; named: { _id?: string; name?: string } | null } {
  const relation: unknown = item[relationKey];
  const record: Record<string, unknown> =
    relation && typeof relation === "object"
      ? (relation as Record<string, unknown>)
      : {};
  const relationId: string = toPlainText(record["_id"]);
  const name: string = toPlainText(record["name"]);

  return {
    id: toPlainText(item[idKey]) || relationId || null,
    named: name ? { _id: relationId || undefined, name: name } : null,
  };
}

function toUserRef(raw: unknown): OnCallUserRef | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }

  const user: Record<string, unknown> = raw as Record<string, unknown>;
  const id: string = toPlainText(user["_id"]);

  if (!id) {
    return null;
  }

  return {
    _id: id,
    name: toPlainText(user["name"]) || undefined,
    email: toPlainText(user["email"]) || undefined,
  };
}

export function toOnCallOverrideItem(
  raw: unknown,
  project: { projectId: string; projectName: string },
): OnCallOverrideItem | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }

  const item: Record<string, unknown> = raw as Record<string, unknown>;
  const id: string = toPlainText(item["_id"]);

  if (!id) {
    return null;
  }

  const policy: ReturnType<typeof toScopeRef> = toScopeRef(
    item,
    "onCallDutyPolicyId",
    "onCallDutyPolicy",
  );
  const schedule: ReturnType<typeof toScopeRef> = toScopeRef(
    item,
    "onCallDutyPolicyScheduleId",
    "onCallDutyPolicySchedule",
  );

  return {
    _id: id,
    projectId: project.projectId,
    projectName: project.projectName,
    overrideUser: toUserRef(item["overrideUser"]),
    routeAlertsToUser: toUserRef(item["routeAlertsToUser"]),
    onCallDutyPolicy: policy.named,
    onCallDutyPolicyId: policy.id,
    onCallDutyPolicySchedule: schedule.named,
    onCallDutyPolicyScheduleId: schedule.id,
    startsAt: toPlainText(item["startsAt"]) || null,
    endsAt: toPlainText(item["endsAt"]) || null,
    createdAt: toPlainText(item["createdAt"]),
  };
}

/*
 * The columns an override is read with, for its card, its edit and its
 * conflicts: as a server older than overrides for one schedule has them, and
 * with the schedule.
 */
const OVERRIDE_SELECT_WITHOUT_SCHEDULE: Record<string, unknown> = {
  _id: true,
  createdAt: true,
  startsAt: true,
  endsAt: true,
  onCallDutyPolicyId: true,
  overrideUser: { _id: true, name: true, email: true },
  routeAlertsToUser: { _id: true, name: true, email: true },
  onCallDutyPolicy: { _id: true, name: true },
};

const OVERRIDE_SELECT: Record<string, unknown> = {
  ...OVERRIDE_SELECT_WITHOUT_SCHEDULE,
  onCallDutyPolicyScheduleId: true,
  onCallDutyPolicySchedule: { _id: true, name: true },
};

/*
 * The project's overrides `query` names, each with the schedule it is for -
 * or without it, from a server that refuses to be asked: none of its
 * overrides is for a schedule.
 */
async function readOverrides(
  project: { projectId: string; projectName: string },
  data: {
    query: Record<string, unknown>;
    sort: Record<string, unknown>;
    limit: number;
  },
): Promise<OnCallOverrideItem[]> {
  const post: (select: Record<string, unknown>) => Promise<AxiosResponse> = (
    select: Record<string, unknown>,
  ): Promise<AxiosResponse> => {
    return apiClient.post(
      `/api/on-call-duty-policy-user-override/get-list?skip=0&limit=${data.limit}`,
      { query: data.query, select: select, sort: data.sort },
      { headers: { tenantid: project.projectId } },
    );
  };

  const response: AxiosResponse = await post(OVERRIDE_SELECT).catch(
    (err: unknown): Promise<AxiosResponse> => {
      if (!isRefusedSelect(err)) {
        throw err;
      }

      return post(OVERRIDE_SELECT_WITHOUT_SCHEDULE);
    },
  );

  const rows: Array<unknown> = Array.isArray(response.data?.data)
    ? response.data.data
    : [];

  const overrides: OnCallOverrideItem[] = [];

  rows.forEach((row: unknown) => {
    const override: OnCallOverrideItem | null = toOnCallOverrideItem(
      row,
      project,
    );

    if (override) {
      overrides.push(override);
    }
  });

  return overrides;
}

export async function fetchOnCallOverrides(
  project: { projectId: string; projectName: string },
  options: { limit?: number } = {},
): Promise<OnCallOverrideItem[]> {
  return readOverrides(project, {
    query: {},
    sort: { startsAt: "DESC" },
    limit: options.limit ?? 50,
  });
}

export async function createOnCallOverride(
  input: CreateOnCallOverrideInput,
): Promise<void> {
  await apiClient.post(
    "/api/on-call-duty-policy-user-override",
    {
      data: {
        projectId: input.projectId,
        overrideUserId: input.overrideUserId,
        routeAlertsToUserId: input.routeAlertsToUserId,
        startsAt: input.startsAt.toISOString(),
        endsAt: input.endsAt.toISOString(),
        ...(input.onCallDutyPolicyId
          ? { onCallDutyPolicyId: input.onCallDutyPolicyId }
          : {}),
        ...(input.onCallDutyPolicyScheduleId
          ? { onCallDutyPolicyScheduleId: input.onCallDutyPolicyScheduleId }
          : {}),
      },
    },
    {
      headers: { tenantid: input.projectId },
    },
  );
}

export async function deleteOnCallOverride(
  projectId: string,
  overrideId: string,
): Promise<void> {
  await apiClient.delete(
    `/api/on-call-duty-policy-user-override/${overrideId}`,
    {
      headers: { tenantid: projectId },
    },
  );
}

/*
 * What an edit of an override sends (#7897): who covers - somebody, or
 * nobody (null), for the rotation to cover - and either time. Left out,
 * each stays as it is saved. Who is away and what it applies to never
 * change, so they are never sent.
 */
export interface OnCallOverrideChange {
  routeAlertsToUserId?: string | null | undefined;
  startsAt?: Date | undefined;
  endsAt?: Date | undefined;
}

// The edit as the server's PUT takes it: only what it changes.
export function toOverrideUpdateData(
  change: OnCallOverrideChange,
): Record<string, unknown> {
  const data: Record<string, unknown> = {};

  if (change.routeAlertsToUserId !== undefined) {
    data["routeAlertsToUserId"] = change.routeAlertsToUserId;
  }

  if (change.startsAt) {
    data["startsAt"] = change.startsAt.toISOString();
  }

  if (change.endsAt) {
    data["endsAt"] = change.endsAt.toISOString();
  }

  return data;
}

/*
 * Edits an override, held to the same rules as on the dashboard
 * (oncall/overrideEdit): the server checks every one of them again, and
 * says why when it refuses.
 */
export async function updateOnCallOverride(
  projectId: string,
  overrideId: string,
  change: OnCallOverrideChange,
): Promise<void> {
  await apiClient.put(
    `/api/on-call-duty-policy-user-override/${overrideId}`,
    { data: toOverrideUpdateData(change) },
    {
      headers: { tenantid: projectId },
    },
  );
}

function isNotFound(err: unknown): boolean {
  return Boolean(
    err &&
      typeof err === "object" &&
      (err as { isAxiosError?: unknown }).isAxiosError === true &&
      (err as { response?: { status?: unknown } }).response?.status === 404,
  );
}

/*
 * End Now: the override under way ends at the server's own now
 * (POST .../:id/end-now), so a phone whose clock is a minute out still
 * ends it. A server older than End Now answers 404; it is sent the end the
 * phone works out instead (`fallbackEndsAt`, oncall/overrideEdit.getEndNow),
 * as an edit of its end.
 */
export async function endOnCallOverrideNow(
  projectId: string,
  overrideId: string,
  fallbackEndsAt: Date | null,
): Promise<void> {
  try {
    await apiClient.post(
      `/api/on-call-duty-policy-user-override/${overrideId}/end-now`,
      {},
      {
        headers: { tenantid: projectId },
      },
    );
  } catch (err: unknown) {
    if (!isNotFound(err) || !fallbackEndsAt) {
      throw err;
    }

    await updateOnCallOverride(projectId, overrideId, {
      endsAt: fallbackEndsAt,
    });
  }
}

/*
 * The overrides of `overrideUserId` in the project that share a moment with
 * [startsAt, endsAt), in every scope - to name the one the server refused
 * an add or an edit for (oncall/overrideEdit.pickConflict). Back to back is
 * no overlap.
 */
export async function fetchOverlappingOverrides(
  project: { projectId: string; projectName: string },
  data: { overrideUserId: string; startsAt: Date; endsAt: Date },
): Promise<OnCallOverrideItem[]> {
  return readOverrides(project, {
    query: {
      overrideUserId: data.overrideUserId,
      startsAt: { _type: "LessThan", value: data.endsAt.toISOString() },
      endsAt: { _type: "GreaterThan", value: data.startsAt.toISOString() },
    },
    sort: { startsAt: "ASC" },
    limit: 50,
  });
}
