import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import ModelFormModal from "Common/UI/Components/ModelFormModal/ModelFormModal";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
} from "Common/UI/Utils/PermissionGate";
import {
  usePrivateRecordGateOptions,
  withPrivateRecordGateOptions,
} from "Common/UI/Utils/PrivateRecordScope";
import IncidentPublicNote from "Common/Models/DatabaseModels/IncidentPublicNote";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentAlert from "Common/Models/DatabaseModels/IncidentAlert";
import IncidentInternalNote from "Common/Models/DatabaseModels/IncidentInternalNote";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import Project from "Common/Models/DatabaseModels/Project";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import React, {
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
import Navigation from "Common/UI/Utils/Navigation";
import Toast from "Common/UI/Utils/Toast";
import Route from "Common/Types/API/Route";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Exception from "Common/Types/Exception/Exception";
import ErrorLine from "Common/UI/Components/ErrorMessage/ErrorLine";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { Black } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import EventStatusPanel, {
  EventPanelAction,
  EventStateAction,
  EventStateItem,
  EventStatusFact,
} from "../EventView/EventStatusPanel";
import { loadIncidentSeverityOptions } from "../EventView/EventSeverityLoader";
import { EventSeverityOption } from "../EventView/EventSeverityPicker";
import useEventTriageShortcuts from "../EventView/useEventTriageShortcuts";
import {
  getStateChangeFormFields,
  getStateChangeRootCauseFields,
} from "../EventView/StateChangeFormFields";
import EventHeaderSkeleton from "../EventView/EventHeaderSkeleton";
import {
  BulkStateChangeNoteType,
  toBulkStateChangeNoteTemplate,
} from "../../Utils/BulkStateChange";
import IncidentNoteTemplate from "Common/Models/DatabaseModels/IncidentNoteTemplate";
import {
  fillNoteTemplate,
  NoteTemplateVariables,
} from "Common/Utils/Incident/IncidentNoteTemplateVariables";
import { fetchIncidentNoteTemplateVariables } from "./IncidentNoteTemplateVariables";
import PublicNoteSubscriberNotificationDefault from "Common/Types/StatusPage/PublicNoteSubscriberNotificationDefault";
import AIRunHumanVerdict from "Common/Types/AI/AIRunHumanVerdict";
import AIRunStatus from "Common/Types/AI/AIRunStatus";
import AIInvestigationHeaderStatus, {
  AIInvestigationStatusLiveRegion,
} from "../AI/AIInvestigationHeaderStatus";
import {
  scrollToAIInvestigationPanel,
  shouldShowAIInvestigationHeaderStatus,
} from "../AI/AIInvestigationStatus";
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
  incidentId: ObjectID;
  linkedAlertCount?: number | undefined;
  /*
   * What the page does after a state action. Awaited: when the page hands
   * the header its states and timeline, this is the page reading the
   * timeline again, and the header holds its buttons until it has (#12443).
   */
  onActionComplete: () => void | Promise<void>;
  /*
   * The project's incident states and this incident's state timeline, as the
   * page read them (#12443). Handed down, the header reads neither itself -
   * not as it mounts, not when refreshToken is bumped, not after its own
   * state actions - and is drawn at once. Without them, as on its own, it
   * reads both.
   */
  states?: Array<IncidentState> | undefined;
  stateTimeline?: Array<IncidentStateTimeline> | undefined;
  eventNumber?: string | undefined;
  title?: string | undefined;
  eventStartsAt?: Date | undefined;
  severity?:
    | { id?: string | undefined; name: string; color: Color }
    | undefined;
  isPrivate?: boolean | undefined;
  /*
   * Where "Notify Status Page Subscribers" starts in the state change form,
   * which also decides whether its public note notifies. False when the
   * incident was declared without notifying subscribers.
   */
  notifyStatusPageSubscribersByDefault?: boolean | undefined;
  aiInvestigationStatus?: AIRunStatus | null | undefined;
  /*
   * The completed investigation's TL;DR (or summary) as plain text. With a
   * Completed status it turns the header notice into the report's summary.
   */
  aiInvestigationSummary?: string | null | undefined;
  /*
   * A responder's Confirmed / Rejected verdict on that report, shown as a
   * badge beside it.
   */
  aiInvestigationVerdict?: AIRunHumanVerdict | null | undefined;
  // Context shown under the header pills ("Declared", "Declared by", ...).
  facts?: Array<EventStatusFact> | undefined;
  /*
   * Actions beside the state actions that change no state - Join call, when
   * the incident has a video call.
   */
  secondaryActions?: Array<EventPanelAction> | undefined;
  /*
   * Bump to read the incident's state again after it changed somewhere other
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
 * Holds the header's place while its states and timeline load, drawn as the
 * loaded header is (EventHeaderSkeleton): Acknowledge and Resolve, and how
 * long, the commander, the owners and the monitors.
 */
export const IncidentStatePlaceholder: FunctionComponent = (): ReactElement => {
  return (
    <EventHeaderSkeleton
      testId="incident-state-placeholder"
      loadingText="Loading incident status"
      buttonCount={2}
      factCount={4}
    />
  );
};

// What the state buttons' gate asks about: a row of the state timeline.
const PRIVATE_RECORD_STATE_TIMELINE: IncidentStateTimeline =
  new IncidentStateTimeline();
// What the inline severity picker's gate asks about: the incident itself.
const PRIVATE_RECORD_INCIDENT_MODEL: Incident = new Incident();

const ChangeIncidentState: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * On a private incident's page, what the reader holds on it: its state is
   * changed only with the permissions of the teams that own it, so the
   * state buttons lock, saying why, for a reader whose teams that own it
   * may not (PrivateRecordScope).
   */
  const privateRecordOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(PRIVATE_RECORD_STATE_TIMELINE);
  const incidentUpdatePrivateOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(PRIVATE_RECORD_INCIDENT_MODEL);
  const [showModal, setShowModal] = useState<boolean>(false);
  const [isAcknowledging, setIsAcknowledging] = useState<boolean>(false);

  const notifySubscribersByDefault: boolean =
    props.notifyStatusPageSubscribersByDefault ?? true;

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

  const [ownIncidentStates, setIncidentStates] = useState<IncidentState[]>([]);

  const [selectedIncidentState, setSelectedIncidentState] = useState<
    IncidentState | undefined
  >(undefined);

  const [ownIncidentStateTimelines, setIncidentStateTimelines] = useState<
    IncidentStateTimeline[]
  >([]);

  // The page's, when it hands them down (#12443); else the header's own.
  const isHandedDown: boolean = Boolean(props.states && props.stateTimeline);
  const incidentStates: IncidentState[] =
    props.states && props.stateTimeline ? props.states : ownIncidentStates;
  const incidentStateTimelines: IncidentStateTimeline[] =
    props.states && props.stateTimeline
      ? props.stateTimeline
      : ownIncidentStateTimelines;

  const [incidentNoteTemplates, setIncidentNoteTemplates] = useState<
    IncidentNoteTemplate[]
  >([]);

  /*
   * The values for a note template's {{incident.title}}-style placeholders,
   * read as the state change form opens (and only when there is a template
   * to pick), so a template picked there goes in filled. Until they arrive,
   * or if they cannot be read, a template goes in as written.
   */
  const [noteTemplateVariables, setNoteTemplateVariables] =
    useState<NoteTemplateVariables>({});

  /*
   * Non-blocking soft warning in the Resolve dialog when linked alerts are
   * still active: fetched lazily only when the responder opens Resolve.
   */
  const [openLinkedAlertWarning, setOpenLinkedAlertWarning] = useState<{
    openCount: number;
    willResolveLinkedAlerts: boolean;
  } | null>(null);

  const fetchIncidentStates: PromiseVoidFunction = async (): Promise<void> => {
    const projectId: ObjectID | undefined | null =
      ProjectUtil.getCurrentProject()?.id;

    if (!projectId) {
      throw new BadDataException("ProjectId not found.");
    }

    const incidentStates: ListResult<IncidentState> =
      await ModelAPI.getList<IncidentState>({
        modelType: IncidentState,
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

    setIncidentStates(incidentStates.data);
  };

  const fetchIncidentStateTimelines: PromiseVoidFunction =
    async (): Promise<void> => {
      const incidentStateTimelines: ListResult<IncidentStateTimeline> =
        await ModelAPI.getList<IncidentStateTimeline>({
          modelType: IncidentStateTimeline,
          query: {
            incidentId: props.incidentId,
          },
          limit: 99,
          skip: 0,
          select: {
            _id: true,
            incidentStateId: true,
            startsAt: true,
          },
          sort: {
            startsAt: SortOrder.Ascending,
          },
          requestOptions: {},
        });

      setIncidentStateTimelines(incidentStateTimelines.data);
    };

  /*
   * Templates only fill the optional note in the state-change modal. A failed
   * read must not take the whole header (and its Acknowledge / Resolve
   * buttons) down with it, so it just leaves the template picker out.
   */
  const fetchIncidentNoteTemplates: PromiseVoidFunction =
    async (): Promise<void> => {
      try {
        const incidentNoteTemplates: ListResult<IncidentNoteTemplate> =
          await ModelAPI.getList<IncidentNoteTemplate>({
            modelType: IncidentNoteTemplate,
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

        setIncidentNoteTemplates(incidentNoteTemplates.data);
      } catch {
        setIncidentNoteTemplates([]);
      }
    };

  const loadPage: PromiseVoidFunction = async () => {
    try {
      setIsLoading(true);
      setError("");

      // Independent reads: fetch them together instead of one after another.
      await Promise.all([
        fetchIncidentStates(),
        fetchIncidentStateTimelines(),
        fetchIncidentNoteTemplates(),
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
      fetchIncidentNoteTemplates().catch(() => {
        // Left out of the form: see fetchIncidentNoteTemplates.
      });
      return;
    }

    loadPage().catch((err: unknown) => {
      setError(API.getFriendlyMessage(err as Exception));
    });
  }, [props.incidentId.toString()]);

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

    fetchIncidentStateTimelines().catch(() => {
      // Kept as it was: see above.
    });
  }, [props.refreshToken]);

  const currentIncidentStateTimeline: IncidentStateTimeline | undefined =
    incidentStateTimelines[incidentStateTimelines.length - 1];

  const currentIncidentState: IncidentState | undefined =
    currentIncidentStateTimeline
      ? incidentStates.find((state: IncidentState) => {
          return (
            state.id?.toString() ===
            currentIncidentStateTimeline.incidentStateId?.toString()
          );
        })
      : undefined;

  const ackState: IncidentState | undefined =
    AcknowledgedStateUtil.getAcknowledgedState({
      list: StateListType.IncidentState,
      states: incidentStates,
    }) || undefined;

  const isAcknowledgedStateId: (stateId: string | undefined) => boolean = (
    stateId: string | undefined,
  ): boolean => {
    return AcknowledgedStateUtil.isAcknowledged({
      list: StateListType.IncidentState,
      states: incidentStates,
      stateId: stateId,
    });
  };

  const resolvedState: IncidentState | undefined =
    ResolvedStateUtil.getResolvedState({
      list: StateListType.IncidentState,
      states: incidentStates,
    }) || undefined;

  const resolvedStateIds: Array<string> = ResolvedStateUtil.getResolvedStateIds(
    {
      list: StateListType.IncidentState,
      states: incidentStates,
    },
  ).map((stateId: ObjectID) => {
    return stateId.toString();
  });

  const isResolvedStateId: (stateId: string | undefined) => boolean = (
    stateId: string | undefined,
  ): boolean => {
    return Boolean(stateId && resolvedStateIds.includes(stateId));
  };

  const currentStateId: string | undefined =
    currentIncidentState?.id?.toString();

  const canChangeState: boolean = PermissionGate.check(
    PRIVATE_RECORD_STATE_TIMELINE,
    ModelAction.Create,
    privateRecordOptions,
  ).isAllowed;

  const canUpdateSeverity: boolean = PermissionGate.check(
    PRIVATE_RECORD_INCIDENT_MODEL,
    ModelAction.Update,
    incidentUpdatePrivateOptions,
  ).isAllowed;

  const loadNoteTemplateVariables: PromiseVoidFunction =
    async (): Promise<void> => {
      // Never the values of an earlier opening: the incident may have moved on.
      setNoteTemplateVariables({});

      try {
        setNoteTemplateVariables(
          await fetchIncidentNoteTemplateVariables(props.incidentId),
        );
      } catch {
        // The template goes in as written.
      }
    };

  /*
   * Instant 1-click Acknowledge (#11674): at 3am, acknowledging an incident
   * stops on-call paging immediately without a blocking modal. Resolve and
   * other states keep the modal for resolution notes, root cause, and
   * subscriber updates.
   */
  const acknowledgeImmediately: (
    targetState: IncidentState,
  ) => Promise<void> = async (targetState: IncidentState): Promise<void> => {
    if (isAcknowledging || !targetState.id) {
      return;
    }

    const projectId: ObjectID | undefined | null =
      ProjectUtil.getCurrentProject()?.id;

    if (!projectId) {
      Toast.error(
        (translator.translateText(
          "Could not acknowledge incident",
        ) as string) || "Could not acknowledge incident",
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
      const timeline: IncidentStateTimeline = new IncidentStateTimeline();
      timeline.projectId = projectId;
      timeline.incidentId = props.incidentId;
      timeline.incidentStateId = targetState.id;
      timeline.shouldStatusPageSubscribersBeNotified = props.isPrivate
        ? false
        : notifySubscribersByDefault;

      await ModelAPI.create<IncidentStateTimeline>({
        model: timeline,
        modelType: IncidentStateTimeline,
      });

      // Handed down, the page reads it again: onActionComplete, below.
      if (!isHandedDown) {
        try {
          await fetchIncidentStateTimelines();
        } catch (err: unknown) {
          setError(API.getFriendlyMessage(err as Exception));
        }
      }

      /*
       * Waited for: handed down, Acknowledge stays held until the page's
       * read again shows the incident acknowledged (#12443).
       */
      await props.onActionComplete();

      Toast.success(
        (translator.translateText("Incident acknowledged") as string) ||
          "Incident acknowledged",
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
        (translator.translateText(
          "Could not acknowledge incident",
        ) as string) || "Could not acknowledge incident",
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
    const incidentState: IncidentState | undefined = incidentStates.find(
      (state: IncidentState) => {
        return state.id?.toString() === stateId;
      },
    );

    if (
      incidentState &&
      ackState?.id &&
      incidentState.id?.toString() === ackState.id.toString() &&
      !isAcknowledgedStateId(currentStateId)
    ) {
      void acknowledgeImmediately(incidentState);
      return;
    }

    setSelectedIncidentState(incidentState);
    setShowModal(true);

    if (incidentNoteTemplates.length > 0) {
      loadNoteTemplateVariables();
    }

    setOpenLinkedAlertWarning(null);

    if (
      incidentState &&
      isResolvedStateId(incidentState.id?.toString()) &&
      !isResolvedStateId(currentStateId) &&
      typeof props.linkedAlertCount === "number" &&
      props.linkedAlertCount > 0 &&
      typeof ModelAPI.getItem === "function"
    ) {
      const projectId: ObjectID | undefined | null =
        ProjectUtil.getCurrentProject()?.id;

      if (projectId) {
        try {
          Promise.all([
            ModelAPI.getList<IncidentAlert>({
              modelType: IncidentAlert,
              query: {
                projectId: projectId,
                incidentId: props.incidentId,
              },
              select: {
                _id: true,
                alert: {
                  currentAlertStateId: true,
                },
              },
              limit: LIMIT_PER_PROJECT,
              skip: 0,
              sort: {},
            }),
            ModelAPI.getList<AlertState>({
              modelType: AlertState,
              query: {
                projectId: projectId,
              },
              select: {
                _id: true,
                order: true,
                isResolvedState: true,
              },
              limit: LIMIT_PER_PROJECT,
              skip: 0,
              sort: {
                order: SortOrder.Ascending,
              },
            }),
            ModelAPI.getItem<Project>({
              modelType: Project,
              id: projectId,
              select: {
                resolveLinkedAlertsWhenIncidentResolved: true,
              },
            }),
          ])
            .then(
              ([linksResult, alertStatesResult, projectResult]: [
                ListResult<IncidentAlert>,
                ListResult<AlertState>,
                Project | null,
              ]) => {
                const resolvedAlertState: AlertState | null =
                  ResolvedStateUtil.getResolvedState({
                    list: StateListType.AlertState,
                    states: alertStatesResult.data,
                  });
                const resolvedOrder: number | undefined =
                  resolvedAlertState?.order;

                const orderById: Map<string, number> = new Map();
                for (const state of alertStatesResult.data) {
                  if (state._id && typeof state.order === "number") {
                    orderById.set(
                      state._id.toString().toLowerCase(),
                      state.order,
                    );
                  }
                }

                let openCount: number = 0;

                for (const link of linksResult.data) {
                  const stateIdStr: string | undefined =
                    link.alert?.currentAlertStateId?.toString().toLowerCase();
                  const order: number | undefined = stateIdStr
                    ? orderById.get(stateIdStr)
                    : undefined;

                  if (
                    resolvedOrder === undefined ||
                    order === undefined ||
                    order < resolvedOrder
                  ) {
                    openCount += 1;
                  }
                }

                if (openCount > 0) {
                  setOpenLinkedAlertWarning({
                    openCount: openCount,
                    willResolveLinkedAlerts:
                      projectResult?.resolveLinkedAlertsWhenIncidentResolved !==
                      false,
                  });
                }
              },
            )
            .catch(() => {
              // Never block or fail resolving if linked alerts cannot be checked.
            });
        } catch {
          // Never block or fail resolving if linked alerts cannot be checked.
        }
      }
    }
  };

  useEventTriageShortcuts({
    isEnabled: !isLoading && !error && !showModal && !isAcknowledging,
    onAcknowledge:
      canChangeState && ackState?.id && !isAcknowledgedStateId(currentStateId)
        ? () => {
            openModalForState(ackState.id!.toString());
          }
        : undefined,
    onResolve:
      canChangeState && resolvedState?.id && !isResolvedStateId(currentStateId)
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
      <>
        {liveRegion}
        <IncidentStatePlaceholder />
      </>
    );
  }

  if (error) {
    return (
      <>
        {liveRegion}
        <ErrorMessage
          message={error}
          onRefreshClick={() => {
            loadPage().catch((err: unknown) => {
              setError(API.getFriendlyMessage(err as Exception));
            });
          }}
        />
      </>
    );
  }

  const actions: Array<EventStateAction> = [];

  if (ackState && !isAcknowledgedStateId(currentStateId)) {
    actions.push({
      stateId: ackState.id?.toString() || "",
      label: "Acknowledge",
      icon: IconProp.Check,
      buttonStyle: ButtonStyleType.PRIMARY,
      id: "incident-acknowledge-btn",
      shortcutKey: "A",
    });

    if (resolvedState) {
      actions.push({
        stateId: resolvedState.id?.toString() || "",
        label: "Resolve",
        icon: IconProp.CheckCircle,
        buttonStyle: ButtonStyleType.OUTLINE,
        id: "incident-resolve-btn",
        shortcutKey: "R",
      });
    }
  } else if (resolvedState && !isResolvedStateId(currentStateId)) {
    actions.push({
      stateId: resolvedState.id?.toString() || "",
      label: "Resolve",
      icon: IconProp.CheckCircle,
      buttonStyle: ButtonStyleType.PRIMARY,
      id: "incident-resolve-btn",
      shortcutKey: "R",
    });
  }

  const durationStartsAt: Date | undefined =
    props.eventStartsAt || incidentStateTimelines[0]?.startsAt;

  let durationEndsAt: Date | undefined = undefined;
  let durationPrefix: string = translationKey("Ongoing for");

  /*
   * Resolved now - in the resolved state, or a state placed after it: the
   * duration runs to when it was resolved this time.
   */
  const resolvedAt: Date | undefined = getEventEndDateForCurrentState(
    incidentStateTimelines.map((timeline: IncidentStateTimeline) => {
      return {
        stateId: timeline.incidentStateId?.toString(),
        startsAt: timeline.startsAt,
      };
    }),
    resolvedStateIds,
  );

  if (resolvedAt) {
    durationEndsAt = resolvedAt;
    /*
     * "Lasted", not "Resolved in": this runs to the CURRENT resolution,
     * while the stat bar's "Resolved in" counts to the FIRST one, so a
     * reopened incident would show one label with two different numbers.
     */
    durationPrefix = translationKey("Lasted");
  }

  /*
   * The modal looks its title, description and button text up; the ones
   * that name the chosen state are filled in here, in the reader's language,
   * the state's name read by its list (Common/Utils/DefaultRecordNames).
   */
  const selectedStateName: TemplateValue = recordNameInSentence(
    StateListType.IncidentState,
    selectedIncidentState?.name || "",
  );

  let modalTitle: string = translator.translateTemplate(
    "Mark Incident as {{state}}",
    { state: selectedStateName },
  );
  let modalSubmitButtonText: string = translator.translateTemplate(
    "Mark as {{state}}",
    { state: selectedStateName },
  );
  let modalDescription: string = translator.translateTemplate(
    "You are about to mark this incident as {{state}}.",
    { state: selectedStateName },
  );

  /*
   * Acknowledging it: a move into the project's acknowledged state while it
   * is not acknowledged yet. Picking a state placed after Acknowledged
   * ("Investigating") names that state; the acknowledged state picked for a
   * record already acknowledged - in a state after it - is no
   * acknowledgement, only a move back up the list.
   */
  const isAcknowledgeTarget: boolean = Boolean(
    ackState?.id &&
      selectedIncidentState?.id?.toString() === ackState.id.toString() &&
      !isAcknowledgedStateId(currentStateId),
  );

  // A move that resolves it: into a resolved state, from one that is not.
  const isResolveTarget: boolean =
    isResolvedStateId(selectedIncidentState?.id?.toString()) &&
    !isResolvedStateId(currentStateId);

  /*
   * One sentence on what the change does. The optional note is not
   * mentioned: it is the folded "Add a public note" line right under it.
   * Acknowledging is what stops the incident's on-call escalation
   * (Workers/Jobs/OnCallDutyPolicyExecutionLog/ExecutePendingExecutions),
   * so the confirm says so.
   */
  if (isAcknowledgeTarget) {
    modalTitle = translator.translateText("Acknowledge Incident") as string;
    modalSubmitButtonText = translationKey("Acknowledge");
    modalDescription = translationKey(
      "This records an acknowledgement on the incident timeline and stops any on-call escalation for this incident.",
    );
  } else if (isResolveTarget) {
    modalTitle = translator.translateText("Resolve Incident") as string;
    modalSubmitButtonText = translationKey("Resolve");
    if (openLinkedAlertWarning && openLinkedAlertWarning.openCount > 0) {
      const count: number = openLinkedAlertWarning.openCount;
      if (openLinkedAlertWarning.willResolveLinkedAlerts) {
        modalDescription =
          count === 1
            ? (translator.translateText(
                "This marks the incident as resolved on the incident timeline. 1 linked alert is still active and will also be resolved.",
              ) as string)
            : translator.translateTemplate(
                "This marks the incident as resolved on the incident timeline. {{count}} linked alerts are still active and will also be resolved.",
                { count },
              );
      } else {
        modalDescription =
          count === 1
            ? (translator.translateText(
                "This marks the incident as resolved on the incident timeline. 1 linked alert is still active and will stay open.",
              ) as string)
            : translator.translateTemplate(
                "This marks the incident as resolved on the incident timeline. {{count}} linked alerts are still active and will stay open.",
                { count },
              );
      }
    } else {
      modalDescription = translationKey(
        "This marks the incident as resolved on the incident timeline.",
      );
    }
  }

  return (
    <>
      {liveRegion}
      <EventStatusPanel
        states={incidentStates.map((state: IncidentState): EventStateItem => {
          return {
            id: state.id?.toString() || "",
            name: state.name || "",
            color: state.color || Black,
            order: state.order,
            isArchived: Boolean(state.isArchived),
          };
        })}
        stateList={StateListType.IncidentState}
        /*
         * A state change is a new row on the state timeline: someone who
         * may not add one sees the buttons locked, each saying why - in
         * the words of what they pressed, not the timeline's.
         */
        stateChangeGate={PermissionGate.check(
          new IncidentStateTimeline(),
          ModelAction.Create,
          withPrivateRecordGateOptions(
            {
              sentence: translationKey(
                "You do not have permission to change this incident's state.",
              ),
            },
            privateRecordOptions,
          ),
        )}
        identifier={props.eventNumber}
        title={props.title}
        currentStateId={currentIncidentState?.id?.toString()}
        severity={props.severity}
        severityPicker={
          props.severity && canUpdateSeverity
            ? {
                currentSeverityId: props.severity.id,
                severityList: StateListType.IncidentSeverity,
                loadSeverities: loadIncidentSeverityOptions,
                isDisabled: isAcknowledging,
                onSelect: async (
                  nextSeverity: EventSeverityOption,
                ): Promise<void> => {
                  await ModelAPI.updateById<Incident>({
                    modelType: Incident,
                    id: props.incidentId,
                    data: {
                      incidentSeverityId: new ObjectID(nextSeverity.id),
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
        durationPrefix={durationStartsAt ? durationPrefix : undefined}
        durationStartsAt={durationStartsAt}
        durationEndsAt={durationEndsAt}
        actions={actions}
        onActionClick={openModalForState}
        onStateSelect={openModalForState}
        isDisabled={isAcknowledging}
        secondaryActions={props.secondaryActions}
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
          modelType={IncidentStateTimeline}
          name={"create-incident-state-timeline"}
          title={modalTitle}
          isTitleTranslated={true}
          description={modalDescription}
          onClose={() => {
            setShowModal(false);
          }}
          submitButtonText={modalSubmitButtonText}
          /*
           * Seeded as a value, not only as the field's default: the form
           * drops a false default, and an unsent flag would fall back to
           * notifying. A private incident reaches no subscriber, and is not
           * asked about them: it notifies nobody.
           */
          initialValues={{
            shouldStatusPageSubscribersBeNotified: props.isPrivate
              ? false
              : notifySubscribersByDefault,
          }}
          onBeforeCreate={async (model: IncidentStateTimeline) => {
            const projectId: ObjectID | undefined | null =
              ProjectUtil.getCurrentProject()?.id;

            if (!projectId) {
              throw new BadDataException("ProjectId not found.");
            }

            model.projectId = projectId;
            model.incidentId = props.incidentId;
            model.incidentStateId = selectedIncidentState!.id!;

            /*
             * A private incident's dialog has no notify box, and the form
             * sends no value for a field it does not show - the seeded false
             * above included - so the column's default (notify) would be
             * recorded. Said here, as the Change State bulk action says it:
             * a private incident notifies nobody.
             */
            if (props.isPrivate) {
              model.shouldStatusPageSubscribersBeNotified = false;
            }

            return model;
          }}
          onSuccess={async (): Promise<void> => {
            const wasResolveTarget: boolean = isResolveTarget;
            setShowModal(false);

            // Handed down, the page reads it again: onActionComplete, below.
            if (!isHandedDown) {
              try {
                // refetch timelines so the panel's duration and current state are fresh.
                await fetchIncidentStateTimelines();
              } catch (err: unknown) {
                setError(API.getFriendlyMessage(err as Exception));
              }
            }

            if (wasResolveTarget) {
              const postmortemRoute: Route = RouteUtil.populateRouteParams(
                RouteMap[PageMap.INCIDENT_VIEW_POSTMORTEM] as Route,
                { modelId: props.incidentId },
              );

              Toast.success(
                translator.translateText("Incident resolved") ||
                  "Incident resolved",
                {
                  description:
                    translator.translateText(
                      "Capture what happened and follow-up action items in a postmortem.",
                    ) ||
                    "Capture what happened and follow-up action items in a postmortem.",
                  action: {
                    title:
                      translator.translateText("Write Postmortem") ||
                      "Write Postmortem",
                    onClick: () => {
                      Navigation.navigate(postmortemRoute);
                    },
                  },
                  dataTestId: "incident-resolved-postmortem-toast",
                },
              );
            }

            await props.onActionComplete();
          }}
          formProps={{
            name: "create-incident-state-timeline",
            modelType: IncidentStateTimeline,
            id: "create-incident-state-timeline",
            /*
             * "Notify Status Page Subscribers", then the public note folded
             * under "Add a public note" (EventView/StateChangeFormFields). A
             * picked template's {{incident.*}} placeholders are filled with
             * this incident's values.
             *
             * A private incident takes no public notes and reaches no status
             * page subscriber (Common/Types/StatusPage/PrivateRecordPublicNotes):
             * its dialog folds a private note under "Add a private note", as
             * an alert's does, and asks nothing about subscribers.
             *
             * Resolving it asks for its root cause too, folded under "Add the
             * root cause" (#7765), offered only to someone who may edit the
             * incident.
             */
            fields: [
              ...getStateChangeFormFields<IncidentStateTimeline>({
                ...(props.isPrivate
                  ? {
                      noteType: BulkStateChangeNoteType.Private,
                      noteDescription: translationKey(
                        "Post a private note about this state change.",
                      ),
                      // Offered only to someone who may post a private note.
                      noteModel: new IncidentInternalNote(),
                      noteGateOptions: privateRecordOptions,
                    }
                  : {
                      noteType: BulkStateChangeNoteType.Public,
                      noteDescription: translationKey(
                        "Post a public note about this state change to the status page.",
                      ),
                      notifySubscribers: {
                        byDefault: notifySubscribersByDefault,
                        quietDescription:
                          PublicNoteSubscriberNotificationDefault.quietIncidentDescription,
                      },
                      // Offered only to someone who may post a public note.
                      noteModel: new IncidentPublicNote(),
                      noteGateOptions: privateRecordOptions,
                    }),
                noteTemplates: incidentNoteTemplates.map(
                  toBulkStateChangeNoteTemplate,
                ),
                fillTemplate: (note: string): string => {
                  return fillNoteTemplate(note, noteTemplateVariables);
                },
              }),
              // Offered only to someone who may edit the incident.
              ...getStateChangeRootCauseFields<IncidentStateTimeline>(
                isResolveTarget
                  ? {
                      description: translationKey(
                        "Why did this incident happen? It is saved as the incident's root cause, and OneUptime AI's investigation is graded against it.",
                      ),
                      recordModel: new Incident(),
                      recordGateOptions: privateRecordOptions,
                    }
                  : undefined,
              ),
            ],
            formType: FormType.Create,
          }}
        />
      )}
    </>
  );
};

export default ChangeIncidentState;
