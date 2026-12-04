import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import ModelFormModal from "Common/UI/Components/ModelFormModal/ModelFormModal";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import AlertStateTimeline from "Common/Models/DatabaseModels/AlertStateTimeline";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
} from "Common/UI/Utils/PermissionGate";
import {
  usePrivateRecordGateOptions,
  withPrivateRecordGateOptions,
} from "Common/UI/Utils/PrivateRecordScope";
import AlertInternalNote from "Common/Models/DatabaseModels/AlertInternalNote";
import Alert from "Common/Models/DatabaseModels/Alert";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import API from "Common/UI/Utils/API/API";
import Toast from "Common/UI/Utils/Toast";
import Exception from "Common/Types/Exception/Exception";
import ErrorLine from "Common/UI/Components/ErrorMessage/ErrorLine";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { Black } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import AlertNoteTemplate from "Common/Models/DatabaseModels/AlertNoteTemplate";
import {
  getStateChangeFormFields,
  getStateChangeRootCauseFields,
} from "../EventView/StateChangeFormFields";
import EventHeaderSkeleton from "../EventView/EventHeaderSkeleton";
import {
  BulkStateChangeNoteType,
  toBulkStateChangeNoteTemplate,
} from "../../Utils/BulkStateChange";
import EventStatusPanel, {
  EventPanelAction,
  EventStateAction,
  EventStateItem,
  EventStatusFact,
} from "../EventView/EventStatusPanel";
import { loadAlertSeverityOptions } from "../EventView/EventSeverityLoader";
import { EventSeverityOption } from "../EventView/EventSeverityPicker";
import useEventTriageShortcuts from "../EventView/useEventTriageShortcuts";
import AIRunHumanVerdict from "Common/Types/AI/AIRunHumanVerdict";
import AIRunStatus from "Common/Types/AI/AIRunStatus";
import AIInvestigationHeaderStatus, {
  AIInvestigationStatusLiveRegion,
} from "../AI/AIInvestigationHeaderStatus";
import {
  scrollToAIInvestigationPanel,
  shouldShowAIInvestigationHeaderStatus,
} from "../AI/AIInvestigationStatus";
import { getDeclareIncidentFromAlertAction } from "./DeclareIncidentFromAlert";
import useTranslator from "Common/UI/Utils/UseTranslator";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import AcknowledgedStateUtil from "Common/Utils/AcknowledgedState";
import { StateListType } from "Common/Utils/StateOrder";
import { getEventEndDateForCurrentState } from "../../Utils/EventDuration";
import {
  TemplateValue,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { recordNameInSentence } from "Common/Utils/DefaultRecordNames";

export interface ComponentProps {
  alertId: ObjectID;
  /*
   * What the page does after a state action. Awaited: when the page hands
   * the header its states and timeline, this is the page reading the
   * timeline again, and the header holds its buttons until it has (#12443).
   */
  onActionComplete: () => void | Promise<void>;
  /*
   * The project's alert states and this alert's state timeline, as the
   * page read them (#12443). Handed down, the header reads neither itself -
   * not as it mounts, not when refreshToken is bumped, not after its own
   * state actions - and is drawn at once. Without them, as on its own, it
   * reads both.
   */
  states?: Array<AlertState> | undefined;
  stateTimeline?: Array<AlertStateTimeline> | undefined;
  eventNumber?: string | undefined;
  title?: string | undefined;
  eventStartsAt?: Date | undefined;
  severity?:
    | { id?: string | undefined; name: string; color: Color }
    | undefined;
  isPrivate?: boolean | undefined;
  /*
   * Lifted from the page's InvestigationPanel, exactly like the incident
   * header: a queued or running investigation shows a live notice, and a
   * completed one with a summary shows it with "View full report".
   */
  aiInvestigationStatus?: AIRunStatus | null | undefined;
  aiInvestigationSummary?: string | null | undefined;
  /*
   * A responder's Confirmed / Rejected verdict on that report, shown as a
   * badge beside it.
   */
  aiInvestigationVerdict?: AIRunHumanVerdict | null | undefined;
  // Context shown under the header pills ("Created", "Monitor", "Episode").
  facts?: Array<EventStatusFact> | undefined;
  /*
   * Actions beside the state actions that change no state - Join call, when
   * the alert has a video call - after Declare incident.
   */
  secondaryActions?: Array<EventPanelAction> | undefined;
  /*
   * Bump to read the alert's state again after it changed somewhere other
   * than this header - acknowledged by somebody else while the reader's
   * Escalate dialog asked (the dialog's onRecordChanged). The header stays
   * on screen while it reads.
   */
  refreshToken?: number | undefined;
  /*
   * Optional quick-note callback offered as an "Add note" action in the
   * 1-click Acknowledge confirmation toast.
   */
  onPostUpdate?: (() => void) | undefined;
  /*
   * Optional override for clicking "View progress" / "View full report" in
   * the AI investigation notice (e.g., to switch to the Telemetry & AI tab
   * before scrolling to the panel).
   */
  onViewAIInvestigation?: (() => void) | undefined;
}

/*
 * Holds the header's place while its states and timeline load. Same outline
 * as the loaded panel (and as the page skeleton's hero), so neither the
 * swap from the page skeleton nor the swap to the real header moves the page.
 */
export const AlertStatePlaceholder: FunctionComponent = (): ReactElement => {
  /*
   * Acknowledge, Resolve and Declare Incident; how long, the owners, the
   * monitor and the episode.
   */
  return (
    <EventHeaderSkeleton
      testId="alert-state-placeholder"
      loadingText="Loading alert status"
      buttonCount={3}
      factCount={4}
    />
  );
};

// What the state buttons' gate asks about: a row of the state timeline.
const PRIVATE_RECORD_STATE_TIMELINE: AlertStateTimeline =
  new AlertStateTimeline();
// What the inline severity picker's gate asks about: the alert itself.
const PRIVATE_RECORD_ALERT_MODEL: Alert = new Alert();

const ChangeAlertState: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * On a private alert's page, what the reader holds on it: its state is
   * changed only with the permissions of the teams that own it, so the
   * state buttons lock, saying why, for a reader whose teams that own it
   * may not (PrivateRecordScope).
   */
  const privateRecordOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(PRIVATE_RECORD_STATE_TIMELINE);
  const alertUpdatePrivateOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(PRIVATE_RECORD_ALERT_MODEL);
  const [showModal, setShowModal] = useState<boolean>(false);
  const [isAcknowledging, setIsAcknowledging] = useState<boolean>(false);

  const [error, setError] = useState<string | undefined>(undefined);
  /*
   * Starts true: the header has nothing honest to show (no current state, no
   * actions) until its states and timeline arrive, so it holds a same-sized
   * placeholder rather than rendering a panel that changes shape a moment
   * later. Handed them by the page, it has them already (#12443).
   */
  const [isLoading, setIsLoading] = useState<boolean>(
    !(props.states && props.stateTimeline),
  );

  const [alertNoteTemplates, setAlertNoteTemplates] = useState<
    AlertNoteTemplate[]
  >([]);

  const [ownAlertStates, setAlertStates] = useState<AlertState[]>([]);

  const [selectedAlertState, setSelectedAlertState] = useState<
    AlertState | undefined
  >(undefined);

  const [ownAlertStateTimelines, setAlertStateTimelines] = useState<
    AlertStateTimeline[]
  >([]);

  // The page's, when it hands them down (#12443); else the header's own.
  const isHandedDown: boolean = Boolean(props.states && props.stateTimeline);
  const alertStates: AlertState[] =
    props.states && props.stateTimeline ? props.states : ownAlertStates;
  const alertStateTimelines: AlertStateTimeline[] =
    props.states && props.stateTimeline
      ? props.stateTimeline
      : ownAlertStateTimelines;

  /*
   * Templates only fill the optional note in the state-change modal. A failed
   * read must not take the whole header (and its Acknowledge / Resolve
   * buttons) down with it, so it just leaves the template picker out.
   */
  const fetchAlertNoteTemplates: PromiseVoidFunction =
    async (): Promise<void> => {
      try {
        const alertNoteTemplates: ListResult<AlertNoteTemplate> =
          await ModelAPI.getList<AlertNoteTemplate>({
            modelType: AlertNoteTemplate,
            query: {
              projectId: ProjectUtil.getCurrentProject()!.id!,
            },
            limit: 99,
            skip: 0,
            select: {
              _id: true,
              templateName: true,
              note: true,
            },
            sort: {
              templateName: SortOrder.Ascending,
            },
          });

        setAlertNoteTemplates(alertNoteTemplates.data);
      } catch {
        setAlertNoteTemplates([]);
      }
    };

  const fetchAlertStates: PromiseVoidFunction = async (): Promise<void> => {
    const projectId: ObjectID | undefined | null =
      ProjectUtil.getCurrentProject()?.id;

    if (!projectId) {
      throw new BadDataException("ProjectId not found.");
    }

    const alertStates: ListResult<AlertState> =
      await ModelAPI.getList<AlertState>({
        modelType: AlertState,
        query: {
          projectId: projectId,
        },
        limit: 99,
        skip: 0,
        select: {
          _id: true,
          isResolvedState: true,
          isAcknowledgedState: true,
          isCreatedState: true,
          name: true,
          color: true,
          order: true,
          isArchived: true,
        },
        sort: {
          order: SortOrder.Ascending,
        },
        requestOptions: {},
      });

    setAlertStates(alertStates.data);
  };

  const fetchAlertStateTimelines: PromiseVoidFunction =
    async (): Promise<void> => {
      const alertStateTimelines: ListResult<AlertStateTimeline> =
        await ModelAPI.getList<AlertStateTimeline>({
          modelType: AlertStateTimeline,
          query: {
            alertId: props.alertId,
          },
          limit: 99,
          skip: 0,
          select: {
            _id: true,
            alertStateId: true,
            startsAt: true,
          },
          sort: {
            startsAt: SortOrder.Ascending,
          },
          requestOptions: {},
        });

      setAlertStateTimelines(alertStateTimelines.data);
    };

  const loadPage: PromiseVoidFunction = async () => {
    try {
      setIsLoading(true);
      setError("");

      // Independent reads: fetch them together instead of one after another.
      await Promise.all([
        fetchAlertNoteTemplates(),
        fetchAlertStates(),
        fetchAlertStateTimelines(),
      ]);
    } catch (err: unknown) {
      setError(API.getFriendlyMessage(err as Exception));
    }
    setIsLoading(false);
  };

  useEffect(() => {
    /*
     * Handed its states and timeline, the header reads only the note
     * templates, and is drawn without waiting for them (#12443).
     */
    if (isHandedDown) {
      fetchAlertNoteTemplates().catch(() => {
        // Left out of the form: see fetchAlertNoteTemplates.
      });
      return;
    }

    loadPage().catch((err: unknown) => {
      setError(API.getFriendlyMessage(err as Exception));
    });
  }, [props.alertId.toString()]);

  const lastRefreshTokenRef: MutableRefObject<number | undefined> = useRef<
    number | undefined
  >(props.refreshToken);

  /*
   * Read the state again, quietly, when the page says it changed. A read
   * that fails keeps the header as it was - its buttons still work, and
   * the server refuses what the record no longer allows - rather than
   * taking it down for an error in place of a header that was fine.
   */
  useEffect(() => {
    if (lastRefreshTokenRef.current === props.refreshToken) {
      return;
    }

    lastRefreshTokenRef.current = props.refreshToken;

    // Handed down, the page reads it again itself and hands it down (#12443).
    if (isHandedDown) {
      return;
    }

    fetchAlertStateTimelines().catch(() => {
      // Kept as it was: see above.
    });
  }, [props.refreshToken]);

  const currentAlertStateTimeline: AlertStateTimeline | undefined =
    alertStateTimelines[alertStateTimelines.length - 1];

  const currentAlertState: AlertState | undefined = currentAlertStateTimeline
    ? alertStates.find((state: AlertState) => {
        return (
          state.id?.toString() ===
          currentAlertStateTimeline.alertStateId?.toString()
        );
      })
    : undefined;

  const acknowledgedState: AlertState | undefined =
    AcknowledgedStateUtil.getAcknowledgedState({
      list: StateListType.AlertState,
      states: alertStates,
    }) || undefined;

  const isAcknowledgedStateId: (stateId: string | undefined) => boolean = (
    stateId: string | undefined,
  ): boolean => {
    return AcknowledgedStateUtil.isAcknowledged({
      list: StateListType.AlertState,
      states: alertStates,
      stateId: stateId,
    });
  };

  const resolvedState: AlertState | undefined =
    ResolvedStateUtil.getResolvedState({
      list: StateListType.AlertState,
      states: alertStates,
    }) || undefined;

  const resolvedStateIds: Array<string> = ResolvedStateUtil.getResolvedStateIds(
    {
      list: StateListType.AlertState,
      states: alertStates,
    },
  ).map((stateId: ObjectID) => {
    return stateId.toString();
  });

  const isAcknowledged: boolean = isAcknowledgedStateId(
    currentAlertState?.id?.toString(),
  );

  const isResolved: boolean = Boolean(
    currentAlertState?.id &&
      resolvedStateIds.includes(currentAlertState.id.toString()),
  );

  const canChangeState: boolean = PermissionGate.check(
    PRIVATE_RECORD_STATE_TIMELINE,
    ModelAction.Create,
    privateRecordOptions,
  ).isAllowed;

  const canUpdateSeverity: boolean = PermissionGate.check(
    PRIVATE_RECORD_ALERT_MODEL,
    ModelAction.Update,
    alertUpdatePrivateOptions,
  ).isAllowed;

  /*
   * Instant 1-click Acknowledge (#11674): at 3am, acknowledging an alert stops
   * on-call paging immediately without a blocking modal. Resolve and other
   * states keep the modal for resolution notes and root cause.
   */
  const acknowledgeImmediately: (
    targetState: AlertState,
  ) => Promise<void> = async (targetState: AlertState): Promise<void> => {
    if (isAcknowledging || !targetState.id) {
      return;
    }

    const projectId: ObjectID | undefined | null =
      ProjectUtil.getCurrentProject()?.id;

    if (!projectId) {
      Toast.error(
        (translator.translateText("Could not acknowledge alert") as string) ||
          "Could not acknowledge alert",
        {
          description: (
            <ErrorLine
              message={API.getFriendlyMessage(
                new BadDataException("ProjectId not found."),
              )}
            />
          ),
        },
      );
      return;
    }

    setIsAcknowledging(true);

    try {
      const timeline: AlertStateTimeline = new AlertStateTimeline();
      timeline.projectId = projectId;
      timeline.alertId = props.alertId;
      timeline.alertStateId = targetState.id;

      await ModelAPI.create<AlertStateTimeline>({
        model: timeline,
        modelType: AlertStateTimeline,
      });

      // Handed down, the page reads it again: onActionComplete, below.
      if (!isHandedDown) {
        try {
          await fetchAlertStateTimelines();
        } catch (err: unknown) {
          setError(API.getFriendlyMessage(err as Exception));
        }
      }

      /*
       * Waited for: handed down, Acknowledge stays held until the page's
       * read again shows the alert acknowledged (#12443).
       */
      await props.onActionComplete();

      Toast.success(
        (translator.translateText("Alert acknowledged") as string) ||
          "Alert acknowledged",
        props.onPostUpdate
          ? {
              action: {
                title:
                  (translator.translateText("Add note") as string) ||
                  "Add note",
                onClick: props.onPostUpdate,
              },
            }
          : undefined,
      );
    } catch (err: unknown) {
      Toast.error(
        (translator.translateText("Could not acknowledge alert") as string) ||
          "Could not acknowledge alert",
        {
          description: (
            <ErrorLine message={API.getFriendlyMessage(err as Exception)} />
          ),
        },
      );
    } finally {
      setIsAcknowledging(false);
    }
  };

  const openModalForState: (stateId: string) => void = (
    stateId: string,
  ): void => {
    const alertState: AlertState | undefined = alertStates.find(
      (state: AlertState) => {
        return state.id?.toString() === stateId;
      },
    );

    if (
      alertState &&
      acknowledgedState?.id &&
      alertState.id?.toString() === acknowledgedState.id.toString() &&
      !isAcknowledged
    ) {
      void acknowledgeImmediately(alertState);
      return;
    }

    setSelectedAlertState(alertState);
    setShowModal(true);
  };

  useEventTriageShortcuts({
    isEnabled: !isLoading && !error && !showModal && !isAcknowledging,
    onAcknowledge:
      canChangeState && acknowledgedState?.id && !isAcknowledged
        ? () => {
            openModalForState(acknowledgedState.id!.toString());
          }
        : undefined,
    onResolve:
      canChangeState && resolvedState?.id && !isResolved
        ? () => {
            openModalForState(resolvedState.id!.toString());
          }
        : undefined,
    onPostUpdate: props.onPostUpdate,
  });

  /*
   * The live region is mounted in every branch, so a status change that lands
   * while the header is still loading (or showing an error) is announced.
   */
  const liveRegion: ReactElement = (
    <AIInvestigationStatusLiveRegion
      status={props.aiInvestigationStatus}
      summary={props.aiInvestigationSummary}
    />
  );

  if (isLoading) {
    return (
      <Fragment>
        {liveRegion}
        <AlertStatePlaceholder />
      </Fragment>
    );
  }

  if (error) {
    return (
      <Fragment>
        {liveRegion}
        <ErrorMessage
          message={error}
          onRefreshClick={() => {
            loadPage().catch((err: unknown) => {
              setError(API.getFriendlyMessage(err as Exception));
            });
          }}
        />
      </Fragment>
    );
  }

  const getActions: () => Array<EventStateAction> =
    (): Array<EventStateAction> => {
      if (isResolved) {
        return [];
      }

      const actions: Array<EventStateAction> = [];

      if (acknowledgedState && !isAcknowledged) {
        actions.push({
          stateId: acknowledgedState.id?.toString() || "",
          label: "Acknowledge",
          icon: IconProp.Check,
          buttonStyle: ButtonStyleType.PRIMARY,
          id: "alert-acknowledge-btn",
          shortcutKey: "A",
        });

        if (resolvedState) {
          actions.push({
            stateId: resolvedState.id?.toString() || "",
            label: "Resolve",
            icon: IconProp.CheckCircle,
            buttonStyle: ButtonStyleType.OUTLINE,
            id: "alert-resolve-btn",
            shortcutKey: "R",
          });
        }
      } else if (resolvedState) {
        actions.push({
          stateId: resolvedState.id?.toString() || "",
          label: "Resolve",
          icon: IconProp.CheckCircle,
          buttonStyle: ButtonStyleType.PRIMARY,
          id: "alert-resolve-btn",
          shortcutKey: "R",
        });
      }

      return actions;
    };

  const durationStartsAt: Date | undefined =
    props.eventStartsAt || alertStateTimelines[0]?.startsAt;

  let durationPrefix: string = translationKey("Ongoing for");
  let durationEndsAt: Date | undefined = undefined;

  /*
   * Resolved now - in the resolved state, or a state placed after it: the
   * duration runs to when it was resolved this time.
   */
  const resolvedAt: Date | undefined = getEventEndDateForCurrentState(
    alertStateTimelines.map((timeline: AlertStateTimeline) => {
      return {
        stateId: timeline.alertStateId?.toString(),
        startsAt: timeline.startsAt,
      };
    }),
    resolvedStateIds,
  );

  if (isResolved && resolvedAt) {
    /*
     * "Lasted", not "Resolved in": this runs to the CURRENT resolution,
     * while the stat bar's "Resolved in" counts to the FIRST one, so a
     * reopened alert would show one label with two different numbers.
     */
    durationPrefix = translationKey("Lasted");
    durationEndsAt = resolvedAt;
  }

  /*
   * Declaring an incident from the alert sits beside Acknowledge / Resolve,
   * and stays there once the alert is resolved (declaring after the fact is
   * allowed everywhere else too). Gated on permissions only - no request.
   */
  const declareIncidentAction: EventPanelAction | null =
    getDeclareIncidentFromAlertAction(props.alertId, privateRecordOptions);

  const secondaryActions: Array<EventPanelAction> = [
    ...(declareIncidentAction ? [declareIncidentAction] : []),
    ...(props.secondaryActions || []),
  ];

  /*
   * Acknowledging it: a move into the project's acknowledged state while it
   * is not acknowledged yet. Picking a state placed after Acknowledged
   * ("Investigating") names that state; the acknowledged state picked for a
   * record already acknowledged - in a state after it - is no
   * acknowledgement, only a move back up the list.
   */
  const isAcknowledgeTarget: boolean = Boolean(
    !isAcknowledged &&
      acknowledgedState?.id &&
      selectedAlertState?.id?.toString() === acknowledgedState.id.toString(),
  );
  // A move that resolves it: into a resolved state, from one that is not.
  const isResolveTarget: boolean = Boolean(
    !isResolved &&
      selectedAlertState?.id &&
      resolvedStateIds.includes(selectedAlertState.id.toString()),
  );

  /*
   * The modal looks its title, description and button text up; the ones
   * that name the chosen state are filled in here, in the reader's language,
   * the state's name read by its list (Common/Utils/DefaultRecordNames).
   */
  const selectedStateName: TemplateValue = recordNameInSentence(
    StateListType.AlertState,
    selectedAlertState?.name || "",
  );

  const modalTitle: string = isAcknowledgeTarget
    ? (translator.translateText("Acknowledge Alert") as string)
    : isResolveTarget
      ? (translator.translateText("Resolve Alert") as string)
      : translator.translateTemplate("Mark Alert as {{state}}", {
          state: selectedStateName,
        });

  const modalSubmitButtonText: string = isAcknowledgeTarget
    ? translationKey("Acknowledge")
    : isResolveTarget
      ? translationKey("Resolve")
      : translator.translateTemplate("Mark as {{state}}", {
          state: selectedStateName,
        });

  /*
   * One sentence on what the change does; the optional note is the folded
   * "Add a private note" line under it. Acknowledging is what stops the
   * alert's on-call escalation, so the confirm says so.
   */
  const modalDescription: string = isAcknowledgeTarget
    ? translationKey(
        "This records an acknowledgement on the alert timeline and stops any on-call escalation for this alert.",
      )
    : isResolveTarget
      ? translationKey(
          "This marks the alert as resolved on the alert timeline.",
        )
      : translator.translateTemplate(
          "You are about to mark this alert as {{state}}.",
          { state: selectedStateName },
        );

  return (
    <Fragment>
      {liveRegion}
      <EventStatusPanel
        states={alertStates.map((state: AlertState): EventStateItem => {
          return {
            id: state.id?.toString() || "",
            name: state.name || "",
            color: state.color || Black,
            order: state.order,
            isArchived: Boolean(state.isArchived),
          };
        })}
        stateList={StateListType.AlertState}
        /*
         * A state change is a new row on the state timeline: someone who
         * may not add one sees the buttons locked, each saying why - in
         * the words of what they pressed, not the timeline's.
         */
        stateChangeGate={PermissionGate.check(
          new AlertStateTimeline(),
          ModelAction.Create,
          withPrivateRecordGateOptions(
            {
              sentence: translationKey(
                "You do not have permission to change this alert's state.",
              ),
            },
            privateRecordOptions,
          ),
        )}
        identifier={props.eventNumber}
        title={props.title}
        currentStateId={currentAlertState?.id?.toString()}
        severity={props.severity}
        severityPicker={
          props.severity && canUpdateSeverity
            ? {
                currentSeverityId: props.severity.id,
                severityList: StateListType.AlertSeverity,
                loadSeverities: loadAlertSeverityOptions,
                isDisabled: isAcknowledging,
                onSelect: async (
                  nextSeverity: EventSeverityOption,
                ): Promise<void> => {
                  await ModelAPI.updateById<Alert>({
                    modelType: Alert,
                    id: props.alertId,
                    data: {
                      alertSeverityId: new ObjectID(nextSeverity.id),
                    },
                  });
                  Toast.success(
                    (translator.translateText("Severity updated") as string) ||
                      "Severity updated",
                  );
                  await props.onActionComplete();
                },
              }
            : undefined
        }
        isPrivate={props.isPrivate}
        durationPrefix={durationPrefix}
        durationStartsAt={durationStartsAt}
        durationEndsAt={durationEndsAt}
        actions={getActions()}
        onActionClick={(stateId: string) => {
          openModalForState(stateId);
        }}
        isDisabled={isAcknowledging}
        secondaryActions={secondaryActions}
        onStateSelect={(stateId: string) => {
          openModalForState(stateId);
        }}
        facts={props.facts}
        headerNoticeTone="ai"
        headerNotice={
          shouldShowAIInvestigationHeaderStatus(
            props.aiInvestigationStatus,
            props.aiInvestigationSummary,
          ) ? (
            <AIInvestigationHeaderStatus
              status={props.aiInvestigationStatus!}
              summary={props.aiInvestigationSummary}
              verdict={props.aiInvestigationVerdict}
              onViewProgress={
                props.onViewAIInvestigation || scrollToAIInvestigationPanel
              }
            />
          ) : undefined
        }
      />

      {showModal && (
        <ModelFormModal
          modelType={AlertStateTimeline}
          name={"create-alert-state-timeline"}
          title={modalTitle}
          isTitleTranslated={true}
          description={modalDescription}
          onClose={() => {
            setShowModal(false);
          }}
          submitButtonText={modalSubmitButtonText}
          onBeforeCreate={async (model: AlertStateTimeline) => {
            const projectId: ObjectID | undefined | null =
              ProjectUtil.getCurrentProject()?.id;

            if (!projectId) {
              throw new BadDataException("ProjectId not found.");
            }

            model.projectId = projectId;
            model.alertId = props.alertId;
            model.alertStateId = selectedAlertState!.id!;

            return model;
          }}
          onSuccess={async (_model: AlertStateTimeline) => {
            setShowModal(false);

            // Handed down, the page reads it again: onActionComplete, below.
            if (!isHandedDown) {
              try {
                // refetch timelines so the panel's duration and current state are fresh.
                await fetchAlertStateTimelines();
              } catch (err: unknown) {
                setError(API.getFriendlyMessage(err as Exception));
              }
            }

            await props.onActionComplete();
          }}
          formProps={{
            name: "create-alert-state-timeline",
            modelType: AlertStateTimeline,
            id: "create-alert-state-timeline",
            /*
             * Nothing else decides an alert's state change: just the private
             * note, folded under "Add a private note", and - when the change
             * resolves the alert - its root cause, folded under "Add the
             * root cause" (EventView/StateChangeFormFields, #7765).
             */
            fields: [
              ...getStateChangeFormFields<AlertStateTimeline>({
                noteType: BulkStateChangeNoteType.Private,
                noteDescription: translationKey(
                  "Add an optional private note about this state change. Only people who can see this alert can read it.",
                ),
                noteTemplates: alertNoteTemplates.map(
                  toBulkStateChangeNoteTemplate,
                ),
                // Offered only to someone who may post a private note.
                noteModel: new AlertInternalNote(),
                noteGateOptions: privateRecordOptions,
              }),
              // Offered only to someone who may edit the alert.
              ...getStateChangeRootCauseFields<AlertStateTimeline>(
                isResolveTarget
                  ? {
                      description: translationKey(
                        "Why did this alert happen? It is saved as the alert's root cause, and OneUptime AI's investigation is graded against it.",
                      ),
                      recordModel: new Alert(),
                      recordGateOptions: privateRecordOptions,
                    }
                  : undefined,
              ),
            ],
            formType: FormType.Create,
          }}
        />
      )}
    </Fragment>
  );
};

export default ChangeAlertState;
