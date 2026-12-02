import React, { useContext, useMemo, useState } from "react";
import { View, ScrollView, RefreshControl } from "react-native";
import { QueryClientContext, type QueryClient } from "@tanstack/react-query";
import { useNavigation } from "@react-navigation/native";
import type { NativeStackNavigationProp } from "@react-navigation/native-stack";
import type { BottomTabNavigationProp } from "@react-navigation/bottom-tabs";
import { useTheme } from "../theme";
import { spacing } from "../theme/tokens";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import { useRefresh } from "../hooks/useRefresh";
import ScreenIntro from "../components/ScreenIntro";
import { useHaptics } from "../hooks/useHaptics";
import { useMyOnCallPages } from "../hooks/useMyOnCallPages";
import OnCallPageCard, {
  getPageSubject,
  type PageSubject,
} from "../components/OnCallPageCard";
import SegmentedControl from "../components/SegmentedControl";
import SkeletonCard from "../components/SkeletonCard";
import EmptyState from "../components/EmptyState";
import Banner from "../components/Banner";
import Card from "../components/Card";
import GradientButton from "../components/GradientButton";
import { useToast } from "../components/Toast";
import { changeIncidentState, fetchIncidentStates } from "../api/incidents";
import { changeAlertState, fetchAlertStates } from "../api/alerts";
import {
  changeIncidentEpisodeState,
  fetchIncidentEpisodeStates,
} from "../api/incidentEpisodes";
import {
  changeAlertEpisodeState,
  fetchAlertEpisodeStates,
} from "../api/alertEpisodes";
import {
  acknowledgeOnCallPagesAgain,
  type OnCallPageRecordType,
} from "../api/onCallPassOn";
import { markOnCallObserverPagesSeen } from "../api/onCallObserverPages";
import { PASS_ON_TEXT } from "../oncall/passOn";
import { OBSERVER_PAGE_TEXT } from "../oncall/observerPage";
import { getFriendlyErrorMessage } from "../utils/error";
import type { OnCallPageItem } from "../api/types";
import type {
  MainTabParamList,
  OnCallStackParamList,
} from "../navigation/types";
import { buildInboxDetailNavigation } from "../navigation/inboxNavigation";
import { isMergedPage } from "../oncall/mergedPage";

type MyPagesNavProp = NativeStackNavigationProp<
  OnCallStackParamList,
  "MyOnCallPages"
>;

type TabNavProp = BottomTabNavigationProp<MainTabParamList>;

type PageFilter = "all" | "unacknowledged";

const PAGE_BATCH_SIZE: number = 25;

/*
 * A page that waits on the reader: a responder's they have not acknowledged.
 * An observer's page (oncall/observerPage.ts) only keeps them informed -
 * nothing is required of them - so it is in the full list, saying whether
 * they have seen it, and never among the pages that need a response. Nor is
 * a page merged into another of theirs about the same record
 * (oncall/mergedPage.ts), a page already escalated ("Passed On"), or a
 * delivery failure ("Error") that cannot be acknowledged.
 */
function needsResponse(page: OnCallPageItem): boolean {
  return (
    !page.acknowledgedAt &&
    !page.isObserverPage &&
    !isMergedPage(page) &&
    page.status !== PASS_ON_TEXT.passedOnStatus &&
    page.status !== "Error"
  );
}

async function acknowledgeResponderPage(
  projectId: string,
  recordType: OnCallPageRecordType,
  recordId: string,
): Promise<void> {
  let stateTransitionError: unknown = null;

  try {
    let states: Array<{ _id: string; isAcknowledgedState?: boolean }> = [];

    if (recordType === "incident") {
      states = await fetchIncidentStates(projectId);
    } else if (recordType === "alert") {
      states = await fetchAlertStates(projectId);
    } else if (recordType === "incident-episode") {
      states = await fetchIncidentEpisodeStates(projectId);
    } else {
      states = await fetchAlertEpisodeStates(projectId);
    }

    const ackState: { _id: string; isAcknowledgedState?: boolean } | undefined =
      states.find((state: { _id: string; isAcknowledgedState?: boolean }) => {
        return Boolean(state.isAcknowledgedState);
      });

    if (!ackState) {
      throw new Error("No Acknowledged state is configured for this project.");
    }

    if (recordType === "incident") {
      await changeIncidentState(projectId, recordId, ackState._id);
    } else if (recordType === "alert") {
      await changeAlertState(projectId, recordId, ackState._id);
    } else if (recordType === "incident-episode") {
      await changeIncidentEpisodeState(projectId, recordId, ackState._id);
    } else {
      await changeAlertEpisodeState(projectId, recordId, ackState._id);
    }
  } catch (err: unknown) {
    stateTransitionError = err;
  }

  try {
    const ackAgainCount: number = await acknowledgeOnCallPagesAgain(
      projectId,
      recordType,
      recordId,
    );

    if (stateTransitionError && ackAgainCount === 0) {
      throw stateTransitionError;
    }
  } catch {
    if (stateTransitionError) {
      throw stateTransitionError;
    }
  }
}

/*
 * "Did that page reach me, and did anyone answer it?"
 *
 * The unacknowledged filter is the reason this screen exists. A responder
 * coming back to their phone after a bad night wants the shortlist, not the
 * feed - and the same list, filtered, is how a team spots pages that were
 * delivered to somebody who was never going to see them.
 */
export default function MyOnCallPagesScreen(): React.JSX.Element {
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const { lightImpact, selectionFeedback, successFeedback, errorFeedback } =
    useHaptics();
  const { showToast } = useToast();
  const queryClient: QueryClient | undefined = useContext(QueryClientContext);
  const navigation: MyPagesNavProp = useNavigation<MyPagesNavProp>();

  const [limit, setLimit] = useState<number>(PAGE_BATCH_SIZE);
  const { pages, isLoading, isFetching, isError, refetch } = useMyOnCallPages({
    limit,
  });
  const [filter, setFilter] = useState<PageFilter>("unacknowledged");
  const [busyPageIds, setBusyPageIds] = useState<Set<string>>(() => {
    return new Set<string>();
  });

  const visiblePages: OnCallPageItem[] = useMemo(() => {
    if (filter === "all") {
      return pages;
    }

    return pages.filter(needsResponse);
  }, [pages, filter]);

  const unacknowledgedCount: number = useMemo(() => {
    return pages.filter(needsResponse).length;
  }, [pages]);

  /*
   * An observer's page is never "acknowledged", a merged page waits on
   * another, and an escalated or failed page cannot be acknowledged: the
   * summary says nothing needs a response, not that all is acknowledged.
   */
  const hasPagesAskingNoAnswer: boolean = useMemo(() => {
    return pages.some((page: OnCallPageItem) => {
      return (
        Boolean(page.isObserverPage) ||
        isMergedPage(page) ||
        page.status === PASS_ON_TEXT.passedOnStatus ||
        page.status === "Error"
      );
    });
  }, [pages]);

  const handleQuickAction: (page: OnCallPageItem) => Promise<void> = async (
    page: OnCallPageItem,
  ): Promise<void> => {
    const subject: PageSubject = getPageSubject(page);

    if (!subject.id || subject.kind === "unknown") {
      return;
    }

    const recordType: OnCallPageRecordType = subject.kind;
    const isObserver: boolean = Boolean(page.isObserverPage);

    setBusyPageIds((prev: Set<string>): Set<string> => {
      const next: Set<string> = new Set<string>(prev);
      next.add(page._id);
      return next;
    });

    try {
      if (isObserver) {
        await markOnCallObserverPagesSeen(
          page.projectId,
          recordType,
          subject.id,
        );
        successFeedback?.();
        showToast({ message: "Marked as seen.", tone: "success" });
      } else {
        await acknowledgeResponderPage(page.projectId, recordType, subject.id);
        successFeedback?.();
        showToast({ message: "Page acknowledged.", tone: "success" });
      }

      await refetch();
      if (queryClient) {
        void queryClient.invalidateQueries({ queryKey: ["oncall"] });
        void queryClient.invalidateQueries({ queryKey: ["incidents"] });
        void queryClient.invalidateQueries({ queryKey: ["alerts"] });
      }
    } catch (err: unknown) {
      errorFeedback?.();
      showToast({
        message:
          getFriendlyErrorMessage(err) ||
          (isObserver
            ? "Could not mark this page as seen."
            : "Could not acknowledge this page."),
        tone: "error",
      });
    } finally {
      setBusyPageIds((prev: Set<string>): Set<string> => {
        const next: Set<string> = new Set<string>(prev);
        next.delete(page._id);
        return next;
      });
    }
  };

  const { refreshing, onRefresh } = useRefresh(async (): Promise<void> => {
    lightImpact();
    await refetch();
  });

  /*
   * The incident and alert detail screens live in sibling tabs, so the jump
   * goes through the tab navigator. Without the parent hop this silently does
   * nothing - the route names are not on this stack. Keep the sibling stack's
   * initial inbox route so Back also works when this is its first visit.
   */
  const openPage: (page: OnCallPageItem) => void = (
    page: OnCallPageItem,
  ): void => {
    const subject: PageSubject = getPageSubject(page);

    if (!subject.id) {
      return;
    }

    lightImpact();

    const parent: TabNavProp | undefined = navigation.getParent<TabNavProp>();

    if (!parent) {
      return;
    }

    if (subject.kind === "incident") {
      parent.navigate(
        "Inbox",
        buildInboxDetailNavigation({
          name: "IncidentDetail",
          params: { incidentId: subject.id, projectId: page.projectId },
        }) as never,
      );
      return;
    }

    if (subject.kind === "incident-episode") {
      parent.navigate(
        "Inbox",
        buildInboxDetailNavigation({
          name: "IncidentEpisodeDetail",
          params: { episodeId: subject.id, projectId: page.projectId },
        }) as never,
      );
      return;
    }

    if (subject.kind === "alert") {
      parent.navigate(
        "Inbox",
        buildInboxDetailNavigation({
          name: "AlertDetail",
          params: { alertId: subject.id, projectId: page.projectId },
        }) as never,
      );
      return;
    }

    if (subject.kind === "alert-episode") {
      parent.navigate(
        "Inbox",
        buildInboxDetailNavigation({
          name: "AlertEpisodeDetail",
          params: { episodeId: subject.id, projectId: page.projectId },
        }) as never,
      );
    }
  };

  const intro: React.JSX.Element = (
    <ScreenIntro
      title="My pages"
      description="Your response history, all in one place."
    />
  );

  if (isLoading) {
    return (
      <View
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
      >
        <ScrollView
          contentInsetAdjustmentBehavior="automatic"
          contentContainerStyle={{
            padding: spacing.xl,
            ...gutters,
            paddingBottom: bottomPadding,
          }}
        >
          {intro}
          <SkeletonCard lines={3} />
          <SkeletonCard lines={3} />
          <SkeletonCard lines={3} />
        </ScrollView>
      </View>
    );
  }

  if (isError || pages.length === 0) {
    return (
      <ScrollView
        testID="my-pages-scroll"
        contentInsetAdjustmentBehavior="automatic"
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={{
          padding: spacing.xl,
          ...gutters,
          paddingBottom: bottomPadding,
          flexGrow: 1,
        }}
        refreshControl={
          <RefreshControl
            refreshing={refreshing}
            onRefresh={onRefresh}
            tintColor={theme.colors.actionPrimary}
          />
        }
      >
        {intro}
        <EmptyState
          title={isError ? "Could not load your pages" : "No pages yet"}
          subtitle={
            isError
              ? "Pull to refresh or try again."
              : "On-call notifications sent to you will show up here. Pull to refresh for new pages."
          }
          icon={isError ? "error" : "alerts"}
          actionLabel={isError ? "Retry" : "Refresh"}
          onAction={onRefresh}
        />
      </ScrollView>
    );
  }

  return (
    <ScrollView
      testID="my-pages-scroll"
      contentInsetAdjustmentBehavior="automatic"
      style={{ backgroundColor: theme.colors.backgroundPrimary }}
      contentContainerStyle={{
        padding: spacing.xl,
        ...gutters,
        paddingBottom: bottomPadding,
      }}
      refreshControl={
        <RefreshControl
          refreshing={refreshing}
          onRefresh={onRefresh}
          tintColor={theme.colors.actionPrimary}
        />
      }
    >
      {intro}
      <Banner
        testID="pages-summary"
        tone={unacknowledgedCount > 0 ? "warning" : "success"}
        icon={unacknowledgedCount > 0 ? "alert-circle" : "checkmark-circle"}
        title={
          unacknowledgedCount === 0
            ? hasPagesAskingNoAnswer
              ? "No pages need a response"
              : "All listed pages acknowledged"
            : `${unacknowledgedCount} ${unacknowledgedCount === 1 ? "page needs" : "pages need"} a response`
        }
        message={
          unacknowledgedCount === 0
            ? filter === "unacknowledged"
              ? undefined
              : "Showing your full notification history."
            : "Showing pages that still need a response. Switch to All for full history."
        }
        style={{ marginBottom: spacing.lg }}
      />
      <SegmentedControl<PageFilter>
        style={{ marginHorizontal: 0, marginTop: 0, marginBottom: 0 }}
        segments={[
          {
            key: "unacknowledged",
            label: "Unacknowledged",
            count: unacknowledgedCount,
          },
          { key: "all", label: "All", count: pages.length },
        ]}
        selected={filter}
        onSelect={(key: PageFilter) => {
          selectionFeedback();
          setFilter(key);
        }}
      />

      <View
        testID="pages-list"
        style={{ marginTop: spacing.xl, gap: spacing.md }}
      >
        {visiblePages.length === 0 ? (
          <Card testID="pages-filter-empty" variant="outlined">
            <EmptyState
              compact
              icon="success"
              title="All caught up"
              subtitle={
                hasPagesAskingNoAnswer
                  ? "No pages are waiting on your response. Switch to All for your notification history."
                  : "Every page in this list has been acknowledged."
              }
              actionLabel="Show All Pages"
              onAction={() => {
                selectionFeedback();
                setFilter("all");
              }}
            />
          </Card>
        ) : (
          visiblePages.map((page: OnCallPageItem) => {
            const subject: PageSubject = getPageSubject(page);
            const canQuickAcknowledge: boolean =
              Boolean(subject.id && subject.kind !== "unknown") &&
              needsResponse(page);
            const canQuickSeen: boolean =
              Boolean(subject.id && subject.kind !== "unknown") &&
              Boolean(page.isObserverPage) &&
              !page.acknowledgedAt;

            return (
              <OnCallPageCard
                key={page._id}
                page={page}
                onPress={openPage}
                onQuickAction={
                  canQuickAcknowledge || canQuickSeen
                    ? (target: OnCallPageItem): void => {
                        void handleQuickAction(target);
                      }
                    : undefined
                }
                quickActionLabel={
                  canQuickSeen
                    ? OBSERVER_PAGE_TEXT.seenButton
                    : canQuickAcknowledge
                      ? "Acknowledge"
                      : undefined
                }
                quickActionIcon={
                  canQuickSeen ? "eye-outline" : "checkmark-circle-outline"
                }
                isQuickActionBusy={busyPageIds.has(page._id)}
              />
            );
          })
        )}

        {pages.length >= limit ? (
          <GradientButton
            testID="load-more-pages"
            label="Load more pages"
            icon="chevron-down-outline"
            variant="secondary"
            loading={Boolean(isFetching)}
            onPress={() => {
              lightImpact();
              setLimit((current: number) => {
                return current + PAGE_BATCH_SIZE;
              });
            }}
            style={{ marginTop: spacing.sm }}
          />
        ) : null}
      </View>
    </ScrollView>
  );
}
