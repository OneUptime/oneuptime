import LabelsElement from "Common/UI/Components/Label/Labels";
import { StateListType } from "Common/Utils/StateOrder";
import OnCallDutyPoliciesView from "../../../Components/OnCallPolicy/OnCallPolicies";
import AlertEpisodeFeedElement from "../../../Components/AlertEpisode/AlertEpisodeFeed";
import PageComponentProps from "../../PageComponentProps";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Black } from "Common/Types/BrandColors";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import { DetailStyle } from "Common/UI/Components/Detail/Detail";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import {
  isRecordNameAsWritten,
  recordNameInSentence,
} from "Common/Utils/DefaultRecordNames";
import FieldType from "Common/UI/Components/Types/FieldType";
import BaseAPI from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import AlertEpisodeStateTimeline from "Common/Models/DatabaseModels/AlertEpisodeStateTimeline";
import ProjectUtil from "Common/UI/Utils/Project";
import AlertStateUtil from "../../../Utils/AlertState";
import getLabelsFormField from "../../../Utils/Form/LabelsFormField";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import ChangeEpisodeState from "../../../Components/AlertEpisode/ChangeState";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertEpisodeMember from "Common/Models/DatabaseModels/AlertEpisodeMember";
import TelemetrySnapshotPanel from "../../../Components/Telemetry/TelemetrySnapshotPanel";
import { EventMetricSubject } from "../../../Utils/EventMetricInvestigation";
import { EventStateTimelineDate } from "../../../Utils/EventDuration";
import {
  DerivedTelemetrySnapshot,
  EMPTY_TELEMETRY_SNAPSHOT,
  TelemetrySnapshotSource,
  deriveTelemetrySnapshot,
} from "../../../Utils/TelemetrySnapshot";
import { JSONObject } from "Common/Types/JSON";
import EventOverviewSkeleton from "../../../Components/EventView/EventOverviewSkeleton";
import EventStatBar from "../../../Components/EventView/EventStatBar";
import EventStatTile from "../../../Components/EventView/EventStatTile";
import EventWhatHappenedCard from "../../../Components/EventView/EventWhatHappenedCard";
import useEventOwners, {
  EventOwnersState,
} from "../../../Components/EventView/useEventOwners";
import {
  EventPanelAction,
  EventStatusFact,
} from "../../../Components/EventView/EventStatusPanel";
import { getEventStartedByText } from "../../../Utils/EventOverview";
import EventStartTileValue from "../../../Components/EventView/EventStartTileValue";
import { getOwnersFact } from "../../../Components/EventView/EventPeopleFacts";
import { OwnersChange } from "../../../Components/Owners/AddOwners";
import AlertEpisodeOwnerTeam from "Common/Models/DatabaseModels/AlertEpisodeOwnerTeam";
import AlertEpisodeOwnerUser from "Common/Models/DatabaseModels/AlertEpisodeOwnerUser";
import EpisodeMembersCard from "../../../Components/EpisodeView/EpisodeMembersCard";
import {
  ALERT_EPISODE_MEMBERSHIP,
  ALERT_EPISODE_MEMBER_SELECT,
  getAlertEpisodeMemberRow,
} from "../../../Components/EpisodeView/EpisodeMembers";
import {
  ALERT_EPISODE_FIRST_MEMBER,
  fetchFirstEpisodeMember,
} from "../../../Components/EpisodeView/EpisodeFirstMember";
import {
  EpisodeTiming,
  getEpisodeTiming,
} from "../../../Components/EpisodeView/EpisodeTiming";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getUnsetText } from "../../../Components/Dashboard/Components/DashboardWidgetFallbackWords";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useRecordChannelLinks, {
  getOpenInChatActions,
} from "../../../Components/Workspace/useRecordChannelLinks";
import usePassOnPage, {
  PassOnPageControls,
} from "../../../Components/OnCallPolicy/PassOn/usePassOnPage";
import useFeedNoteComposer, {
  FeedNoteComposerControls,
} from "../../../Components/EventNotes/useFeedNoteComposer";
import { getDeclareIncidentFromAlertEpisodeAction } from "../../../Components/AlertEpisode/DeclareIncidentFromAlertEpisode";
import { getAlertEpisodePrivateNoteKind } from "../../../Components/EventNotes/NoteKinds/AlertEpisodeNoteKinds";
import { OnCallPageRecordType } from "Common/Types/OnCallDutyPolicy/OnCallPagePassOn";
import RecordChannelMembersCard from "../../../Components/Workspace/RecordChannelMembersCard";
import {
  WorkspaceChannelLink,
  WorkspaceChannelRecordType,
} from "Common/Types/Workspace/WorkspaceChannelLink";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";

const AlertEpisodeView: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  const modelIdString: string = modelId.toString();

  const [episode, setEpisode] = useState<AlertEpisode | null>(null);
  const [episodeStateTimeline, setEpisodeStateTimeline] = useState<
    AlertEpisodeStateTimeline[]
  >([]);
  const [alertStates, setAlertStates] = useState<AlertState[]>([]);

  /*
   * Which episode the state above was loaded for (or failed to load for).
   * Only the first load of an episode shows the skeleton. Everything after
   * it - a state change, a role change, an edit - reloads in place, so the
   * feed, telemetry and member list keep their scroll position and paging.
   *
   * Decided at render time, not reset in an effect: the page stays mounted
   * when the reader moves to another episode on the same route, and an effect
   * runs only after a render that would already have handed every card the
   * new id over the previous episode's numbers.
   */
  const [loadedModelId, setLoadedModelId] = useState<string | null>(null);
  const [error, setError] = useState<string>("");
  const [refreshError, setRefreshError] = useState<string>("");

  // Reloads the children that fetch for themselves, without remounting them.
  const [contentRefreshToken, setContentRefreshToken] = useState<number>(0);
  const [headerRefreshToken, setHeaderRefreshToken] = useState<number>(0);
  const [detailsRefresher, setDetailsRefresher] = useState<boolean>(false);

  /*
   * Telemetry snapshot of the episode's FIRST member alert (earliest
   * created): the first member's evaluation window is the "what kicked
   * this off" view. Members are the episode's membership, as on the member
   * card: an alert that joined this episode and then a later one is still
   * this one's.
   */
  const [snapshotSource, setSnapshotSource] =
    useState<TelemetrySnapshotSource | null>(null);

  /*
   * Worked out as the page is drawn, so the line saying which series the
   * charts were narrowed to is in the reader's words, and follows the
   * language when it changes after the episode was read: "(nicht gesetzt)"
   * for a group whose attribute held nothing, on a German page (#8269).
   */
  const unsetLabel: string = getUnsetText(translator);
  const telemetrySnapshot: DerivedTelemetrySnapshot = useMemo(() => {
    return snapshotSource
      ? deriveTelemetrySnapshot({
          ...snapshotSource,
          unsetLabel: unsetLabel,
        })
      : EMPTY_TELEMETRY_SNAPSHOT;
  }, [snapshotSource, unsetLabel]);

  // The member whose telemetry the snapshot shows: its monitor's rule is drawn.
  const [snapshotMemberId, setSnapshotMemberId] = useState<string | undefined>(
    undefined,
  );

  const requestIdRef: MutableRefObject<number> = useRef<number>(0);
  const hasLoadedRef: MutableRefObject<boolean> = useRef<boolean>(false);

  // The episode's owners, teams first, for its header.
  const owners: EventOwnersState = useEventOwners({
    ownerUserModelType: AlertEpisodeOwnerUser,
    ownerTeamModelType: AlertEpisodeOwnerTeam,
    resourceIdField: "alertEpisodeId",
    resourceId: modelId,
  });
  /*
   * The episode the page is on now. A callback from a card rendered for the
   * previous episode can still fire after the switch (a state change or a
   * save that lands late); its reload must not cancel this episode's load.
   */
  const currentModelIdRef: MutableRefObject<string> =
    useRef<string>(modelIdString);

  /*
   * A first load reads everything; a background refresh - after a state
   * action, an edit, somebody else's change - keeps the project's states it
   * holds (#12706).
   */
  const fetchData: (options?: {
    isBackgroundRefresh?: boolean | undefined;
  }) => Promise<void> = async (
    options: { isBackgroundRefresh?: boolean | undefined } = {},
  ): Promise<void> => {
    // The episode this fetch was started for, captured with this render.
    const requestedModelId: string = modelIdString;

    if (requestedModelId !== currentModelIdRef.current) {
      // A card rendered for the episode the reader already left.
      return;
    }

    const requestId: number = requestIdRef.current + 1;
    requestIdRef.current = requestId;

    try {
      const [firstMember, episodeTimelines, stateList, loaded]: [
        Alert | null,
        ListResult<AlertEpisodeStateTimeline>,
        Array<AlertState> | null,
        AlertEpisode | null,
      ] = await Promise.all([
        /*
         * The one read here the page can do without: it takes the episode's
         * membership as well as its alerts, and a reader who may not read
         * the membership (a custom role) still gets the overview, without
         * the panel. Its first member is the one the episode's Root Cause
         * page charts the metrics of, picked by the same rule.
         */
        fetchFirstEpisodeMember<Alert, AlertEpisodeMember>({
          episodeId: modelId,
          kind: ALERT_EPISODE_FIRST_MEMBER,
          select: {
            _id: true,
            telemetryQuery: true,
            seriesLabels: true,
          },
        }).catch((): null => {
          return null;
        }),
        ModelAPI.getList({
          modelType: AlertEpisodeStateTimeline,
          query: {
            alertEpisodeId: modelId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            startsAt: true,
            alertStateId: true,
          },
          sort: {
            startsAt: SortOrder.Ascending,
          },
        }),
        /*
         * The project's states: on a first load, through the cache - one
         * read a minute however many episodes and alerts are opened - and
         * handed to the header too (#12706, as #12443 did for an alert's
         * page). Nothing this page does changes them, so a refresh keeps
         * the ones it holds.
         */
        options.isBackgroundRefresh
          ? Promise.resolve(null)
          : AlertStateUtil.getAlertStatesToDraw(
              ProjectUtil.getCurrentProjectId(),
            ),
        ModelAPI.getItem({
          modelType: AlertEpisode,
          id: modelId,
          select: {
            createdAt: true,
            resolvedAt: true,
            alertCount: true,
            isFlapping: true,
            flappingDetectedAt: true,
            flappingResolvedAt: true,
            reopenCount: true,
            // The What happened card, and who opened it under Created.
            description: true,
            rootCause: true,
            createdByUser: {
              name: true,
              email: true,
            },
            isManuallyCreated: true,
          },
        }),
      ]);

      if (requestId !== requestIdRef.current) {
        return;
      }

      setSnapshotSource({
        storedTelemetryQuery: firstMember?.telemetryQuery,
        seriesLabels: firstMember?.seriesLabels as JSONObject | undefined,
      });
      setSnapshotMemberId(firstMember?.id?.toString() || undefined);

      setEpisode(loaded);

      if (stateList) {
        setAlertStates(stateList);
      }

      setEpisodeStateTimeline(
        episodeTimelines.data as AlertEpisodeStateTimeline[],
      );
      setError("");
      setRefreshError("");
      hasLoadedRef.current = true;
    } catch (err) {
      if (requestId !== requestIdRef.current) {
        return;
      }

      // A failed refresh keeps the loaded page; only a failed first load blanks it.
      if (hasLoadedRef.current) {
        setRefreshError(BaseAPI.getFriendlyMessage(err));
      } else {
        setError(BaseAPI.getFriendlyMessage(err));
      }
    }

    setLoadedModelId(requestedModelId);
  };

  useEffect(() => {
    /*
     * A different episode is a first load again. The skeleton is already on
     * screen (loadedModelId still names the previous episode); forget the
     * previous episode's errors while it is. On mount these are no-ops.
     */
    currentModelIdRef.current = modelIdString;
    hasLoadedRef.current = false;
    setError("");
    setRefreshError("");

    fetchData().catch((err: Error) => {
      setError(BaseAPI.getFriendlyMessage(err));
      setLoadedModelId(modelIdString);
    });

    return () => {
      requestIdRef.current += 1;
    };
  }, [modelIdString]);

  const refreshInPlace: () => void = (): void => {
    fetchData({ isBackgroundRefresh: true }).catch((err: Error) => {
      setRefreshError(BaseAPI.getFriendlyMessage(err));
    });
  };

  // The episode's own chat channels: Open in Slack / Teams / Mattermost.
  const channelLinks: Array<WorkspaceChannelLink> = useRecordChannelLinks({
    recordType: WorkspaceChannelRecordType.AlertEpisode,
    recordId: modelId,
    // A rule's channel arrives a moment after a new episode is created.
    recordStartedAt:
      loadedModelId === modelIdString
        ? episode?.createdAt || undefined
        : undefined,
  });

  // "Escalate", for somebody an on-call policy is paging about it.
  const passOn: PassOnPageControls = usePassOnPage({
    recordType: OnCallPageRecordType.AlertEpisode,
    recordId: modelId,
    // Escalating is a new feed entry.
    onPassedOn: () => {
      setContentRefreshToken((token: number): number => {
        return token + 1;
      });
    },
    // Somebody took it while the dialog asked: the page reads it again.
    onRecordChanged: () => {
      setHeaderRefreshToken((token: number): number => {
        return token + 1;
      });
      setContentRefreshToken((token: number): number => {
        return token + 1;
      });
      refreshInPlace();
    },
  });

  /*
   * Where a note about the episode is written, at the top of its feed, and
   * the header's "Add Note" that opens it there, as on an alert.
   */
  const noteComposer: FeedNoteComposerControls = useFeedNoteComposer({
    actionId: "episode-post-update-btn",
    actionLabel: translationKey("Add Note"),
    privateNoteKind: getAlertEpisodePrivateNoteKind({
      alertEpisodeId: modelId,
    }),
    onPosted: () => {
      setContentRefreshToken((token: number): number => {
        return token + 1;
      });
    },
  });

  if (loadedModelId !== modelIdString) {
    return (
      <EventOverviewSkeleton statCount={4} loadingText="Loading episode" />
    );
  }

  if (error) {
    return (
      <ErrorMessage
        message={error}
        onRefreshClick={() => {
          setError("");
          // Back to the skeleton while the retry is in flight.
          setLoadedModelId(null);
          fetchData().catch((err: Error) => {
            setError(BaseAPI.getFriendlyMessage(err));
            setLoadedModelId(modelIdString);
          });
        }}
      />
    );
  }

  const episodeTimelineDates: Array<EventStateTimelineDate> =
    episodeStateTimeline.map(
      (timeline: AlertEpisodeStateTimeline): EventStateTimelineDate => {
        return {
          stateId: timeline.alertStateId?.toString(),
          startsAt: timeline.startsAt,
        };
      },
    );

  const timing: EpisodeTiming = getEpisodeTiming({
    // Alert episodes have no declaredAt: they start when they are created.
    startedAt: episode?.createdAt || undefined,
    resolvedAt: episode?.resolvedAt || undefined,
    list: StateListType.AlertState,
    states: alertStates.map((state: AlertState) => {
      return {
        id: state.id?.toString() || "",
        name: state.name,
        order: state.order,
        isAcknowledgedState: state.isAcknowledgedState,
        isResolvedState: state.isResolvedState,
      };
    }),
    timelines: episodeTimelineDates,
  });

  const alertCount: number | undefined =
    typeof episode?.alertCount === "number" ? episode.alertCount : undefined;
  const reopenCount: number =
    typeof episode?.reopenCount === "number" ? episode.reopenCount : 0;
  const reopenDescription: string | undefined =
    reopenCount === 1
      ? translator.translateText("Reopened once")
      : reopenCount > 1
        ? translator.translateTemplate("Reopened {{count}} times", {
            count: reopenCount.toString(),
          })
        : undefined;

  /*
   * Who owns the episode, teams first, first in its header. Add owners - the
   * Add owners list, right there - is offered only while the episode is
   * open, to a reader who may add one.
   */
  const peopleFacts: Array<EventStatusFact> = [];
  const ownersFact: EventStatusFact | null = getOwnersFact({
    owners: owners.owners,
    ownersRoute: RouteUtil.populateRouteParams(
      RouteMap[PageMap.ALERT_EPISODE_VIEW_OWNERS] as Route,
      { modelId: modelId },
    ),
    addOwners:
      !timing.isResolved && owners.canAddOwners
        ? {
            target: owners.target,
            onOwnersChanged: async (change: OwnersChange): Promise<void> => {
              // An owner added is recorded on the episode feed.
              if (change.wasAdded) {
                setContentRefreshToken((token: number): number => {
                  return token + 1;
                });
              }
              await owners.refresh();
            },
          }
        : undefined,
  });

  if (ownersFact) {
    peopleFacts.push(ownersFact);
  }

  const declareIncidentAction: EventPanelAction | null =
    getDeclareIncidentFromAlertEpisodeAction(modelId);

  return (
    <div className="space-y-5">
      <ChangeEpisodeState
        episodeId={modelId}
        peopleFacts={peopleFacts}
        secondaryActions={[
          ...(declareIncidentAction ? [declareIncidentAction] : []),
          ...passOn.actions,
          ...noteComposer.actions,
          ...getOpenInChatActions(channelLinks),
        ]}
        refreshToken={headerRefreshToken}
        // What this page read, so the header reads neither again (#12706).
        states={alertStates}
        stateTimeline={episodeStateTimeline}
        onPostUpdate={
          noteComposer.canPostUpdate ? noteComposer.openComposer : undefined
        }
        onActionComplete={async () => {
          // The change also moved the member alerts; reload what shows them.
          setContentRefreshToken((token: number): number => {
            return token + 1;
          });
          setDetailsRefresher((refresher: boolean): boolean => {
            return !refresher;
          });
          // Acknowledging it ends the reader's own page, if they had one.
          passOn.refresh();
          // The header waits for the timeline it is handed to be read again.
          await fetchData({ isBackgroundRefresh: true });
        }}
      />
      {passOn.dialog}

      {refreshError && (
        <div
          role="alert"
          className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-lg bg-red-50 px-3 py-2 text-sm text-red-700 ring-1 ring-inset ring-red-100"
        >
          <span className="min-w-0 break-words">
            <ErrorSentence
              template="Couldn't refresh episode timings: {{error}}"
              error={refreshError}
            />
          </span>
          <button
            type="button"
            onClick={refreshInPlace}
            className="rounded-sm font-medium underline underline-offset-2 hover:text-red-800 focus:outline-none focus-visible:ring-2 focus-visible:ring-red-500 focus-visible:ring-offset-2"
          >
            {translator.translateText("Try again")}
          </button>
        </div>
      )}

      {episode?.isFlapping === true && (
        <div
          role="status"
          data-testid="episode-flapping-banner"
          className="flex flex-wrap items-center gap-2 rounded-lg bg-amber-50 px-3.5 py-2.5 text-sm text-amber-900 ring-1 ring-inset ring-amber-200"
        >
          <Pill isMinimal={true} tone={PillTone.Warning} text="Flapping" />
          <span>
            {translator.translateText(
              "Alerts in this episode are repeating rapidly. Auto-resolve is held open for the rule's cooldown and extra reopen notifications are dampened until alerts stabilize.",
            )}
          </span>
        </div>
      )}

      <EventStatBar columns={4} ariaLabel="Episode timing">
        {/*
         * When it was created and by whom, then how long until it was
         * acknowledged and resolved, then how many alerts it holds. How long
         * it has lasted is the header's, beside its state.
         */}
        <EventStatTile
          variant="segment"
          label="Created"
          icon={IconProp.Calendar}
          value={
            timing.durationStartsAt ? (
              <EventStartTileValue startedAt={timing.durationStartsAt} />
            ) : undefined
          }
          description={getEventStartedByText(
            {
              user: episode?.createdByUser,
              /*
               * A grouping rule opened it. A manual episode whose creator
               * is not on record says nothing rather than Automatically.
               */
              isCreatedAutomatically: episode?.isManuallyCreated === false,
            },
            translator,
          )}
        />
        <EventStatTile
          variant="segment"
          label={translator.translateTemplate("{{stateName}} in", {
            stateName: recordNameInSentence(
              StateListType.AlertState,
              timing.acknowledgedStateName,
            ),
          })}
          icon={IconProp.Check}
          value={timing.timeToAcknowledge}
        />
        <EventStatTile
          variant="segment"
          label={translator.translateTemplate("{{stateName}} in", {
            stateName: recordNameInSentence(
              StateListType.AlertState,
              timing.resolvedStateName,
            ),
          })}
          icon={IconProp.CheckCircle}
          value={timing.timeToResolve}
        />
        <EventStatTile
          variant="segment"
          label="Alerts"
          icon={IconProp.Alert}
          value={alertCount === undefined ? undefined : alertCount.toString()}
          description={reopenDescription}
        />
      </EventStatBar>

      <div className="grid grid-cols-1 items-start gap-6 xl:grid-cols-3">
        <div className="min-w-0 xl:col-span-2">
          {/*
           * What happened - the episode's description and, once somebody
           * knows it, its root cause - before the alerts it holds.
           */}
          <EventWhatHappenedCard<AlertEpisode>
            modelType={AlertEpisode}
            modelId={modelId}
            description={episode?.description}
            rootCause={episode?.rootCause}
            onSaved={() => {
              refreshInPlace();
              // An edited root cause is a new feed entry.
              setContentRefreshToken((token: number): number => {
                return token + 1;
              });
            }}
          />

          <EpisodeMembersCard<Alert, AlertEpisodeMember>
            modelType={Alert}
            episodeId={modelId}
            membership={ALERT_EPISODE_MEMBERSHIP}
            select={ALERT_EPISODE_MEMBER_SELECT}
            sortField="createdAt"
            toRow={getAlertEpisodeMemberRow}
            title="Alerts in this episode"
            singularNoun="alert"
            pluralNoun="alerts"
            countTemplate={{
              one: "{{count}} alert",
              other: "{{count}} alerts",
            }}
            viewAllRoute={RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERT_EPISODE_VIEW_ALERTS] as Route,
              { modelId: modelId },
            )}
            getMemberRoute={(memberId: ObjectID): Route => {
              return RouteUtil.populateRouteParams(
                RouteMap[PageMap.ALERT_VIEW] as Route,
                { modelId: memberId },
              );
            }}
            refreshToken={contentRefreshToken}
          />

          {telemetrySnapshot.telemetryQuery && (
            <div className="mb-5">
              <TelemetrySnapshotPanel
                telemetryQuery={telemetrySnapshot.telemetryQuery}
                snapshotWindow={telemetrySnapshot.snapshotWindow}
                seriesSummary={telemetrySnapshot.seriesSummary}
                seriesLabels={telemetrySnapshot.seriesLabels}
                eventNoun="alert"
                metricRuleEventId={snapshotMemberId}
                /*
                 * Anchored on the episode: a metric snapshot's investigation,
                 * and the time ranges of a logs, traces or exceptions one.
                 */
                subject={EventMetricSubject.AlertEpisode}
                startedAt={timing.durationStartsAt}
                endedAt={timing.durationEndsAt}
                stateTimeline={episodeTimelineDates}
                states={alertStates}
                stateList={StateListType.AlertState}
              />
            </div>
          )}

          <AlertEpisodeFeedElement
            alertEpisodeId={modelId}
            refreshToken={contentRefreshToken}
            noteComposer={noteComposer.composer}
            // Execute On-Call Policy follows where the episode stands.
            standing={timing.standing}
          />
        </div>

        <div className="min-w-0 xl:col-span-1">
          {/* Who is in the episode's own channel, above its details. */}
          <RecordChannelMembersCard
            recordType={WorkspaceChannelRecordType.AlertEpisode}
            recordId={modelId}
            links={channelLinks}
            // Somebody added is a new feed entry.
            onChanged={() => {
              setContentRefreshToken((token: number): number => {
                return token + 1;
              });
            }}
          />

          <CardModelDetail<AlertEpisode>
            name="Episode Details"
            cardProps={{
              title: "Episode Details",
              description: "Key facts about this episode.",
              headerLayout: "stacked",
            }}
            isEditable={true}
            editButtonText="Edit"
            refresher={detailsRefresher}
            onSaveSuccess={() => {
              // Title and severity show in the header; the edit lands in the feed.
              setHeaderRefreshToken((token: number): number => {
                return token + 1;
              });
              setContentRefreshToken((token: number): number => {
                return token + 1;
              });
              refreshInPlace();
            }}
            formFields={[
              {
                field: {
                  title: true,
                },
                title: "Episode Title",
                fieldType: FormFieldSchemaType.Text,
                required: true,
                placeholder: "Episode Title",
                validation: {
                  minLength: 2,
                },
              },
              {
                field: {
                  alertSeverity: true,
                },
                title: "Episode Severity",
                description: "What is the severity of this episode?",
                fieldType: FormFieldSchemaType.Dropdown,
                dropdownModal: {
                  type: AlertSeverity,
                  labelField: "name",
                  valueField: "_id",
                  sort: {
                    order: SortOrder.Ascending,
                  },
                },
                required: true,
                placeholder: "Episode Severity",
              },
              getLabelsFormField<AlertEpisode>(),
            ]}
            modelDetailProps={{
              selectMoreFields: {
                episodeNumberWithPrefix: true,
              },
              showDetailsInNumberOfColumns: 1,
              style: DetailStyle.Compact,
              modelType: AlertEpisode,
              id: "model-detail-episodes",
              fields: [
                {
                  field: {
                    episodeNumber: true,
                    episodeNumberWithPrefix: true,
                  },
                  title: "Episode Number",
                  fieldType: FieldType.Element,
                  getElement: (item: AlertEpisode): ReactElement => {
                    if (!item.episodeNumber) {
                      return <EmptyValue />;
                    }

                    return (
                      <span className="font-semibold tabular-nums text-gray-900">
                        {item.episodeNumberWithPrefix ||
                          `#${item.episodeNumber}`}
                      </span>
                    );
                  },
                },
                {
                  field: {
                    currentAlertState: {
                      color: true,
                      name: true,
                    },
                  },
                  title: "Current State",
                  fieldType: FieldType.Entity,
                  getElement: (item: AlertEpisode): ReactElement => {
                    if (!item["currentAlertState"]) {
                      return <EmptyValue />;
                    }

                    return (
                      <Pill
                        color={item.currentAlertState.color || Black}
                        text={item.currentAlertState.name || "Unknown"}
                        isUserContent={isRecordNameAsWritten(
                          StateListType.AlertState,
                          item.currentAlertState.name,
                        )}
                      />
                    );
                  },
                },
                {
                  field: {
                    alertSeverity: {
                      color: true,
                      name: true,
                    },
                  },
                  title: "Episode Severity",
                  fieldType: FieldType.Entity,
                  getElement: (item: AlertEpisode): ReactElement => {
                    if (!item["alertSeverity"]) {
                      return <EmptyValue />;
                    }

                    return (
                      <Pill
                        color={item.alertSeverity.color || Black}
                        text={item.alertSeverity.name || "Unknown"}
                        isUserContent={isRecordNameAsWritten(
                          StateListType.AlertSeverity,
                          item.alertSeverity.name,
                        )}
                      />
                    );
                  },
                },
                {
                  field: {
                    alertCount: true,
                  },
                  title: "Alert Count",
                  fieldType: FieldType.Number,
                },
                {
                  field: {
                    alertGroupingRule: {
                      name: true,
                      _id: true,
                    },
                  },
                  title: "Grouping Rule",
                  fieldType: FieldType.Element,
                  getElement: (item: AlertEpisode): ReactElement => {
                    if (item.alertGroupingRule?.name) {
                      return <span>{item.alertGroupingRule.name}</span>;
                    }

                    return (
                      <span>{translator.translateText("Manual Episode")}</span>
                    );
                  },
                },
                {
                  field: {
                    onCallDutyPolicies: {
                      name: true,
                      _id: true,
                    },
                  },
                  title: "On-Call Policies",
                  fieldType: FieldType.Element,
                  getElement: (item: AlertEpisode): ReactElement => {
                    return (
                      <OnCallDutyPoliciesView
                        onCallPolicies={item.onCallDutyPolicies || []}
                      />
                    );
                  },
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
                    labels: {
                      name: true,
                      color: true,
                    },
                  },
                  title: "Labels",
                  fieldType: FieldType.Element,
                  getElement: (item: AlertEpisode): ReactElement => {
                    return <LabelsElement labels={item["labels"] || []} />;
                  },
                },
                {
                  field: {
                    _id: true,
                  },
                  title: "Episode ID",
                  fieldType: FieldType.ObjectID,
                },
              ],
              modelId: modelId,
            }}
          />
        </div>
      </div>
    </div>
  );
};

export default AlertEpisodeView;
