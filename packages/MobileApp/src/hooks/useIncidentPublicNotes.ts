import { useQuery, type UseQueryResult } from "@tanstack/react-query";
import {
  fetchIncidentPublicNoteReach,
  fetchIncidentPublicNotes,
  type PublicNoteReachResult,
} from "../api/incidentCommander";
import type { NoteItem } from "../api/types";

export function useIncidentPublicNotes(
  projectId: string,
  incidentId: string,
): UseQueryResult<NoteItem[], Error> {
  return useQuery({
    queryKey: ["incident-public-notes", projectId, incidentId],
    queryFn: (): Promise<NoteItem[]> => {
      return fetchIncidentPublicNotes(projectId, incidentId);
    },
    enabled: Boolean(projectId) && Boolean(incidentId),
  });
}

export function useIncidentPublicNoteReach(
  projectId: string,
  incidentId: string,
  enabled: boolean,
): UseQueryResult<PublicNoteReachResult | null, Error> {
  return useQuery({
    queryKey: ["incident-public-note-reach", projectId, incidentId],
    queryFn: (): Promise<PublicNoteReachResult | null> => {
      return fetchIncidentPublicNoteReach(projectId, incidentId);
    },
    enabled: enabled && Boolean(projectId) && Boolean(incidentId),
  });
}
