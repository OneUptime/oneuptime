import apiClient from "./client";
import type { AxiosResponse } from "axios";
import type { NoteItem } from "./types";
export {
  createIncidentPublicNote,
  fetchIncidentPublicNoteReach,
  fetchIncidentPublicNotes,
  type PublicNoteReachReason,
  type PublicNoteReachResult,
} from "./incidentCommander";

export async function fetchIncidentNotes(
  projectId: string,
  incidentId: string,
): Promise<NoteItem[]> {
  const response: AxiosResponse = await apiClient.post(
    "/api/incident-internal-note/get-list?skip=0&limit=50",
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
  return response.data.data;
}

export async function createIncidentNote(
  projectId: string,
  incidentId: string,
  note: string,
): Promise<void> {
  await apiClient.post(
    "/api/incident-internal-note",
    {
      data: {
        incidentId,
        note,
        projectId,
      },
    },
    {
      headers: { tenantid: projectId },
    },
  );
}

export async function updateIncidentNote(
  projectId: string,
  noteId: string,
  note: string,
): Promise<void> {
  await apiClient.put(
    `/api/incident-internal-note/${encodeURIComponent(noteId)}`,
    { data: { note } },
    { headers: { tenantid: projectId } },
  );
}

export async function deleteIncidentNote(
  projectId: string,
  noteId: string,
): Promise<void> {
  await apiClient.delete(
    `/api/incident-internal-note/${encodeURIComponent(noteId)}`,
    { headers: { tenantid: projectId } },
  );
}

export async function updateIncidentPublicNote(
  projectId: string,
  noteId: string,
  note: string,
): Promise<void> {
  await apiClient.put(
    `/api/incident-public-note/${encodeURIComponent(noteId)}`,
    { data: { note } },
    { headers: { tenantid: projectId } },
  );
}

export async function deleteIncidentPublicNote(
  projectId: string,
  noteId: string,
): Promise<void> {
  await apiClient.delete(
    `/api/incident-public-note/${encodeURIComponent(noteId)}`,
    { headers: { tenantid: projectId } },
  );
}
