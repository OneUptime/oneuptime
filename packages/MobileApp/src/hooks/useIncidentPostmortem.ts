import { useQuery, type UseQueryResult } from "@tanstack/react-query";
import {
  fetchIncidentPostmortem,
  fetchIncidentPostmortemActionItems,
  type IncidentPostmortem,
  type PostmortemActionItem,
} from "../api/incidentPostmortem";

// The postmortem of one incident; null for an incident that is not there.
export function useIncidentPostmortem(
  projectId: string,
  incidentId: string,
): UseQueryResult<IncidentPostmortem | null, Error> {
  return useQuery({
    queryKey: ["incident-postmortem", projectId, incidentId],
    queryFn: () => {
      return fetchIncidentPostmortem(projectId, incidentId);
    },
    enabled: Boolean(projectId) && Boolean(incidentId),
  });
}

// Its action items; null where this server or role cannot read them.
export function useIncidentPostmortemActionItems(
  projectId: string,
  incidentId: string,
): UseQueryResult<Array<PostmortemActionItem> | null, Error> {
  return useQuery({
    queryKey: ["incident-postmortem-action-items", projectId, incidentId],
    queryFn: () => {
      return fetchIncidentPostmortemActionItems(projectId, incidentId);
    },
    enabled: Boolean(projectId) && Boolean(incidentId),
  });
}
