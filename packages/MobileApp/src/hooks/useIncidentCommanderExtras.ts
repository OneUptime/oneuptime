import { useContext, useEffect, useState } from "react";
import { useQuery, type UseQueryResult } from "@tanstack/react-query";
import {
  fetchAlertNoteTemplates,
  fetchIncidentMembers,
  fetchIncidentNoteTemplates,
  fetchIncidentVideoCalls,
  type IncidentMemberItem,
  type IncidentVideoCallItem,
  type NoteTemplateItem,
} from "../api/incidentCommander";
import { AuthContext, type AuthContextValue } from "./authContext";
import { getCurrentUserIdSync, loadCurrentUserId } from "../auth/currentUser";

/**
 * Reactive current user id that gracefully degrades outside AuthProvider
 * (e.g. isolated unit tests) while staying reactive to sign-in/cold-start
 * hydration inside the live app.
 */
export function useOptionalCurrentUserId(): string | null {
  const auth: AuthContextValue | undefined = useContext(AuthContext);
  const [tokenUserId, setTokenUserId] = useState<string | null>(
    (): string | null => {
      return getCurrentUserIdSync();
    },
  );

  useEffect((): (() => void) => {
    let cancelled: boolean = false;
    if (auth && !auth.isAuthenticated) {
      setTokenUserId(null);
      return (): void => {
        cancelled = true;
      };
    }
    if (auth?.user?._id || typeof loadCurrentUserId !== "function") {
      return (): void => {
        cancelled = true;
      };
    }
    loadCurrentUserId()
      .then((id: string | null): void => {
        if (!cancelled) {
          setTokenUserId(id);
        }
      })
      .catch((): void => {
        // Ignore storage read failures.
      });
    return (): void => {
      cancelled = true;
    };
  }, [auth?.isAuthenticated, auth?.user?._id]);

  return auth?.user?._id ?? tokenUserId;
}

export function useIncidentMembers(
  projectId: string,
  incidentId: string,
): UseQueryResult<IncidentMemberItem[], Error> {
  return useQuery({
    queryKey: ["incident-members", projectId, incidentId],
    queryFn: () => {
      return fetchIncidentMembers(projectId, incidentId);
    },
    enabled: Boolean(projectId) && Boolean(incidentId),
  });
}

export function useIncidentVideoCalls(
  projectId: string,
  incidentId: string,
): UseQueryResult<IncidentVideoCallItem[], Error> {
  return useQuery({
    queryKey: ["incident-video-calls", projectId, incidentId],
    queryFn: () => {
      return fetchIncidentVideoCalls(projectId, incidentId);
    },
    enabled: Boolean(projectId) && Boolean(incidentId),
  });
}

export function useIncidentNoteTemplates(
  projectId: string,
  enabled: boolean,
): UseQueryResult<NoteTemplateItem[], Error> {
  return useQuery({
    queryKey: ["incident-note-templates", projectId],
    queryFn: () => {
      return fetchIncidentNoteTemplates(projectId);
    },
    enabled: Boolean(projectId) && enabled,
    staleTime: 5 * 60 * 1000,
  });
}

export function useAlertNoteTemplates(
  projectId: string,
  enabled: boolean,
): UseQueryResult<NoteTemplateItem[], Error> {
  return useQuery({
    queryKey: ["alert-note-templates", projectId],
    queryFn: () => {
      return fetchAlertNoteTemplates(projectId);
    },
    enabled: Boolean(projectId) && enabled,
    staleTime: 5 * 60 * 1000,
  });
}
