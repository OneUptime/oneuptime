import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import CardListSkeleton from "Common/UI/Components/Skeleton/CardListSkeleton";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { getCoverageWindowEnd } from "./CoverageWindow";
import DeletedLayerCard from "./DeletedLayerCard";
import LayerCard from "./LayerCard";
import {
  LayerConfigValidationErrors,
  validateLayerConfig,
  withDaysShown,
} from "./LayerConfigForm";
import { formatWindowSpan } from "./LayerSummary";
import LayersPreview, { hasGapsOutsideActiveHours } from "./LayersPreview";
import PersonColors, {
  PersonColorRequest,
  getOverridePeople,
  getSchedulePeople,
} from "./LayerUserColors";
import PersonColorScope, { useExtendedPersonColors } from "./PersonColorScope";
import OnCallHoursSuggestion from "./OnCallHoursSuggestion";
import LayersSaveBar, {
  LAYERS_CONFLICT_NOT_SAVED,
  LayersSaveStatus,
  getLayersChangeLines,
} from "./LayersSaveBar";
import {
  buildScheduleLayersSaveRequest,
  cloneScheduleLayer,
  getLayerId,
  getLayerUserUserId,
  getMovedLayerUserIds,
  getRemovedLayerUsers,
  getScheduleLayersState,
  hasLayerConfigChanged,
  moveLayerInOrder,
  reprojectLayerToTimezone,
  restoreRemovedLayerUser,
  sortInPriorityOrder,
  sortInTurnOrder,
} from "./LayersDraft";
import { getShownTimezone } from "./RestrictionTimesFieldElement";
import {
  isScheduleLayersSaveConflict,
  saveScheduleLayers,
} from "./SaveScheduleLayers";
import SkipLayerUserModal from "./SkipLayerUserModal";
import UserOverrideFormModal, {
  UserOverrideEditTarget,
} from "../UserOverrides/UserOverrideFormModal";
import {
  GlobalUserOverrideShortcut,
  GlobalUserOverrideShortcutKind,
  getGlobalUserOverrideShortcut,
} from "../UserOverrides/GlobalUserOverrideLock";
import {
  UserOverridePolicy,
  fetchSchedulePolicies,
  fetchUserOverrideAddAccess,
  getPoliciesToOffer,
} from "../UserOverrides/UserOverridePolicies";
import {
  UserOverrideTeamLimit,
  getUserOverrideTeamAwayLock,
  getUserOverrideTeamLimit,
} from "../UserOverrides/UserOverrideTeamLimit";
import useUserOverrideTeamPeople, {
  UserOverrideTeamPeople,
} from "../UserOverrides/UseUserOverrideTeamPeople";
import { ModelAction } from "Common/UI/Utils/PermissionGate";
import { canAddScheduleLayers } from "./CanAddScheduleLayers";
import {
  SCHEDULE_FINAL_SCHEDULE_DESCRIPTION,
  ScheduleNoLayersCopy,
} from "./ScheduleOverviewCopy";
import {
  ScheduleOverrideResolution,
  useScheduleUserOverrides,
} from "./ScheduleOverrides";
import TimezoneSelectButton from "./TimezoneSelectButton";
import useHolidayCalendars, {
  HolidayCalendars,
  getHolidaysOfLayer,
} from "../HolidayCalendar/UseHolidayCalendars";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import DefinedTerm from "Common/UI/Components/Glossary/DefinedTerm";
import LearnMoreLink from "Common/UI/Components/Link/LearnMoreLink";
import { LayerProps } from "Common/Types/OnCallDutyPolicy/Layer";
import ScheduleResolution from "Common/Types/OnCallDutyPolicy/ScheduleResolution";
import {
  buildNewScheduleLayer,
  getNewLayerName,
} from "Common/Types/OnCallDutyPolicy/ScheduleLayerDefaults";
import ScheduleLayersSaveUtil, {
  ScheduleLayersChanges,
  ScheduleLayersSaveRequest,
  ScheduleLayersState,
} from "Common/Types/OnCallDutyPolicy/ScheduleLayersSave";
import ScheduleShiftUtil, {
  OnCallShift,
  ScheduleCoverageState,
  ScheduleCoverageStatus,
} from "Common/Types/OnCallDutyPolicy/ScheduleShiftUtil";
import ScheduleOnCallHours, {
  OnCallHoursWindow,
} from "Common/Types/OnCallDutyPolicy/ScheduleOnCallHours";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import EmptyState, {
  EmptyStateSize,
} from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { GetReactElementFunction } from "Common/UI/Types/FunctionTypes";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import { useUnsavedChanges } from "Common/UI/Utils/NewVersion/UnsavedChanges";
import useLeaveGuard, { LeavePrompt } from "Common/UI/Utils/UseLeaveGuard";
import LeaveWithoutSavingQuestion from "../../UnsavedChanges/LeaveWithoutSavingQuestion";
import OnCallDutyPolicyScheduleLayer from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
} from "react";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";

export interface ComponentProps {
  onCallDutyPolicyScheduleId: ObjectID;
  projectId: ObjectID;
}

/*
 * ONE UNIFIED DRAFT-AND-LIVE-PREVIEW SAVE MODEL FOR SCHEDULE LAYERS.
 *
 * Every change made on this page — adding/removing/reordering users,
 * adding/deleting/reordering layers, editing layer name/description,
 * rotation cadence, hand-off day & time, effective-from date, active-hour
 * restrictions, and changing the schedule timezone — stages in a single
 * local draft. The layer cards, the coverage banner, and the Final Schedule
 * preview immediately reflect the draft live; one bottom Save bar
 * (LayersSaveBar) lists every pending change with Save changes and Discard,
 * and leaving the page with unsaved changes asks first (useLeaveGuard).
 *
 * Save validates all kept layers first, applies optimistic-concurrency
 * layer/user saves atomically via SaveScheduleLayers (409 on conflict),
 * persists timezone and layer configuration updates cleanly, and reloads
 * the saved schedule.
 */

// The layers and their people as one read gives them.
interface LoadedLayers {
  timezone: string | undefined;
  // The schedule covers only its layers' active hours (#12654).
  coversOnlyActiveHours: boolean;
  // In priority order, the highest first.
  layers: Array<OnCallDutyPolicyScheduleLayer>;
  // By layer id, each in turn order.
  layerUsers: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>;
}

/*
 * The first layer of a schedule that has none, staged by the page itself so
 * the reader starts in it, not at an Add Layer button (#13777): its id, and
 * the layer as it was staged.
 */
interface StarterLayer {
  layerId: string;
  asStaged: OnCallDutyPolicyScheduleLayer;
}

// How long "Changes saved" stays up once a save is done.
export const LAYERS_SAVED_NOTICE_MS: number = 4000;

// A copy of the people of each layer, whose lists the page may change.
const copyLayerUsers: (
  layerUsers: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>,
) => Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>> = (
  layerUsers: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>,
): Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>> => {
  const copy: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>> = {};

  for (const layerId in layerUsers) {
    copy[layerId] = [...(layerUsers[layerId] || [])];
  }

  return copy;
};

const Layers: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  // The project's holiday calendars: a layer's Holidays menu, and the previews (#12639).
  const holidayCalendars: HolidayCalendars = useHolidayCalendars();
  const [isLoading, setIsLoading] = React.useState<boolean>(true);

  // The layers as they are saved, in priority order.
  const [savedLayers, setSavedLayers] = React.useState<
    Array<OnCallDutyPolicyScheduleLayer>
  >([]);

  // The people of each layer as they are saved, in turn order.
  const [savedLayerUsers, setSavedLayerUsers] = React.useState<
    Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>
  >({});

  /*
   * The page's unified draft, until Save or Discard: the layers in priority
   * order (including newly staged layers and layers marked for deletion),
   * edited layer configurations, newly staged layer IDs, the people of each
   * layer in turn order, and the staged schedule timezone.
   */
  const [layerOrder, setLayerOrder] = React.useState<Array<string>>([]);

  const [deletedLayerIds, setDeletedLayerIds] = React.useState<Set<string>>(
    new Set<string>(),
  );

  const [draftAddedLayerIds, setDraftAddedLayerIds] = React.useState<
    Set<string>
  >(new Set<string>());

  const [draftLayersById, setDraftLayersById] = React.useState<
    Dictionary<OnCallDutyPolicyScheduleLayer>
  >({});

  const [draftLayerUsers, setDraftLayerUsers] = React.useState<
    Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>
  >({});

  /*
   * A schedule with no layers opens with its first layer staged (#13777),
   * for a reader who may add it. It is in the draft like a layer Add Layer
   * made, but while it is as staged - nobody in it, its settings untouched,
   * the only layer - it is not a change: Save leaves it out, and the page
   * neither shows the bar nor asks before leaving. Nothing is ever written
   * because the page was opened.
   */
  const [starterLayer, setStarterLayer] = React.useState<StarterLayer | null>(
    null,
  );

  const [validationErrorsByLayerId, setValidationErrorsByLayerId] =
    React.useState<Dictionary<LayerConfigValidationErrors>>({});

  const [saveStatus, setSaveStatus] = React.useState<LayersSaveStatus>({
    kind: "idle",
  });

  const [isReloading, setIsReloading] = React.useState<boolean>(false);

  const [showDiscardConfirm, setShowDiscardConfirm] =
    React.useState<boolean>(false);

  /*
   * The schedule's saved and draft IANA timezone. Changing the timezone stages
   * in `scheduleTimezone` and immediately re-projects every layer's wall-clock
   * times onto the new zone so the live preview matches what Save persists.
   */
  const [savedScheduleTimezone, setSavedScheduleTimezone] = React.useState<
    string | undefined
  >(undefined);

  const [scheduleTimezone, setScheduleTimezone] = React.useState<
    string | undefined
  >(undefined);

  /*
   * Whether the schedule covers only its layers' active hours (#12654), set
   * by the switch on its Overview: its coverage is then read against them.
   */
  const [coversOnlyActiveHours, setCoversOnlyActiveHours] =
    React.useState<boolean>(false);

  // The first read of the layers failed: the page says so instead of the layers.
  const [error, setError] = React.useState<string>("");

  /*
   * Adding a layer, saving the timezone or reading the layers again failed:
   * said over the layers, which stay - with any changes the page holds.
   */
  const [actionError, setActionError] = React.useState<string>("");

  const [expandedLayerIds, setExpandedLayerIds] = React.useState<Set<string>>(
    new Set<string>(),
  );

  /*
   * The layer Add Layer just made, whose form puts the cursor in its name to
   * be named right away. Only that one: the first layer the page opens by
   * itself, and a layer opened with its chevron, leave focus and the scroll
   * where they are - the page used to open scrolled down to the first
   * layer's name field, past its header and the people in it (#7812).
   */
  const [layerToNameId, setLayerToNameId] = React.useState<string | null>(null);

  const [showCannotDeleteOnlyLayerError, setShowCannotDeleteOnlyLayerError] =
    React.useState<boolean>(false);

  /*
   * "Skip until..." on a person in a layer: who the dialog is for, while it
   * is open. Each override saved from it bumps the refresh key, so the cards,
   * the coverage banner and the final schedule read the overrides again.
   */
  const [personToSkip, setPersonToSkip] = React.useState<{
    userId: string;
    name: string;
  } | null>(null);

  const [overrideRefreshKey, setOverrideRefreshKey] = React.useState<number>(0);

  /*
   * The override whose Edit is open in the Skip until... dialog's place:
   * "Edit that override" on a conflict said under its Ends (issue #7898),
   * as the user overrides card on this page opens one.
   */
  const [overrideToEdit, setOverrideToEdit] =
    React.useState<UserOverrideEditTarget | null>(null);

  /*
   * What "Skip until..." adds for the reader (GlobalUserOverrideLock). The
   * skip applies to every on-call policy, so it takes a permission to add
   * overrides over the whole project. Read on every render: the snapshot
   * can land after the page first draws.
   */
  const skipShortcut: GlobalUserOverrideShortcut =
    getGlobalUserOverrideShortcut();

  const isSkipOnSomePolicies: boolean =
    skipShortcut.kind === GlobalUserOverrideShortcutKind.SomePolicies;

  /*
   * For a reader whose permission covers only some policies: the policies
   * that page through this schedule which the server says they may cover
   * (UserOverridePolicies) - the skip is added on those, one override on
   * each - or null until it has answered.
   */
  const [skipPolicies, setSkipPolicies] =
    React.useState<Array<UserOverridePolicy> | null>(null);

  useEffect(() => {
    if (!isSkipOnSomePolicies) {
      return;
    }

    let isCurrent: boolean = true;

    const askServer: () => Promise<
      Array<UserOverridePolicy>
    > = async (): Promise<Array<UserOverridePolicy>> => {
      const policies: Array<UserOverridePolicy> = await fetchSchedulePolicies(
        props.onCallDutyPolicyScheduleId,
      );

      if (policies.length === 0) {
        return [];
      }

      return getPoliciesToOffer({
        policies: policies,
        access: await fetchUserOverrideAddAccess({
          projectId: props.projectId.toString(),
          onCallDutyPolicyIds: policies.map(
            (policy: UserOverridePolicy): string => {
              return policy.id;
            },
          ),
        }),
      });
    };

    askServer()
      .then((policies: Array<UserOverridePolicy>) => {
        if (isCurrent) {
          setSkipPolicies(policies);
        }
      })
      .catch(() => {
        // Not knowing which, it offers none: the button stays locked.
        if (isCurrent) {
          setSkipPolicies([]);
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [isSkipOnSomePolicies, props.onCallDutyPolicyScheduleId.toString()]);

  /*
   * Why "Skip until..." is locked for the reader, or null: they may add no
   * override at all, or their permission covers only some policies and
   * the server allows none of this schedule's - or has not answered yet.
   * Locked, each row's button stays where it is, says why, and the dialog
   * never opens.
   */
  let skipLockedReason: string | null = skipShortcut.reason;

  if (isSkipOnSomePolicies && skipPolicies && skipPolicies.length > 0) {
    skipLockedReason = null;
  }

  /*
   * For a reader who manages the user overrides of their own teams' people
   * only (Manage On-Call Policy User Overrides for Own Team, issue #9884):
   * the server refuses a skip for anybody outside those teams, so "Skip
   * until..." is locked beside each of them, saying why, and stays as it
   * is beside their teammates (UserOverrideTeamLimit). Asked as the skip
   * would be added - a global override, or one on each policy offered.
   * Until the teams' members are known nothing is locked for it: the
   * server decides, and the dialog says so under "Who is away?".
   */
  const skipTeamLimit: UserOverrideTeamLimit | null = getUserOverrideTeamLimit({
    action: ModelAction.Create,
    isGlobal: !isSkipOnSomePolicies,
  });

  const skipTeamPeople: UserOverrideTeamPeople = useUserOverrideTeamPeople({
    teamIds: skipTeamLimit ? skipTeamLimit.teamIds : null,
    withMembers: true,
  });

  // Why "Skip until..." is locked beside the person `userId`, or null.
  const getSkipLockedReason: (userId: string) => string | null = (
    userId: string,
  ): string | null => {
    return (
      skipLockedReason ||
      getUserOverrideTeamAwayLock({
        limit: skipTeamLimit,
        memberIds: skipTeamPeople.memberIds,
        awayUserId: userId,
      })
    );
  };

  /*
   * The schedule's timezone, its layers in priority order and every
   * layer's people in turn order - the order the server reads them in, so
   * twins (two rows saved with one order) are shown as they take turns.
   */
  const loadLayers: () => Promise<LoadedLayers> =
    async (): Promise<LoadedLayers> => {
      /*
       * Load the schedule's timezone so the "Final schedule" preview resolves
       * restriction windows in the same zone the server uses to page people
       * (audit F21).
       */
      const schedule: OnCallDutyPolicySchedule | null =
        await ModelAPI.getItem<OnCallDutyPolicySchedule>({
          modelType: OnCallDutyPolicySchedule,
          id: props.onCallDutyPolicyScheduleId,
          select: {
            timezone: true,
            coversOnlyActiveHours: true,
          },
        });

      const layersResult: ListResult<OnCallDutyPolicyScheduleLayer> =
        await ModelAPI.getList<OnCallDutyPolicyScheduleLayer>({
          modelType: OnCallDutyPolicyScheduleLayer,
          query: {
            onCallDutyPolicyScheduleId: props.onCallDutyPolicyScheduleId,
            projectId: props.projectId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            order: true,
            name: true,
            description: true,
            startsAt: true,
            restrictionTimes: true,
            rotation: true,
            onCallDutyPolicyScheduleId: true,
            projectId: true,
            handOffTime: true,
            holidayCalendarId: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
        });

      // Fetch every layer's users in a single request, then group by layer id.
      const usersResult: ListResult<OnCallDutyPolicyScheduleLayerUser> =
        await ModelAPI.getList<OnCallDutyPolicyScheduleLayerUser>({
          modelType: OnCallDutyPolicyScheduleLayerUser,
          query: {
            onCallDutyPolicyScheduleId: props.onCallDutyPolicyScheduleId,
            projectId: props.projectId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            onCallDutyPolicyScheduleLayerId: true,
            userId: true,
            user: {
              name: true,
              email: true,
              _id: true,
              profilePictureId: true,
            },
            order: true,
            // When each person joined: who keeps their colour (LayerUserColors).
            createdAt: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
        });

      const groupedUsers: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>> =
        {};
      for (const layerUser of usersResult.data) {
        const layerId: string =
          layerUser.onCallDutyPolicyScheduleLayerId?.toString() || "";
        if (!groupedUsers[layerId]) {
          groupedUsers[layerId] = [];
        }
        groupedUsers[layerId]!.push(layerUser);
      }

      for (const layerId in groupedUsers) {
        groupedUsers[layerId] = sortInTurnOrder(groupedUsers[layerId] || []);
      }

      return {
        timezone: schedule?.timezone?.toString() || undefined,
        coversOnlyActiveHours: schedule?.coversOnlyActiveHours === true,
        layers: sortInPriorityOrder(layersResult.data),
        layerUsers: groupedUsers,
      };
    };

  /*
   * A new layer for the draft, starting as the server starts a schedule's
   * first one: on call from now, a week per person, around the clock.
   */
  const buildDraftLayer: (data: {
    order: number;
    existingNames: Array<string>;
    timezone: string | undefined;
  }) => { layerId: string; layer: OnCallDutyPolicyScheduleLayer } = (data: {
    order: number;
    existingNames: Array<string>;
    timezone: string | undefined;
  }): { layerId: string; layer: OnCallDutyPolicyScheduleLayer } => {
    const layerId: string = ObjectID.generate().toString();

    const layer: OnCallDutyPolicyScheduleLayer = buildNewScheduleLayer({
      onCallDutyPolicyScheduleId: props.onCallDutyPolicyScheduleId,
      projectId: props.projectId,
      name: getNewLayerName({
        order: data.order,
        existingNames: data.existingNames,
      }),
      order: data.order,
      timezone: data.timezone,
    });

    layer.id = new ObjectID(layerId);
    layer._id = layerId;

    return { layerId, layer };
  };

  /*
   * Whether the page has staged a first layer since the layers were read:
   * once, so a staged layer the reader deleted is not staged again.
   */
  const hasStagedStarterRef: React.MutableRefObject<boolean> =
    React.useRef<boolean>(false);

  /*
   * A schedule's first layer, staged open as the only layer of the draft -
   * not focused, so the page opens where it starts (#7812).
   */
  const stageStarterLayer: (timezone: string | undefined) => void = (
    timezone: string | undefined,
  ): void => {
    const starter: { layerId: string; layer: OnCallDutyPolicyScheduleLayer } =
      buildDraftLayer({
        order: 1,
        existingNames: [],
        timezone,
      });

    hasStagedStarterRef.current = true;
    setStarterLayer({
      layerId: starter.layerId,
      asStaged: cloneScheduleLayer(starter.layer),
    });
    setLayerOrder([starter.layerId]);
    setDraftAddedLayerIds(new Set<string>([starter.layerId]));
    setDraftLayersById({ [starter.layerId]: starter.layer });
    setDraftLayerUsers({ [starter.layerId]: [] });
    setExpandedLayerIds(new Set<string>([starter.layerId]));
  };

  /*
   * The draft as the saved layers are: no changes held. A schedule with no
   * layers gets its first one staged for a reader who may add it
   * (starterLayer).
   */
  const resetDraft: (saved: {
    layers: Array<OnCallDutyPolicyScheduleLayer>;
    layerUsers: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>;
    timezone: string | undefined;
  }) => void = (saved: {
    layers: Array<OnCallDutyPolicyScheduleLayer>;
    layerUsers: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>;
    timezone: string | undefined;
  }): void => {
    setDeletedLayerIds(new Set<string>());
    setValidationErrorsByLayerId({});
    hasStagedStarterRef.current = false;

    if (saved.layers.length > 0 || !canAddScheduleLayers()) {
      setStarterLayer(null);
      setLayerOrder(saved.layers.map(getLayerId));
      setDraftAddedLayerIds(new Set<string>());
      setDraftLayersById({});
      setDraftLayerUsers(copyLayerUsers(saved.layerUsers));
      return;
    }

    stageStarterLayer(saved.timezone);
  };

  // The layers as read, saved and on the page alike: no changes held.
  const applyLoadedLayers: (loaded: LoadedLayers) => void = (
    loaded: LoadedLayers,
  ): void => {
    setSavedScheduleTimezone(loaded.timezone);
    setScheduleTimezone(loaded.timezone);
    setCoversOnlyActiveHours(loaded.coversOnlyActiveHours);
    setSavedLayers(loaded.layers);
    setSavedLayerUsers(loaded.layerUsers);
    resetDraft(loaded);
  };

  useEffect(() => {
    let isCurrent: boolean = true;

    loadLayers()
      .then((loaded: LoadedLayers) => {
        if (!isCurrent) {
          return;
        }

        applyLoadedLayers(loaded);

        /*
         * On the first load, expand the top layer so the editor is
         * immediately visible without hiding the at-a-glance list of others.
         */
        const firstLayerId: string | undefined = loaded.layers[0]
          ? getLayerId(loaded.layers[0])
          : undefined;

        if (firstLayerId) {
          setExpandedLayerIds(new Set<string>([firstLayerId]));
        }

        setIsLoading(false);
      })
      .catch((err: Error) => {
        if (!isCurrent) {
          return;
        }

        setError(API.getFriendlyMessage(err));
        setIsLoading(false);
      });

    return () => {
      isCurrent = false;
    };
  }, []);

  /*
   * The reader's permissions can land after the layers, as on a reload of
   * this page (the dashboard draws every page again when they do): the
   * first layer is staged then, while the page is still as it was read -
   * no layer saved, none added, none staged before.
   */
  const mayAddLayers: boolean = canAddScheduleLayers();

  useEffect(() => {
    if (
      !mayAddLayers ||
      isLoading ||
      error ||
      hasStagedStarterRef.current ||
      savedLayers.length > 0 ||
      layerOrder.length > 0
    ) {
      return;
    }

    stageStarterLayer(scheduleTimezone);
  }, [mayAddLayers, isLoading]);

  const savedLayerById: Map<string, OnCallDutyPolicyScheduleLayer> =
    useMemo(() => {
      const map: Map<string, OnCallDutyPolicyScheduleLayer> = new Map<
        string,
        OnCallDutyPolicyScheduleLayer
      >();

      for (const layer of savedLayers) {
        map.set(getLayerId(layer), layer);
      }

      return map;
    }, [savedLayers]);

  const layerById: Map<string, OnCallDutyPolicyScheduleLayer> = useMemo(() => {
    const map: Map<string, OnCallDutyPolicyScheduleLayer> = new Map<
      string,
      OnCallDutyPolicyScheduleLayer
    >();

    for (const layer of savedLayers) {
      const id: string = getLayerId(layer);
      map.set(id, draftLayersById[id] || layer);
    }

    for (const draftId of Array.from(draftAddedLayerIds)) {
      const draftLayer: OnCallDutyPolicyScheduleLayer | undefined =
        draftLayersById[draftId];
      if (draftLayer) {
        map.set(draftId, draftLayer);
      }
    }

    return map;
  }, [savedLayers, draftLayersById, draftAddedLayerIds]);

  /*
   * The layers in the order the page has them: every saved layer and staged
   * new layer once.
   */
  const draftLayerOrder: Array<string> = useMemo(() => {
    const ordered: Array<string> = layerOrder.filter(
      (layerId: string): boolean => {
        return layerById.has(layerId);
      },
    );

    const listed: Set<string> = new Set<string>(ordered);

    for (const layer of savedLayers) {
      const layerId: string = getLayerId(layer);

      if (!listed.has(layerId)) {
        ordered.push(layerId);
        listed.add(layerId);
      }
    }

    for (const draftId of Array.from(draftAddedLayerIds)) {
      if (!listed.has(draftId) && layerById.has(draftId)) {
        ordered.push(draftId);
        listed.add(draftId);
      }
    }

    return ordered;
  }, [layerOrder, savedLayers, draftAddedLayerIds, layerById]);

  // The layers the schedule keeps, in the priority order they are to have.
  const keptLayerIds: Array<string> = useMemo(() => {
    return draftLayerOrder.filter((layerId: string): boolean => {
      return !deletedLayerIds.has(layerId);
    });
  }, [draftLayerOrder, deletedLayerIds]);

  const keptLayers: Array<OnCallDutyPolicyScheduleLayer> = useMemo(() => {
    return keptLayerIds
      .map((layerId: string): OnCallDutyPolicyScheduleLayer | undefined => {
        return layerById.get(layerId);
      })
      .filter(
        (
          layer: OnCallDutyPolicyScheduleLayer | undefined,
        ): layer is OnCallDutyPolicyScheduleLayer => {
          return Boolean(layer);
        },
      );
  }, [keptLayerIds, layerById]);

  // The people of each layer kept, as the page has them.
  const keptLayerUsers: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>> =
    useMemo(() => {
      const users: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>> = {};

      for (const layerId of keptLayerIds) {
        users[layerId] = draftLayerUsers[layerId] || [];
      }

      return users;
    }, [keptLayerIds, draftLayerUsers]);

  /*
   * What Save sends for existing layers/users, worked out the way the server
   * works it out (ScheduleLayersSaveUtil.plan), from the layers as they are
   * saved and the version they are at.
   */
  const savedState: ScheduleLayersState = useMemo(() => {
    return getScheduleLayersState({
      layers: savedLayers,
      layerUsers: savedLayerUsers,
    });
  }, [savedLayers, savedLayerUsers]);

  const saveRequest: ScheduleLayersSaveRequest = useMemo(() => {
    return buildScheduleLayersSaveRequest({
      basedOnVersion: ScheduleLayersSaveUtil.getVersion(savedState),
      layerOrder: draftLayerOrder,
      deletedLayerIds: deletedLayerIds,
      layerUsers: draftLayerUsers,
      excludeLayerIds: draftAddedLayerIds,
    });
  }, [
    savedState,
    draftLayerOrder,
    deletedLayerIds,
    draftLayerUsers,
    draftAddedLayerIds,
  ]);

  /*
   * Null only when the changes cannot be worked out, which the page's own
   * changes never lead to: the bar then says there are changes, and Save
   * says what the server makes of them.
   */
  const changes: ScheduleLayersChanges | null = useMemo(() => {
    if (savedLayers.length === 0) {
      return {
        hasChanges: false,
        isLayerOrderChanged: false,
        deletedLayerIds: [],
        layers: [],
      };
    }

    if (saveRequest.layers.length === 0 && draftAddedLayerIds.size > 0) {
      const deletedSavedIds: Array<string> = savedLayers
        .map(getLayerId)
        .filter((layerId: string): boolean => {
          return deletedLayerIds.has(layerId);
        });

      return {
        hasChanges: deletedSavedIds.length > 0,
        isLayerOrderChanged: false,
        deletedLayerIds: deletedSavedIds,
        layers: [],
      };
    }

    try {
      return ScheduleLayersSaveUtil.plan({
        state: savedState,
        request: saveRequest,
      }).changes;
    } catch {
      return null;
    }
  }, [
    savedLayers,
    savedState,
    saveRequest,
    draftAddedLayerIds,
    deletedLayerIds,
  ]);

  const isTimezoneChanged: boolean =
    (scheduleTimezone || undefined) !== (savedScheduleTimezone || undefined);

  /*
   * Existing kept layers whose configuration settings (name, description,
   * startsAt, rotation, handOffTime, restrictionTimes) differ from saved.
   * When the schedule timezone also changed from a known timezone to another,
   * compare against the saved layer re-projected to the new timezone so a
   * timezone-only change does not falsely list every layer as edited.
   */
  const editedConfigLayerIds: Array<string> = useMemo(() => {
    const edited: Array<string> = [];

    for (const layerId of keptLayerIds) {
      if (draftAddedLayerIds.has(layerId)) {
        continue;
      }

      const savedLayer: OnCallDutyPolicyScheduleLayer | undefined =
        savedLayerById.get(layerId);
      const draftLayer: OnCallDutyPolicyScheduleLayer | undefined =
        draftLayersById[layerId];

      if (!savedLayer || !draftLayer) {
        continue;
      }

      const baseline: OnCallDutyPolicyScheduleLayer =
        isTimezoneChanged && savedScheduleTimezone && scheduleTimezone
          ? reprojectLayerToTimezone({
              layer: savedLayer,
              fromTimezone: savedScheduleTimezone,
              toTimezone: scheduleTimezone,
            })
          : savedLayer;

      if (hasLayerConfigChanged(baseline, draftLayer)) {
        edited.push(layerId);
      }
    }

    return edited;
  }, [
    keptLayerIds,
    draftAddedLayerIds,
    savedLayerById,
    draftLayersById,
    isTimezoneChanged,
    savedScheduleTimezone,
    scheduleTimezone,
  ]);

  /*
   * The staged first layer while it is as the page staged it: nobody in it,
   * its settings as staged, and the only layer. Null once the reader has
   * made it theirs - and again if they undo every change to it.
   */
  const untouchedStarterLayerId: string | null = useMemo(() => {
    if (!starterLayer) {
      return null;
    }

    const layerId: string = starterLayer.layerId;
    const draftLayer: OnCallDutyPolicyScheduleLayer | undefined =
      draftLayersById[layerId];

    if (
      !draftLayer ||
      !draftAddedLayerIds.has(layerId) ||
      keptLayerIds.length !== 1 ||
      keptLayerIds[0] !== layerId ||
      (draftLayerUsers[layerId] || []).length > 0 ||
      hasLayerConfigChanged(starterLayer.asStaged, draftLayer)
    ) {
      return null;
    }

    return layerId;
  }, [
    starterLayer,
    draftLayersById,
    draftAddedLayerIds,
    keptLayerIds,
    draftLayerUsers,
  ]);

  /*
   * A schedule with nothing saved whose layers have nobody in them yet -
   * where everyone starts. The Final schedule waits for people then, rather
   * than reporting a schedule nobody is on call in.
   */
  const isWaitingForFirstPeople: boolean =
    savedLayers.length === 0 &&
    keptLayerIds.every((layerId: string): boolean => {
      return (keptLayerUsers[layerId] || []).length === 0;
    });

  // The layers Save creates: added ones, but not the untouched starter layer.
  const addedKeptLayerIds: Array<string> = useMemo(() => {
    return keptLayerIds.filter((layerId: string): boolean => {
      return (
        draftAddedLayerIds.has(layerId) && layerId !== untouchedStarterLayerId
      );
    });
  }, [keptLayerIds, draftAddedLayerIds, untouchedStarterLayerId]);

  /*
   * Whether the page holds ANY unsaved changes — users, layer order, deleted
   * layers, added layers, layer settings, or schedule timezone.
   */
  const hasUnsavedChanges: boolean =
    ((changes ? changes.hasChanges : true) ||
      addedKeptLayerIds.length > 0 ||
      editedConfigLayerIds.length > 0 ||
      isTimezoneChanged) &&
    saveStatus.kind !== "reloadFailed";

  /*
   * Whether the page marks what it has changed: a person New, Moved or
   * Removed when you save, a layer to be deleted, a card's "Unsaved
   * changes". Not once a save is done but could not be read back: those
   * changes are saved, and the page waits for Reload layers.
   */
  const marksUnsavedChanges: boolean = saveStatus.kind !== "reloadFailed";

  /*
   * A page with unsaved changes holds them: nothing reloads it under them,
   * a new version of OneUptime included, and leaving it asks first.
   */
  useUnsavedChanges(hasUnsavedChanges);

  const leavePrompt: LeavePrompt = useLeaveGuard(hasUnsavedChanges);

  // The layers with any unsaved change (users, order, config, or newly added).
  const changedLayerIds: Set<string> = useMemo(() => {
    const changed: Set<string> = new Set<string>();

    for (const layer of changes?.layers || []) {
      changed.add(layer.layerId.toLowerCase());
    }

    for (const layerId of editedConfigLayerIds) {
      changed.add(layerId.toLowerCase());
    }

    for (const layerId of addedKeptLayerIds) {
      changed.add(layerId.toLowerCase());
    }

    const savedKeptLayerIds: Array<string> = savedLayers
      .map(getLayerId)
      .filter((layerId: string): boolean => {
        return !deletedLayerIds.has(layerId);
      });

    const keptSavedLayerIds: Array<string> = keptLayerIds.filter(
      (layerId: string): boolean => {
        return !draftAddedLayerIds.has(layerId);
      },
    );

    keptSavedLayerIds.forEach((layerId: string, index: number): void => {
      if (savedKeptLayerIds[index] !== layerId) {
        changed.add(layerId.toLowerCase());
      }
    });

    return changed;
  }, [
    changes,
    editedConfigLayerIds,
    addedKeptLayerIds,
    savedLayers,
    deletedLayerIds,
    keptLayerIds,
    draftAddedLayerIds,
  ]);

  // "Changes saved" goes after a moment.
  useEffect(() => {
    if (saveStatus.kind !== "saved") {
      return undefined;
    }

    const timeout: ReturnType<typeof setTimeout> = setTimeout(() => {
      setSaveStatus((status: LayersSaveStatus) => {
        return status.kind === "saved" ? { kind: "idle" } : status;
      });
    }, LAYERS_SAVED_NOTICE_MS);

    return () => {
      clearTimeout(timeout);
    };
  }, [saveStatus]);

  /*
   * A change made on the page: what the bar said about the last save - that
   * it failed, or that it is done - is no longer what it is about.
   */
  const noteChange: () => void = (): void => {
    setSaveStatus((status: LayersSaveStatus) => {
      return status.kind === "error" || status.kind === "saved"
        ? { kind: "idle" }
        : status;
    });
  };

  // A layer's name, as its card says it.
  const getLayerName: (layerId: string) => string = (
    layerId: string,
  ): string => {
    const key: string = layerId.toLowerCase();
    const layer: OnCallDutyPolicyScheduleLayer | undefined =
      layerById.get(layerId) ||
      savedLayers.find((candidate: OnCallDutyPolicyScheduleLayer) => {
        return getLayerId(candidate).toLowerCase() === key;
      });

    const name: string = layer?.name?.toString() || "";

    if (name) {
      return name;
    }

    const index: number = draftLayerOrder.findIndex(
      (candidate: string): boolean => {
        return candidate.toLowerCase() === key;
      },
    );

    return translator.translateTemplate("Layer {{number}}", {
      number: index + 1,
    });
  };

  /*
   * Adding a layer stages a new default layer in the page's draft, expands it
   * with focus on its name, and previews it live in the Final schedule — no
   * database write until the user clicks Save changes.
   */
  const addLayer: () => void = (): void => {
    setActionError("");

    const added: { layerId: string; layer: OnCallDutyPolicyScheduleLayer } =
      buildDraftLayer({
        order: keptLayerIds.length + 1,
        existingNames: keptLayers.map(
          (layer: OnCallDutyPolicyScheduleLayer) => {
            return layer.name?.toString() || "";
          },
        ),
        timezone: scheduleTimezone,
      });
    const draftLayerId: string = added.layerId;
    const newLayer: OnCallDutyPolicyScheduleLayer = added.layer;

    setDraftAddedLayerIds((prev: Set<string>) => {
      const next: Set<string> = new Set<string>(prev);
      next.add(draftLayerId);
      return next;
    });
    setDraftLayersById((prev: Dictionary<OnCallDutyPolicyScheduleLayer>) => {
      return {
        ...prev,
        [draftLayerId]: newLayer,
      };
    });
    setLayerOrder((prev: Array<string>) => {
      return [...prev, draftLayerId];
    });
    setDraftLayerUsers(
      (prev: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>) => {
        return {
          ...prev,
          [draftLayerId]: [],
        };
      },
    );
    setLayerToNameId(draftLayerId);
    setExpandedLayerIds((prev: Set<string>) => {
      const next: Set<string> = new Set<string>(prev);
      next.add(draftLayerId);
      return next;
    });
    noteChange();
  };

  /*
   * Delete on a layer: a newly staged (unsaved) layer is removed straight from
   * the draft; a saved layer is marked for deletion until Save changes, with
   * Undo in place. A schedule with saved layers keeps at least one layer.
   */
  const requestDeleteLayer: (layerId: string) => void = (
    layerId: string,
  ): void => {
    if (draftAddedLayerIds.has(layerId)) {
      if (keptLayerIds.length <= 1 && savedLayers.length > 0) {
        setShowCannotDeleteOnlyLayerError(true);
        return;
      }

      // The staged first layer, deleted: the page asks for a layer again.
      if (layerId === starterLayer?.layerId) {
        setStarterLayer(null);
      }

      setDraftAddedLayerIds((prev: Set<string>) => {
        const next: Set<string> = new Set<string>(prev);
        next.delete(layerId);
        return next;
      });
      setDraftLayersById((prev: Dictionary<OnCallDutyPolicyScheduleLayer>) => {
        const next: Dictionary<OnCallDutyPolicyScheduleLayer> = { ...prev };
        delete next[layerId];
        return next;
      });
      setLayerOrder((prev: Array<string>) => {
        return prev.filter((id: string) => {
          return id !== layerId;
        });
      });
      setDraftLayerUsers(
        (prev: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>) => {
          const next: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>> = {
            ...prev,
          };
          delete next[layerId];
          return next;
        },
      );
      setExpandedLayerIds((prev: Set<string>) => {
        const next: Set<string> = new Set<string>(prev);
        next.delete(layerId);
        return next;
      });
      setValidationErrorsByLayerId(
        (prev: Dictionary<LayerConfigValidationErrors>) => {
          const next: Dictionary<LayerConfigValidationErrors> = { ...prev };
          delete next[layerId];
          return next;
        },
      );
      noteChange();
      return;
    }

    if (keptLayerIds.length <= 1) {
      setShowCannotDeleteOnlyLayerError(true);
      return;
    }

    setDeletedLayerIds((prev: Set<string>) => {
      const next: Set<string> = new Set<string>(prev);
      next.add(layerId);
      return next;
    });
    noteChange();
  };

  const undoDeleteLayer: (layerId: string) => void = (
    layerId: string,
  ): void => {
    setDeletedLayerIds((prev: Set<string>) => {
      const next: Set<string> = new Set<string>(prev);
      next.delete(layerId);
      return next;
    });
    noteChange();
  };

  /*
   * A layer moved a place up (higher priority) or down, past the next layer
   * the schedule keeps: one to be deleted stays where it is.
   */
  const moveLayer: (layerId: string, direction: "up" | "down") => void = (
    layerId: string,
    direction: "up" | "down",
  ): void => {
    setLayerOrder(
      moveLayerInOrder({
        layerOrder: draftLayerOrder,
        deletedLayerIds: deletedLayerIds,
        layerId: layerId,
        direction: direction,
      }),
    );
    noteChange();
  };

  const toggleExpand: (layerId: string) => void = (layerId: string): void => {
    /*
     * A layer folded and opened again is opened with its chevron: its form
     * takes no focus, even if it was the layer just added.
     */
    setLayerToNameId((current: string | null) => {
      return current?.toLowerCase() === layerId.toLowerCase() ? null : current;
    });
    setExpandedLayerIds((prev: Set<string>) => {
      const next: Set<string> = new Set<string>(prev);
      if (next.has(layerId)) {
        next.delete(layerId);
      } else {
        next.add(layerId);
      }
      return next;
    });
  };

  /*
   * Live-update a layer's configuration in the shared page draft so its
   * collapsed summary, coverage banner, and Final schedule preview reflect
   * the change immediately without saving yet.
   */
  const updateLayerConfig: (
    layerId: string,
    updatedLayer: OnCallDutyPolicyScheduleLayer,
  ) => void = (
    layerId: string,
    updatedLayer: OnCallDutyPolicyScheduleLayer,
  ): void => {
    setDraftLayersById((prev: Dictionary<OnCallDutyPolicyScheduleLayer>) => {
      return {
        ...prev,
        [layerId]: updatedLayer,
      };
    });
    setValidationErrorsByLayerId(
      (prev: Dictionary<LayerConfigValidationErrors>) => {
        if (!prev[layerId]) {
          return prev;
        }
        const next: Dictionary<LayerConfigValidationErrors> = { ...prev };
        delete next[layerId];
        return next;
      },
    );
    noteChange();
  };

  // The people of a layer as the page is to have them: held until Save.
  const updateLayerUsers: (
    layerId: string,
    users: Array<OnCallDutyPolicyScheduleLayerUser>,
  ) => void = (
    layerId: string,
    users: Array<OnCallDutyPolicyScheduleLayerUser>,
  ): void => {
    setDraftLayerUsers(
      (prev: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>) => {
        return {
          ...prev,
          [layerId]: [...users],
        };
      },
    );
    noteChange();
  };

  // Undo on someone taken out of a layer: back where they were.
  const restoreLayerUser: (
    layerId: string,
    layerUser: OnCallDutyPolicyScheduleLayerUser,
  ) => void = (
    layerId: string,
    layerUser: OnCallDutyPolicyScheduleLayerUser,
  ): void => {
    setDraftLayerUsers(
      (prev: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>) => {
        return {
          ...prev,
          [layerId]: restoreRemovedLayerUser({
            saved: savedLayerUsers[layerId] || [],
            draft: prev[layerId] || [],
            layerUser: layerUser,
          }),
        };
      },
    );
    noteChange();
  };

  // Discard: every staged edit — layers, settings, users, timezone — goes back to saved.
  const discardChanges: () => void = (): void => {
    setScheduleTimezone(savedScheduleTimezone);
    resetDraft({
      layers: savedLayers,
      layerUsers: savedLayerUsers,
      timezone: savedScheduleTimezone,
    });
    setSaveStatus({ kind: "idle" });
    setShowDiscardConfirm(false);
  };

  /*
   * Save: validate every kept layer first, then persist every staged change
   * (user/layer order & deletions via SaveScheduleLayers with optimistic
   * concurrency, schedule timezone, edited layer settings, and newly staged
   * layers + their users), and finally reload the schedule from the server.
   */
  const saveChanges: () => Promise<LayersSaveStatus> =
    async (): Promise<LayersSaveStatus> => {
      if (saveStatus.kind === "saving") {
        return saveStatus;
      }

      const nextValidationErrors: Dictionary<LayerConfigValidationErrors> = {};
      const invalidLayerIds: Array<string> = [];

      for (const layer of keptLayers) {
        const layerId: string = getLayerId(layer);

        // Not saved, so not checked: the untouched starter layer.
        if (layerId === untouchedStarterLayerId) {
          continue;
        }

        const layerErrors: LayerConfigValidationErrors = validateLayerConfig(
          layer,
          translator,
        );

        if (Object.keys(layerErrors).length > 0) {
          nextValidationErrors[layerId] = layerErrors;
          invalidLayerIds.push(layerId);
        }
      }

      if (invalidLayerIds.length > 0) {
        setValidationErrorsByLayerId(nextValidationErrors);
        setExpandedLayerIds((prev: Set<string>) => {
          const next: Set<string> = new Set<string>(prev);
          for (const layerId of invalidLayerIds) {
            next.add(layerId);
          }
          return next;
        });
        const invalidStatus: LayersSaveStatus = {
          kind: "error",
          message:
            translator.translateText(
              "Fix the highlighted layer settings before saving.",
            ) || "Fix the highlighted layer settings before saving.",
        };
        setSaveStatus(invalidStatus);
        return invalidStatus;
      }

      setValidationErrorsByLayerId({});
      setSaveStatus({ kind: "saving" });
      setActionError("");

      const isReplacingAllSavedLayers: boolean =
        savedLayers.length > 0 &&
        saveRequest.layers.length === 0 &&
        addedKeptLayerIds.length > 0;

      const createStagedLayers: (
        startOrder: number,
      ) => Promise<Map<string, string>> = async (
        startOrder: number,
      ): Promise<Map<string, string>> => {
        const createdIdByDraftId: Map<string, string> = new Map<
          string,
          string
        >();

        for (let i: number = 0; i < addedKeptLayerIds.length; i++) {
          const draftId: string = addedKeptLayerIds[i]!;
          const draftLayer: OnCallDutyPolicyScheduleLayer | undefined =
            layerById.get(draftId);

          if (!draftLayer) {
            continue;
          }

          const toCreate: OnCallDutyPolicyScheduleLayer = withDaysShown(
            cloneScheduleLayer(draftLayer),
            scheduleTimezone,
          );
          delete toCreate._id;
          toCreate.id = null;
          toCreate.onCallDutyPolicyScheduleId =
            props.onCallDutyPolicyScheduleId;
          toCreate.projectId = props.projectId;
          toCreate.order = startOrder + i;

          const response: HTTPResponse<
            | OnCallDutyPolicyScheduleLayer
            | OnCallDutyPolicyScheduleLayer[]
            | JSONObject
            | JSONArray
          > = await ModelAPI.create<OnCallDutyPolicyScheduleLayer>({
            model: toCreate,
            modelType: OnCallDutyPolicyScheduleLayer,
          });

          const createdLayer: OnCallDutyPolicyScheduleLayer =
            response.data as OnCallDutyPolicyScheduleLayer;
          const createdLayerId: string = createdLayer.id?.toString() || "";

          if (!createdLayerId) {
            continue;
          }

          createdIdByDraftId.set(draftId, createdLayerId);

          const stagedUsers: Array<OnCallDutyPolicyScheduleLayerUser> =
            draftLayerUsers[draftId] || [];

          for (
            let userIdx: number = 0;
            userIdx < stagedUsers.length;
            userIdx++
          ) {
            const stagedUser: OnCallDutyPolicyScheduleLayerUser =
              stagedUsers[userIdx]!;
            const userId: string = getLayerUserUserId(stagedUser);

            if (!userId) {
              continue;
            }

            const layerUserToCreate: OnCallDutyPolicyScheduleLayerUser =
              new OnCallDutyPolicyScheduleLayerUser();
            layerUserToCreate.projectId = props.projectId;
            layerUserToCreate.onCallDutyPolicyScheduleId =
              props.onCallDutyPolicyScheduleId;
            layerUserToCreate.onCallDutyPolicyScheduleLayerId = new ObjectID(
              createdLayerId,
            );
            layerUserToCreate.userId = new ObjectID(userId);
            layerUserToCreate.order = userIdx + 1;

            await ModelAPI.create<OnCallDutyPolicyScheduleLayerUser>({
              model: layerUserToCreate,
              modelType: OnCallDutyPolicyScheduleLayerUser,
            });
          }
        }

        return createdIdByDraftId;
      };

      try {
        // 1. Existing layer/user ordering, membership, and deletions (optimistic concurrency).
        if (
          !isReplacingAllSavedLayers &&
          savedLayers.length > 0 &&
          (!changes || changes.hasChanges)
        ) {
          await saveScheduleLayers({
            scheduleId: props.onCallDutyPolicyScheduleId,
            projectId: props.projectId,
            request: saveRequest,
          });
        }

        // 2. Schedule timezone (moves untouched saved layers on the server too).
        if (isTimezoneChanged) {
          await ModelAPI.updateById<OnCallDutyPolicySchedule>({
            modelType: OnCallDutyPolicySchedule,
            id: props.onCallDutyPolicyScheduleId,
            data: {
              timezone: scheduleTimezone || null,
            },
          });
        }

        // 3. Edited configuration on kept saved layers.
        if (!isReplacingAllSavedLayers) {
          const layerIdsToUpdate: Set<string> = new Set<string>(
            editedConfigLayerIds,
          );

          /*
           * When a schedule previously had no timezone set, the server does
           * not auto-move existing layers when timezone is set for the first
           * time, so persist the draft's re-projected times for every kept
           * saved layer.
           */
          if (isTimezoneChanged && !savedScheduleTimezone && scheduleTimezone) {
            for (const layerId of keptLayerIds) {
              if (!draftAddedLayerIds.has(layerId)) {
                layerIdsToUpdate.add(layerId);
              }
            }
          }

          for (const layerId of Array.from(layerIdsToUpdate)) {
            const draftLayer: OnCallDutyPolicyScheduleLayer | undefined =
              layerById.get(layerId);

            if (!draftLayer) {
              continue;
            }

            const stamped: OnCallDutyPolicyScheduleLayer = withDaysShown(
              cloneScheduleLayer(draftLayer),
              scheduleTimezone,
            );

            await ModelAPI.updateById<OnCallDutyPolicyScheduleLayer>({
              modelType: OnCallDutyPolicyScheduleLayer,
              id: new ObjectID(layerId),
              data: {
                name: stamped.name,
                description: stamped.description || "",
                startsAt: stamped.startsAt,
                handOffTime: stamped.handOffTime,
                rotation: stamped.rotation,
                restrictionTimes: stamped.restrictionTimes,
                // Off on a calendar's holidays, or on every day (#12639).
                holidayCalendarId: stamped.holidayCalendarId
                  ? stamped.holidayCalendarId.toString()
                  : null,
              } as JSONObject,
            });
          }
        }

        // 4. Create newly staged layers and their users.
        if (addedKeptLayerIds.length > 0) {
          const existingKeptCount: number = isReplacingAllSavedLayers
            ? savedLayers.length
            : keptLayerIds.length - addedKeptLayerIds.length;

          const createdIdByDraftId: Map<string, string> =
            await createStagedLayers(existingKeptCount + 1);

          // If all previously saved layers were marked deleted, delete them now that replacements exist.
          if (isReplacingAllSavedLayers) {
            for (const deletedId of Array.from(deletedLayerIds)) {
              await ModelAPI.deleteItem<OnCallDutyPolicyScheduleLayer>({
                modelType: OnCallDutyPolicyScheduleLayer,
                id: new ObjectID(deletedId),
              });
            }
          } else {
            // Re-position any newly added layer that was moved above existing layers via atomic list move.
            const existingKeptIds: Array<string> = keptLayerIds.filter(
              (id: string): boolean => {
                return !createdIdByDraftId.has(id);
              },
            );
            const appendedCreatedIds: Array<string> = addedKeptLayerIds
              .map((id: string): string | undefined => {
                return createdIdByDraftId.get(id);
              })
              .filter((id: string | undefined): id is string => {
                return Boolean(id);
              });
            const currentIds: Array<string> = [
              ...existingKeptIds,
              ...appendedCreatedIds,
            ];
            const desiredIds: Array<string> = keptLayerIds
              .map((id: string): string => {
                return createdIdByDraftId.get(id) || id;
              })
              .filter((id: string): boolean => {
                return currentIds.includes(id);
              });

            for (let idx: number = 0; idx < desiredIds.length; idx++) {
              const targetId: string = desiredIds[idx]!;
              const occupantId: string | undefined = currentIds[idx];

              if (!occupantId || occupantId === targetId) {
                continue;
              }

              await ModelAPI.moveInList<OnCallDutyPolicyScheduleLayer>({
                modelType: OnCallDutyPolicyScheduleLayer,
                id: new ObjectID(targetId),
                placeOfId: new ObjectID(occupantId),
              });

              const fromIdx: number = currentIds.indexOf(targetId);
              if (fromIdx !== -1) {
                currentIds.splice(fromIdx, 1);
                currentIds.splice(idx, 0, targetId);
              }
            }
          }
        }
      } catch (err) {
        const refused: LayersSaveStatus = isScheduleLayersSaveConflict(err)
          ? { kind: "conflict" }
          : { kind: "error", message: API.getFriendlyMessage(err) };

        setSaveStatus(refused);
        return refused;
      }

      let saved: LayersSaveStatus = { kind: "saved" };

      try {
        applyLoadedLayers(await loadLayers());
      } catch (err) {
        saved = {
          kind: "reloadFailed",
          message: API.getFriendlyMessage(err),
        };
      }

      setSaveStatus(saved);
      return saved;
    };

  /*
   * Save Changes in the question leaving asks: the bar's own save. Saved -
   * even if the layers could not be read back after - the page goes where
   * the reader was going; refused, the question says why, in the bar's
   * words when someone else changed the layers first, and the bar says it
   * too once they keep editing.
   */
  const saveChangesBeforeLeaving: () => Promise<void> =
    async (): Promise<void> => {
      const status: LayersSaveStatus = await saveChanges();

      if (status.kind === "conflict") {
        throw new Error(LAYERS_CONFLICT_NOT_SAVED);
      }

      if (status.kind === "error") {
        throw new Error(status.message);
      }
    };

  // Reload, after a conflict or a save the page could not read back: the page's changes go.
  const reloadLayers: () => Promise<void> = async (): Promise<void> => {
    setIsReloading(true);
    setActionError("");

    try {
      applyLoadedLayers(await loadLayers());
      setSaveStatus({ kind: "idle" });
    } catch (err) {
      setActionError(API.getFriendlyMessage(err));
    }

    setIsReloading(false);
  };

  /*
   * While the page saves or reads the layers again, its other changes wait:
   * Add layer, and moving, deleting, editing, or changing the people of a
   * layer. So they do after a save the page could not read back, and after
   * someone else changed the layers first, until Reload layers.
   */
  const isMutating: boolean =
    saveStatus.kind === "saving" ||
    saveStatus.kind === "reloadFailed" ||
    saveStatus.kind === "conflict" ||
    isReloading;

  /*
   * Filled where a layer is the one thing to add (the empty card), an
   * outline beside the layers: it adds one more to what the page builds,
   * and Save changes is the page's action (AddRowButtonsNotPrimaryGuard).
   */
  const addLayerButton: (buttonStyle: ButtonStyleType) => ReactElement = (
    buttonStyle: ButtonStyleType,
  ): ReactElement => {
    return (
      <Button
        title="Add Layer"
        disabled={isMutating}
        onClick={() => {
          addLayer();
        }}
        icon={IconProp.Add}
        buttonStyle={buttonStyle}
      />
    );
  };

  /*
   * Every user on any layer of this schedule, as the page has them. Overrides
   * for anyone else cannot affect what this page shows.
   */
  const scheduleUserIds: Set<string> = useMemo(() => {
    const ids: Set<string> = new Set<string>();
    for (const layerId in keptLayerUsers) {
      for (const layerUser of keptLayerUsers[layerId] || []) {
        const userId: string = layerUser.user?.id?.toString() || "";
        if (userId) {
          ids.add(userId);
        }
      }
    }
    return ids;
  }, [keptLayerUsers]);

  /*
   * The names of the people on this schedule's layers, by user id: the
   * "Skip until..." dialog names whoever its "Who is away?" is changed to.
   */
  const scheduleUserNameById: Record<string, string> = useMemo(() => {
    const names: Record<string, string> = {};
    for (const layerId in keptLayerUsers) {
      for (const layerUser of keptLayerUsers[layerId] || []) {
        const userId: string = layerUser.user?.id?.toString() || "";
        const name: string =
          layerUser.user?.name?.toString() ||
          layerUser.user?.email?.toString() ||
          "";
        if (userId && name) {
          names[userId] = name;
        }
      }
    }
    return names;
  }, [keptLayerUsers]);

  /*
   * The window the layer cards actually reason over: a little history so an
   * in-progress turn keeps its true start, and the shared forward coverage
   * window so an upcoming substitution reaches the shift table. Anchored once
   * per saved layer/user change rather than to a ticking clock, so the override
   * list is not refetched on every re-render - nor on every change the page
   * holds: someone added is read for by the overrides' own user key.
   *
   * A rotation slower than the coverage window (an annual hand-off, say) can
   * list turns beyond this window's end; a substitution that far out will not be
   * reflected in those far-future rows. It is always reflected in the one row
   * that can page somebody today — "on call now".
   */
  const overrideWindow: { start: Date; end: Date } = useMemo(() => {
    const windowNow: Date = OneUptimeDate.getCurrentDate();
    return {
      start: OneUptimeDate.addRemoveDays(windowNow, -2),
      end: getCoverageWindowEnd(windowNow),
    };
    /*
     * The body reads neither dependency on purpose. They are here as a
     * re-anchor signal: the window should move when the schedule's saved
     * layers or users change (the cards are recomputed anyway), and NOT on
     * every render, which is what keying it to the clock would do.
     */
  }, [savedLayers, savedLayerUsers]);

  /*
   * The overrides in force for this schedule, resolved the way the server does
   * for routing (see ./ScheduleOverrides). Fed to every layer card so its "on
   * call now" line and shift table name whoever is actually covering, instead of
   * contradicting the final-schedule calendar at the bottom of this same page.
   * https://github.com/OneUptime/oneuptime/issues/3411
   */
  const overrideResolution: ScheduleOverrideResolution =
    useScheduleUserOverrides({
      onCallDutyPolicyScheduleId: props.onCallDutyPolicyScheduleId,
      scheduleUserIds,
      windowStart: overrideWindow.start,
      windowEnd: overrideWindow.end,
      refreshKey: overrideRefreshKey,
    });

  /*
   * Everyone's colour on this page - the layer cards, their people and the
   * final schedule under them (LayerUserColors): the layers' people as the
   * page has them, by when each joined the schedule, then the substitutes
   * the overrides bring. Someone added here comes last, so adding a person
   * or changing the turn order never repaints anyone.
   */
  const schedulePeople: PersonColorRequest = useMemo(() => {
    return getSchedulePeople(
      keptLayerIds.map(
        (layerId: string): Array<OnCallDutyPolicyScheduleLayerUser> => {
          return keptLayerUsers[layerId] || [];
        },
      ),
    );
  }, [keptLayerIds, keptLayerUsers]);

  const overridePeople: PersonColorRequest = useMemo(() => {
    return getOverridePeople(overrideResolution.records);
  }, [overrideResolution.records]);

  const personColors: PersonColors = useExtendedPersonColors(
    schedulePeople,
    overridePeople,
  );

  /*
   * The schedule's coverage over the shared window, computed with exactly the
   * same resolution (ScheduleResolution) and ScheduleShiftUtil pipeline the
   * preview at the bottom of the page uses, so the two can never disagree -
   * time away included: everybody in a layer away at once leaves that layer
   * with nobody on call, and a gap the banner names when no layer below
   * covers it. Of the layers as the page has them: a change it holds shows
   * here before it is saved.
   *
   * Expanding every layer's rotation across the window and merging the layers by
   * priority is the most expensive thing this component does — hundreds of
   * milliseconds for a daily rotation, and it scales super-linearly with the
   * window. Memoized so it runs when the schedule actually changes rather than
   * on every render (expanding a layer card, opening a modal, a timezone save
   * rolling back), which would otherwise block the main thread each time.
   *
   * `now` is deliberately captured inside the memo: the window only needs to be
   * accurate to the current edit, and re-anchoring it on a clock tick would
   * throw away the cached result every second.
   */
  const coverageSummary: {
    coverage: ScheduleCoverageState;
    windowLabel: string;
    // Some of its gaps are outside its layers' active hours (#12654).
    hasGapsOutsideActiveHours: boolean;
  } = useMemo(() => {
    const now: Date = OneUptimeDate.getCurrentDate();
    const windowEnd: Date = getCoverageWindowEnd(now);

    const layerProps: Array<LayerProps> = keptLayers.map(
      (layer: OnCallDutyPolicyScheduleLayer): LayerProps => {
        const layerId: string = layer.id?.toString() || "";
        return {
          users: (keptLayerUsers[layerId] || [])
            .map((layerUser: OnCallDutyPolicyScheduleLayerUser) => {
              return layerUser.user!;
            })
            .filter(Boolean),
          startDateTimeOfLayer: layer.startsAt!,
          handOffTime: layer.handOffTime!,
          rotation: layer.rotation!,
          restrictionTimes: layer.restrictionTimes!,
          timezone: scheduleTimezone,
          holidays: getHolidaysOfLayer(
            layer.holidayCalendarId,
            holidayCalendars.holidaysByCalendar,
          ),
        };
      },
    );

    const assignedUserCount: number = layerProps.reduce(
      (total: number, layerProp: LayerProps) => {
        return total + layerProp.users.length;
      },
      0,
    );

    const shifts: Array<OnCallShift> = ScheduleShiftUtil.groupEventsIntoShifts(
      ScheduleResolution.resolve({
        calendarStartDate: now,
        calendarEndDate: windowEnd,
        layers: layerProps,
        overrides: overrideResolution.records,
        currentOnCallDutyPolicyId:
          overrideResolution.policyContextId || undefined,
      }).events,
    );

    /*
     * The active hours of the layers as the page has them (#12654): what a
     * schedule that covers only them is read against, so a change to a
     * layer's hours shows here before it is saved.
     */
    const activeHours: Array<OnCallHoursWindow> =
      ScheduleOnCallHours.getWindows({
        layers: layerProps,
        from: now,
        until: ScheduleOnCallHours.getReadUntil(now, windowEnd),
      });

    const coverage: ScheduleCoverageState = ScheduleShiftUtil.getCoverageState({
      layerCount: keptLayers.length,
      assignedUserCount,
      shifts,
      now,
      windowEnd,
      onCallHours: coversOnlyActiveHours ? activeHours : null,
    });

    return {
      coverage,
      windowLabel: formatWindowSpan(now, windowEnd),
      hasGapsOutsideActiveHours:
        !coversOnlyActiveHours &&
        hasGapsOutsideActiveHours({
          coverage,
          againstActiveHours: ScheduleShiftUtil.getCoverageState({
            layerCount: keptLayers.length,
            assignedUserCount,
            shifts,
            now,
            windowEnd,
            onCallHours: activeHours,
          }),
        }),
    };
  }, [
    keptLayers,
    keptLayerUsers,
    scheduleTimezone,
    coversOnlyActiveHours,
    overrideResolution.records,
    overrideResolution.policyContextId,
    holidayCalendars.holidaysByCalendar,
  ]);

  /*
   * A compact statement of the schedule's coverage, rendered above the layer
   * cards. Only rendered when there is something to act on — a fully-covered
   * schedule shows nothing, so the banner reads as an exception rather than as
   * noise present on every visit.
   *
   * Deliberately NOT a blocking form validation: a partially-covered schedule is
   * a legitimate configuration (an escalation policy may intend a business-hours
   * layer to fall through to a team). The point is that the consequence is
   * stated at the moment of editing rather than discovered during an incident.
   */
  const coverageBanner: () => ReactElement | null = (): ReactElement | null => {
    const coverage: ScheduleCoverageState = coverageSummary.coverage;
    const windowLabel: string = coverageSummary.windowLabel;

    /*
     * Nothing to say when every moment of the window has someone on call — the
     * banner exists to surface gaps, so silence here is the "all good" state.
     * So is off hours (#12654): nobody is meant to be on call now, and
     * nobody missing inside the hours means nothing to act on.
     */
    if (
      (coverage.status === ScheduleCoverageStatus.Covered ||
        coverage.status === ScheduleCoverageStatus.OffHours) &&
      coverage.gaps.length === 0
    ) {
      return null;
    }

    /*
     * Nobody in the layers of a schedule that has none saved yet: that is
     * where everyone starts, not something gone wrong (#13777). The people
     * list says what to do; the warning waits for layers that are saved.
     */
    if (
      coverage.status === ScheduleCoverageStatus.NoUsers &&
      savedLayers.length === 0
    ) {
      return null;
    }

    const percent: number = Math.round(coverage.coverageRatio * 100);

    let message: ReactElement = (
      <div>
        <span className="font-semibold">
          {translator.translatePlural(
            {
              one: "{{count}} coverage gap in the next {{window}}.",
              other: "{{count}} coverage gaps in the next {{window}}.",
            },
            coverage.gaps.length,
            { window: windowLabel },
          )}
        </span>{" "}
        {coverage.isReadAgainstOnCallHours
          ? translator.translateTemplate(
              "Someone is on call for {{percent}}% of the on-call hours in that window. During the rest of them, alerts routed to this schedule will notify no one. See the final schedule below for exactly when.",
              { percent: percent >= 100 ? 99 : percent },
            )
          : translator.translateTemplate(
              "Someone is on call for {{percent}}% of that window. During the rest, alerts routed to this schedule will notify no one. See the final schedule below for exactly when.",
              { percent: percent >= 100 ? 99 : percent },
            )}
        {coverageSummary.hasGapsOutsideActiveHours ? (
          <OnCallHoursSuggestion
            scheduleId={props.onCallDutyPolicyScheduleId}
            className="mt-1.5 text-xs text-amber-800"
          />
        ) : null}
      </div>
    );

    if (coverage.status === ScheduleCoverageStatus.NoUsers) {
      message = (
        <span>
          <span className="font-semibold">
            {translator.translateText("No users are assigned to any layer.")}
          </span>{" "}
          {translator.translateText(
            "Nobody is ever on call in this schedule, so every alert routed here will go unanswered. Expand a layer below and add at least one user.",
          )}
        </span>
      );
    }

    return (
      <div className="mb-5 flex items-start gap-2 rounded-lg border border-amber-200 bg-amber-50 px-3 py-2.5 text-xs text-amber-800">
        <Icon
          icon={IconProp.Alert}
          className="mt-0.5 h-3.5 w-3.5 flex-shrink-0 text-amber-500"
        />
        {message}
      </div>
    );
  };

  /*
   * Changing the schedule's timezone stages in the shared draft and immediately
   * re-projects every layer's wall-clock times (startsAt, handOffTime, and
   * restriction windows) into the new timezone so the live preview stays
   * synchronized (a 09:00 hand-off stays at 09:00 and Monday windows stay on
   * Monday) and nothing writes until Save changes.
   */
  const stageScheduleTimezone: (timezone: string | undefined) => void = (
    timezone: string | undefined,
  ): void => {
    const previous: string | undefined = scheduleTimezone;

    if (timezone === previous) {
      return;
    }

    const fromTimezone: string = getShownTimezone(previous);

    if (timezone) {
      setDraftLayersById((prev: Dictionary<OnCallDutyPolicyScheduleLayer>) => {
        const next: Dictionary<OnCallDutyPolicyScheduleLayer> = { ...prev };

        for (const layer of savedLayers) {
          const id: string = getLayerId(layer);
          const currentLayer: OnCallDutyPolicyScheduleLayer = prev[id] || layer;
          next[id] = reprojectLayerToTimezone({
            layer: currentLayer,
            fromTimezone: fromTimezone,
            toTimezone: timezone,
          });
        }

        for (const draftId of Array.from(draftAddedLayerIds)) {
          const currentLayer: OnCallDutyPolicyScheduleLayer | undefined =
            prev[draftId];
          if (currentLayer) {
            next[draftId] = reprojectLayerToTimezone({
              layer: currentLayer,
              fromTimezone: fromTimezone,
              toTimezone: timezone,
            });
          }
        }

        return next;
      });

      /*
       * The staged first layer as staged moves with it, so the move alone
       * does not make it the reader's.
       */
      setStarterLayer((current: StarterLayer | null) => {
        return current
          ? {
              layerId: current.layerId,
              asStaged: reprojectLayerToTimezone({
                layer: current.asStaged,
                fromTimezone: fromTimezone,
                toTimezone: timezone,
              }),
            }
          : current;
      });
    }

    setScheduleTimezone(timezone);
    noteChange();
  };

  /*
   * "Rotation layers", said with what a layer is (DefinedTerm), and the docs
   * page that explains them: the same words over the first layer's empty
   * card and over the list of layers.
   */
  const rotationLayersTitle: ReactElement = (
    <DefinedTerm term={GlossaryTerm.Layer}>
      {translator.translateText("Rotation layers")}
    </DefinedTerm>
  );

  const layersLearnMore: ReactElement = (
    <LearnMoreLink
      docsPath="/docs/on-call/schedules#layers"
      dataTestId="schedule-layers-learn-more"
    />
  );

  const timezoneCard: GetReactElementFunction = (): ReactElement => {
    // One saved before the API checked timezones: its times are read in UTC.
    const isUnknownTimezone: boolean = Boolean(
      scheduleTimezone && !OneUptimeDate.isKnownTimezone(scheduleTimezone),
    );

    return (
      <div className="mb-5">
        <Card
          title="Schedule timezone"
          description={
            isUnknownTimezone
              ? undefined
              : "Every time on the layers below is in this timezone."
          }
          rightElement={
            isTimezoneChanged && marksUnsavedChanges ? (
              <Pill
                text="Unsaved changes"
                tone={PillTone.Warning}
                dataTestId="schedule-timezone-unsaved"
              />
            ) : undefined
          }
        >
          <div className="flex flex-wrap items-center gap-3">
            <TimezoneSelectButton
              value={scheduleTimezone}
              icon={IconProp.Globe}
              placeholder="Not set: the server's own time is used"
              modalTitle={translationKey("Set schedule timezone")}
              modalDescription={translationKey(
                "Changing it keeps each time as it reads in the new timezone (a 09:00 hand-off stays at 09:00) and updates the live preview before you save.",
              )}
              submitButtonText="Apply timezone"
              dataTestId="schedule-timezone-button"
              onChange={(timezone: string | undefined) => {
                if (isMutating) {
                  return;
                }
                stageScheduleTimezone(timezone);
              }}
            />
            {isUnknownTimezone ? (
              <span
                className="text-xs text-amber-600"
                data-testid="schedule-timezone-unknown"
              >
                {translator.translateText(
                  "OneUptime does not know this timezone, so it reads every time below in UTC. Choose another one.",
                )}
              </span>
            ) : scheduleTimezone ? (
              <span className="text-xs text-gray-500">
                {translator.translateText(
                  "Everything below is in this timezone.",
                )}
              </span>
            ) : (
              <span className="text-xs text-amber-600">
                {translator.translateText("No timezone set yet. Choose one.")}
              </span>
            )}
          </div>
        </Card>
      </div>
    );
  };

  const saveBarAndGuards: GetReactElementFunction = (): ReactElement => {
    return (
      <React.Fragment>
        <LayersSaveBar
          hasUnsavedChanges={hasUnsavedChanges}
          status={saveStatus}
          changeLines={getLayersChangeLines({
            changes: changes,
            getLayerName: getLayerName,
            translator: translator,
            timezoneChange: isTimezoneChanged
              ? {
                  from: savedScheduleTimezone,
                  to: scheduleTimezone,
                }
              : undefined,
            addedLayerIds: addedKeptLayerIds,
            editedConfigLayerIds: editedConfigLayerIds,
          })}
          isReloading={isReloading}
          onSave={() => {
            saveChanges().catch((err: Error) => {
              setSaveStatus({
                kind: "error",
                message: API.getFriendlyMessage(err),
              });
            });
          }}
          onDiscard={() => {
            setShowDiscardConfirm(true);
          }}
          onReload={() => {
            reloadLayers().catch((err: Error) => {
              setActionError(API.getFriendlyMessage(err));
            });
          }}
        />

        {/*
         * Discard on the bar asks first, in the words Cancel on a dashboard
         * with unsaved changes asks in (DashboardToolbar).
         */}
        {showDiscardConfirm && (
          <ConfirmModal
            title={"Discard unsaved changes?"}
            description={
              "You have unsaved changes to this schedule's layers. If you discard them, the layers go back to how they were last saved."
            }
            submitButtonType={ButtonStyleType.DANGER}
            submitButtonText={"Discard Changes"}
            closeButtonText={"Keep Editing"}
            onSubmit={discardChanges}
            onClose={() => {
              setShowDiscardConfirm(false);
            }}
          />
        )}

        {/*
         * Leaving the page with unsaved changes asks first (LeaveGuard), in
         * the voice every editor asks in (LeaveWithoutSavingQuestion, #7973):
         * Save Changes saves as the bar does, then goes where they were going;
         * Keep Editing stays; Discard Changes goes without saving. Last, so it
         * opens above any dialog that is open on the page.
         */}
        <LeaveWithoutSavingQuestion
          prompt={leavePrompt}
          description="You have unsaved changes to this schedule's layers. If you leave now, they will be lost."
          onSaveChanges={saveChangesBeforeLeaving}
        />
      </React.Fragment>
    );
  };

  // What went wrong reading the layers again.
  const actionErrorAlert: GetReactElementFunction = (): ReactElement => {
    if (!actionError) {
      return <></>;
    }

    return (
      <div className="mb-5">
        <Alert
          type={AlertType.DANGER}
          title={actionError}
          dataTestId="schedule-layers-action-error"
          onClose={() => {
            setActionError("");
          }}
        />
      </div>
    );
  };

  if (isLoading) {
    return <CardListSkeleton count={2} lines={3} />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (savedLayers.length === 0 && draftAddedLayerIds.size === 0) {
    /*
     * The first layer, asked for in the card the layers go in - under the
     * timezone card, as the layers are - rather than on the bare page 13rem
     * below it.
     */
    return (
      <div>
        {timezoneCard()}
        {actionErrorAlert()}
        <Card
          title={rotationLayersTitle}
          titleText="Rotation layers"
          rightElement={layersLearnMore}
        >
          <EmptyState
            footer={<div>{addLayerButton(ButtonStyleType.PRIMARY)}</div>}
            id="no-layers"
            title={"Build your on-call rotation"}
            description={"Add a layer to say who is on call, and when."}
            icon={IconProp.SquareStack}
            size={EmptyStateSize.Inline}
          />
        </Card>
        {saveBarAndGuards()}
      </div>
    );
  }

  const page: ReactElement = (
    <div>
      {timezoneCard()}

      {/* Section header */}
      <div className="mb-5 flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
        <div>
          {/*
           * Its definition is drawn on the page's body (DefinedTerm), not in
           * the heading: the heading stays named "Rotation layers" while it
           * shows.
           */}
          <h2 className="text-lg font-semibold leading-6 text-gray-900">
            {rotationLayersTitle}
          </h2>
          {/* A div, not a p: the link's icon is drawn in a block of its own. */}
          <div className="mt-1.5 max-w-2xl text-sm text-gray-500">
            {translator.translateText(
              "The highest layer with someone on call is the one that pages. Put the main rotation on top, and fall-back cover below it.",
            )}{" "}
            {layersLearnMore}
          </div>
        </div>
        {/*
        Under the description on a phone, at the right edge, as a card
        header's actions always are; beside the title from sm up.
      */}
        <div className="flex-shrink-0 self-end sm:self-auto">
          {addLayerButton(ButtonStyleType.OUTLINE)}
        </div>
      </div>

      {actionErrorAlert()}

      {/*
       * Coverage gaps, stated at the point of EDITING rather than only in the
       * preview at the bottom of the page. Someone configuring a Mon-Fri layer
       * gets told immediately that nights and weekends are uncovered, instead of
       * having to scroll past every layer card to find out. Renders nothing when
       * the schedule is fully covered.
       */}
      {coverageBanner()}

      {/* Layer list: the layers the schedule keeps, and the ones to be deleted where they were. */}
      <div className="space-y-4">
        {draftLayerOrder.map((layerId: string) => {
          const layer: OnCallDutyPolicyScheduleLayer | undefined =
            layerById.get(layerId);

          if (!layer) {
            return null;
          }

          if (deletedLayerIds.has(layerId)) {
            // Saved once the page could not read the save back: deleted.
            if (!marksUnsavedChanges) {
              return null;
            }

            return (
              <DeletedLayerCard
                key={layerId}
                name={getLayerName(layerId)}
                disabled={isMutating}
                onUndo={() => {
                  undoDeleteLayer(layerId);
                }}
              />
            );
          }

          const index: number = keptLayerIds.indexOf(layerId);

          return (
            <LayerCard
              key={layerId}
              layer={layer}
              users={draftLayerUsers[layerId] || []}
              removedUsers={getRemovedLayerUsers({
                saved: savedLayerUsers[layerId] || [],
                draft: draftLayerUsers[layerId] || [],
              })}
              movedUserIds={getMovedLayerUserIds({
                saved: savedLayerUsers[layerId] || [],
                draft: draftLayerUsers[layerId] || [],
              })}
              hasUnsavedChanges={
                marksUnsavedChanges &&
                changedLayerIds.has(layerId.toLowerCase())
              }
              marksUnsavedChanges={marksUnsavedChanges}
              isNew={draftAddedLayerIds.has(layerId)}
              timezone={scheduleTimezone}
              holidayCalendars={holidayCalendars}
              overrides={overrideResolution.records}
              overridePolicyContextId={overrideResolution.policyContextId}
              overrideUserInfo={overrideResolution.userInfoById}
              index={index}
              total={keptLayerIds.length}
              isExpanded={expandedLayerIds.has(layerId)}
              focusesNameOnOpen={
                layerToNameId?.toLowerCase() === layerId.toLowerCase()
              }
              actionsDisabled={isMutating}
              validationErrors={validationErrorsByLayerId[layerId]}
              onToggleExpand={() => {
                toggleExpand(layerId);
              }}
              onMoveUp={() => {
                moveLayer(layerId, "up");
              }}
              onMoveDown={() => {
                moveLayer(layerId, "down");
              }}
              onDeleteLayer={() => {
                requestDeleteLayer(layerId);
              }}
              onLayerChange={(updated: OnCallDutyPolicyScheduleLayer) => {
                updateLayerConfig(layerId, updated);
              }}
              onUsersChange={(
                users: Array<OnCallDutyPolicyScheduleLayerUser>,
              ) => {
                updateLayerUsers(layerId, users);
              }}
              onRestoreUser={(layerUser: OnCallDutyPolicyScheduleLayerUser) => {
                restoreLayerUser(layerId, layerUser);
              }}
              onSkipUser={(person: { userId: string; name: string }) => {
                if (getSkipLockedReason(person.userId)) {
                  return;
                }

                setPersonToSkip(person);
              }}
              getSkipLockedReason={getSkipLockedReason}
            />
          );
        })}
      </div>

      {/* Add layer affordance */}
      <button
        type="button"
        onClick={() => {
          addLayer();
        }}
        disabled={isMutating}
        className={`mt-4 flex w-full items-center justify-center gap-2 rounded-xl border border-dashed border-gray-300 bg-white py-4 text-sm font-medium text-gray-500 transition-colors ${getHandDrawnButtonStateClassName(
          {
            isLocked: isMutating,
            isBusy: false,
            hoverClassName:
              "hover:border-indigo-300 hover:bg-indigo-50/40 hover:text-indigo-600",
          },
        )}`}
      >
        <Icon icon={IconProp.Add} className="h-4 w-4" />
        {translator.translateText("Add another layer")}
      </button>

      {/* Final schedule preview, of the layers as the page has them */}
      <div className="mt-8">
        <Card
          title={"Final schedule"}
          description={SCHEDULE_FINAL_SCHEDULE_DESCRIPTION}
          rightElement={
            hasUnsavedChanges ? (
              <Pill
                text="Includes unsaved changes"
                tone={PillTone.Warning}
                dataTestId="final-schedule-unsaved"
              />
            ) : undefined
          }
        >
          {isWaitingForFirstPeople ? (
            /*
             * Nobody added yet to a schedule with nothing saved: what the
             * Overview says of a schedule without layers, not a red "No one
             * is on call", a 0% coverage bar and a calendar hatched as a gap
             * before anything is entered (#13777).
             */
            <EmptyState
              id="final-schedule-nobody-yet"
              title={ScheduleNoLayersCopy.title}
              description={
                "Add people to a layer above to see who is on call, and when."
              }
              icon={IconProp.Calendar}
              size={EmptyStateSize.Inline}
            />
          ) : (
            <LayersPreview
              layers={keptLayers}
              allLayerUsers={keptLayerUsers}
              timezone={scheduleTimezone}
              holidaysByCalendar={holidayCalendars.holidaysByCalendar}
              onCallDutyPolicyScheduleId={props.onCallDutyPolicyScheduleId}
              overridesRefreshKey={overrideRefreshKey}
              coversOnlyActiveHours={coversOnlyActiveHours}
            />
          )}
        </Card>
      </div>

      {saveBarAndGuards()}

      {personToSkip && !skipLockedReason && (
        <SkipLayerUserModal
          userId={personToSkip.userId}
          name={personToSkip.name}
          nameById={scheduleUserNameById}
          policies={isSkipOnSomePolicies ? skipPolicies || [] : undefined}
          onClose={() => {
            setPersonToSkip(null);
          }}
          onSkipped={() => {
            setPersonToSkip(null);
            setOverrideRefreshKey((key: number) => {
              return key + 1;
            });
          }}
          onEditOverride={(target: UserOverrideEditTarget) => {
            setPersonToSkip(null);
            setOverrideToEdit(target);
          }}
        />
      )}

      {overrideToEdit && (
        <UserOverrideFormModal
          key={overrideToEdit.id}
          overrideToEdit={overrideToEdit}
          timezone={scheduleTimezone}
          onClose={() => {
            setOverrideToEdit(null);
          }}
          onSaved={() => {
            setOverrideToEdit(null);
            setOverrideRefreshKey((key: number) => {
              return key + 1;
            });
          }}
          onEditOverride={(target: UserOverrideEditTarget) => {
            setOverrideToEdit(target);
          }}
        />
      )}

      {showCannotDeleteOnlyLayerError && (
        <ConfirmModal
          title={`Cannot delete layer`}
          description={
            "A schedule must have at least one layer. Add another layer before deleting this one."
          }
          isLoading={false}
          submitButtonText={"Close"}
          submitButtonType={ButtonStyleType.NORMAL}
          onSubmit={() => {
            setShowCannotDeleteOnlyLayerError(false);
          }}
        />
      )}
    </div>
  );

  return <PersonColorScope colors={personColors}>{page}</PersonColorScope>;
};

export default Layers;
