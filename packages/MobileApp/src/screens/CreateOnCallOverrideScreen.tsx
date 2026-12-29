import React, { useEffect, useMemo, useRef, useState } from "react";
import { View, ScrollView, Pressable, type ViewStyle } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import {
  useNavigation,
  useRoute,
  type RouteProp,
} from "@react-navigation/native";
import type { NativeStackNavigationProp } from "@react-navigation/native-stack";
import { useTheme } from "../theme";
import { radius, spacing, touchTarget } from "../theme/tokens";
import getToggleAccessibilityProps from "../utils/getToggleAccessibilityProps";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import { useNow } from "../hooks/useNow";
import { useRefresh } from "../hooks/useRefresh";
import ScreenIntro from "../components/ScreenIntro";
import { useHaptics } from "../hooks/useHaptics";
import { useActiveProject } from "../hooks/useProject";
import { useProjectUsers } from "../hooks/useProjectUsers";
import { useCurrentUserId } from "../hooks/useCurrentUserId";
import {
  findOverlapConflict,
  useOnCallOverrides,
} from "../hooks/useOnCallOverrides";
import { isOverlapRefusal } from "../oncall/overrideEdit";
import { useGlobalOverrideAccess } from "../hooks/useGlobalOverrideLock";
import {
  useCoverPolicies,
  type CoverPoliciesState,
} from "../hooks/useCoverPolicies";
import {
  GLOBAL_OVERRIDE_LIMITED_REASON,
  SCHEDULE_OVERRIDE_LIMITED_REASON,
  getGlobalOverrideLockReason,
  type GlobalOverrideAccess,
} from "../oncall/globalOverrideAccess";
import { useOverrideTeamLimits } from "../hooks/useOverrideTeamLimits";
import {
  useOverrideTeamPeople,
  type OverrideTeamPeopleState,
} from "../hooks/useOverrideTeamPeople";
import {
  OVERRIDE_TEAM_PICKER_EMPTY_TEXT,
  getMemberIdsOfTeams,
  getOverrideTeamHint,
  getOverrideTeamPersonRefusal,
  type OverrideTeamLimit,
} from "../oncall/overrideTeamAccess";
import { fetchCoverPolicies, type CoverPolicy } from "../api/onCallOverrides";
import GradientButton from "../components/GradientButton";
import SegmentedControl from "../components/SegmentedControl";
import SectionHeader from "../components/SectionHeader";
import UserPickerModal from "../components/UserPickerModal";
import AppText from "../components/AppText";
import Banner from "../components/Banner";
import Card from "../components/Card";
import IconBadge from "../components/IconBadge";
import { getInitials } from "../components/RosterScheduleCard";
import { formatShiftTime, formatShiftWindow } from "../utils/duration";
import { getFriendlyErrorMessage } from "../utils/error";
import {
  adjustScheduledDate,
  buildOverrideRequest,
  createDefaultScheduledWindow,
  describeOverride,
  describePolicyScope,
  DURATION_PRESETS,
  getScheduledWindowPresets,
  type BuildOverrideResult,
  type OverrideDirection,
  type OverrideWindow,
  type ScheduledWindowPreset,
} from "../oncall/overrideDraft";
import { describeScheduleScope } from "../oncall/overrideScope";
import type {
  CreateOnCallOverrideParams,
  OnCallStackParamList,
} from "../navigation/types";
import type { OnCallOverrideItem, ProjectUserItem } from "../api/types";

type CreateOverrideNavProp = NativeStackNavigationProp<
  OnCallStackParamList,
  "CreateOnCallOverride"
>;

type CreateOverrideRouteProp = RouteProp<
  OnCallStackParamList,
  "CreateOnCallOverride"
>;

/*
 * What the cover applies to: the schedule the sheet was opened from, every
 * policy in the project, or policies picked one by one.
 */
type CoverScope = "schedule" | "all" | "specific";

const COVER_SCOPE_LABELS: Readonly<Record<CoverScope, string>> = {
  schedule: "This schedule",
  all: "All policies",
  specific: "Specific policy",
};

/**
 * The shift window a "Get cover" tap carried in, or null when the sheet was
 * opened from "Cover for me" and the window is "now plus a duration".
 *
 * Unparseable params return null so they are never formatted as dates. The
 * submit handler also rejects them instead of changing the requested window.
 */
export function readPrefilledWindow(
  params: CreateOnCallOverrideParams | undefined,
): OverrideWindow | null {
  if (
    !params ||
    (params.startsAt === undefined && params.endsAt === undefined)
  ) {
    return null;
  }

  const startsAt: Date = new Date(params.startsAt ?? "");
  const endsAt: Date = new Date(params.endsAt ?? "");

  if (
    !Number.isFinite(startsAt.getTime()) ||
    !Number.isFinite(endsAt.getTime())
  ) {
    return null;
  }

  return { startsAt, endsAt };
}

/*
 * "I can't take this - somebody else has it."
 *
 * The whole screen is three decisions and a confirmation sentence, because it
 * is used in exactly two situations: you are about to get on a plane, or you
 * are already awake and cannot deal with the next page. Neither is a moment
 * for a date picker.
 *
 * Overrides start NOW and run for a preset number of hours. A future-dated
 * override is a planning task and belongs on the web, where a calendar is
 * usable - with one exception: "Get cover" on a shift card arrives here with
 * that shift's window already known, and then the sheet covers exactly that
 * shift (from now, if it has already started) and asks only who takes it.
 *
 * Opened from a schedule - a shift's "Get cover", or Who's on call - the
 * cover is for that schedule alone unless they pick otherwise (#16273):
 * covering one shift on Secondary must not change who Primary pages.
 * Opened from "Cover for me", it applies to every on-call policy in the
 * project, which takes a permission to add overrides over the whole
 * project. For someone whose permission covers only some policies, the
 * sheet offers what the server says they may cover instead, and arranges
 * the cover on each policy ticked. For someone who may cover none of it, or
 * may add no override at all, it says why in place of the form, before
 * anything is chosen.
 *
 * For someone who manages the user overrides of their own teams' people
 * only, the teammate is picked from those teams' people, and the picker
 * says which teams (issue #9883, as the Dashboard's pickers do).
 */
export default function CreateOnCallOverrideScreen(): React.JSX.Element {
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const now: number = useNow();
  const { successFeedback, errorFeedback, selectionFeedback } = useHaptics();
  const navigation: CreateOverrideNavProp =
    useNavigation<CreateOverrideNavProp>();
  const route: CreateOverrideRouteProp = useRoute<CreateOverrideRouteProp>();
  const prefill: CreateOnCallOverrideParams | undefined = route.params;
  const hasPrefilledShiftTimes: boolean = Boolean(
    prefill && (prefill.startsAt !== undefined || prefill.endsAt !== undefined),
  );
  const prefilledWindow: OverrideWindow | null =
    useMemo((): OverrideWindow | null => {
      return readPrefilledWindow(prefill);
    }, [prefill]);

  const { projectList } = useActiveProject();
  const currentUserId: string | null = useCurrentUserId();
  const overrides: ReturnType<typeof useOnCallOverrides> = useOnCallOverrides();

  /*
   * A prefilled shift is always MINE (the list only shows the signed-in
   * user's shifts), so the only direction that makes sense is handing it to
   * somebody else; the segmented control is not offered in that case.
   */
  const [direction, setDirection] = useState<OverrideDirection>(
    prefill?.initialDirection ?? "cover-me",
  );
  const [coverChoice, setCoverChoice] = useState<"person" | "rotation">(
    "person",
  );
  const projectId: string | null = projectList[0]?._id ?? null;
  const [counterpart, setCounterpart] = useState<ProjectUserItem | null>(() => {
    if (prefill?.initialCounterpart?.userId) {
      return {
        userId: prefill.initialCounterpart.userId,
        name: prefill.initialCounterpart.name ?? "",
        email: prefill.initialCounterpart.email ?? "",
      };
    }
    return null;
  });
  const [durationHours, setDurationHours] = useState<number>(4);
  const [scheduleMode, setScheduleMode] = useState<"now" | "later">("now");
  const [scheduledWindow, setScheduledWindow] = useState<OverrideWindow>(() => {
    return createDefaultScheduledWindow(Date.now());
  });
  // What they picked, or null: the narrowest of what is offered.
  const [pickedScope, setPickedScope] = useState<CoverScope | null>(null);
  const [selectedPolicyId, setSelectedPolicyId] = useState<string | null>(null);
  const [selectablePolicies, setSelectablePolicies] = useState<CoverPolicy[]>(
    [],
  );
  const [isLoadingSelectablePolicies, setIsLoadingSelectablePolicies] =
    useState<boolean>(false);
  const [selectablePoliciesError, setSelectablePoliciesError] =
    useState<boolean>(false);
  const [policyFetchNonce, setPolicyFetchNonce] = useState<number>(0);
  const [isPickerOpen, setIsPickerOpen] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);

  /*
   * The override a refusal for an overlap is about (#7897): offered to
   * edit instead, in this sheet's place, rather than only named.
   */
  const [conflict, setConflict] = useState<OnCallOverrideItem | null>(null);

  /*
   * Cover for a policy-variant shift names its policy. A global one applies
   * to every on-call policy in the project, and takes a permission to add
   * overrides over the whole project (oncall/globalOverrideAccess). For
   * someone whose permission covers only some policies, the sheet asks the
   * server which they may cover - of the shift's policies from Get cover,
   * else of the project's - and offers those, one override on each
   * (useCoverPolicies). Where it allows none, or cannot say (a server older
   * than the question), and for someone who may add no override at all, the
   * server would refuse the cover on Confirm, so the sheet says why in place
   * of the form.
   */
  const globalOverrideAccess: GlobalOverrideAccess =
    useGlobalOverrideAccess(projectId);
  const isOnSomePolicies: boolean =
    !prefill?.policyId && globalOverrideAccess === "limited";

  /*
   * The schedule the sheet was opened from, which the cover starts on.
   * Everyone who may add an override asks the server about it: one older
   * than overrides for one schedule would save the cover as a global
   * override, so it is offered only where the server names it.
   */
  const scheduleId: string | null =
    !prefill?.policyId && globalOverrideAccess !== "not-allowed"
      ? prefill?.scheduleId ?? null
      : null;
  const coverPolicies: CoverPoliciesState = useCoverPolicies({
    projectId,
    // A shift of another project is refused on Confirm, whatever it offers.
    enabled:
      (isOnSomePolicies || Boolean(scheduleId)) &&
      (!prefill || prefill.projectId === projectId),
    shiftPolicies: prefill ? prefill.policies ?? [] : undefined,
    shiftScheduleId: scheduleId,
  });
  const offeredPolicies: CoverPolicy[] =
    isOnSomePolicies && coverPolicies.status === "offered"
      ? coverPolicies.policies
      : [];
  const isOnSchedule: boolean =
    coverPolicies.status === "offered" && coverPolicies.isOnSchedule;
  const isCheckingScopes: boolean = coverPolicies.status === "checking";

  let lockReason: string | null = null;

  if (isOnSomePolicies) {
    if (!isOnSchedule && offeredPolicies.length === 0 && !isCheckingScopes) {
      lockReason =
        scheduleId && coverPolicies.status === "offered"
          ? SCHEDULE_OVERRIDE_LIMITED_REASON
          : GLOBAL_OVERRIDE_LIMITED_REASON;
    }
  } else if (!prefill?.policyId) {
    lockReason = getGlobalOverrideLockReason(globalOverrideAccess);
  }

  /*
   * What the cover may apply to, the narrowest first: the schedule it was
   * opened from, then every policy, or the policies one by one. A
   * policy-variant shift is its policy's, with nothing to pick.
   */
  const offeredScopes: CoverScope[] = [];

  if (isOnSchedule) {
    offeredScopes.push("schedule");
  }

  if (!prefill?.policyId && !isOnSomePolicies) {
    offeredScopes.push("all", "specific");
  } else if (offeredPolicies.length > 0) {
    offeredScopes.push("specific");
  }

  const scope: CoverScope | null =
    pickedScope && offeredScopes.includes(pickedScope)
      ? pickedScope
      : offeredScopes[0] ?? null;

  // The policies are ticked for someone limited to them, and picked from by anyone else.
  const isTickingPolicies: boolean = isOnSomePolicies && scope === "specific";
  const isPickingPolicy: boolean = !isOnSomePolicies && scope === "specific";

  // The offered policies unticked: every one is ticked to start with.
  const [untickedPolicyIds, setUntickedPolicyIds] = useState<string[]>([]);
  const pickedPolicies: CoverPolicy[] = offeredPolicies.filter(
    (policy: CoverPolicy): boolean => {
      return !untickedPolicyIds.includes(policy.policyId);
    },
  );

  /*
   * The policies a Confirm has arranged the cover on so far: one that
   * failed part way, tried again, arranges the rest only.
   */
  const savedPolicyIds: React.MutableRefObject<Set<string>> = useRef<
    Set<string>
  >(new Set<string>());

  /*
   * For someone who manages the user overrides of their own teams' people
   * only (Manage On-Call Policy User Overrides for Own Team, issue #9883):
   * the server refuses cover from or for anybody else, so the picker offers
   * only the accepted members of the teams that give them the permission,
   * and says which teams above the list (oncall/overrideTeamAccess). Asked
   * as the cover is added: global, or on a policy or a schedule. Everyone
   * else picks from the whole project, as before.
   */
  const teamLimit: OverrideTeamLimit | null = useOverrideTeamLimits(projectId)(
    "create",
    scope === "all",
  );
  const teamPeople: OverrideTeamPeopleState = useOverrideTeamPeople({
    projectId,
    teamIds: teamLimit ? teamLimit.teamIds : null,
  });
  const projectUsers: ReturnType<typeof useProjectUsers> = useProjectUsers(
    teamLimit ? null : projectId,
  );

  // Whom the picker offers: the teams' people, or the project's.
  const people: {
    users: ProjectUserItem[];
    isLoading: boolean;
    isError: boolean;
    refetch: () => Promise<void>;
  } = teamLimit ? teamPeople : projectUsers;
  const { refreshing: isRetryingUsers, onRefresh: retryUsers } = useRefresh(
    people.refetch,
  );

  const prevProjectIdRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(projectId);

  /*
   * Changing project invalidates the person: the picker lists that project's
   * members, and an override naming somebody who is not in the project would
   * be rejected server-side after the user had already stopped reading.
   */
  useEffect((): void => {
    if (prevProjectIdRef.current !== projectId) {
      prevProjectIdRef.current = projectId;
      setCounterpart(null);
      setIsPickerOpen(false);
      setError(null);
      setUntickedPolicyIds([]);
      setPickedScope(null);
      setSelectedPolicyId(null);
      setSelectablePolicies([]);
    }
    savedPolicyIds.current = new Set<string>();
  }, [projectId]);

  /*
   * Any change to the override inputs invalidates partial multi-policy save
   * progress so a retry after editing never skips a policy under old inputs.
   */
  const scheduledStartMs: number = scheduledWindow.startsAt.getTime();
  const scheduledEndMs: number = scheduledWindow.endsAt.getTime();
  useEffect((): void => {
    savedPolicyIds.current = new Set<string>();
  }, [
    direction,
    coverChoice,
    counterpart?.userId,
    durationHours,
    scheduleMode,
    scheduledStartMs,
    scheduledEndMs,
    scope,
    selectedPolicyId,
    prefill,
  ]);

  /*
   * Optional policy targeting for responders with global override access:
   * policies are loaded lazily only if they switch to "Specific policy".
   */
  useEffect((): (() => void) | void => {
    if (!isPickingPolicy || !projectId) {
      return;
    }

    let cancelled: boolean = false;
    setIsLoadingSelectablePolicies(true);
    setSelectablePoliciesError(false);

    fetchCoverPolicies(projectId)
      .then((policies: CoverPolicy[]) => {
        if (cancelled) {
          return;
        }
        setSelectablePolicies(policies);
        setSelectedPolicyId((current: string | null) => {
          if (
            current &&
            policies.some((p: CoverPolicy) => {
              return p.policyId === current;
            })
          ) {
            return current;
          }
          return policies[0]?.policyId ?? null;
        });
      })
      .catch(() => {
        if (!cancelled) {
          setSelectablePoliciesError(true);
        }
      })
      .finally(() => {
        if (!cancelled) {
          setIsLoadingSelectablePolicies(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [isPickingPolicy, projectId, policyFetchNonce]);

  const useRotation: boolean =
    direction === "cover-me" && coverChoice === "rotation";

  const counterpartName: string = counterpart
    ? counterpart.name || counterpart.email
    : "a teammate";

  // The line under the preview when the cover is not for every policy.
  let scopeSentence: string | null = null;

  if (scope === "schedule") {
    scopeSentence = prefill?.scheduleName
      ? `${describeScheduleScope(prefill.scheduleName)}.`
      : "Only on this schedule.";
  } else if (isTickingPolicies && pickedPolicies.length > 0) {
    scopeSentence = describePolicyScope(
      pickedPolicies.map((policy: CoverPolicy): string => {
        return policy.policyName;
      }),
    );
  } else if (isPickingPolicy) {
    const picked: CoverPolicy | undefined = selectablePolicies.find(
      (policy: CoverPolicy): boolean => {
        return policy.policyId === selectedPolicyId;
      },
    );

    scopeSentence = picked ? describePolicyScope([picked.policyName]) : null;
  }

  const activeWindow: OverrideWindow | null =
    prefilledWindow ?? (scheduleMode === "later" ? scheduledWindow : null);

  const windowLabel: string | null = useMemo((): string | null => {
    if (prefilledWindow) {
      const range: string | null = formatShiftWindow(
        prefilledWindow.startsAt.toISOString(),
        prefilledWindow.endsAt.toISOString(),
      );

      const scheduleLabel: string = prefill?.scheduleName
        ? ` on ${prefill.scheduleName}`
        : "";

      return range
        ? `for your shift${scheduleLabel} (${range})`
        : `for your shift${scheduleLabel}`;
    }

    if (scheduleMode === "later") {
      const range: string | null = formatShiftWindow(
        scheduledWindow.startsAt.toISOString(),
        scheduledWindow.endsAt.toISOString(),
      );
      return range ? `from ${range}` : "for your scheduled window";
    }

    return null;
  }, [prefilledWindow, prefill?.scheduleName, scheduleMode, scheduledWindow]);

  const previewSentence: string = describeOverride(
    direction,
    counterpartName,
    durationHours,
    windowLabel,
    useRotation,
  );

  const scheduledPresets: ScheduledWindowPreset[] =
    useMemo((): ScheduledWindowPreset[] => {
      return getScheduledWindowPresets(now);
    }, [now]);

  const endsAtLabel: string | null = useMemo(() => {
    if (activeWindow) {
      return formatShiftTime(activeWindow.endsAt.toISOString());
    }

    return formatShiftTime(
      new Date(now + durationHours * 60 * 60 * 1000).toISOString(),
    );
  }, [durationHours, activeWindow, now]);

  const startsNow: boolean =
    !activeWindow || activeWindow.startsAt.getTime() <= now;

  const updateScheduledStart: (deltaMinutes: number) => void = (
    deltaMinutes: number,
  ): void => {
    selectionFeedback();
    setError(null);
    setScheduledWindow((prev: OverrideWindow): OverrideWindow => {
      const nextStart: Date = adjustScheduledDate(prev.startsAt, deltaMinutes);
      const minStartMs: number = Date.now() + 5 * 60 * 1000;
      const clampedStart: Date =
        nextStart.getTime() < minStartMs
          ? adjustScheduledDate(new Date(minStartMs), 0)
          : nextStart;
      const nextEnd: Date =
        prev.endsAt.getTime() <= clampedStart.getTime()
          ? adjustScheduledDate(clampedStart, 60)
          : prev.endsAt;
      return { startsAt: clampedStart, endsAt: nextEnd };
    });
  };

  const updateScheduledEnd: (deltaMinutes: number) => void = (
    deltaMinutes: number,
  ): void => {
    selectionFeedback();
    setError(null);
    setScheduledWindow((prev: OverrideWindow): OverrideWindow => {
      const nextEnd: Date = adjustScheduledDate(prev.endsAt, deltaMinutes);
      const minEndMs: number = prev.startsAt.getTime() + 30 * 60 * 1000;
      const clampedEnd: Date =
        nextEnd.getTime() < minEndMs ? new Date(minEndMs) : nextEnd;
      return { startsAt: prev.startsAt, endsAt: clampedEnd };
    });
  };

  const onSubmit: () => Promise<void> = async (): Promise<void> => {
    setError(null);
    setConflict(null);

    if (lockReason) {
      setError(lockReason);
      errorFeedback();
      return;
    }

    if (hasPrefilledShiftTimes && !prefilledWindow) {
      setError(
        "This shift's times could not be read. Return to On call and choose the shift again.",
      );
      errorFeedback();
      return;
    }

    if (prefill && prefill.projectId !== projectId) {
      setError(
        "This shift belongs to another project. Return to On call and choose a shift in the selected project.",
      );
      errorFeedback();
      return;
    }

    if (isPickingPolicy && !selectedPolicyId) {
      setError("Choose an on-call policy, or switch back to All policies.");
      errorFeedback();
      return;
    }

    const result: BuildOverrideResult = buildOverrideRequest(
      {
        direction,
        projectId,
        counterpartUserId: counterpart?.userId ?? null,
        useRotation,
        durationHours,
        window: activeWindow,
        onCallDutyPolicyScheduleId: scope === "schedule" ? scheduleId : null,
        onCallDutyPolicyId:
          prefill?.policyId ?? (isPickingPolicy ? selectedPolicyId : null),
      },
      currentUserId,
      Date.now(),
    );

    if (!result.ok) {
      setError(result.reason);
      errorFeedback();
      return;
    }

    /*
     * Somebody the picker no longer offers - picked before the server said
     * whom the person may name: the server's own refusal, before anything
     * is sent.
     */
    const teamRefusal: string | null = useRotation
      ? null
      : getOverrideTeamPersonRefusal({
          role: direction === "cover-me" ? "cover" : "away",
          limit: teamLimit,
          memberIds: teamLimit
            ? getMemberIdsOfTeams(teamPeople.membersByTeam, teamLimit.teamIds)
            : null,
          userId: counterpart?.userId,
        });

    if (teamRefusal) {
      setError(teamRefusal);
      errorFeedback();
      return;
    }

    if (isTickingPolicies && pickedPolicies.length === 0) {
      setError("Tick at least one on-call policy.");
      errorFeedback();
      return;
    }

    // The policy an add is about when it fails: the one ticked, or the sheet's.
    let failedPolicyId: string | null = result.input.onCallDutyPolicyId || null;

    try {
      if (isTickingPolicies) {
        // One override on each policy ticked, one after another.
        for (const policy of pickedPolicies) {
          if (savedPolicyIds.current.has(policy.policyId)) {
            continue;
          }

          failedPolicyId = policy.policyId;

          try {
            await overrides.createOverride({
              ...result.input,
              onCallDutyPolicyId: policy.policyId,
            });
          } catch (err: unknown) {
            /*
             * With more than one policy ticked, a refusal says which policy
             * it is about: the server's own words ("already covered ... on
             * this policy") name none.
             */
            throw pickedPolicies.length > 1
              ? new Error(
                  `${policy.policyName}: ${getFriendlyErrorMessage(err)}`,
                )
              : err;
          }
          savedPolicyIds.current.add(policy.policyId);
        }
      } else {
        await overrides.createOverride(result.input);
      }

      successFeedback();
      navigation.goBack();
    } catch (err: unknown) {
      const message: string = getFriendlyErrorMessage(err);
      setError(message);
      errorFeedback();

      // Refused for an overlap: that override, to edit instead.
      if (isOverlapRefusal(message) && projectId) {
        setConflict(
          await findOverlapConflict({
            project: {
              projectId: projectId,
              projectName: projectList[0]?.name ?? "",
            },
            candidate: {
              overrideUserId: result.input.overrideUserId,
              routeAlertsToUserId: result.input.routeAlertsToUserId,
              onCallDutyPolicyId: failedPolicyId,
              onCallDutyPolicyScheduleId:
                result.input.onCallDutyPolicyScheduleId,
              startsAt: result.input.startsAt,
              endsAt: result.input.endsAt,
            },
          }),
        );
      }
    }
  };

  const prefilledRange: string | null = prefilledWindow
    ? formatShiftWindow(
        prefilledWindow.startsAt.toISOString(),
        prefilledWindow.endsAt.toISOString(),
      )
    : null;

  const prefilledShiftCard: React.JSX.Element | null = prefilledWindow ? (
    <Card testID="prefilled-shift" variant="tinted">
      <View
        style={{
          flexDirection: "row",
          alignItems: "flex-start",
          gap: spacing.md,
        }}
      >
        <IconBadge
          name="calendar-outline"
          color={theme.colors.actionPrimary}
          background={theme.colors.backgroundElevated}
        />
        <View style={{ flex: 1, gap: spacing.xxs }}>
          <AppText variant="footnote" tone="secondary">
            Cover for my shift
          </AppText>
          <AppText variant="title3">
            {prefill?.scheduleName ?? "On-call shift"}
          </AppText>
          {prefilledRange ? (
            <AppText variant="subhead" tone="secondary">
              {prefilledRange}
            </AppText>
          ) : null}
        </View>
      </View>
    </Card>
  ) : null;

  /*
   * Asking the server what someone limited to some policies may cover: the
   * shift being covered, if there is one, and a line saying so - nothing to
   * choose yet. Anybody else can already say who covers while it answers.
   */
  if (isOnSomePolicies && isCheckingScopes) {
    return (
      <ScrollView
        testID="create-override-scroll"
        contentInsetAdjustmentBehavior="automatic"
        style={{ backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={{
          padding: spacing.xl,
          ...gutters,
          paddingBottom: bottomPadding,
        }}
      >
        <ScreenIntro
          title={prefilledWindow ? "Cover this shift" : "Arrange coverage"}
        />
        {prefilledShiftCard}
        <Banner
          testID="override-checking-policies"
          tone="info"
          message="Checking where you can arrange cover…"
          style={prefilledShiftCard ? { marginTop: spacing.xxl } : undefined}
        />
      </ScrollView>
    );
  }

  /*
   * Locked: the shift being covered, if there is one, and why it cannot be
   * covered from here - nothing to choose, and nothing to confirm.
   */
  if (lockReason) {
    return (
      <ScrollView
        testID="create-override-scroll"
        contentInsetAdjustmentBehavior="automatic"
        style={{ backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={{
          padding: spacing.xl,
          ...gutters,
          paddingBottom: bottomPadding,
        }}
      >
        <ScreenIntro
          title={prefilledWindow ? "Cover this shift" : "Arrange coverage"}
        />
        {prefilledShiftCard}
        <Banner
          testID="override-locked"
          tone="warning"
          title="Cover can't be arranged here"
          message={lockReason}
          style={prefilledShiftCard ? { marginTop: spacing.xxl } : undefined}
        />
      </ScrollView>
    );
  }

  return (
    <>
      <ScrollView
        testID="create-override-scroll"
        contentInsetAdjustmentBehavior="automatic"
        style={{ backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={{
          padding: spacing.xl,
          ...gutters,
          paddingBottom: bottomPadding,
        }}
        keyboardShouldPersistTaps="handled"
      >
        <ScreenIntro
          title={prefilledWindow ? "Cover this shift" : "Arrange coverage"}
          description="A clear handoff, for exactly as long as you need."
        />

        {prefilledShiftCard ?? (
          <View>
            <SectionHeader title="Coverage type" />
            <SegmentedControl<OverrideDirection>
              style={{ marginHorizontal: 0, marginTop: 0, marginBottom: 0 }}
              segments={[
                { key: "cover-me", label: "Cover for me" },
                { key: "take-over", label: "I'll take over" },
              ]}
              selected={direction}
              onSelect={(key: OverrideDirection) => {
                selectionFeedback();
                setDirection(key);
                if (key === "take-over") {
                  setCoverChoice("person");
                }
                setError(null);
              }}
            />
          </View>
        )}

        <View style={{ marginTop: spacing.xxl }}>
          <SectionHeader
            title={
              prefilledWindow
                ? "Who will cover this shift?"
                : direction === "cover-me"
                  ? "Who will cover for you?"
                  : "Who are you covering for?"
            }
          />
          {direction === "cover-me" ? (
            <SegmentedControl<"person" | "rotation">
              style={{
                marginHorizontal: 0,
                marginTop: 0,
                marginBottom: spacing.md,
              }}
              segments={[
                { key: "person", label: "A teammate" },
                { key: "rotation", label: "The rotation" },
              ]}
              selected={coverChoice}
              onSelect={(key: "person" | "rotation") => {
                selectionFeedback();
                setCoverChoice(key);
                setError(null);
              }}
            />
          ) : null}
          {useRotation ? (
            <Card testID="create-override-rotation-covers" variant="outlined">
              <View
                style={{
                  flexDirection: "row",
                  alignItems: "flex-start",
                  gap: spacing.md,
                }}
              >
                <IconBadge
                  name="repeat-outline"
                  color={theme.colors.actionPrimary}
                />
                <View style={{ flex: 1, gap: spacing.xxs }}>
                  <AppText variant="headline">
                    Next person in the rotation
                  </AppText>
                  <AppText variant="footnote" tone="secondary">
                    Skip your turns during this window: each turn goes to the
                    next person in the rotation who is not away.
                  </AppText>
                </View>
              </View>
            </Card>
          ) : (
            <>
              <Card
                testID="open-user-picker"
                accessibilityLabel={
                  counterpart
                    ? `Selected ${counterpartName}. Tap to change.`
                    : "Choose a teammate"
                }
                onPress={() => {
                  if (!people.isError) {
                    setIsPickerOpen(true);
                  }
                }}
                padding={spacing.md + 2}
              >
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    gap: spacing.md,
                    minHeight: 44,
                  }}
                >
                  <View
                    style={{
                      width: 40,
                      height: 40,
                      borderRadius: 20,
                      alignItems: "center",
                      justifyContent: "center",
                      backgroundColor: counterpart
                        ? theme.colors.actionPrimary
                        : theme.colors.cardAccent,
                    }}
                  >
                    {counterpart ? (
                      <AppText
                        variant="subhead"
                        weight="700"
                        color={theme.colors.textInverse}
                      >
                        {getInitials(counterpartName)}
                      </AppText>
                    ) : (
                      <Ionicons
                        name="person-add-outline"
                        size={19}
                        color={theme.colors.actionPrimary}
                      />
                    )}
                  </View>
                  <View style={{ flex: 1, gap: spacing.xxs }}>
                    <AppText
                      variant="headline"
                      color={
                        counterpart
                          ? theme.colors.textPrimary
                          : theme.colors.actionPrimary
                      }
                    >
                      {counterpart ? counterpartName : "Choose a teammate"}
                    </AppText>
                    <AppText
                      testID="coverage-project-name"
                      variant="footnote"
                      tone="secondary"
                    >
                      {projectList[0]?.name ?? "No project available"}
                    </AppText>
                  </View>
                  {counterpart ? (
                    <AppText variant="subhead" weight="600" tone="accent">
                      Change
                    </AppText>
                  ) : null}
                  <Ionicons
                    name="chevron-forward"
                    size={18}
                    color={theme.colors.textTertiary}
                  />
                </View>
              </Card>
              {people.isError ? (
                <View
                  testID="coverage-teammates-error"
                  accessibilityRole="alert"
                  style={{
                    marginTop: spacing.md,
                    padding: spacing.lg,
                    borderRadius: radius.lg,
                    backgroundColor: theme.colors.statusErrorBg,
                    gap: spacing.md,
                  }}
                >
                  <View
                    style={{
                      flexDirection: "row",
                      alignItems: "flex-start",
                      gap: spacing.md,
                    }}
                  >
                    <Ionicons
                      name="cloud-offline-outline"
                      size={20}
                      color={theme.colors.statusError}
                      style={{ marginTop: 1 }}
                    />
                    <AppText
                      variant="subhead"
                      color={theme.colors.statusError}
                      style={{ flex: 1 }}
                    >
                      Could not load your teammates. Try again to choose who
                      will handle this coverage.
                    </AppText>
                  </View>
                  <GradientButton
                    testID="retry-coverage-teammates"
                    label="Retry loading teammates"
                    icon="refresh-outline"
                    variant="secondary"
                    size="sm"
                    loading={isRetryingUsers}
                    onPress={retryUsers}
                  />
                </View>
              ) : null}
            </>
          )}
        </View>

        {scheduleId && isCheckingScopes ? (
          <View
            testID="cover-scope-checking"
            style={{ marginTop: spacing.xxl }}
          >
            <SectionHeader title="Applies to" />
            <AppText variant="footnote" tone="secondary">
              Checking where you can arrange cover…
            </AppText>
          </View>
        ) : offeredScopes.length > 1 || scope === "schedule" ? (
          <View testID="cover-scope" style={{ marginTop: spacing.xxl }}>
            <SectionHeader title="Applies to" />
            {offeredScopes.length > 1 ? (
              <SegmentedControl<CoverScope>
                style={{ marginHorizontal: 0, marginTop: 0, marginBottom: 0 }}
                segments={offeredScopes.map(
                  (key: CoverScope): { key: CoverScope; label: string } => {
                    return { key: key, label: COVER_SCOPE_LABELS[key] };
                  },
                )}
                selected={scope as CoverScope}
                onSelect={(key: CoverScope) => {
                  selectionFeedback();
                  setPickedScope(key);
                  setError(null);
                }}
              />
            ) : (
              <Card testID="cover-scope-only" padding={spacing.md + 2}>
                <AppText variant="headline">
                  {COVER_SCOPE_LABELS.schedule}
                </AppText>
              </Card>
            )}
            {scheduleId && scope !== "specific" ? (
              <AppText
                testID="cover-scope-reach"
                variant="footnote"
                tone="secondary"
                style={{ marginTop: spacing.sm, marginHorizontal: spacing.xs }}
              >
                {scope === "schedule"
                  ? `Only ${prefill?.scheduleName || "this schedule"}. Other schedules stay as they are.`
                  : "Every schedule and every on-call policy, not only this schedule."}
              </AppText>
            ) : null}
            {isPickingPolicy ? (
              <View style={{ marginTop: spacing.md, gap: spacing.sm }}>
                {isLoadingSelectablePolicies ? (
                  <AppText variant="footnote" tone="secondary">
                    Loading on-call policies…
                  </AppText>
                ) : selectablePoliciesError ? (
                  <Banner
                    testID="optional-policies-error"
                    tone="danger"
                    message="Could not load on-call policies."
                    actionLabel="Retry"
                    onAction={() => {
                      setPolicyFetchNonce((n: number) => {
                        return n + 1;
                      });
                    }}
                  />
                ) : selectablePolicies.length === 0 ? (
                  <AppText variant="footnote" tone="secondary">
                    No on-call policies found in this project.
                  </AppText>
                ) : (
                  selectablePolicies.map((policy: CoverPolicy) => {
                    const isSelected: boolean =
                      selectedPolicyId === policy.policyId;
                    return (
                      <Pressable
                        key={policy.policyId}
                        testID={`optional-policy-${policy.policyId}`}
                        accessibilityRole="radio"
                        accessibilityLabel={policy.policyName}
                        accessibilityState={{ selected: isSelected }}
                        onPress={() => {
                          selectionFeedback();
                          setSelectedPolicyId(policy.policyId);
                          setError(null);
                        }}
                        style={({
                          pressed,
                        }: {
                          pressed: boolean;
                        }): ViewStyle => {
                          return {
                            flexDirection: "row",
                            alignItems: "center",
                            gap: spacing.md,
                            minHeight: touchTarget,
                            paddingHorizontal: spacing.lg,
                            paddingVertical: spacing.sm,
                            borderRadius: radius.md,
                            borderWidth: 1,
                            borderColor: isSelected
                              ? theme.colors.actionPrimary
                              : theme.colors.borderSubtle,
                            backgroundColor: isSelected
                              ? theme.colors.cardAccent
                              : pressed
                                ? theme.colors.backgroundTertiary
                                : theme.colors.backgroundElevated,
                          };
                        }}
                      >
                        <Ionicons
                          name={
                            isSelected ? "radio-button-on" : "radio-button-off"
                          }
                          size={20}
                          color={
                            isSelected
                              ? theme.colors.actionPrimary
                              : theme.colors.textTertiary
                          }
                        />
                        <AppText
                          variant="subhead"
                          weight="600"
                          style={{ flex: 1 }}
                        >
                          {policy.policyName}
                        </AppText>
                      </Pressable>
                    );
                  })
                )}
              </View>
            ) : null}
          </View>
        ) : null}

        {isTickingPolicies ? (
          <View testID="cover-policies" style={{ marginTop: spacing.xxl }}>
            <SectionHeader
              title={
                offeredPolicies.length === 1
                  ? "On-call policy"
                  : "On-call policies"
              }
            />
            {offeredPolicies.length === 1 ? (
              <Card testID="cover-policy-only" padding={spacing.md + 2}>
                <AppText variant="headline">
                  {offeredPolicies[0]!.policyName}
                </AppText>
              </Card>
            ) : (
              offeredPolicies.map((policy: CoverPolicy) => {
                const isTicked: boolean = !untickedPolicyIds.includes(
                  policy.policyId,
                );

                return (
                  <Pressable
                    key={policy.policyId}
                    testID={`cover-policy-${policy.policyId}`}
                    accessibilityRole="checkbox"
                    accessibilityLabel={policy.policyName}
                    accessibilityState={{ checked: isTicked }}
                    aria-checked={isTicked}
                    onPress={(): void => {
                      selectionFeedback();
                      setError(null);
                      setUntickedPolicyIds((unticked: string[]): string[] => {
                        return isTicked
                          ? [...unticked, policy.policyId]
                          : unticked.filter((id: string): boolean => {
                              return id !== policy.policyId;
                            });
                      });
                    }}
                    style={({ pressed }: { pressed: boolean }): ViewStyle => {
                      return {
                        flexDirection: "row",
                        alignItems: "center",
                        gap: spacing.md,
                        minHeight: touchTarget,
                        paddingHorizontal: spacing.lg,
                        paddingVertical: spacing.sm,
                        marginBottom: spacing.sm,
                        borderRadius: radius.md,
                        borderWidth: 1,
                        borderColor: theme.colors.borderSubtle,
                        backgroundColor: pressed
                          ? theme.colors.backgroundTertiary
                          : theme.colors.backgroundElevated,
                      };
                    }}
                  >
                    <Ionicons
                      name={isTicked ? "checkbox" : "square-outline"}
                      size={22}
                      color={
                        isTicked
                          ? theme.colors.actionPrimary
                          : theme.colors.textTertiary
                      }
                    />
                    <AppText variant="subhead" weight="600" style={{ flex: 1 }}>
                      {policy.policyName}
                    </AppText>
                  </Pressable>
                );
              })
            )}
            <AppText
              variant="footnote"
              tone="secondary"
              style={{ marginTop: spacing.sm, marginHorizontal: spacing.xs }}
            >
              {offeredPolicies.length === 1
                ? "Your permission to add user overrides covers only this policy, so the cover applies to it alone."
                : "Your permission to add user overrides covers only these policies. The cover applies to each one ticked."}
            </AppText>
          </View>
        ) : null}

        {!prefilledWindow ? (
          <View style={{ marginTop: spacing.xxl }}>
            <SectionHeader title="When?" />
            <SegmentedControl<"now" | "later">
              style={{ marginHorizontal: 0, marginTop: 0, marginBottom: 0 }}
              segments={[
                { key: "now", label: "Start now" },
                { key: "later", label: "Schedule for later" },
              ]}
              selected={scheduleMode}
              onSelect={(nextMode: "now" | "later") => {
                selectionFeedback();
                setScheduleMode(nextMode);
                if (nextMode === "later") {
                  setScheduledWindow(createDefaultScheduledWindow(Date.now()));
                }
                setError(null);
              }}
            />

            {scheduleMode === "now" ? (
              <View style={{ marginTop: spacing.xl }}>
                <SectionHeader title="How long?" />
                <View
                  style={{
                    flexDirection: "row",
                    flexWrap: "wrap",
                    gap: spacing.sm,
                  }}
                >
                  {DURATION_PRESETS.map(
                    (preset: { label: string; hours: number }) => {
                      const isSelected: boolean =
                        preset.hours === durationHours;
                      return (
                        <Pressable
                          key={preset.hours}
                          testID={`duration-${preset.hours}`}
                          accessibilityRole="button"
                          accessibilityLabel={`Override lasts ${preset.label}`}
                          {...getToggleAccessibilityProps(isSelected)}
                          onPress={() => {
                            selectionFeedback();
                            setDurationHours(preset.hours);
                            setError(null);
                          }}
                          style={({
                            pressed,
                          }: {
                            pressed: boolean;
                          }): ViewStyle => {
                            return {
                              flexGrow: 1,
                              flexBasis: "28%",
                              paddingVertical: spacing.md,
                              paddingHorizontal: spacing.sm,
                              minHeight: touchTarget,
                              alignItems: "center",
                              justifyContent: "center",
                              borderRadius: radius.md,
                              borderWidth: 1,
                              borderColor: isSelected
                                ? theme.colors.actionPrimary
                                : theme.colors.borderDefault,
                              backgroundColor: pressed
                                ? theme.colors.backgroundTertiary
                                : isSelected
                                  ? theme.colors.cardAccent
                                  : theme.colors.backgroundElevated,
                            };
                          }}
                        >
                          <AppText
                            variant="subhead"
                            weight={isSelected ? "600" : "500"}
                            color={
                              isSelected
                                ? theme.colors.actionPrimary
                                : theme.colors.textPrimary
                            }
                          >
                            {preset.label}
                          </AppText>
                        </Pressable>
                      );
                    },
                  )}
                </View>
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "flex-start",
                    gap: spacing.xs + 2,
                    marginTop: spacing.md,
                    marginHorizontal: spacing.xs,
                  }}
                >
                  <Ionicons
                    name="information-circle-outline"
                    size={16}
                    color={theme.colors.textTertiary}
                    style={{ marginTop: 1 }}
                  />
                  <AppText
                    variant="footnote"
                    tone="secondary"
                    style={{ flex: 1 }}
                  >
                    Starts when you confirm. Your usual routing resumes
                    automatically when coverage ends.
                  </AppText>
                </View>
              </View>
            ) : (
              <View
                testID="future-override-schedule"
                style={{ marginTop: spacing.xl, gap: spacing.md }}
              >
                <View
                  testID="future-override-presets"
                  style={{
                    flexDirection: "row",
                    flexWrap: "wrap",
                    gap: spacing.sm,
                  }}
                >
                  {scheduledPresets.map((preset: ScheduledWindowPreset) => {
                    return (
                      <Pressable
                        key={preset.key}
                        testID={`override-preset-${preset.key}`}
                        accessibilityRole="button"
                        accessibilityLabel={`Schedule ${preset.label}`}
                        onPress={() => {
                          selectionFeedback();
                          setError(null);
                          setScheduledWindow(preset.window);
                        }}
                        style={({
                          pressed,
                        }: {
                          pressed: boolean;
                        }): ViewStyle => {
                          return {
                            flexGrow: 1,
                            minHeight: 48,
                            paddingHorizontal: spacing.md,
                            paddingVertical: spacing.sm,
                            borderRadius: radius.md,
                            borderWidth: 1,
                            borderColor: theme.colors.borderDefault,
                            alignItems: "center",
                            justifyContent: "center",
                            backgroundColor: pressed
                              ? theme.colors.backgroundTertiary
                              : theme.colors.backgroundElevated,
                          };
                        }}
                      >
                        <AppText variant="footnote" weight="600" tone="accent">
                          {preset.label}
                        </AppText>
                      </Pressable>
                    );
                  })}
                </View>
                {(
                  [
                    {
                      key: "start" as const,
                      label: "Starts",
                      date: scheduledWindow.startsAt,
                      onAdjust: updateScheduledStart,
                    },
                    {
                      key: "end" as const,
                      label: "Ends",
                      date: scheduledWindow.endsAt,
                      onAdjust: updateScheduledEnd,
                    },
                  ] as const
                ).map(
                  (boundary: {
                    key: "start" | "end";
                    label: string;
                    date: Date;
                    onAdjust: (deltaMinutes: number) => void;
                  }) => {
                    return (
                      <Card
                        key={boundary.key}
                        testID={`override-${boundary.key}-card`}
                        style={{ gap: spacing.md }}
                      >
                        <View
                          style={{
                            flexDirection: "row",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: spacing.sm,
                          }}
                        >
                          <AppText variant="subhead" tone="secondary">
                            {boundary.label}
                          </AppText>
                          <AppText
                            testID={`override-${boundary.key}-value`}
                            variant="headline"
                          >
                            {formatShiftTime(boundary.date.toISOString()) ??
                              boundary.date.toDateString()}
                          </AppText>
                        </View>
                        <View
                          style={{
                            flexDirection: "row",
                            flexWrap: "wrap",
                            gap: spacing.xs,
                          }}
                        >
                          {(
                            [
                              { label: "-1 day", delta: -24 * 60 },
                              { label: "+1 day", delta: 24 * 60 },
                              { label: "-1 hr", delta: -60 },
                              { label: "+1 hr", delta: 60 },
                              { label: "-30m", delta: -30 },
                              { label: "+30m", delta: 30 },
                            ] as const
                          ).map((step: { label: string; delta: number }) => {
                            return (
                              <Pressable
                                key={step.label}
                                testID={`override-${boundary.key}-adjust-${step.delta}`}
                                accessibilityRole="button"
                                accessibilityLabel={`${boundary.label} ${step.label}`}
                                onPress={() => {
                                  boundary.onAdjust(step.delta);
                                }}
                                style={({
                                  pressed,
                                }: {
                                  pressed: boolean;
                                }): ViewStyle => {
                                  return {
                                    flexGrow: 1,
                                    minWidth: 72,
                                    minHeight: 48,
                                    paddingHorizontal: spacing.sm,
                                    paddingVertical: spacing.xs,
                                    borderRadius: radius.sm,
                                    borderWidth: 1,
                                    borderColor: theme.colors.borderDefault,
                                    alignItems: "center",
                                    justifyContent: "center",
                                    backgroundColor: pressed
                                      ? theme.colors.backgroundTertiary
                                      : theme.colors.backgroundPrimary,
                                  };
                                }}
                              >
                                <AppText variant="footnote" weight="600">
                                  {step.label}
                                </AppText>
                              </Pressable>
                            );
                          })}
                        </View>
                      </Card>
                    );
                  },
                )}
              </View>
            )}
          </View>
        ) : null}

        <Card
          testID="override-preview"
          variant="tinted"
          style={{ marginTop: spacing.xxl }}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.sm,
            }}
          >
            <Ionicons
              name="eye-outline"
              size={16}
              color={theme.colors.actionPrimary}
            />
            <AppText variant="footnote" weight="600" tone="accent">
              Review your coverage
            </AppText>
          </View>
          <AppText variant="title3" style={{ marginTop: spacing.sm }}>
            {previewSentence}
          </AppText>
          {scopeSentence ? (
            <AppText
              testID="override-preview-scope"
              variant="subhead"
              tone="secondary"
              style={{ marginTop: spacing.xs }}
            >
              {scopeSentence}
            </AppText>
          ) : null}
          {endsAtLabel ? (
            <View
              style={{
                flexDirection: "row",
                alignItems: "flex-start",
                gap: spacing.xs + 2,
                marginTop: spacing.sm,
              }}
            >
              <Ionicons
                name="time-outline"
                size={15}
                color={theme.colors.textSecondary}
                style={{ marginTop: 3 }}
              />
              <AppText variant="subhead" tone="secondary" style={{ flex: 1 }}>
                {startsNow
                  ? `Starts now, ends ${endsAtLabel}.`
                  : `Starts ${formatShiftTime(activeWindow?.startsAt.toISOString() ?? null) ?? "with the shift"}, ends ${endsAtLabel}.`}
              </AppText>
            </View>
          ) : null}
        </Card>

        {error ? (
          <Banner
            testID="override-error"
            tone="danger"
            message={error}
            actionLabel={conflict ? "Edit that override" : undefined}
            onAction={
              conflict
                ? () => {
                    navigation.replace("EditOnCallOverride", {
                      override: conflict,
                    });
                  }
                : undefined
            }
            style={{ marginTop: spacing.lg }}
          />
        ) : null}

        <GradientButton
          testID="submit-override"
          label="Confirm coverage"
          icon="checkmark-circle-outline"
          loading={overrides.isCreating || isCheckingScopes}
          onPress={onSubmit}
          style={{ marginTop: spacing.xl }}
        />
      </ScrollView>
      <UserPickerModal
        visible={isPickerOpen && !people.isError}
        title={
          direction === "cover-me" ? "Route my pages to" : "Take over from"
        }
        users={people.users}
        isLoading={people.isLoading}
        hint={
          teamLimit && teamPeople.teamNames
            ? getOverrideTeamHint(teamPeople.teamNames)
            : null
        }
        emptyText={teamLimit ? OVERRIDE_TEAM_PICKER_EMPTY_TEXT : null}
        selectedUserId={counterpart?.userId ?? null}
        excludeUserId={currentUserId}
        onSelect={(user: ProjectUserItem) => {
          setCounterpart(user);
          setIsPickerOpen(false);
          setError(null);
        }}
        onClose={() => {
          setIsPickerOpen(false);
        }}
      />
    </>
  );
}
