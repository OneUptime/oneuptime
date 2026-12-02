import { useQuery, type UseQueryResult } from "@tanstack/react-query";
import {
  fetchAlertEpisodeMembers,
  fetchIncidentEpisodeMembers,
  fetchIncidentEpisodePublicNotes,
  type EpisodeMemberSummary,
} from "../api/incidentCommander";
import type { NoteItem } from "../api/types";

export function useIncidentEpisodeMembers(
  projectId: string,
  episodeId: string,
): UseQueryResult<EpisodeMemberSummary[], Error> {
  return useQuery({
    queryKey: ["incident-episode-members", projectId, episodeId],
    queryFn: () => {
      return fetchIncidentEpisodeMembers(projectId, episodeId);
    },
    enabled: Boolean(projectId) && Boolean(episodeId),
  });
}

export function useAlertEpisodeMembers(
  projectId: string,
  episodeId: string,
): UseQueryResult<EpisodeMemberSummary[], Error> {
  return useQuery({
    queryKey: ["alert-episode-members", projectId, episodeId],
    queryFn: () => {
      return fetchAlertEpisodeMembers(projectId, episodeId);
    },
    enabled: Boolean(projectId) && Boolean(episodeId),
  });
}

export function useIncidentEpisodePublicNotes(
  projectId: string,
  episodeId: string,
): UseQueryResult<NoteItem[], Error> {
  return useQuery({
    queryKey: ["incident-episode-public-notes", projectId, episodeId],
    queryFn: () => {
      return fetchIncidentEpisodePublicNotes(projectId, episodeId);
    },
    enabled: Boolean(projectId) && Boolean(episodeId),
  });
}
