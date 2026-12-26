import { OpenStackMaintenancePart } from "Common/Types/OpenStack/OpenStackMaintenancePart";
import LabelsElement from "Common/UI/Components/Label/Labels";
import ChangeScheduledMaintenanceState from "../../../Components/ScheduledMaintenance/ChangeState";
import StatusPagesElement from "../../../Components/StatusPage/StatusPagesElement";
import { getMaintenanceStatusPagesFormField } from "../../../Components/ScheduledMaintenance/MaintenanceStatusPagesFormField";
import MaintenanceStatusPagesCopy from "../../../Components/ScheduledMaintenance/MaintenanceStatusPagesCopy";
import SubscriberNotificationStatus, {
  ResendNotificationOptions,
} from "../../../Components/StatusPageSubscribers/SubscriberNotificationStatus";
import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import IconProp from "Common/Types/Icon/IconProp";
import Exception from "Common/Types/Exception/Exception";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import { DetailStyle } from "Common/UI/Components/Detail/Detail";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import getLabelsFormField from "../../../Utils/Form/LabelsFormField";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import AffectedResourcesDisplay from "../../../Components/AffectedResources/AffectedResourcesDisplay";
import { DataStoresUnderMaintenance } from "../../../Components/DataObservability/DataStoresMaintenancePicker";
import {
  getScheduledMaintenanceAffectedResourcesFormFields,
  getScheduledMaintenanceAffectedResourcesOnBeforeUpdate,
} from "../../../Components/ScheduledMaintenance/ScheduledMaintenanceAffectedResourcesFormFields";
import {
  hasScheduledMaintenanceEventEnded,
  hasScheduledMaintenanceEventStarted,
} from "../../../Components/ScheduledMaintenance/ScheduledMaintenanceMonitorStatus";
import ChangeMonitorStatusToElement from "../../../Components/MonitorStatus/ChangeMonitorStatusToElement";
import ProjectUtil from "Common/UI/Utils/Project";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OverviewCustomFields from "../../../Components/CustomFields/OverviewCustomFields";
import EventMeasurementsCard from "../../../Components/Measurement/EventMeasurementsCard";
import {
  SCHEDULED_MAINTENANCE_EVENT_MEASUREMENTS,
  getEventMeasurementRefreshKey,
} from "../../../Utils/Measurement/EventMeasurements";
import ScheduledMaintenanceCustomField from "Common/Models/DatabaseModels/ScheduledMaintenanceCustomField";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageSubscriberNotificationStatus from "Common/Types/StatusPage/StatusPageSubscriberNotificationStatus";
import SubscriberNotificationResend from "Common/Types/StatusPage/SubscriberNotificationResend";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import RecurringArrayFieldElement from "Common/UI/Components/Events/RecurringArrayFieldElement";
import Recurring from "Common/Types/Events/Recurring";
import RecurringArrayViewElement from "Common/UI/Components/Events/RecurringArrayViewElement";
import ScheduledMaintenanceFeedElement from "../../../Components/ScheduledMaintenance/ScheduledMaintenanceFeed";
import PublicNoteSubscriberNotificationDefault from "Common/Types/StatusPage/PublicNoteSubscriberNotificationDefault";
import EntityRunbooks from "../../../Components/Runbook/EntityRunbooks";
import EventOverviewSkeleton from "../../../Components/EventView/EventOverviewSkeleton";
import EventStatBar from "../../../Components/EventView/EventStatBar";
import EventStatTile from "../../../Components/EventView/EventStatTile";
import { EventStatusFact } from "../../../Components/EventView/EventStatusPanel";
import LiveDuration from "../../../Components/EventView/LiveDuration";
import {
  SCHEDULED_MAINTENANCE_TIMING_REFRESH_INTERVAL_IN_MS,
  formatScheduledMaintenanceRelativeTime,
} from "../../../Utils/ScheduledMaintenanceTiming";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import useTranslateValue from "Common/UI/Utils/Translation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  getMaintenanceEndsAtError,
  moveMaintenanceEndWithStart,
} from "../../../Components/ScheduledMaintenance/ScheduledMaintenanceForm";
import {
  PUBLISH_CHOICE,
  PublishChoice,
  PublishingDetailCopy,
  SENT_WHEN_PUBLISHED_TEXT,
  areSubscribersToldWhenPublished,
  getNextReminderNotSentText,
  getWaitingPublishAt,
  isScheduledNotificationWaitingToPublish,
} from "../../../Components/ScheduledMaintenance/ScheduledMaintenancePublishing";
import getPublishAtFormField from "../../../Components/ScheduledMaintenance/ScheduledMaintenancePublishingFormFields";
import { getColumnChoiceField } from "../../../Utils/Form/ColumnChoiceField";
import ScheduledMaintenancePublishingNotice from "../../../Components/ScheduledMaintenance/ScheduledMaintenancePublishingNotice";
import {
  MaintenanceReachQuestion,
  MaintenanceReachRecord,
  getMaintenanceReachQuestion,
  getStatusPagesListedReason,
} from "../../../Components/ScheduledMaintenance/ScheduledMaintenanceReach";
import {
  MaintenanceRemindersReason,
  MaintenanceStatusPagesReason,
} from "../../../Components/ScheduledMaintenance/ScheduledMaintenanceReachLines";
import { ScopeNotice } from "../../../Components/Incident/IncidentStatusPageScopeNotices";
import useScheduledMaintenanceReach, {
  ScheduledMaintenanceReachState,
} from "../../../Components/ScheduledMaintenance/useScheduledMaintenanceReach";
import ScheduledMaintenancePublication from "Common/Types/ScheduledMaintenance/ScheduledMaintenancePublication";
import useRecordChannelLinks, {
  getOpenInChatActions,
} from "../../../Components/Workspace/useRecordChannelLinks";
import RecordChannelMembersCard from "../../../Components/Workspace/RecordChannelMembersCard";
import FormFollowUpRecordCard from "../../../Components/FormBuilder/FollowUp/FormFollowUpRecordCard";
import FormTargetType from "Common/Types/Form/FormTargetType";
import EventFactLinks, {
  EventFactLinkItem,
} from "../../../Components/EventView/EventFactLinks";
import {
  PersonFactValue,
  getOwnersFact,
} from "../../../Components/EventView/EventPeopleFacts";
import { OwnersChange } from "../../../Components/Owners/AddOwners";
import useEventOwners, {
  EventOwnersState,
} from "../../../Components/EventView/useEventOwners";
import ScheduledMaintenanceOwnerTeam from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerTeam";
import ScheduledMaintenanceOwnerUser from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerUser";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import {
  WorkspaceChannelLink,
  WorkspaceChannelRecordType,
} from "Common/Types/Workspace/WorkspaceChannelLink";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import useHeroPostUpdate, {
  HeroPostUpdateControls,
} from "../../../Components/EventNotes/useHeroPostUpdate";
import {
  getScheduledMaintenancePrivateNoteKind,
  getScheduledMaintenancePublicNoteKind,
} from "../../../Components/EventNotes/NoteKinds/ScheduledMaintenanceNoteKinds";
import { formatCompactDurationInMinutes } from "../../../Utils/CompactDuration";

// How many status page names the header lists before summarising the rest.
export const MAX_STATUS_PAGE_NAMES_IN_HEADER: number = 2;

// The details card's note when none of the event's status pages shows it.
export const STATUS_PAGES_NOT_SHOWN_NOTE_TEST_ID: string =
  "scheduled-maintenance-status-pages-not-shown-note";

// The details card's Edit: labels folded under Advanced on Event, as on the create form.
const detailsAdvancedSection: FormFieldCollapsibleSection<ScheduledMaintenance> =
  getAdvancedFormSection<ScheduledMaintenance>();

/*
 * When the event shows on its status pages, as its Edit asks it: Right
 * away, or the time picked - in the reader's timezone and language.
 */
const PublishingDetailValue: FunctionComponent<{
  item: ScheduledMaintenance;
}> = (props: { item: ScheduledMaintenance }): ReactElement => {
  const translator: Translator = useTranslator();
  const publishAt: Date | null = ScheduledMaintenancePublication.getPublishAt(
    props.item,
  );

  return (
    <span data-testid="scheduled-maintenance-publish-on-status-pages">
      {publishAt
        ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(publishAt)
        : translator.translateText(PublishingDetailCopy.rightAway)}
    </span>
  );
};

type GetStatusPagesFactFunction = (
  statusPages: Array<StatusPage> | undefined,
  translator: Translator,
) => ReactElement;

/*
 * The status pages the event shows on, each a link to its page, one under
 * another; the first two, then "+N more". An event on none says so.
 */
const getStatusPagesFact: GetStatusPagesFactFunction = (
  statusPages: Array<StatusPage> | undefined,
  translator: Translator,
): ReactElement => {
  const items: Array<EventFactLinkItem> = (statusPages || [])
    .map((statusPage: StatusPage, index: number): EventFactLinkItem => {
      return {
        key: statusPage._id?.toString() || `status-page-${index}`,
        name: (statusPage.name || "").trim(),
        route: statusPage._id
          ? RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW] as Route,
              { modelId: new ObjectID(statusPage._id.toString()) },
            )
          : undefined,
      };
    })
    .filter((item: EventFactLinkItem): boolean => {
      return item.name.length > 0;
    });

  if (items.length === 0) {
    return (
      <span
        data-testid="event-status-page-links"
        className="font-normal text-gray-500"
      >
        {translator.translateText(MaintenanceStatusPagesCopy.notShownFact)}
      </span>
    );
  }

  return (
    <EventFactLinks
      dataTestId="event-status-page-links"
      maxVisible={MAX_STATUS_PAGE_NAMES_IN_HEADER}
      items={items}
    />
  );
};

/*
 * The Duration cell's description. It is one locale key with the zone as a
 * placeholder: glued onto the English text, the zone made every rendered
 * string unique, so it never matched a translation.
 */
export const PLANNED_WINDOW_DESCRIPTION_TEMPLATE: string =
  "Planned window · times in {{abbreviation}}";

export interface MaintenanceWindowProgress {
  plannedMs: number;
  elapsedMs: number;
  remainingMs: number;
  overrunMs: number;
  percent: number;
  clampedPercent: number;
  tone: "normal" | "near-end" | "overrunning";
}

export const getMaintenanceWindowProgress: (params: {
  startsAt: Date;
  endsAt: Date;
  now: Date;
}) => MaintenanceWindowProgress | null = (params: {
  startsAt: Date;
  endsAt: Date;
  now: Date;
}): MaintenanceWindowProgress | null => {
  const plannedMs: number = params.endsAt.getTime() - params.startsAt.getTime();

  if (plannedMs <= 0) {
    return null;
  }

  const elapsedMs: number = Math.max(
    0,
    params.now.getTime() - params.startsAt.getTime(),
  );
  const percent: number = Math.round((elapsedMs / plannedMs) * 100);
  const clampedPercent: number = Math.min(100, Math.max(0, percent));
  const overrunMs: number = Math.max(0, elapsedMs - plannedMs);
  const remainingMs: number = Math.max(0, plannedMs - elapsedMs);
  const tone: "normal" | "near-end" | "overrunning" =
    overrunMs > 0 ? "overrunning" : percent >= 80 ? "near-end" : "normal";

  return {
    plannedMs,
    elapsedMs,
    remainingMs,
    overrunMs,
    percent,
    clampedPercent,
    tone,
  };
};

interface WindowStatsProps {
  eventStartsAt: Date;
  eventEndsAt: Date;
  isOngoing?: boolean | undefined;
  now?: Date | undefined;
}

/*
 * The planned window under the header. It keeps its own clock, so the
 * "in 2 hours" / "2 hours ago" descriptions stay current without
 * re-rendering the rest of the page every tick.
 */
export const ScheduledMaintenanceWindowStats: FunctionComponent<
  WindowStatsProps
> = (props: WindowStatsProps): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();
  const eventStartsAt: Date = props.eventStartsAt;
  const eventEndsAt: Date = props.eventEndsAt;
  const [now, setNow] = useState<Date>(
    props.now || OneUptimeDate.getCurrentDate(),
  );

  useEffect(() => {
    if (props.now) {
      return;
    }

    const timeout: ReturnType<typeof setTimeout> = setTimeout(() => {
      setNow(OneUptimeDate.getCurrentDate());
    }, SCHEDULED_MAINTENANCE_TIMING_REFRESH_INTERVAL_IN_MS);

    return () => {
      clearTimeout(timeout);
    };
  }, [now, props.now]);

  const activeNow: Date = props.now || now;

  /*
   * Looked up with its placeholder still in it and filled in here, which also
   * works where no i18next instance is ready to interpolate. EventStatTile
   * shows its description as is, so it is not looked up a second time.
   */
  const timezoneValues: Dictionary<string> = {
    abbreviation: OneUptimeDate.getCurrentTimezoneString(),
  };

  const plannedWindowDescription: string = (
    translateString(PLANNED_WINDOW_DESCRIPTION_TEMPLATE) ||
    PLANNED_WINDOW_DESCRIPTION_TEMPLATE
  ).replace(/\{\{(\w+)\}\}/g, (placeholder: string, name: string): string => {
    return timezoneValues[name] ?? placeholder;
  });

  const windowProgress: MaintenanceWindowProgress | null = props.isOngoing
    ? getMaintenanceWindowProgress({
        startsAt: eventStartsAt,
        endsAt: eventEndsAt,
        now: activeNow,
      })
    : null;

  return (
    <div className="mb-5">
      <EventStatBar columns={3} ariaLabel="Maintenance window">
        <EventStatTile
          variant="segment"
          label="Starts"
          value={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
            eventStartsAt,
          )}
          description={formatScheduledMaintenanceRelativeTime(
            eventStartsAt,
            activeNow,
          )}
          icon={IconProp.Calendar}
        />
        <EventStatTile
          variant="segment"
          label="Ends"
          value={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
            eventEndsAt,
          )}
          description={formatScheduledMaintenanceRelativeTime(
            eventEndsAt,
            activeNow,
          )}
          icon={IconProp.Calendar}
        />
        <EventStatTile
          variant="segment"
          label="Duration"
          value={
            <LiveDuration startDate={eventStartsAt} endDate={eventEndsAt} />
          }
          description={plannedWindowDescription}
          icon={IconProp.Clock}
        />
      </EventStatBar>

      {windowProgress && (
        <div
          data-testid="scheduled-maintenance-window-progress"
          data-progress-tone={windowProgress.tone}
          className="mt-2.5 rounded-xl border border-gray-200 bg-white px-4 py-3 shadow-sm"
        >
          <div className="mb-1.5 flex flex-wrap items-center justify-between gap-2 text-xs">
            <span className="font-medium text-gray-700">
              {translator.translateTemplate(
                "{{elapsed}} of {{planned}} elapsed",
                {
                  elapsed: formatCompactDurationInMinutes(
                    Math.round(windowProgress.elapsedMs / 60000),
                    translator.language,
                  ),
                  planned: formatCompactDurationInMinutes(
                    Math.round(windowProgress.plannedMs / 60000),
                    translator.language,
                  ),
                },
              )}
            </span>
            <span
              data-testid="scheduled-maintenance-window-progress-status"
              className={`font-medium tabular-nums ${
                windowProgress.tone === "overrunning"
                  ? "text-red-600"
                  : windowProgress.tone === "near-end"
                    ? "text-amber-700"
                    : "text-gray-600"
              }`}
            >
              {windowProgress.tone === "overrunning"
                ? translator.translateTemplate("Overrunning by {{duration}}", {
                    duration: formatCompactDurationInMinutes(
                      Math.max(1, Math.round(windowProgress.overrunMs / 60000)),
                      translator.language,
                    ),
                  })
                : translator.translateTemplate(
                    "{{percent}}% · {{remaining}} remaining",
                    {
                      percent: translator.formatNumber(
                        windowProgress.clampedPercent,
                      ),
                      remaining: formatCompactDurationInMinutes(
                        Math.round(windowProgress.remainingMs / 60000),
                        translator.language,
                      ),
                    },
                  )}
            </span>
          </div>
          <div
            className="h-2 w-full overflow-hidden rounded-full bg-gray-100"
            role="progressbar"
            aria-label={translator.translateText("Maintenance window progress")}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={windowProgress.clampedPercent}
          >
            <div
              data-testid="scheduled-maintenance-window-progress-fill"
              className={`h-full rounded-full transition-all ${
                windowProgress.tone === "overrunning"
                  ? "bg-red-500"
                  : windowProgress.tone === "near-end"
                    ? "bg-amber-500"
                    : "bg-indigo-500"
              }`}
              style={{ width: `${windowProgress.clampedPercent}%` }}
            />
          </div>
        </div>
      )}
    </div>
  );
};

/*
 * A loaded event, stamped with the id it was read for. The page stays mounted
 * when the reader moves to another event, so an item that is not stamped with
 * the current id must never be rendered as if it were that event.
 */
interface LoadedScheduledMaintenance {
  modelId: string;
  item: ScheduledMaintenance;
  /*
   * The project's states, with their places and flags: with the event's
   * own state, what tells whether it has started.
   */
  states: Array<ScheduledMaintenanceState>;
}

/*
 * The project's scheduled maintenance states, in their order, with what
 * tells one kind from another. Read with the event, for whether it has
 * started (its Change Monitor Status to can be changed until then). A
 * failed read answers no states rather than failing the page: the event's
 * own state still decides for the built-in states, and the server refuses
 * a change after the start whatever the page shows.
 */
const fetchScheduledMaintenanceStates: () => Promise<
  Array<ScheduledMaintenanceState>
> = async (): Promise<Array<ScheduledMaintenanceState>> => {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  if (!projectId) {
    return [];
  }

  try {
    const states: ListResult<ScheduledMaintenanceState> =
      await ModelAPI.getList<ScheduledMaintenanceState>({
        modelType: ScheduledMaintenanceState,
        query: {
          projectId: projectId,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: {
          _id: true,
          order: true,
          isScheduledState: true,
          isOngoingState: true,
          isEndedState: true,
          isResolvedState: true,
        },
        sort: {
          order: SortOrder.Ascending,
        },
      });

    return states.data;
  } catch {
    return [];
  }
};

// A failed resend, stamped with the event it failed for.
interface ResendNotificationErrorState {
  modelId: string;
  message: string;
}

const ScheduledMaintenanceView: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  const modelIdString: string = modelId.toString();
  const [refreshToggle, setRefreshToggle] = useState<boolean>(false);
  const [feedRefreshToken, setFeedRefreshToken] = useState<number>(0);
  const [loadedEvent, setLoadedEvent] =
    useState<LoadedScheduledMaintenance | null>(null);
  /*
   * Which event the latest settled request (loaded or failed) was for. Only
   * the first load of an event shows the skeleton; later refreshes (after an
   * action or an edit) update the page in place instead of unmounting it.
   */
  const [loadedModelId, setLoadedModelId] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string>("");
  const [resendNotificationErrorState, setResendNotificationErrorState] =
    useState<ResendNotificationErrorState | null>(null);
  const resendNotificationError: string =
    resendNotificationErrorState?.modelId === modelIdString
      ? resendNotificationErrorState.message
      : "";
  const latestRequestRef: MutableRefObject<number> = useRef<number>(0);

  const fetchScheduledMaintenance: () => Promise<void> =
    async (): Promise<void> => {
      const requestNumber: number = latestRequestRef.current + 1;
      latestRequestRef.current = requestNumber;

      try {
        // Out together with the event's own read.
        const statesRequest: Promise<Array<ScheduledMaintenanceState>> =
          fetchScheduledMaintenanceStates();

        const item: ScheduledMaintenance | null =
          await ModelAPI.getItem<ScheduledMaintenance>({
            modelType: ScheduledMaintenance,
            id: modelId,
            select: {
              startsAt: true,
              endsAt: true,
              // When it was created: how long to look for its new channel.
              createdAt: true,
              title: true,
              scheduledMaintenanceNumber: true,
              scheduledMaintenanceNumberWithPrefix: true,
              shouldStatusPageSubscribersBeNotifiedOnEventCreated: true,
              shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing:
                true,
              shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded:
                true,
              /*
               * Whether it is on its status pages yet, and when it will be:
               * the header says so while it waits for its publish time.
               */
              isVisibleOnStatusPage: true,
              publishOnStatusPageAt: true,
              subscriberNotificationStatusOnEventScheduled: true,
              statusPages: {
                _id: true,
                name: true,
              },
              createdByUser: {
                name: true,
                email: true,
              },
              /*
               * For the Measurements card: whether the event has ended
               * (nothing it waits for comes after that), and which state it
               * is in (a new one is when its values can have changed). With
               * its place and the other flags, whether it has started: its
               * Change Monitor Status to can be changed until then.
               */
              currentScheduledMaintenanceState: {
                _id: true,
                order: true,
                isScheduledState: true,
                isOngoingState: true,
                isEndedState: true,
                isResolvedState: true,
              },
            },
          });

        const states: Array<ScheduledMaintenanceState> = await statesRequest;

        // A newer request (another event, or a later refresh) owns the page now.
        if (requestNumber !== latestRequestRef.current) {
          return;
        }

        if (item) {
          setLoadedEvent({
            modelId: modelIdString,
            item: item,
            states: states,
          });
          setLoadError("");
        } else {
          setLoadedEvent(null);
          setLoadError("This maintenance event could not be found.");
        }
      } catch (err: unknown) {
        if (requestNumber !== latestRequestRef.current) {
          return;
        }

        /*
         * A failed background refresh keeps the page that is already on
         * screen; only a failed first load has nothing to fall back to. The
         * previous event is not something to fall back to: drop it, so the
         * error shows instead of that event under this one's URL.
         */
        setLoadedEvent(
          (
            current: LoadedScheduledMaintenance | null,
          ): LoadedScheduledMaintenance | null => {
            return current?.modelId === modelIdString ? current : null;
          },
        );
        setLoadError(API.getFriendlyMessage(err as Exception));
      }

      setLoadedModelId(modelIdString);
    };

  useEffect(() => {
    fetchScheduledMaintenance().catch((err: unknown) => {
      setLoadError(API.getFriendlyMessage(err as Exception));
    });
  }, [modelIdString, refreshToggle]);

  const refreshPage: () => void = (): void => {
    setRefreshToggle((prev: boolean) => {
      return !prev;
    });
  };

  const handleResendNotification: (
    options: ResendNotificationOptions,
  ) => Promise<void> = async (
    options: ResendNotificationOptions,
  ): Promise<void> => {
    setResendNotificationErrorState(null);

    try {
      // Reset the notification status to Pending so the worker can pick it up again
      await ModelAPI.updateById({
        id: modelId,
        modelType: ScheduledMaintenance,
        data: {
          subscriberNotificationStatusOnEventScheduled:
            StatusPageSubscriberNotificationStatus.Pending,
          subscriberNotificationStatusMessage:
            "Notification queued for resending",
        },
        miscDataProps: SubscriberNotificationResend.getMiscDataProps({
          isToAllSubscribers: options.isToAllStatusPages,
        }),
      });

      refreshPage();
    } catch (err: unknown) {
      setResendNotificationErrorState({
        modelId: modelIdString,
        message: API.getFriendlyMessage(err as Exception),
      });
    }
  };

  const isCurrentEventLoaded: boolean = loadedEvent?.modelId === modelIdString;

  // The event's owners, teams first, for its header.
  const owners: EventOwnersState = useEventOwners({
    ownerUserModelType: ScheduledMaintenanceOwnerUser,
    ownerTeamModelType: ScheduledMaintenanceOwnerTeam,
    resourceIdField: "scheduledMaintenanceId",
    resourceId: modelId,
  });

  // The event's own chat channels: Open in Slack / Teams / Mattermost.
  const channelLinks: Array<WorkspaceChannelLink> = useRecordChannelLinks({
    recordType: WorkspaceChannelRecordType.ScheduledMaintenance,
    recordId: modelId,
    // A rule's channel arrives a moment after a new event is created.
    recordStartedAt: isCurrentEventLoaded
      ? loadedEvent?.item?.createdAt
      : undefined,
  });

  /*
   * What the status pages the event is on do with it (#9920, #9974), which
   * the server answers for, as the event's Edit would save them: the
   * header's band says it shows on them from its publish time, and that
   * their subscribers are told it is scheduled then, only once one of them
   * shows maintenance events (and notifies them); and the details card
   * says when none of them shows it. Asked once for every place, for an
   * event on at least one page.
   */
  const statusPagesReachQuestion: MaintenanceReachQuestion | null =
    isCurrentEventLoaded
      ? getMaintenanceReachQuestion({
          values: {
            statusPages: loadedEvent?.item?.statusPages,
            _id: modelIdString,
          },
          record: MaintenanceReachRecord.Event,
        })
      : null;
  const statusPagesReach: ScheduledMaintenanceReachState =
    useScheduledMaintenanceReach(statusPagesReachQuestion);

  /*
   * Off when the event was created without notifying status page
   * subscribers; the feed's public note form and hero composer then start
   * with "Notify Status Page Subscribers" unticked.
   */
  const notifyStatusPageSubscribersByDefault: boolean =
    PublicNoteSubscriberNotificationDefault.shouldNotifyForScheduledMaintenance(
      isCurrentEventLoaded ? loadedEvent?.item : undefined,
    );

  // Hero "Post Update" action: opens the shared note composer in 1 click.
  const heroPostUpdate: HeroPostUpdateControls = useHeroPostUpdate({
    actionId: "scheduled-maintenance-post-update-btn",
    actionLabel: "Post Update",
    dialogTitle: "Post Update",
    publicNoteKind: getScheduledMaintenancePublicNoteKind({
      scheduledMaintenanceId: modelId,
      isNotifyingByDefault: notifyStatusPageSubscribersByDefault,
    }),
    privateNoteKind: getScheduledMaintenancePrivateNoteKind({
      scheduledMaintenanceId: modelId,
    }),
    onPosted: () => {
      setFeedRefreshToken((token: number) => {
        return token + 1;
      });
    },
  });

  if (!isCurrentEventLoaded) {
    if (loadedModelId === modelIdString && loadError) {
      return (
        <ErrorMessage
          message={loadError}
          onRefreshClick={() => {
            setLoadError("");
            setLoadedModelId(null);
            refreshPage();
          }}
        />
      );
    }

    return <EventOverviewSkeleton loadingText="Loading maintenance event" />;
  }

  const scheduledMaintenance: ScheduledMaintenance | undefined =
    loadedEvent?.item;

  /*
   * The Edit's values with what the event says of its subscribers but the
   * Edit does not hold - whether it is shown on its status pages, and its
   * three switches, set when it was created - for the notes that say what
   * its pages will do (#9974). What the Edit holds wins.
   */
  const withEventSubscriberSettings: (values: unknown) => unknown = (
    values: unknown,
  ): unknown => {
    return {
      isVisibleOnStatusPage: scheduledMaintenance?.isVisibleOnStatusPage,
      shouldStatusPageSubscribersBeNotifiedOnEventCreated:
        scheduledMaintenance?.shouldStatusPageSubscribersBeNotifiedOnEventCreated,
      shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing:
        scheduledMaintenance?.shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing,
      shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded:
        scheduledMaintenance?.shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded,
      ...(values && typeof values === "object"
        ? (values as Record<string, unknown>)
        : {}),
    };
  };
  /*
   * Whether the event has started: its Change Monitor Status to can be
   * changed until then, and is read-only after (Affected Resources).
   */
  const hasEventStarted: boolean = hasScheduledMaintenanceEventStarted({
    states: loadedEvent?.states || [],
    currentState: scheduledMaintenance?.currentScheduledMaintenanceState,
  });
  /*
   * Whether the event is over, by the same rule: Ended, Completed, or a
   * state of the project's own placed after Ended, such as "Reviewing". The
   * Measurements card then reads a state it never reached as not reached,
   * rather than a clock still running.
   */
  const isEventOver: boolean = hasScheduledMaintenanceEventEnded({
    states: loadedEvent?.states || [],
    currentState: scheduledMaintenance?.currentScheduledMaintenanceState,
  });
  const eventStartsAt: Date | undefined = scheduledMaintenance?.startsAt;
  const eventEndsAt: Date | undefined = scheduledMaintenance?.endsAt;
  const eventTitle: string | undefined =
    scheduledMaintenance?.title || undefined;
  const eventNumber: string | undefined =
    scheduledMaintenance?.scheduledMaintenanceNumberWithPrefix ||
    (scheduledMaintenance?.scheduledMaintenanceNumber
      ? "#" + scheduledMaintenance.scheduledMaintenanceNumber
      : undefined);

  /*
   * Who owns the event (teams first), where it shows, and who created it.
   * Adding owners - the Add owners list, right there - is offered until the
   * event is over, to a reader who may add one.
   */
  const heroFacts: Array<EventStatusFact> = [];

  const ownersFact: EventStatusFact | null = getOwnersFact({
    owners: owners.owners,
    ownersRoute: RouteUtil.populateRouteParams(
      RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW_OWNERS] as Route,
      { modelId: modelId },
    ),
    addOwners:
      !isEventOver && owners.canAddOwners
        ? {
            target: owners.target,
            onOwnersChanged: async (change: OwnersChange): Promise<void> => {
              // An owner added is a new feed entry too.
              if (change.wasAdded) {
                setFeedRefreshToken((token: number) => {
                  return token + 1;
                });
              }
              await owners.refresh();
            },
          }
        : undefined,
  });

  if (ownersFact) {
    heroFacts.push(ownersFact);
  }

  heroFacts.push({
    label: "Status pages",
    value: getStatusPagesFact(scheduledMaintenance?.statusPages, translator),
    icon: IconProp.Globe,
  });

  /*
   * Kept to the team until its publish time: the header's band says it is
   * not on its status pages yet, and when it will be (#5249).
   */
  const waitingPublishAt: Date | null =
    getWaitingPublishAt(scheduledMaintenance);

  const createdByName: string =
    scheduledMaintenance?.createdByUser?.name?.toString() ||
    scheduledMaintenance?.createdByUser?.email?.toString() ||
    "";

  if (createdByName) {
    heroFacts.push({
      label: "Created by",
      value: <PersonFactValue name={createdByName} />,
      icon: IconProp.User,
    });
  }

  return (
    <Fragment key={modelIdString}>
      <ChangeScheduledMaintenanceState
        scheduledMaintenanceId={modelId}
        eventNumber={eventNumber}
        title={eventTitle}
        eventStartsAt={eventStartsAt}
        eventEndsAt={eventEndsAt}
        subscriberNotificationSettings={scheduledMaintenance}
        facts={heroFacts}
        publishingNotice={
          waitingPublishAt ? (
            <ScheduledMaintenancePublishingNotice
              scheduledMaintenanceId={modelId}
              publishAt={waitingPublishAt}
              areSubscribersTold={areSubscribersToldWhenPublished(
                scheduledMaintenance,
                statusPagesReach.reach
                  ? statusPagesReach.reach.nothingSentReason
                  : undefined,
              )}
              statusPagesReason={
                statusPagesReach.reach
                  ? statusPagesReach.reach.nothingSentReason
                  : undefined
              }
              onPublished={() => {
                // Its details, and the subscriber notification it now sends.
                refreshPage();
                setFeedRefreshToken((token: number) => {
                  return token + 1;
                });
              }}
            />
          ) : undefined
        }
        secondaryActions={[
          ...heroPostUpdate.actions,
          ...getOpenInChatActions(channelLinks),
        ]}
        onActionComplete={() => {
          // The state change adds a feed item and can change the details.
          refreshPage();
          setFeedRefreshToken((token: number) => {
            return token + 1;
          });
        }}
      />

      {heroPostUpdate.dialog}

      {eventStartsAt && eventEndsAt && (
        <ScheduledMaintenanceWindowStats
          eventStartsAt={eventStartsAt}
          eventEndsAt={eventEndsAt}
          isOngoing={hasEventStarted && !isEventOver}
        />
      )}

      <div className="grid grid-cols-1 items-start gap-6 xl:grid-cols-3">
        <div className="min-w-0 xl:col-span-2">
          <EntityRunbooks scheduledMaintenanceId={modelId} hideIfEmpty={true} />

          <ScheduledMaintenanceFeedElement
            scheduledMaintenanceId={modelId}
            refreshToken={feedRefreshToken}
            notifyStatusPageSubscribersByDefault={
              notifyStatusPageSubscribersByDefault
            }
          />
        </div>

        <div className="min-w-0 xl:col-span-1">
          {/* Who is in the event's own channel, above its details. */}
          <RecordChannelMembersCard
            recordType={WorkspaceChannelRecordType.ScheduledMaintenance}
            recordId={modelId}
            links={channelLinks}
            // Somebody added is a new feed entry.
            onChanged={() => {
              setFeedRefreshToken((token: number) => {
                return token + 1;
              });
            }}
          />

          {/*
           * A form submission's follow-up, when a form created this record:
           * a reply is a new private note in the feed.
           */}
          <FormFollowUpRecordCard
            recordType={FormTargetType.ScheduledMaintenance}
            recordId={modelId}
            onChanged={() => {
              setFeedRefreshToken((token: number) => {
                return token + 1;
              });
            }}
          />

          {/* ScheduledMaintenance View  */}
          <CardModelDetail<ScheduledMaintenance>
            name="Scheduled Maintenance Details"
            cardProps={{
              title: "Maintenance Details",
              description: "Key facts about this maintenance event.",
              headerLayout: "stacked",
            }}
            refresher={refreshToggle}
            /*
             * The create form's steps, for what this card edits: the
             * resources, the description and the owners have cards and
             * pages of their own, so the second step holds only the status
             * pages and the reminders. Whether subscribers hear about the
             * event when it is scheduled, starts and ends is set once, when
             * it is created (those columns cannot be updated).
             */
            formSteps={[
              {
                title: "Maintenance Details",
                id: "event",
              },
              {
                title: "Status Pages",
                id: "status-pages",
              },
            ]}
            isEditable={true}
            editButtonText="Edit"
            onSaveSuccess={() => {
              // refresh page-level state (event window stat bar + status-panel countdown) after an in-card edit.
              refreshPage();
              setFeedRefreshToken((token: number) => {
                return token + 1;
              });
            }}
            formFields={[
              {
                field: {
                  title: true,
                },
                stepId: "event",
                title: "Title",
                fieldType: FormFieldSchemaType.Text,
                required: true,
                placeholder: "Event Title",
                validation: {
                  minLength: 2,
                },
              },
              // Moving the start moves the end with it, as on the create form.
              {
                field: {
                  startsAt: true,
                },
                stepId: "event",
                title: "Starts At",
                fieldType: FormFieldSchemaType.DateTime,
                required: true,
                placeholder: "Pick Date and Time",
                onChange: moveMaintenanceEndWithStart,
              },
              {
                field: {
                  endsAt: true,
                },
                title: "Ends At",
                stepId: "event",
                fieldType: FormFieldSchemaType.DateTime,
                required: true,
                placeholder: "Pick Date and Time",
                customValidation: (
                  values: FormValues<ScheduledMaintenance>,
                ): string | null => {
                  return getMaintenanceEndsAtError(values);
                },
              },
              getLabelsFormField<ScheduledMaintenance>({
                stepId: "event",
                collapsibleSection: detailsAdvancedSection,
              }),
              /*
               * Under it, the pages that show the event's monitors, one
               * click to add. The monitors are edited in the Affected
               * Resources card, so they are read from the event.
               */
              getMaintenanceStatusPagesFormField<ScheduledMaintenance>({
                stepId: "status-pages",
                monitorsOf: {
                  modelType: ScheduledMaintenance,
                  modelId: modelId,
                },
                /*
                 * What the pages picked will do with the event, when that
                 * is nothing (#9974): this Edit has no Subscriber
                 * Notifications section to say it, and its switches - set
                 * when it was created - come from the event itself.
                 */
                getReachNote: (values: unknown): ReactElement => {
                  return (
                    <MaintenanceStatusPagesReason
                      values={withEventSubscriberSettings(values)}
                      record={MaintenanceReachRecord.Event}
                    />
                  );
                },
              }),
              /*
               * When it shows on them - Right away, or At a date and time -
               * drawn open beside them: this is where an event's publishing
               * is moved, or brought forward to right away. Create asks it
               * first in its folded Subscriber Notifications.
               */
              getColumnChoiceField<ScheduledMaintenance, PublishChoice>({
                config: PUBLISH_CHOICE,
                column: "publishOnStatusPageAt",
                stepId: "status-pages",
                // Open: no fold, for the question an Edit is for.
                collapsibleSection: undefined,
              }),
              getPublishAtFormField({
                stepId: "status-pages",
              }),
              {
                field: {
                  sendSubscriberNotificationsOnBeforeTheEvent: true,
                },
                stepId: "status-pages",
                title: "Reminders before the event",
                description:
                  "Remind subscribers before the event starts, for example 1 day before.",
                fieldType: FormFieldSchemaType.CustomComponent,
                getCustomElement: (
                  value: FormValues<ScheduledMaintenance>,
                  props: CustomElementProps,
                ) => {
                  return (
                    <RecurringArrayFieldElement
                      {...props}
                      initialValue={
                        value.sendSubscriberNotificationsOnBeforeTheEvent as Array<Recurring>
                      }
                    />
                  );
                },
                /*
                 * Which reminders are not sent: due before it is published,
                 * or whose time has passed (#9974).
                 */
                getFooterElement: (
                  values: FormValues<ScheduledMaintenance>,
                ): ReactElement => {
                  return (
                    <MaintenanceRemindersReason
                      values={withEventSubscriberSettings(values)}
                    />
                  );
                },
                required: false,
              },
            ]}
            modelDetailProps={{
              showDetailsInNumberOfColumns: 1,
              style: DetailStyle.Compact,
              modelType: ScheduledMaintenance,
              id: "model-detail-scheduledMaintenances",
              selectMoreFields: {
                scheduledMaintenanceNumberWithPrefix: true,
                shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing:
                  true,
                shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded:
                  true,
                nextSubscriberNotificationBeforeTheEventAt: true,
                subscriberNotificationStatusMessage: true,
                /*
                 * Whether its next reminder goes out: not while it is
                 * hidden from its status pages, nor before it is published.
                 */
                isVisibleOnStatusPage: true,
              },
              fields: [
                {
                  field: {
                    startsAt: true,
                  },
                  title: "Starts At",
                  fieldType: FieldType.DateTime,
                },
                {
                  field: {
                    endsAt: true,
                  },
                  title: "Ends At",
                  fieldType: FieldType.DateTime,
                },
                {
                  field: {
                    createdAt: true,
                  },
                  title: "Created At",
                  fieldType: FieldType.DateTime,
                },
                {
                  field: {
                    statusPages: {
                      name: true,
                      _id: true,
                    },
                  },
                  title: "Shown on Status Pages",
                  fieldType: FieldType.Element,
                  getElement: (item: ScheduledMaintenance): ReactElement => {
                    /*
                     * The pages it was put on, and - once the server has
                     * said none of them shows maintenance events - that it
                     * shows on none of them (#9974).
                     */
                    const notShownReason: string | null =
                      (item.statusPages || []).length > 0
                        ? getStatusPagesListedReason(statusPagesReach.reach)
                        : null;

                    return (
                      <>
                        <StatusPagesElement
                          statusPages={item.statusPages || []}
                          noItemsMessage={
                            MaintenanceStatusPagesCopy.notShownFact
                          }
                        />
                        {notShownReason ? (
                          <ScopeNotice
                            text={
                              translator.translateText(notShownReason) ||
                              notShownReason
                            }
                            dataTestId={STATUS_PAGES_NOT_SHOWN_NOTE_TEST_ID}
                          />
                        ) : (
                          <></>
                        )}
                      </>
                    );
                  },
                },
                /*
                 * When it shows on them: Right away, or the time its Edit
                 * picked. Listed only for an event that has a time - for
                 * every other, Right away is what every event does.
                 */
                {
                  field: {
                    publishOnStatusPageAt: true,
                  },
                  title: PublishingDetailCopy.title,
                  fieldType: FieldType.Element,
                  showIf: (item: ScheduledMaintenance): boolean => {
                    return ScheduledMaintenancePublication.hasPublishTime(item);
                  },
                  getElement: (item: ScheduledMaintenance): ReactElement => {
                    return <PublishingDetailValue item={item} />;
                  },
                },
                {
                  field: {
                    sendSubscriberNotificationsOnBeforeTheEvent: true,
                  },
                  title: "Subscriber Reminders",
                  fieldType: FieldType.Element,
                  getElement: (item: ScheduledMaintenance): ReactElement => {
                    const reminders: Array<Recurring> =
                      item.sendSubscriberNotificationsOnBeforeTheEvent || [];
                    // A reminder due while it is not shown is not sent.
                    const nextReminderNotSentText: string | null =
                      getNextReminderNotSentText(item);

                    if (reminders.length === 0) {
                      return (
                        <span className="text-gray-500">
                          {translator.translateText("No reminders configured")}
                        </span>
                      );
                    }

                    return (
                      <div className="space-y-1.5">
                        <RecurringArrayViewElement
                          value={reminders}
                          postfix=" before the event begins"
                        />
                        <div className="text-xs text-gray-500">
                          {item.nextSubscriberNotificationBeforeTheEventAt
                            ? translator.translateTemplate(
                                "Next reminder: {{date}}",
                                {
                                  date: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                                    item.nextSubscriberNotificationBeforeTheEventAt,
                                  ),
                                },
                              )
                            : translator.translateText("No upcoming reminders")}
                        </div>
                        {nextReminderNotSentText ? (
                          <p
                            className="text-xs text-gray-500"
                            data-testid="scheduled-maintenance-next-reminder-not-sent"
                          >
                            {translator.translateText(nextReminderNotSentText)}
                          </p>
                        ) : (
                          <></>
                        )}
                      </div>
                    );
                  },
                },
                {
                  field: {
                    subscriberNotificationStatusOnEventScheduled: true,
                  },
                  title: "Subscriber Notifications",
                  fieldType: FieldType.Element,
                  getElement: (item: ScheduledMaintenance): ReactElement => {
                    return (
                      <div>
                        <SubscriberNotificationStatus
                          status={
                            item.subscriberNotificationStatusOnEventScheduled
                          }
                          subscriberNotificationStatusMessage={
                            item.subscriberNotificationStatusMessage
                          }
                          /*
                           * Queued for the publish time, not about to go:
                           * a clock, saying when it is sent.
                           */
                          statusText={
                            isScheduledNotificationWaitingToPublish(item)
                              ? SENT_WHEN_PUBLISHED_TEXT
                              : undefined
                          }
                          isWaiting={isScheduledNotificationWaitingToPublish(
                            item,
                          )}
                          onResendNotification={handleResendNotification}
                        />
                        {resendNotificationError && (
                          <p
                            role="alert"
                            className="mt-1.5 text-xs text-red-600"
                          >
                            <ErrorSentence
                              template="Could not resend notifications: {{error}}"
                              error={resendNotificationError}
                            />
                          </p>
                        )}
                      </div>
                    );
                  },
                },
                {
                  field: {
                    labels: {
                      name: true,
                      color: true,
                    },
                  },
                  title: "Labels",
                  fieldType: FieldType.Element,
                  getElement: (item: ScheduledMaintenance): ReactElement => {
                    return <LabelsElement labels={item["labels"] || []} />;
                  },
                },
                {
                  field: {
                    scheduledMaintenanceNumber: true,
                    scheduledMaintenanceNumberWithPrefix: true,
                  },
                  title: "Scheduled Maintenance Number",
                  fieldType: FieldType.Element,
                  getElement: (item: ScheduledMaintenance): ReactElement => {
                    if (!item.scheduledMaintenanceNumber) {
                      return <EmptyValue />;
                    }

                    return (
                      <span className="text-sm font-semibold text-gray-900">
                        {item.scheduledMaintenanceNumberWithPrefix ||
                          `#${item.scheduledMaintenanceNumber}`}
                      </span>
                    );
                  },
                },
                {
                  field: {
                    _id: true,
                  },
                  title: "Scheduled Maintenance ID",
                  fieldType: FieldType.ObjectID,
                },
              ],
              modelId: modelId,
            }}
          />

          {/*
           * The project's own measurements - how late it started, how long it
           * ran over - worked out for this event, under its other facts.
           * Drawn only when the project shows some on maintenance pages.
           */}
          <EventMeasurementsCard
            source={SCHEDULED_MAINTENANCE_EVENT_MEASUREMENTS}
            eventId={modelId}
            isEventOver={isEventOver}
            refreshKey={getEventMeasurementRefreshKey({
              currentStateId:
                scheduledMaintenance?.currentScheduledMaintenanceState?._id,
              times: [eventStartsAt, eventEndsAt],
            })}
            headerLayout="stacked"
          />

          <OverviewCustomFields
            modelId={modelId}
            modelType={ScheduledMaintenance}
            customFieldType={ScheduledMaintenanceCustomField}
            resourceName="Scheduled Maintenance"
            headerLayout="stacked"
          />

          <CardModelDetail<ScheduledMaintenance>
            name="Affected Resources"
            cardProps={{
              title: "Affected Resources",
              description:
                "Monitors, services and infrastructure this maintenance affects.",
              headerLayout: "stacked",
            }}
            createEditModalWidth={ModalWidth.Medium}
            isEditable={true}
            editButtonText="Edit"
            onSaveSuccess={() => {
              setFeedRefreshToken((token: number) => {
                return token + 1;
              });
            }}
            /*
             * Split as Create Maintenance Event is: the monitors
             * on their own, the status they change to under them, and
             * everything else the event affects below. The status can be
             * changed until the event starts, and is read-only after.
             */
            onBeforeUpdate={getScheduledMaintenanceAffectedResourcesOnBeforeUpdate(
              {
                hasEventStarted: hasEventStarted,
              },
            )}
            formFields={getScheduledMaintenanceAffectedResourcesFormFields({
              hasEventStarted: hasEventStarted,
            })}
            modelDetailProps={{
              showDetailsInNumberOfColumns: 1,
              /*
               * As on the incident and alert pages. The default style pulls
               * its row out by -mx-3 at full width, which cut the display
               * 24px short of the card's right edge, and washed the whole
               * body in a rounded grey box on hover.
               */
              style: DetailStyle.Compact,
              modelType: ScheduledMaintenance,
              id: "model-detail-scheduled-maintenance-affected-resources",
              fields: [
                {
                  field: {
                    monitors: {
                      name: true,
                      _id: true,
                    },
                    hosts: {
                      name: true,
                      _id: true,
                    },
                    kubernetesClusters: {
                      name: true,
                      _id: true,
                    },
                    dockerHosts: {
                      name: true,
                      _id: true,
                    },
                    podmanHosts: {
                      name: true,
                      _id: true,
                    },
                    proxmoxClusters: {
                      name: true,
                      _id: true,
                    },
                    openStackClouds: {
                      name: true,
                      _id: true,
                    },
                    vmwareVCenters: {
                      name: true,
                      _id: true,
                    },
                    xcpNgPools: {
                      name: true,
                      _id: true,
                    },
                    cephClusters: {
                      name: true,
                      _id: true,
                    },
                    storageArrays: {
                      name: true,
                      _id: true,
                    },
                    dockerSwarmClusters: {
                      name: true,
                      _id: true,
                    },
                    iotFleets: {
                      name: true,
                      _id: true,
                    },
                    databaseServers: {
                      name: true,
                      _id: true,
                    },
                    cloudResources: {
                      name: true,
                      _id: true,
                      // Opens an environment in App Platforms, a resource in Cloud.
                      cloudResourceKind: true,
                    },
                    networkSites: {
                      name: true,
                      _id: true,
                    },
                    services: {
                      name: true,
                      _id: true,
                      serviceColor: true,
                    },
                  },
                  title: "",
                  fieldType: FieldType.Element,
                  getElement: (item: ScheduledMaintenance): ReactElement => {
                    return (
                      <AffectedResourcesDisplay
                        monitors={item.monitors || []}
                        hosts={item.hosts || []}
                        kubernetesClusters={item.kubernetesClusters || []}
                        dockerHosts={item.dockerHosts || []}
                        podmanHosts={item.podmanHosts || []}
                        proxmoxClusters={item.proxmoxClusters || []}
                        openStackClouds={item.openStackClouds || []}
                        vmwareVCenters={item.vmwareVCenters || []}
                        xcpNgPools={item.xcpNgPools || []}
                        cephClusters={item.cephClusters || []}
                        storageArrays={item.storageArrays || []}
                        dockerSwarmClusters={item.dockerSwarmClusters || []}
                        iotFleets={item.iotFleets || []}
                        databaseServers={item.databaseServers || []}
                        cloudResources={item.cloudResources || []}
                        networkSites={item.networkSites || []}
                        services={item.services || []}
                        columns={1}
                      />
                    );
                  },
                },
                /*
                 * What its Edit asks under the monitors, shown with them:
                 * the status they change to when the event starts. Left out
                 * while the event has no monitor, as the Edit leaves it out.
                 */
                {
                  field: {
                    changeMonitorStatusTo: {
                      name: true,
                      color: true,
                    },
                  },
                  title: "Change Monitor Status to",
                  fieldType: FieldType.Entity,
                  showIf: (item: ScheduledMaintenance): boolean => {
                    return (item.monitors || []).length > 0;
                  },
                  getElement: (item: ScheduledMaintenance): ReactElement => {
                    return (
                      <ChangeMonitorStatusToElement
                        monitorStatus={item.changeMonitorStatusTo}
                      />
                    );
                  },
                },
                {
                  field: { dataStoreIds: true },
                  title: "Data Observability Databases",
                  fieldType: FieldType.Element,
                  getElement: (item: ScheduledMaintenance): ReactElement => {
                    return (
                      <DataStoresUnderMaintenance
                        ids={item.dataStoreIds || []}
                      />
                    );
                  },
                },
                /*
                 * What it is on when that isn't the whole of an OpenStack cloud: only these stay
                 * quiet. An event on none of them says nothing here.
                 */
                {
                  field: { openStackParts: true },
                  title: "OpenStack Hosts and Zones",
                  fieldType: FieldType.Element,
                  showIf: (item: ScheduledMaintenance): boolean => {
                    return (item.openStackParts || []).length > 0;
                  },
                  getElement: (item: ScheduledMaintenance): ReactElement => {
                    return (
                      <ul data-testid="scheduled-maintenance-openstack-parts">
                        {(item.openStackParts || []).map(
                          (part: OpenStackMaintenancePart) => {
                            return (
                              <li
                                key={`${part.kind}-${part.regionName}-${part.name}`}
                              >
                                <bdi>
                                  {part.regionName
                                    ? `${part.name} (${part.regionName})`
                                    : part.name}
                                </bdi>
                              </li>
                            );
                          },
                        )}
                      </ul>
                    );
                  },
                },
              ],
              modelId: modelId,
            }}
          />
        </div>
      </div>
    </Fragment>
  );
};

export default ScheduledMaintenanceView;
