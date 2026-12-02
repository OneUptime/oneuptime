import {
  Dispatch,
  MutableRefObject,
  SetStateAction,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import {
  PromiseVoidFunction,
  VoidFunction,
} from "../../../Types/FunctionTypes";
import API from "../../Utils/API/API";
import { hasOpenModalDialog } from "../../Utils/GlobalKeyboardShortcut";
import { FeedItemProps } from "./FeedItem";
import { FEED_PAGE_SIZE } from "./FeedOptions";

export const DEFAULT_FEED_LIVE_POLL_INTERVAL_IN_MS: number = 20000;

export interface FeedPage<TFeedModel> {
  data: Array<TFeedModel>;
  count: number;
}

export interface UseFeedItemsProps<TFeedModel> {
  resourceKey: string;
  /*
   * What the reader has chosen to see of this resource's feed - its sort
   * order and event type filter (see useFeedOptions). A change re-reads the
   * feed from its first window, exactly like moving to another resource:
   * rows already loaded were read for the old view, so keeping them, or the
   * size of the window they filled, would mix two different feeds.
   */
  viewKey?: string | undefined;
  refreshToken?: number | undefined;
  getItems: (limit: number) => Promise<FeedPage<TFeedModel>>;
  mapItems: (items: Array<TFeedModel>) => Array<FeedItemProps>;
  /*
   * How many rows the first window holds, and how many each More adds.
   * FEED_PAGE_SIZE unless a test needs another.
   */
  pageSize?: number | undefined;
  /*
   * Visibility-aware live war-room polling: while true and the tab is visible,
   * refreshes quietly in the background without flashing loading states or
   * disturbing open modals.
   */
  isLive?: boolean | undefined;
  pollIntervalInMs?: number | undefined;
}

export interface UseFeedItemsResult {
  feedItems: Array<FeedItemProps>;
  isLoading: boolean;
  isLoadingMore: boolean;
  error: string | undefined;
  loadMoreError: string | undefined;
  hasMore: boolean;
  isCurrentFeedLoaded: boolean;
  setError: Dispatch<SetStateAction<string | undefined>>;
  refresh: PromiseVoidFunction;
  loadMore: VoidFunction;
}

interface FetchOptions {
  limit: number;
  isLoadingMore: boolean;
  isBackground?: boolean | undefined;
}

/*
 * Every dashboard activity feed follows the same paging contract: read the
 * first N rows in the reader's chosen order (newest first unless they asked
 * for oldest first) and replace that window when the reader asks for more.
 * Re-reading from zero matters for a live feed. Offset-appending can duplicate
 * or skip a row when a new event arrives between page requests.
 */
const useFeedItems: <TFeedModel>(
  props: UseFeedItemsProps<TFeedModel>,
) => UseFeedItemsResult = <TFeedModel>(
  props: UseFeedItemsProps<TFeedModel>,
): UseFeedItemsResult => {
  const [feedItems, setFeedItems] = useState<Array<FeedItemProps>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [isLoadingMore, setIsLoadingMore] = useState<boolean>(false);
  const [error, setError] = useState<string | undefined>(undefined);
  const [loadMoreError, setLoadMoreError] = useState<string | undefined>(
    undefined,
  );
  const [hasMore, setHasMore] = useState<boolean>(false);
  const [loadedResourceKey, setLoadedResourceKey] = useState<string | null>(
    null,
  );

  /*
   * The resource and the view together name the feed being shown. Everything
   * below that guards against a stale response or resets the window keys on
   * this, so a response for the previous view is dropped the same way as a
   * response for the previous resource.
   */
  const feedKey: string =
    props.viewKey === undefined
      ? props.resourceKey
      : `${props.resourceKey}\u0000${props.viewKey}`;

  const activeResourceKeyRef: MutableRefObject<string> =
    useRef<string>(feedKey);
  activeResourceKeyRef.current = feedKey;
  const previousResourceKeyRef: MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  const pageSize: number = props.pageSize || FEED_PAGE_SIZE;
  const pageSizeRef: MutableRefObject<number> = useRef<number>(pageSize);
  pageSizeRef.current = pageSize;
  const currentLimitRef: MutableRefObject<number> = useRef<number>(pageSize);
  const fetchGenerationRef: MutableRefObject<number> = useRef<number>(0);
  const isFetchingRef: MutableRefObject<boolean> = useRef<boolean>(false);
  const isLoadingMoreRef: MutableRefObject<boolean> = useRef<boolean>(false);
  const getItemsRef: MutableRefObject<
    UseFeedItemsProps<TFeedModel>["getItems"]
  > = useRef<UseFeedItemsProps<TFeedModel>["getItems"]>(props.getItems);
  getItemsRef.current = props.getItems;
  const mapItemsRef: MutableRefObject<
    UseFeedItemsProps<TFeedModel>["mapItems"]
  > = useRef<UseFeedItemsProps<TFeedModel>["mapItems"]>(props.mapItems);
  mapItemsRef.current = props.mapItems;

  const fetchItems: (options: FetchOptions) => Promise<void> = useCallback(
    async (options: FetchOptions): Promise<void> => {
      const generation: number = fetchGenerationRef.current + 1;
      fetchGenerationRef.current = generation;
      const requestedResourceKey: string = activeResourceKeyRef.current;
      const getItems: UseFeedItemsProps<TFeedModel>["getItems"] =
        getItemsRef.current;
      const mapItems: UseFeedItemsProps<TFeedModel>["mapItems"] =
        mapItemsRef.current;
      const isLatestRequest: () => boolean = (): boolean => {
        return (
          generation === fetchGenerationRef.current &&
          requestedResourceKey === activeResourceKeyRef.current
        );
      };

      isFetchingRef.current = true;

      if (!options.isBackground) {
        setLoadMoreError(undefined);
        if (options.isLoadingMore) {
          isLoadingMoreRef.current = true;
          setIsLoadingMore(true);
        } else {
          isLoadingMoreRef.current = false;
          setIsLoadingMore(false);
          setError(undefined);
          setIsLoading(true);
        }
      }

      try {
        const page: FeedPage<TFeedModel> = await getItems(options.limit);

        if (!isLatestRequest()) {
          return;
        }

        setFeedItems(mapItems(page.data));
        currentLimitRef.current = options.limit;
        setHasMore(
          page.data.length < page.count && options.limit < LIMIT_PER_PROJECT,
        );
        setLoadedResourceKey(requestedResourceKey);
      } catch (err: unknown) {
        if (!isLatestRequest()) {
          return;
        }

        if (options.isBackground) {
          // Keep currently visible timeline items intact on transient background poll errors.
          return;
        }

        if (options.isLoadingMore) {
          setLoadMoreError(API.getFriendlyMessage(err));
        } else {
          setError(API.getFriendlyMessage(err));
          setLoadedResourceKey(requestedResourceKey);
        }
      } finally {
        if (isLatestRequest()) {
          isFetchingRef.current = false;

          if (!options.isBackground) {
            if (options.isLoadingMore) {
              isLoadingMoreRef.current = false;
              setIsLoadingMore(false);
            } else {
              setIsLoading(false);
            }
          }
        }
      }
    },
    [],
  );

  const refresh: PromiseVoidFunction = useCallback(async (): Promise<void> => {
    await fetchItems({
      limit: currentLimitRef.current,
      isLoadingMore: false,
    });
  }, [fetchItems]);

  const loadMore: VoidFunction = useCallback((): void => {
    if (
      isLoadingMoreRef.current ||
      currentLimitRef.current >= LIMIT_PER_PROJECT
    ) {
      return;
    }

    fetchItems({
      limit: Math.min(
        currentLimitRef.current + pageSizeRef.current,
        LIMIT_PER_PROJECT,
      ),
      isLoadingMore: true,
    }).catch(() => {
      // fetchItems converts request failures into the load-more error state.
    });
  }, [fetchItems]);

  useEffect(() => {
    const hasResourceChanged: boolean =
      previousResourceKeyRef.current !== feedKey;
    previousResourceKeyRef.current = feedKey;

    if (hasResourceChanged) {
      currentLimitRef.current = pageSizeRef.current;
      setFeedItems([]);
      setHasMore(false);
      setLoadedResourceKey(null);
    }

    fetchItems({
      limit: hasResourceChanged ? pageSizeRef.current : currentLimitRef.current,
      isLoadingMore: false,
    }).catch(() => {
      // fetchItems converts request failures into the appropriate UI state.
    });
  }, [fetchItems, feedKey, props.refreshToken]);

  const isLive: boolean = Boolean(props.isLive);
  const pollIntervalInMs: number =
    props.pollIntervalInMs ?? DEFAULT_FEED_LIVE_POLL_INTERVAL_IN_MS;

  useEffect(() => {
    if (!isLive || pollIntervalInMs <= 0) {
      return undefined;
    }

    let wasHiddenWhileLive: boolean =
      typeof document !== "undefined" && document.visibilityState !== "visible";

    const pollIfVisible: () => void = (): void => {
      if (typeof document !== "undefined") {
        if (document.visibilityState !== "visible") {
          wasHiddenWhileLive = true;
          return;
        }

        if (hasOpenModalDialog(document)) {
          return;
        }
      }

      if (isFetchingRef.current || isLoadingMoreRef.current) {
        return;
      }

      fetchItems({
        limit: currentLimitRef.current,
        isLoadingMore: false,
        isBackground: true,
      }).catch(() => {
        // Background errors are swallowed in fetchItems.
      });
    };

    const intervalId: ReturnType<typeof setInterval> = setInterval(
      pollIfVisible,
      pollIntervalInMs,
    );

    const onVisibilityChange: () => void = (): void => {
      if (typeof document === "undefined") {
        return;
      }

      if (document.visibilityState !== "visible") {
        wasHiddenWhileLive = true;
        return;
      }

      if (wasHiddenWhileLive) {
        wasHiddenWhileLive = false;
        pollIfVisible();
      }
    };

    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibilityChange);
    }

    return () => {
      clearInterval(intervalId);

      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }
    };
  }, [fetchItems, isLive, pollIntervalInMs, feedKey]);

  useEffect(() => {
    return () => {
      fetchGenerationRef.current += 1;
    };
  }, []);

  const isCurrentFeedLoaded: boolean = loadedResourceKey === feedKey;

  return {
    feedItems,
    isLoading,
    isLoadingMore,
    error,
    loadMoreError: isCurrentFeedLoaded ? loadMoreError : undefined,
    hasMore,
    isCurrentFeedLoaded,
    setError,
    refresh,
    loadMore,
  };
};

export default useFeedItems;
