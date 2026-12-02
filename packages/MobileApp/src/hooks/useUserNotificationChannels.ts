import { useContext, useEffect, useState } from "react";
import AsyncStorage from "@react-native-async-storage/async-storage";
import {
  QueryClient,
  QueryClientContext,
  useQuery,
  type UseQueryResult,
} from "@tanstack/react-query";
import {
  fetchUserNotificationConfig,
  type UserNotificationConfig,
} from "../api/userNotifications";
import { useSelectedProjectId } from "./useProject";
import { useCurrentUserId } from "./useCurrentUserId";
import { PUSH_TOKEN_KEY } from "./pushTokenUtils";

const FALLBACK_QUERY_CLIENT: QueryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: false,
      gcTime: 0,
    },
  },
});

export interface UseUserNotificationChannelsResult {
  config: UserNotificationConfig;
  hasRegisteredPushToken: boolean | null;
  projectId: string | null;
  userId: string | null;
  isLoading: boolean;
  refetch: () => Promise<void>;
}

const EMPTY_CONFIG: UserNotificationConfig = { channels: [], rules: [] };

export function useUserNotificationChannels(
  fetchEnabled: boolean = false,
): UseUserNotificationChannelsResult {
  const contextClient: QueryClient | undefined = useContext(QueryClientContext);
  const projectId: string | null = useSelectedProjectId();
  const userId: string | null = useCurrentUserId();
  const [hasRegisteredPushToken, setHasRegisteredPushToken] = useState<
    boolean | null
  >(null);

  useEffect((): (() => void) => {
    let active: boolean = true;
    AsyncStorage.getItem(PUSH_TOKEN_KEY)
      .then((token: string | null): void => {
        if (active) {
          setHasRegisteredPushToken(Boolean(token));
        }
      })
      .catch((): void => {
        if (active) {
          setHasRegisteredPushToken(false);
        }
      });
    return (): void => {
      active = false;
    };
  }, []);

  const enabled: boolean =
    fetchEnabled &&
    Boolean(contextClient) &&
    Boolean(projectId) &&
    Boolean(userId);

  const query: UseQueryResult<UserNotificationConfig, Error> = useQuery(
    {
      queryKey: ["user-notification-config", projectId, userId],
      queryFn: () => {
        return fetchUserNotificationConfig(
          projectId as string,
          userId as string,
        );
      },
      enabled,
      staleTime: 60 * 1000,
    },
    contextClient ?? FALLBACK_QUERY_CLIENT,
  );

  return {
    config: query.data ?? EMPTY_CONFIG,
    hasRegisteredPushToken,
    projectId,
    userId,
    isLoading: enabled && query.isLoading,
    refetch: async (): Promise<void> => {
      try {
        const token: string | null = await AsyncStorage.getItem(PUSH_TOKEN_KEY);
        setHasRegisteredPushToken(Boolean(token));
      } catch {
        setHasRegisteredPushToken(false);
      }
      if (enabled) {
        await query.refetch();
      }
    },
  };
}
