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

export type CommanderRecordKind =
  | "incident"
  | "alert"
  | "incident-episode"
  | "alert-episode";

interface CommanderRecordMeta {
  recordPath: string;
  userOwnerPath: string;
  teamOwnerPath: string;
  recordIdColumn: string;
  severityIdColumn: string;
  isIncidentFamily: boolean;
}

const COMMANDER_RECORD_META: Readonly<
  Record<CommanderRecordKind, CommanderRecordMeta>
> = {
  incident: {
    recordPath: "/api/incident",
    userOwnerPath: "/api/incident-owner-user",
    teamOwnerPath: "/api/incident-owner-team",
    recordIdColumn: "incidentId",
    severityIdColumn: "incidentSeverityId",
    isIncidentFamily: true,
  },
  alert: {
    recordPath: "/api/alert",
    userOwnerPath: "/api/alert-owner-user",
    teamOwnerPath: "/api/alert-owner-team",
    recordIdColumn: "alertId",
    severityIdColumn: "alertSeverityId",
    isIncidentFamily: false,
  },
  "incident-episode": {
    recordPath: "/api/incident-episode",
    userOwnerPath: "/api/incident-episode-owner-user",
    teamOwnerPath: "/api/incident-episode-owner-team",
    recordIdColumn: "incidentEpisodeId",
    severityIdColumn: "incidentSeverityId",
    isIncidentFamily: true,
  },
  "alert-episode": {
    recordPath: "/api/alert-episode",
    userOwnerPath: "/api/alert-episode-owner-user",
    teamOwnerPath: "/api/alert-episode-owner-team",
    recordIdColumn: "alertEpisodeId",
    severityIdColumn: "alertSeverityId",
    isIncidentFamily: false,
  },
};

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

export interface RecordTeamOwnerRow {
  ownerRowId: string;
  teamId: string;
  name: string;
}

export interface IncidentMemberItem {
  _id: string;
  userId: string;
  userName: string;
  userEmail?: string;
  roleId?: string;
  roleName: string;
  roleColor?: ColorField | string | null;
  isPrimaryRole?: boolean;
}

export interface IncidentVideoCallItem {
  _id: string;
  title?: string;
  joinUrl: string;
  provider?: string;
  createdAt?: string;
}

export interface NoteTemplateItem {
  _id: string;
  templateName: string;
  templateDescription?: string;
  note: string;
}

export interface IncidentTemplateItem {
  _id: string;
  templateName: string;
  templateDescription?: string;
  title: string;
  description: string;
  incidentSeverityId?: string;
  monitorIds: string[];
  onCallDutyPolicyIds: string[];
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

export async function updateRecordSeverity(
  projectId: string,
  kind: CommanderRecordKind,
  recordId: string,
  severityId: string,
): Promise<void> {
  const meta: CommanderRecordMeta = COMMANDER_RECORD_META[kind];
  await apiClient.put(
    `${meta.recordPath}/${encodeURIComponent(recordId)}`,
    {
      data: {
        [meta.severityIdColumn]: severityId,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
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
  kind: CommanderRecordKind,
  recordId: string,
): Promise<RecordUserOwnerRow[]> {
  const meta: CommanderRecordMeta = COMMANDER_RECORD_META[kind];
  const path: string = meta.userOwnerPath;
  const recordIdColumn: string = meta.recordIdColumn;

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
  kind: CommanderRecordKind,
  recordId: string,
  userId: string,
): Promise<void> {
  const meta: CommanderRecordMeta = COMMANDER_RECORD_META[kind];
  const path: string = meta.userOwnerPath;
  const recordIdColumn: string = meta.recordIdColumn;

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
  kind: CommanderRecordKind,
  ownerRowId: string,
): Promise<void> {
  const path: string = COMMANDER_RECORD_META[kind].userOwnerPath;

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
    kind: CommanderRecordKind;
    recordId: string;
    onCallDutyPolicyId: string;
    isObserverPage?: boolean;
  },
): Promise<void> {
  const triggerPayload: Record<string, unknown> =
    input.kind === "incident"
      ? {
          triggeredByIncidentId: input.recordId,
          userNotificationEventType: "Incident Created",
        }
      : input.kind === "alert"
        ? {
            triggeredByAlertId: input.recordId,
            userNotificationEventType: "Alert Created",
          }
        : input.kind === "incident-episode"
          ? {
              triggeredByIncidentEpisodeId: input.recordId,
              userNotificationEventType: "Incident Episode Created",
            }
          : {
              triggeredByAlertEpisodeId: input.recordId,
              userNotificationEventType: "Alert Episode Created",
            };

  const data: Record<string, unknown> = {
    projectId,
    onCallDutyPolicyId: input.onCallDutyPolicyId,
    ...triggerPayload,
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

function isSoftPermissionOrNotFound(err: unknown): boolean {
  if (!err || typeof err !== "object") {
    return false;
  }
  const status: number | undefined = (err as AxiosError).response?.status;
  return status === 403 || status === 404 || isRefusedSelect(err);
}

export async function fetchRecordTeamOwnerRows(
  projectId: string,
  kind: CommanderRecordKind,
  recordId: string,
): Promise<RecordTeamOwnerRow[]> {
  const meta: CommanderRecordMeta = COMMANDER_RECORD_META[kind];
  const path: string = meta.teamOwnerPath;
  const recordIdColumn: string = meta.recordIdColumn;

  const response: AxiosResponse = await apiClient.post(
    `${path}/get-list?skip=0&limit=100`,
    {
      query: { [recordIdColumn]: recordId },
      select: {
        _id: true,
        teamId: true,
        team: { _id: true, name: true },
      },
      sort: { createdAt: "ASC" },
    },
    { headers: { tenantid: projectId } },
  );

  const rawRows: unknown = response.data?.data;
  if (!Array.isArray(rawRows)) {
    return [];
  }

  const rows: RecordTeamOwnerRow[] = [];
  for (const raw of rawRows) {
    if (!raw || typeof raw !== "object") {
      continue;
    }
    const row: Record<string, unknown> = raw as Record<string, unknown>;
    const teamObj: Record<string, unknown> | null =
      row["team"] && typeof row["team"] === "object"
        ? (row["team"] as Record<string, unknown>)
        : null;
    const ownerRowId: string = toPlainText(row["_id"]);
    const teamId: string =
      toPlainText(teamObj?.["_id"]) || toPlainText(row["teamId"]);
    const name: string = toPlainText(teamObj?.["name"]).trim();

    if (!ownerRowId || !teamId) {
      continue;
    }
    rows.push({
      ownerRowId,
      teamId,
      name: name || teamId,
    });
  }

  return rows;
}

export async function addRecordTeamOwner(
  projectId: string,
  kind: CommanderRecordKind,
  recordId: string,
  teamId: string,
): Promise<void> {
  const meta: CommanderRecordMeta = COMMANDER_RECORD_META[kind];
  const path: string = meta.teamOwnerPath;
  const recordIdColumn: string = meta.recordIdColumn;

  await apiClient.post(
    path,
    {
      data: {
        projectId,
        [recordIdColumn]: recordId,
        teamId,
      },
    },
    { headers: { tenantid: projectId } },
  );
}

export async function removeRecordTeamOwner(
  projectId: string,
  kind: CommanderRecordKind,
  ownerRowId: string,
): Promise<void> {
  const path: string = COMMANDER_RECORD_META[kind].teamOwnerPath;

  await apiClient.delete(`${path}/${encodeURIComponent(ownerRowId)}`, {
    headers: { tenantid: projectId },
  });
}

export async function updateRecordLabels(
  projectId: string,
  kind: CommanderRecordKind,
  recordId: string,
  labelIds: string[],
): Promise<void> {
  const path: string = COMMANDER_RECORD_META[kind].recordPath;
  await apiClient.put(
    `${path}/${encodeURIComponent(recordId)}`,
    {
      data: {
        labels: labelIds.map((id: string) => {
          return { _id: id };
        }),
      },
    },
    { headers: { tenantid: projectId } },
  );
}

export async function fetchIncidentMembers(
  projectId: string,
  incidentId: string,
): Promise<IncidentMemberItem[]> {
  try {
    const response: AxiosResponse = await apiClient.post(
      "/api/incident-member/get-list?skip=0&limit=50",
      {
        query: { incidentId },
        select: {
          _id: true,
          userId: true,
          user: { _id: true, name: true, email: true },
          incidentRoleId: true,
          incidentRole: {
            _id: true,
            name: true,
            color: true,
            isPrimaryRole: true,
          },
        },
        sort: { createdAt: "ASC" },
      },
      { headers: { tenantid: projectId } },
    );

    const rawRows: unknown = response.data?.data;
    if (!Array.isArray(rawRows)) {
      return [];
    }

    const items: IncidentMemberItem[] = [];
    for (const raw of rawRows) {
      if (!raw || typeof raw !== "object") {
        continue;
      }
      const row: Record<string, unknown> = raw as Record<string, unknown>;
      const userObj: Record<string, unknown> | null =
        row["user"] && typeof row["user"] === "object"
          ? (row["user"] as Record<string, unknown>)
          : null;
      const roleObj: Record<string, unknown> | null =
        row["incidentRole"] && typeof row["incidentRole"] === "object"
          ? (row["incidentRole"] as Record<string, unknown>)
          : null;

      const id: string = toPlainText(row["_id"]);
      const userId: string =
        toPlainText(userObj?.["_id"]) || toPlainText(row["userId"]);
      const userName: string =
        toPlainText(userObj?.["name"]).trim() ||
        toPlainText(userObj?.["email"]).trim();
      const roleName: string = toPlainText(roleObj?.["name"]).trim();

      if (!id || !userId || !userName || !roleName) {
        continue;
      }

      items.push({
        _id: id,
        userId,
        userName,
        userEmail: toPlainText(userObj?.["email"]).trim() || undefined,
        roleId: toPlainText(roleObj?.["_id"]) || undefined,
        roleName,
        roleColor: (roleObj?.["color"] as ColorField | string | null) ?? null,
        isPrimaryRole: roleObj?.["isPrimaryRole"] === true,
      });
    }

    return items;
  } catch (err: unknown) {
    if (isSoftPermissionOrNotFound(err)) {
      return [];
    }
    throw err;
  }
}

export async function fetchIncidentVideoCalls(
  projectId: string,
  incidentId: string,
): Promise<IncidentVideoCallItem[]> {
  try {
    const response: AxiosResponse = await apiClient.post(
      "/api/incident-video-call/get-list?skip=0&limit=10",
      {
        query: { incidentId },
        select: {
          _id: true,
          title: true,
          joinUrl: true,
          provider: true,
          createdAt: true,
        },
        sort: { createdAt: "DESC" },
      },
      { headers: { tenantid: projectId } },
    );

    const rawRows: unknown = response.data?.data;
    if (!Array.isArray(rawRows)) {
      return [];
    }

    const calls: IncidentVideoCallItem[] = [];
    for (const raw of rawRows) {
      if (!raw || typeof raw !== "object") {
        continue;
      }
      const row: Record<string, unknown> = raw as Record<string, unknown>;
      const id: string = toPlainText(row["_id"]);
      const joinUrl: string = toPlainText(row["joinUrl"]).trim();
      if (!id || !joinUrl) {
        continue;
      }
      calls.push({
        _id: id,
        title: toPlainText(row["title"]).trim() || undefined,
        joinUrl,
        provider: toPlainText(row["provider"]).trim() || undefined,
        createdAt: toPlainText(row["createdAt"]).trim() || undefined,
      });
    }
    return calls;
  } catch (err: unknown) {
    if (isSoftPermissionOrNotFound(err)) {
      return [];
    }
    throw err;
  }
}

export async function linkAlertToIncident(
  projectId: string,
  incidentId: string,
  alertId: string,
): Promise<void> {
  await apiClient.post(
    "/api/incident-alert",
    {
      data: {
        projectId,
        incidentId,
        alertId,
      },
    },
    { headers: { tenantid: projectId } },
  );
}

async function fetchNoteTemplatesFromPath(
  projectId: string,
  path: string,
): Promise<NoteTemplateItem[]> {
  try {
    const response: AxiosResponse = await apiClient.post(
      `${path}/get-list?skip=0&limit=50`,
      {
        query: {},
        select: {
          _id: true,
          templateName: true,
          templateDescription: true,
          note: true,
        },
        sort: { templateName: "ASC" },
      },
      { headers: { tenantid: projectId } },
    );

    const rawRows: unknown = response.data?.data;
    if (!Array.isArray(rawRows)) {
      return [];
    }

    const items: NoteTemplateItem[] = [];
    for (const raw of rawRows) {
      if (!raw || typeof raw !== "object") {
        continue;
      }
      const row: Record<string, unknown> = raw as Record<string, unknown>;
      const id: string = toPlainText(row["_id"]);
      const templateName: string = toPlainText(row["templateName"]).trim();
      const note: string = toPlainText(row["note"]);
      if (!id || !templateName || !note.trim()) {
        continue;
      }
      items.push({
        _id: id,
        templateName,
        templateDescription:
          toPlainText(row["templateDescription"]).trim() || undefined,
        note,
      });
    }
    return items;
  } catch {
    // Missing permissions or older servers should silently omit templates.
    return [];
  }
}

export async function fetchIncidentNoteTemplates(
  projectId: string,
): Promise<NoteTemplateItem[]> {
  return fetchNoteTemplatesFromPath(projectId, "/api/incident-note-template");
}

export async function fetchAlertNoteTemplates(
  projectId: string,
): Promise<NoteTemplateItem[]> {
  return fetchNoteTemplatesFromPath(projectId, "/api/alert-note-template");
}

export async function fetchIncidentTemplates(
  projectId: string,
): Promise<IncidentTemplateItem[]> {
  try {
    const response: AxiosResponse = await apiClient.post(
      "/api/incident-templates/get-list?skip=0&limit=50",
      {
        query: {},
        select: {
          _id: true,
          templateName: true,
          templateDescription: true,
          title: true,
          description: true,
          incidentSeverityId: true,
          monitors: { _id: true, name: true },
          onCallDutyPolicies: { _id: true, name: true },
        },
        sort: { templateName: "ASC" },
      },
      { headers: { tenantid: projectId } },
    );

    const rawRows: unknown = response.data?.data;
    if (!Array.isArray(rawRows)) {
      return [];
    }

    const readRelationIds: (value: unknown) => string[] = (
      value: unknown,
    ): string[] => {
      if (!Array.isArray(value)) {
        return [];
      }
      const ids: string[] = [];
      for (const item of value) {
        if (item && typeof item === "object") {
          const id: string = toPlainText(
            (item as Record<string, unknown>)["_id"],
          );
          if (id) {
            ids.push(id);
          }
        }
      }
      return ids;
    };

    const items: IncidentTemplateItem[] = [];
    for (const raw of rawRows) {
      if (!raw || typeof raw !== "object") {
        continue;
      }
      const row: Record<string, unknown> = raw as Record<string, unknown>;
      const id: string = toPlainText(row["_id"]);
      const templateName: string = toPlainText(row["templateName"]).trim();
      if (!id || !templateName) {
        continue;
      }
      items.push({
        _id: id,
        templateName,
        templateDescription:
          toPlainText(row["templateDescription"]).trim() || undefined,
        title: toPlainText(row["title"]),
        description: toPlainText(row["description"]),
        incidentSeverityId:
          toPlainText(row["incidentSeverityId"]).trim() || undefined,
        monitorIds: readRelationIds(row["monitors"]),
        onCallDutyPolicyIds: readRelationIds(row["onCallDutyPolicies"]),
      });
    }
    return items;
  } catch {
    // Missing permissions or older servers never block declaring an incident.
    return [];
  }
}

export interface EpisodeMemberSummary {
  _id: string;
  recordId: string;
  title: string;
  number?: string;
  stateName?: string;
  stateColor?: ColorField | string | null;
  severityName?: string;
  severityColor?: ColorField | string | null;
  addedAt?: string;
}

export async function fetchIncidentEpisodeMembers(
  projectId: string,
  episodeId: string,
): Promise<EpisodeMemberSummary[]> {
  try {
    const response: AxiosResponse = await apiClient.post(
      "/api/incident-episode-member/get-list?skip=0&limit=50",
      {
        query: { incidentEpisodeId: episodeId },
        select: {
          _id: true,
          incidentId: true,
          addedAt: true,
          incident: {
            _id: true,
            title: true,
            incidentNumber: true,
            incidentNumberWithPrefix: true,
            currentIncidentState: { _id: true, name: true, color: true },
            incidentSeverity: { _id: true, name: true, color: true },
          },
        },
        sort: { addedAt: "DESC" },
      },
      { headers: { tenantid: projectId } },
    );

    const rawRows: unknown = response.data?.data;
    if (!Array.isArray(rawRows)) {
      return [];
    }

    const items: EpisodeMemberSummary[] = [];
    for (const raw of rawRows) {
      if (!raw || typeof raw !== "object") {
        continue;
      }
      const row: Record<string, unknown> = raw as Record<string, unknown>;
      const inc: Record<string, unknown> | null =
        row["incident"] && typeof row["incident"] === "object"
          ? (row["incident"] as Record<string, unknown>)
          : null;
      const memberId: string = toPlainText(row["_id"]);
      const recordId: string =
        toPlainText(inc?.["_id"]) || toPlainText(row["incidentId"]);
      if (!memberId || !recordId) {
        continue;
      }
      const state: Record<string, unknown> | null =
        inc?.["currentIncidentState"] &&
        typeof inc["currentIncidentState"] === "object"
          ? (inc["currentIncidentState"] as Record<string, unknown>)
          : null;
      const severity: Record<string, unknown> | null =
        inc?.["incidentSeverity"] && typeof inc["incidentSeverity"] === "object"
          ? (inc["incidentSeverity"] as Record<string, unknown>)
          : null;
      const prefixed: string = toPlainText(
        inc?.["incidentNumberWithPrefix"],
      ).trim();
      const rawNum: unknown = inc?.["incidentNumber"];
      const number: string | undefined =
        prefixed ||
        (typeof rawNum === "number" || typeof rawNum === "string"
          ? `#${rawNum}`
          : undefined);
      items.push({
        _id: memberId,
        recordId,
        title: toPlainText(inc?.["title"]).trim() || "Untitled incident",
        number,
        stateName: toPlainText(state?.["name"]).trim() || undefined,
        stateColor: (state?.["color"] as ColorField | string | null) ?? null,
        severityName: toPlainText(severity?.["name"]).trim() || undefined,
        severityColor:
          (severity?.["color"] as ColorField | string | null) ?? null,
        addedAt: toPlainText(row["addedAt"]).trim() || undefined,
      });
    }
    return items;
  } catch (err: unknown) {
    if (isSoftPermissionOrNotFound(err)) {
      return [];
    }
    throw err;
  }
}

export async function fetchAlertEpisodeMembers(
  projectId: string,
  episodeId: string,
): Promise<EpisodeMemberSummary[]> {
  try {
    const response: AxiosResponse = await apiClient.post(
      "/api/alert-episode-member/get-list?skip=0&limit=50",
      {
        query: { alertEpisodeId: episodeId },
        select: {
          _id: true,
          alertId: true,
          addedAt: true,
          alert: {
            _id: true,
            title: true,
            alertNumber: true,
            alertNumberWithPrefix: true,
            currentAlertState: { _id: true, name: true, color: true },
            alertSeverity: { _id: true, name: true, color: true },
          },
        },
        sort: { addedAt: "DESC" },
      },
      { headers: { tenantid: projectId } },
    );

    const rawRows: unknown = response.data?.data;
    if (!Array.isArray(rawRows)) {
      return [];
    }

    const items: EpisodeMemberSummary[] = [];
    for (const raw of rawRows) {
      if (!raw || typeof raw !== "object") {
        continue;
      }
      const row: Record<string, unknown> = raw as Record<string, unknown>;
      const alertObj: Record<string, unknown> | null =
        row["alert"] && typeof row["alert"] === "object"
          ? (row["alert"] as Record<string, unknown>)
          : null;
      const memberId: string = toPlainText(row["_id"]);
      const recordId: string =
        toPlainText(alertObj?.["_id"]) || toPlainText(row["alertId"]);
      if (!memberId || !recordId) {
        continue;
      }
      const state: Record<string, unknown> | null =
        alertObj?.["currentAlertState"] &&
        typeof alertObj["currentAlertState"] === "object"
          ? (alertObj["currentAlertState"] as Record<string, unknown>)
          : null;
      const severity: Record<string, unknown> | null =
        alertObj?.["alertSeverity"] &&
        typeof alertObj["alertSeverity"] === "object"
          ? (alertObj["alertSeverity"] as Record<string, unknown>)
          : null;
      const prefixed: string = toPlainText(
        alertObj?.["alertNumberWithPrefix"],
      ).trim();
      const rawNum: unknown = alertObj?.["alertNumber"];
      const number: string | undefined =
        prefixed ||
        (typeof rawNum === "number" || typeof rawNum === "string"
          ? `#${rawNum}`
          : undefined);
      items.push({
        _id: memberId,
        recordId,
        title: toPlainText(alertObj?.["title"]).trim() || "Untitled alert",
        number,
        stateName: toPlainText(state?.["name"]).trim() || undefined,
        stateColor: (state?.["color"] as ColorField | string | null) ?? null,
        severityName: toPlainText(severity?.["name"]).trim() || undefined,
        severityColor:
          (severity?.["color"] as ColorField | string | null) ?? null,
        addedAt: toPlainText(row["addedAt"]).trim() || undefined,
      });
    }
    return items;
  } catch (err: unknown) {
    if (isSoftPermissionOrNotFound(err)) {
      return [];
    }
    throw err;
  }
}

export async function fetchIncidentEpisodePublicNotes(
  projectId: string,
  episodeId: string,
): Promise<NoteItem[]> {
  try {
    const response: AxiosResponse = await apiClient.post(
      "/api/incident-episode-public-note/get-list?skip=0&limit=50",
      {
        query: { incidentEpisodeId: episodeId },
        select: {
          _id: true,
          note: true,
          createdAt: true,
          createdByUser: { _id: true, name: true },
        },
        sort: { createdAt: "DESC" },
      },
      { headers: { tenantid: projectId } },
    );
    return Array.isArray(response.data?.data) ? response.data.data : [];
  } catch (err: unknown) {
    if (isSoftPermissionOrNotFound(err)) {
      return [];
    }
    throw err;
  }
}

export async function createIncidentEpisodePublicNote(
  projectId: string,
  episodeId: string,
  note: string,
  options: {
    shouldStatusPageSubscribersBeNotifiedOnNoteCreated?: boolean;
  } = {},
): Promise<void> {
  await apiClient.post(
    "/api/incident-episode-public-note",
    {
      data: {
        incidentEpisodeId: episodeId,
        note,
        projectId,
        shouldStatusPageSubscribersBeNotifiedOnNoteCreated:
          options.shouldStatusPageSubscribersBeNotifiedOnNoteCreated ?? true,
      },
    },
    { headers: { tenantid: projectId } },
  );
}

export async function updateIncidentEpisodePublicNote(
  projectId: string,
  noteId: string,
  note: string,
): Promise<void> {
  await apiClient.put(
    `/api/incident-episode-public-note/${encodeURIComponent(noteId)}`,
    { data: { note } },
    { headers: { tenantid: projectId } },
  );
}

export async function deleteIncidentEpisodePublicNote(
  projectId: string,
  noteId: string,
): Promise<void> {
  await apiClient.delete(
    `/api/incident-episode-public-note/${encodeURIComponent(noteId)}`,
    { headers: { tenantid: projectId } },
  );
}

export async function updateIncidentEpisodeInternalNote(
  projectId: string,
  noteId: string,
  note: string,
): Promise<void> {
  await apiClient.put(
    `/api/incident-episode-internal-note/${encodeURIComponent(noteId)}`,
    { data: { note } },
    { headers: { tenantid: projectId } },
  );
}

export async function deleteIncidentEpisodeInternalNote(
  projectId: string,
  noteId: string,
): Promise<void> {
  await apiClient.delete(
    `/api/incident-episode-internal-note/${encodeURIComponent(noteId)}`,
    { headers: { tenantid: projectId } },
  );
}

export async function updateAlertEpisodeInternalNote(
  projectId: string,
  noteId: string,
  note: string,
): Promise<void> {
  await apiClient.put(
    `/api/alert-episode-internal-note/${encodeURIComponent(noteId)}`,
    { data: { note } },
    { headers: { tenantid: projectId } },
  );
}

export async function deleteAlertEpisodeInternalNote(
  projectId: string,
  noteId: string,
): Promise<void> {
  await apiClient.delete(
    `/api/alert-episode-internal-note/${encodeURIComponent(noteId)}`,
    { headers: { tenantid: projectId } },
  );
}

export async function updateEpisodeRootCauseAndRemediation(
  projectId: string,
  kind: "incident-episode" | "alert-episode",
  episodeId: string,
  data: { rootCause?: string; remediationNotes?: string },
): Promise<void> {
  const path: string = COMMANDER_RECORD_META[kind].recordPath;
  await apiClient.put(
    `${path}/${encodeURIComponent(episodeId)}`,
    { data },
    { headers: { tenantid: projectId } },
  );
}
