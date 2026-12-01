import type { AxiosError, AxiosResponse } from "axios";
import apiClient from "./client";
import { isRefusedSelect } from "./refusedSelect";
import { toPlainText } from "../utils/text";
import type { ColorField, NoteItem } from "./types";

/*
 * Incident Commander APIs — everything an on-call responder needs to manage
 * an incident or alert end-to-end from a phone without switching to a laptop:
 *   - Declaring an incident (title, description, severity, monitors, policies)
 *   - Changing severity on an incident or alert
 *   - Adding and removing user owners on an incident or alert
 *   - Manually paging an on-call duty policy from an incident or alert
 *   - Reading and posting Public Status Page updates + reach preview
 */

export interface SeverityOption {
  _id: string;
  name: string;
  color: ColorField | string | null;
  order?: number;
}

export interface OnCallDutyPolicySummary {
  _id: string;
  name: string;
  description?: string;
}

export interface RecordUserOwnerRow {
  ownerRowId: string;
  userId: string;
  name: string;
  email?: string;
}

export type PublicNoteReachReason =
  | "NoMonitors"
  | "HiddenFromStatusPages"
  | "NotPublishedYet"
  | "NoStatusPages"
  | "NotificationsOff";

export interface PublicNoteReachResult {
  nothingSentReason: PublicNoteReachReason | null;
  statusPageCount?: number;
  subscriberCount?: number;
}

export const INCIDENT_DECLARED_BY_HAND_KEY: string = "declaredByHand";

export interface ProjectDeclareIncidentSettings {
  isOnCallPolicyRequired: boolean;
  isDeclaredByHandAcknowledged: boolean;
}

export const DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS: ProjectDeclareIncidentSettings =
  {
    isOnCallPolicyRequired: false,
    isDeclaredByHandAcknowledged: false,
  };

export function isForbiddenError(err: unknown): boolean {
  return (
    Boolean(err) &&
    typeof err === "object" &&
    (err as AxiosError).isAxiosError === true &&
    (err as AxiosError).response?.status === 403
  );
}

function readEntityObject(raw: unknown): Record<string, unknown> {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return {};
  }

  const obj: Record<string, unknown> = raw as Record<string, unknown>;
  const nested: unknown = obj["data"];

  if (nested && typeof nested === "object" && !Array.isArray(nested)) {
    return nested as Record<string, unknown>;
  }

  return obj;
}

/*
 * Reads the project's declare-by-hand incident settings in one request
 * (#11488 & #11137):
 *   - requireOnCallPolicyWhenDeclaringIncident
 *   - startIncidentsDeclaredByHandAcknowledged
 *
 * Older self-hosted servers reject unknown columns in `select` with 400
 * (isRefusedSelect): fall back to selecting only the older column, and
 * finally fail open to both false so declaring an incident is never blocked
 * by an older server or transient read failure.
 */
export async function fetchProjectDeclareIncidentSettings(
  projectId: string,
): Promise<ProjectDeclareIncidentSettings> {
  const url: string = `/api/project/${encodeURIComponent(projectId)}/get-item`;
  const config: { headers: { tenantid: string } } = {
    headers: { tenantid: projectId },
  };

  try {
    const response: AxiosResponse = await apiClient.post(
      url,
      {
        select: {
          _id: true,
          requireOnCallPolicyWhenDeclaringIncident: true,
          startIncidentsDeclaredByHandAcknowledged: true,
        },
      },
      config,
    );

    const row: Record<string, unknown> = readEntityObject(response.data);

    return {
      isOnCallPolicyRequired:
        row["requireOnCallPolicyWhenDeclaringIncident"] === true,
      isDeclaredByHandAcknowledged:
        row["startIncidentsDeclaredByHandAcknowledged"] === true,
    };
  } catch (error: unknown) {
    if (!isRefusedSelect(error)) {
      return DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS;
    }

    try {
      const response: AxiosResponse = await apiClient.post(
        url,
        {
          select: {
            _id: true,
            startIncidentsDeclaredByHandAcknowledged: true,
          },
        },
        config,
      );

      const row: Record<string, unknown> = readEntityObject(response.data);

      return {
        isOnCallPolicyRequired: false,
        isDeclaredByHandAcknowledged:
          row["startIncidentsDeclaredByHandAcknowledged"] === true,
      };
    } catch {
      return DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS;
    }
  }
}

export interface CreateIncidentInput {
  title: string;
  description: string;
  incidentSeverityId: string;
  monitorIds?: string[];
  onCallDutyPolicyIds?: string[];
}

export interface CreatedIncidentRef {
  _id: string;
  title?: string;
}

export async function fetchIncidentSeverities(
  projectId: string,
): Promise<SeverityOption[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/incident-severity/get-list?skip=0&limit=50",
    {
      query: {},
      select: {
        _id: true,
        name: true,
        color: true,
        order: true,
      },
      sort: { order: "ASC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return Array.isArray(response.data?.data) ? response.data.data : [];
}

export async function fetchAlertSeverities(
  projectId: string,
): Promise<SeverityOption[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/alert-severity/get-list?skip=0&limit=50",
    {
      query: {},
      select: {
        _id: true,
        name: true,
        color: true,
        order: true,
      },
      sort: { order: "ASC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );
  return Array.isArray(response.data?.data) ? response.data.data : [];
}

export async function createIncident(
  projectId: string,
  input: CreateIncidentInput,
): Promise<CreatedIncidentRef> {
  const data: Record<string, unknown> = {
    projectId,
    title: input.title.trim(),
    description: input.description.trim(),
    incidentSeverityId: input.incidentSeverityId,
  };

  if (input.monitorIds && input.monitorIds.length > 0) {
    data["monitors"] = input.monitorIds.map((id: string) => {
      return { _id: id };
    });
  }

  if (input.onCallDutyPolicyIds && input.onCallDutyPolicyIds.length > 0) {
    data["onCallDutyPolicies"] = input.onCallDutyPolicyIds.map((id: string) => {
      return { _id: id };
    });
  }

  const response: AxiosResponse = await apiClient.post(
    "/api/incident",
    {
      data,
      miscDataProps: {
        [INCIDENT_DECLARED_BY_HAND_KEY]: true,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );

  const created: Record<string, unknown> =
    (response.data?.data as Record<string, unknown> | undefined) ??
    (response.data as Record<string, unknown>) ??
    {};

  return {
    _id: toPlainText(created["_id"]),
    title: toPlainText(created["title"]) || input.title.trim(),
  };
}

export async function updateIncidentSeverity(
  projectId: string,
  incidentId: string,
  incidentSeverityId: string,
): Promise<void> {
  await apiClient.put(
    `/api/incident/${incidentId}`,
    {
      data: {
        incidentSeverityId,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}

export async function updateAlertSeverity(
  projectId: string,
  alertId: string,
  alertSeverityId: string,
): Promise<void> {
  await apiClient.put(
    `/api/alert/${alertId}`,
    {
      data: {
        alertSeverityId,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}

export async function fetchRecordUserOwnerRows(
  projectId: string,
  kind: "incident" | "alert",
  recordId: string,
): Promise<RecordUserOwnerRow[]> {
  const path: string =
    kind === "incident" ? "/api/incident-owner-user" : "/api/alert-owner-user";
  const recordIdColumn: string = kind === "incident" ? "incidentId" : "alertId";

  const response: AxiosResponse = await apiClient.post(
    `${path}/get-list?skip=0&limit=100`,
    {
      query: { [recordIdColumn]: recordId },
      select: {
        _id: true,
        userId: true,
        user: { _id: true, name: true, email: true },
      },
      sort: { createdAt: "ASC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );

  const rawRows: unknown = response.data?.data;

  if (!Array.isArray(rawRows)) {
    return [];
  }

  const rows: RecordUserOwnerRow[] = [];

  for (const raw of rawRows) {
    if (!raw || typeof raw !== "object") {
      continue;
    }

    const row: Record<string, unknown> = raw as Record<string, unknown>;
    const userObj: Record<string, unknown> | null =
      row["user"] && typeof row["user"] === "object"
        ? (row["user"] as Record<string, unknown>)
        : null;
    const ownerRowId: string = toPlainText(row["_id"]);
    const userId: string =
      toPlainText(userObj?.["_id"]) || toPlainText(row["userId"]);
    const name: string = toPlainText(userObj?.["name"]).trim();
    const email: string = toPlainText(userObj?.["email"]).trim();

    if (!ownerRowId || !userId) {
      continue;
    }

    rows.push({
      ownerRowId,
      userId,
      name: name || email || userId,
      email: email || undefined,
    });
  }

  return rows;
}

export async function addRecordUserOwner(
  projectId: string,
  kind: "incident" | "alert",
  recordId: string,
  userId: string,
): Promise<void> {
  const path: string =
    kind === "incident" ? "/api/incident-owner-user" : "/api/alert-owner-user";
  const recordIdColumn: string = kind === "incident" ? "incidentId" : "alertId";

  await apiClient.post(
    path,
    {
      data: {
        projectId,
        [recordIdColumn]: recordId,
        userId,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}

export async function removeRecordUserOwner(
  projectId: string,
  kind: "incident" | "alert",
  ownerRowId: string,
): Promise<void> {
  const path: string =
    kind === "incident" ? "/api/incident-owner-user" : "/api/alert-owner-user";

  await apiClient.delete(`${path}/${ownerRowId}`, {
    headers: { tenantid: projectId },
  });
}

export async function fetchProjectOnCallPolicies(
  projectId: string,
): Promise<OnCallDutyPolicySummary[]> {
  const response: AxiosResponse = await apiClient.post(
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
      headers: { tenantid: projectId },
    },
  );

  return Array.isArray(response.data?.data) ? response.data.data : [];
}

export async function executeOnCallPolicyForRecord(
  projectId: string,
  input: {
    kind: "incident" | "alert";
    recordId: string;
    onCallDutyPolicyId: string;
    isObserverPage?: boolean;
  },
): Promise<void> {
  const data: Record<string, unknown> = {
    projectId,
    onCallDutyPolicyId: input.onCallDutyPolicyId,
    ...(input.kind === "incident"
      ? {
          triggeredByIncidentId: input.recordId,
          userNotificationEventType: "Incident Created",
        }
      : {
          triggeredByAlertId: input.recordId,
          userNotificationEventType: "Alert Created",
        }),
    ...(input.isObserverPage ? { isObserverPage: true } : {}),
  };

  await apiClient.post(
    "/api/on-call-duty-policy-execution-log",
    { data },
    {
      headers: { tenantid: projectId },
    },
  );
}

export async function fetchIncidentPublicNotes(
  projectId: string,
  incidentId: string,
): Promise<NoteItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/incident-public-note/get-list?skip=0&limit=50",
    {
      query: { incidentId },
      select: {
        _id: true,
        note: true,
        createdAt: true,
        createdByUser: { _id: true, name: true },
      },
      sort: { createdAt: "DESC" },
    },
    {
      headers: { tenantid: projectId },
    },
  );

  return Array.isArray(response.data?.data) ? response.data.data : [];
}

export async function createIncidentPublicNote(
  projectId: string,
  incidentId: string,
  note: string,
  options: {
    shouldStatusPageSubscribersBeNotifiedOnNoteCreated?: boolean;
  } = {},
): Promise<void> {
  await apiClient.post(
    "/api/incident-public-note",
    {
      data: {
        incidentId,
        note,
        projectId,
        shouldStatusPageSubscribersBeNotifiedOnNoteCreated:
          options.shouldStatusPageSubscribersBeNotifiedOnNoteCreated ?? true,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}

export async function fetchIncidentPublicNoteReach(
  projectId: string,
  incidentId: string,
): Promise<PublicNoteReachResult | null> {
  try {
    const response: AxiosResponse = await apiClient.post(
      "/api/incident/public-note-reach",
      { incidentId },
      {
        headers: { tenantid: projectId },
      },
    );

    const payload: Record<string, unknown> | undefined =
      response.data && typeof response.data === "object"
        ? (response.data as Record<string, unknown>)
        : undefined;

    if (!payload) {
      return null;
    }

    return {
      nothingSentReason:
        (payload["nothingSentReason"] as PublicNoteReachReason | null) ?? null,
      statusPageCount:
        typeof payload["statusPageCount"] === "number"
          ? payload["statusPageCount"]
          : undefined,
      subscriberCount:
        typeof payload["subscriberCount"] === "number"
          ? payload["subscriberCount"]
          : undefined,
    };
  } catch {
    // Older servers may not expose the reach preview endpoint.
    return null;
  }
}
