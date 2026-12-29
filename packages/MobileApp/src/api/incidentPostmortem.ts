import type { AxiosError, AxiosResponse } from "axios";
import apiClient from "./client";
import { isRefusedSelect } from "./refusedSelect";
import type { ColorField } from "./types";
import {
  orderActionItems,
  parseActionItemPriority,
  parseActionItemStatus,
  readActionItemLink,
  type PostmortemActionItemPriority,
  type PostmortemActionItemStatus,
} from "../utils/postmortem";

/*
 * An incident's postmortem, read-only: the write-up itself is edited on the
 * web, where it is a live document people write together. The phone shows
 * where it stands, what it says and what is still owed on it.
 */

export interface IncidentPostmortemStatus {
  _id: string;
  name: string;
  color?: ColorField | null;
  isNotStartedStatus?: boolean;
  isDraftStatus?: boolean;
  isCompletedStatus?: boolean;
}

export interface IncidentPostmortem {
  // The note's Markdown, "" while nothing is written.
  note: string;
  // Null on a server older than postmortem statuses.
  status: IncidentPostmortemStatus | null;
  // When it was published on the status page, if it was.
  postedAt: string | null;
  showOnStatusPage: boolean;
}

export interface PostmortemActionItem {
  _id: string;
  title: string;
  status: PostmortemActionItemStatus;
  // Null for an item nobody gave one, and on a server older than priorities.
  priority: PostmortemActionItemPriority | null;
  ownerUser: { _id: string; name?: string; email?: string } | null;
  dueDate: string | null;
  // The http or https address of the ticket the work is tracked by, if any.
  link: string | null;
  closedAt: string | null;
}

const NOTE_SELECT: Record<string, unknown> = {
  _id: true,
  postmortemNote: true,
  postmortemPostedAt: true,
  showPostmortemOnStatusPage: true,
};

function readIncident(
  projectId: string,
  incidentId: string,
  select: Record<string, unknown>,
): Promise<AxiosResponse> {
  return apiClient.post(
    "/api/incident/get-list?skip=0&limit=1",
    { query: { _id: incidentId }, select, sort: {} },
    { headers: { tenantid: projectId } },
  );
}

/*
 * Null for an incident that is not there. A server older than postmortem
 * statuses refuses a select that names one (refusedSelect), and is asked
 * again without it, so its note still shows.
 */
export async function fetchIncidentPostmortem(
  projectId: string,
  incidentId: string,
): Promise<IncidentPostmortem | null> {
  let response: AxiosResponse;
  try {
    response = await readIncident(projectId, incidentId, {
      ...NOTE_SELECT,
      postmortemStatus: {
        _id: true,
        name: true,
        color: true,
        isNotStartedStatus: true,
        isDraftStatus: true,
        isCompletedStatus: true,
      },
    });
  } catch (err: unknown) {
    if (!isRefusedSelect(err)) {
      throw err;
    }
    response = await readIncident(projectId, incidentId, NOTE_SELECT);
  }

  const row: Record<string, unknown> | undefined = response.data?.data?.[0];
  if (!row) {
    return null;
  }

  const status: unknown = row["postmortemStatus"];
  return {
    note:
      typeof row["postmortemNote"] === "string" ? row["postmortemNote"] : "",
    status:
      status &&
      typeof status === "object" &&
      typeof (status as { name?: unknown }).name === "string"
        ? (status as IncidentPostmortemStatus)
        : null,
    postedAt:
      typeof row["postmortemPostedAt"] === "string"
        ? row["postmortemPostedAt"]
        : null,
    showOnStatusPage: row["showPostmortemOnStatusPage"] === true,
  };
}

const ACTION_ITEM_SELECT: Record<string, unknown> = {
  _id: true,
  title: true,
  status: true,
  dueDate: true,
  closedAt: true,
  ownerUser: { _id: true, name: true, email: true },
};

function readActionItems(
  projectId: string,
  incidentId: string,
  select: Record<string, unknown>,
): Promise<AxiosResponse> {
  return apiClient.post(
    "/api/incident-postmortem-action-item/get-list?skip=0&limit=50",
    { query: { incidentId }, select, sort: { createdAt: "ASC" } },
    { headers: { tenantid: projectId } },
  );
}

/*
 * The postmortem's action items, what is owed first (utils/postmortem).
 * Null where they cannot be read: a server older than action items has no
 * such route (404), and a role may read incidents but not their action
 * items (403). The section then shows the note alone. A server older than
 * priorities and links refuses a select that names them (refusedSelect),
 * and is asked again without them.
 */
export async function fetchIncidentPostmortemActionItems(
  projectId: string,
  incidentId: string,
): Promise<Array<PostmortemActionItem> | null> {
  let response: AxiosResponse;
  try {
    response = await readActionItems(projectId, incidentId, {
      ...ACTION_ITEM_SELECT,
      priority: true,
      link: true,
    }).catch((err: unknown): Promise<AxiosResponse> => {
      if (!isRefusedSelect(err)) {
        throw err;
      }
      return readActionItems(projectId, incidentId, ACTION_ITEM_SELECT);
    });
  } catch (err: unknown) {
    const status: number | undefined = (err as AxiosError)?.response?.status;
    if (status === 403 || status === 404) {
      return null;
    }
    throw err;
  }

  const rows: Array<Record<string, unknown>> = Array.isArray(
    response.data?.data,
  )
    ? response.data.data
    : [];

  return orderActionItems(
    rows.map((row: Record<string, unknown>): PostmortemActionItem => {
      const owner: unknown = row["ownerUser"];
      return {
        _id: String(row["_id"]),
        title: typeof row["title"] === "string" ? row["title"] : "",
        status: parseActionItemStatus(row["status"]),
        priority: parseActionItemPriority(row["priority"]),
        ownerUser:
          owner && typeof owner === "object"
            ? (owner as PostmortemActionItem["ownerUser"])
            : null,
        dueDate: typeof row["dueDate"] === "string" ? row["dueDate"] : null,
        link: readActionItemLink(row["link"]),
        closedAt: typeof row["closedAt"] === "string" ? row["closedAt"] : null,
      };
    }),
  );
}
