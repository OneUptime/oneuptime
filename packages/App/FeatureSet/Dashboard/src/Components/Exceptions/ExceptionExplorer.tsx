import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useState,
} from "react";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import Span from "Common/Models/AnalyticsModels/Span";
import Service from "Common/Models/DatabaseModels/Service";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import ProjectUtil from "Common/UI/Utils/Project";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import AnalyticsModelAPI, {
  ListResult,
} from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Select from "Common/Types/BaseDatabase/Select";
import API from "Common/UI/Utils/API/API";
import { useNameRecordInLayout } from "../../Utils/RecordNamedByItsPage";
import { nameException } from "../../Utils/TelemetryRecordName";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Card from "Common/UI/Components/Card/Card";
import RecordActivityLine from "Common/UI/Components/Detail/RecordActivityLine";
import Icon from "Common/UI/Components/Icon/Icon";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import {
  MinifiedStackFrame,
  ResolvedStackFrame,
} from "Common/Types/Telemetry/SourceMap";
import URL from "Common/Types/API/URL";
import { APP_API_URL } from "Common/UI/Config";
import { parseFramesJson } from "../../Utils/SourceMapFrames";
import ReplayCard from "../SessionReplay/ReplayCard";
import ExceptionCrashPoint from "./ExceptionCrashPoint";
import StackFrameViewer from "./StackFrameViewer";
import BreadcrumbTimeline, { BreadcrumbEvent } from "./BreadcrumbTimeline";
import ExceptionOccurrences from "./ExceptionOccurrences";
import ExceptionDetailSection from "./ExceptionDetailSection";
import ExceptionSummary from "./ExceptionSummary";
import ExceptionTriageActions, {
  ExceptionTriageActionId,
} from "./ExceptionTriageActions";
import ExceptionMoreActions from "./ExceptionMoreActions";
import ExceptionOccurrenceTrend from "./ExceptionOccurrenceTrend";
import ExceptionLatestOccurrence from "./ExceptionLatestOccurrence";
import ExceptionOccurrenceAttributes from "./ExceptionOccurrenceAttributes";
import ExceptionLogs from "./ExceptionLogs";
import ExceptionAIAssistance from "./ExceptionAIAssistance";
import ExceptionAIExplanation from "./ExceptionAIExplanation";
import ExceptionSimilar from "./ExceptionSimilar";
import ExceptionMergedPanel from "./ExceptionMergedPanel";
import ExceptionActivity from "./ExceptionActivity";
import {
  MAX_SPLIT_INTO_EXCEPTIONS,
  MERGED_EXCEPTION_SELECT,
  SPLIT_FROM_EXCEPTION_SELECT,
  SPLIT_INTO_EXCEPTION_SELECT,
} from "../../Utils/ExceptionMerge";
import ExceptionSplitNotice from "./ExceptionSplitNotice";
import { getMergedFingerprints } from "../../Utils/ExceptionGroupFingerprints";
import ExceptionAssignee from "./ExceptionAssignee";
import { ExceptionAssignmentWrite } from "../../Utils/ExceptionAssignment";
import ExceptionSettings from "./ExceptionSettings";
import AuditLogsTable from "../AuditLogs/AuditLogsTable";
import { getExceptionTriageWrite } from "./ExceptionRowActions";
import {
  buildBreadcrumbEventsFromSpans,
  buildExceptionOccurrenceQuery,
  ExceptionDetailDataPlan,
  getExceptionDetailDataPlan,
} from "../../Utils/ExceptionDetailData";
import { ExceptionTriageAction } from "../../Utils/ExceptionDetailPresentation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import Navigation from "Common/UI/Utils/Navigation";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Incident from "Common/Models/DatabaseModels/Incident";
import MonitorType from "Common/Types/Monitor/MonitorType";
import Dictionary from "Common/Types/Dictionary";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { getTelemetryMonitorLinkParams } from "../../Utils/Form/Monitor/TelemetryRule/TelemetryMonitorLink";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import AddTelemetryToDashboardModal, {
  buildExceptionChartWidget,
  canAddTelemetryToDashboard,
} from "../Telemetry/AddTelemetryToDashboardModal";
import { buildTelemetryIncidentUrl } from "../Telemetry/TelemetryIncidentPrefill";

export interface ComponentProps {
  telemetryExceptionId: ObjectID;
  section: ExceptionDetailSection;
}

interface EmptySectionProps {
  title: string;
  description: string;
  icon: IconProp;
  message: string;
  testId: string;
}

const EmptySection: FunctionComponent<EmptySectionProps> = (
  props: EmptySectionProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  return (
    <Card title={props.title} description={props.description}>
      <div
        className="flex flex-col items-center justify-center rounded-lg border border-dashed border-gray-200 px-6 py-10 text-center"
        data-testid={props.testId}
      >
        <div className="flex h-10 w-10 items-center justify-center rounded-full bg-gray-100">
          <Icon icon={props.icon} className="h-5 w-5 text-gray-400" />
        </div>
        <p className="mt-3 max-w-md text-sm text-gray-600">
          {translator.translateText(props.message)}
        </p>
      </div>
    </Card>
  );
};

const ExceptionExplorer: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const dataPlan: ExceptionDetailDataPlan = getExceptionDetailDataPlan(
    props.section,
  );
  const [telemetryException, setTelemetryException] = useState<
    TelemetryException | undefined
  >(undefined);

  // Its trail, the browser's tab and the top bar say which exception this is.
  useNameRecordInLayout({
    recordId: telemetryException?._id?.toString(),
    recordName: nameException(telemetryException),
  });

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | undefined>(undefined);
  const [services, setServices] = useState<Array<Service>>([]);
  const [pendingActionId, setPendingActionId] = useState<
    ExceptionTriageActionId | undefined
  >(undefined);
  // Resolve/archive failures render inline — never a page takeover.
  const [actionError, setActionError] = useState<string | undefined>(undefined);
  // An assignment being saved from the header.
  const [isAssigning, setIsAssigning] = useState<boolean>(false);
  const [latestInstance, setLatestInstance] = useState<
    ExceptionInstance | undefined
  >(undefined);
  /*
   * True until the latest occurrence (and, per page, its resolved frames or
   * breadcrumbs) has been read. Only the pages that use it wait on it.
   */
  const [isOccurrenceLoading, setIsOccurrenceLoading] = useState<boolean>(
    dataPlan.loadLatestOccurrence,
  );
  const [resolvedFrames, setResolvedFrames] = useState<
    Array<ResolvedStackFrame> | undefined
  >(undefined);
  const [skippedSourceMapCount, setSkippedSourceMapCount] = useState<number>(0);
  const [breadcrumbEvents, setBreadcrumbEvents] = useState<
    Array<BreadcrumbEvent>
  >([]);
  /*
   * The exceptions merged into this one (TelemetryExceptionMerge): their
   * occurrences are this exception's, read by their own fingerprints. And,
   * when this one was merged into another, that one.
   */
  const [mergedMembers, setMergedMembers] = useState<Array<TelemetryException>>(
    [],
  );
  const [mergedInto, setMergedInto] = useState<TelemetryException | null>(null);
  // The exception a scrub rule split this one from, when ingest saw it (#10618).
  const [splitFrom, setSplitFrom] = useState<TelemetryException | null>(null);
  // And the exceptions a scrub rule split from this one (#10897).
  const [splitInto, setSplitInto] = useState<Array<TelemetryException>>([]);
  // Bumped after a merge or an unmerge: the page reads itself again.
  const [reloadKey, setReloadKey] = useState<number>(0);
  // Bumped after a triage or an assignment: the activity reads itself again.
  const [activityKey, setActivityKey] = useState<number>(0);
  const [showAddToDashboardModal, setShowAddToDashboardModal] =
    useState<boolean>(false);
  const bumpActivity: () => void = (): void => {
    setActivityKey((key: number): number => {
      return key + 1;
    });
  };

  /*
   * Ask the server to resolve the instance's parsed frames against the
   * source maps uploaded for its (service, release). Best-effort: any
   * failure just leaves the minified frames on screen.
   */
  const resolveStackFrames: (
    instance: ExceptionInstance,
  ) => Promise<void> = async (instance: ExceptionInstance): Promise<void> => {
    setResolvedFrames(undefined);

    try {
      if (
        !instance.parsedFrames ||
        !instance.release ||
        !instance.primaryEntityId
      ) {
        return;
      }

      const frames: Array<MinifiedStackFrame> = parseFramesJson(
        instance.parsedFrames,
      );

      if (frames.length === 0) {
        return;
      }

      const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.post({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/telemetry/exceptions/resolve-stack-trace",
          ),
          data: {
            serviceId: instance.primaryEntityId.toString(),
            serviceVersion: instance.release,
            frames: frames as unknown as JSONArray,
          },
          headers: ModelAPI.getCommonHeaders(),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      const responseFrames: unknown = (response.data as JSONObject)["frames"];

      if (Array.isArray(responseFrames)) {
        setResolvedFrames(
          responseFrames as unknown as Array<ResolvedStackFrame>,
        );
      }

      const skipped: unknown = (response.data as JSONObject)[
        "sourceMapsSkippedForSize"
      ];
      setSkippedSourceMapCount(
        typeof skipped === "number" && skipped > 0 ? skipped : 0,
      );
    } catch {
      // Best-effort — the minified stack trace still renders.
      setResolvedFrames(undefined);
      setSkippedSourceMapCount(0);
    }
  };

  const loadTraceBreadcrumbs: (traceId: string) => Promise<void> = async (
    traceId: string,
  ): Promise<void> => {
    try {
      const spanResult: ListResult<Span> =
        await AnalyticsModelAPI.getList<Span>({
          modelType: Span,
          query: {
            traceId: traceId,
          },
          limit: 50,
          skip: 0,
          select: {
            events: true,
            name: true,
            startTime: true,
          },
          sort: {
            startTime: SortOrder.Descending,
          },
        });

      setBreadcrumbEvents(buildBreadcrumbEventsFromSpans(spanResult.data));
    } catch {
      // Supplementary: the Context page still shows logs and replay.
      setBreadcrumbEvents([]);
    }
  };

  /*
   * Everything below the header is page-specific and loads behind its own
   * loader, so the exception itself paints as soon as the group is read.
   */
  const loadSupplementaryData: (
    exception: TelemetryException,
    mergedFingerprints: Array<string>,
  ) => void = (
    exception: TelemetryException,
    mergedFingerprints: Array<string>,
  ): void => {
    /*
     * A group references at most one OpenTelemetry Service. Resolve that
     * single row instead of loading every Service in the project.
     * Infrastructure resource types render from their discriminator.
     */
    if (
      dataPlan.loadServices &&
      exception.primaryEntityId &&
      (!exception.primaryEntityType ||
        exception.primaryEntityType === ServiceType.OpenTelemetry)
    ) {
      void ModelAPI.getItem<Service>({
        id: exception.primaryEntityId,
        modelType: Service,
        select: { _id: true, name: true, serviceColor: true },
      })
        .then((service: Service | null): void => {
          setServices(service ? [service] : []);
        })
        .catch((): void => {
          // Non-fatal: the header falls back to "Not recorded".
          setServices([]);
        });
    }

    if (!dataPlan.loadLatestOccurrence) {
      return;
    }

    if (!exception.fingerprint) {
      setIsOccurrenceLoading(false);
      return;
    }

    const loadOccurrence: () => Promise<void> = async (): Promise<void> => {
      try {
        const instanceResult: ListResult<ExceptionInstance> =
          await AnalyticsModelAPI.getList<ExceptionInstance>({
            modelType: ExceptionInstance,
            query: buildExceptionOccurrenceQuery({
              projectId: ProjectUtil.getCurrentProjectId()!,
              fingerprint: exception.fingerprint!,
              mergedFingerprints: mergedFingerprints,
              primaryEntityId: exception.primaryEntityId,
            }),
            limit: 1,
            skip: 0,
            select: {
              /* The occurrence id becomes the replay link's ?signal=exc:<id>. */
              _id: true,
              ...(dataPlan.resolveStackFrames ? { parsedFrames: true } : {}),
              ...(dataPlan.loadOccurrenceAttributes
                ? { attributes: true }
                : {}),
              release: true,
              environment: true,
              // How it was grouped, on the latest occurrence card.
              fingerprint: true,
              traceId: true,
              spanId: true,
              spanName: true,
              escaped: true,
              sessionId: true,
              primaryEntityId: true,
              time: true,
            } as Select<ExceptionInstance>,
            sort: {
              time: SortOrder.Descending,
            },
          });

        const instance: ExceptionInstance | undefined = instanceResult.data[0];

        if (instance) {
          setLatestInstance(instance);

          if (dataPlan.resolveStackFrames) {
            await resolveStackFrames(instance);
          }

          if (dataPlan.loadTraceBreadcrumbs && instance.traceId) {
            await loadTraceBreadcrumbs(instance.traceId.toString());
          }
        }
      } catch {
        // Supplementary: each page shows its own empty state instead.
      }

      setIsOccurrenceLoading(false);
    };

    void loadOccurrence();
  };

  const loadException: () => Promise<TelemetryException> =
    async (): Promise<TelemetryException> => {
      const exception: TelemetryException | null =
        await ModelAPI.getItem<TelemetryException>({
          id: props.telemetryExceptionId,
          modelType: TelemetryException,
          select: {
            _id: true,
            exceptionType: true,
            message: true,
            ...(dataPlan.loadStackTrace ? { stackTrace: true } : {}),
            fingerprint: true,
            firstSeenAt: true,
            lastSeenAt: true,
            occuranceCount: true,
            isArchived: true,
            isResolved: true,
            firstSeenInRelease: true,
            lastSeenInRelease: true,
            environment: true,
            primaryEntityId: true,
            primaryEntityType: true,
            unhandled: true,
            errorClass: true,
            regressedAt: true,
            resolvedInReleaseAfter: true,
            // Who owns it, for the header's Assignee.
            assignToUserId: true,
            assignToTeamId: true,
            // Whether it was merged into another exception, and into which.
            mergedIntoTelemetryExceptionId: true,
            mergedAt: true,
            // Which exception a scrub rule split it from, if any (#10618).
            splitFromTelemetryExceptionId: true,
            ...(dataPlan.loadAiExplanation
              ? { aiExplanation: true, aiExplanationGeneratedAt: true }
              : {}),
            ...(dataPlan.loadTriageHistory
              ? {
                  markedAsResolvedAt: true,
                  markedAsArchivedAt: true,
                  markedAsResolvedByUser: { name: true, email: true },
                  markedAsArchivedByUser: { name: true, email: true },
                }
              : {}),
          } as Select<TelemetryException>,
        });

      if (!exception) {
        throw new Error("Exception not found");
      }

      setTelemetryException(exception);

      return exception;
    };

  /*
   * What a merge left on this exception: the one it was merged into, or the
   * ones merged into it. Best effort: without it the page shows the
   * exception's own occurrences, as before any merge.
   */
  /*
   * The exception a scrub rule split this one from, which its note names
   * and offers to merge it with. Best effort: without it there is no note.
   */
  const loadSplitFrom: (
    exception: TelemetryException,
  ) => Promise<void> = async (exception: TelemetryException): Promise<void> => {
    if (!exception.splitFromTelemetryExceptionId) {
      setSplitFrom(null);
      return;
    }

    try {
      setSplitFrom(
        await ModelAPI.getItem<TelemetryException>({
          id: exception.splitFromTelemetryExceptionId,
          modelType: TelemetryException,
          select: SPLIT_FROM_EXCEPTION_SELECT,
        }),
      );
    } catch {
      setSplitFrom(null);
    }
  };

  /*
   * The exceptions a scrub rule split from this one (#10897), which its
   * note names and offers to merge back into it - the older one, often
   * resolved by the time anyone looks. Read as the lists read exceptions,
   * so one merged since is left out, oldest first. Best effort: without
   * them there is no note.
   */
  const loadSplitInto: (
    exception: TelemetryException,
  ) => Promise<void> = async (exception: TelemetryException): Promise<void> => {
    if (exception.mergedIntoTelemetryExceptionId) {
      setSplitInto([]);
      return;
    }

    try {
      setSplitInto(
        (
          await ModelAPI.getList<TelemetryException>({
            modelType: TelemetryException,
            query: {
              splitFromTelemetryExceptionId: props.telemetryExceptionId,
            },
            select: SPLIT_INTO_EXCEPTION_SELECT,
            limit: MAX_SPLIT_INTO_EXCEPTIONS,
            skip: 0,
            sort: { firstSeenAt: SortOrder.Ascending },
          })
        ).data,
      );
    } catch {
      setSplitInto([]);
    }
  };

  const loadMergeContext: (
    exception: TelemetryException,
  ) => Promise<Array<TelemetryException>> = async (
    exception: TelemetryException,
  ): Promise<Array<TelemetryException>> => {
    try {
      if (exception.mergedIntoTelemetryExceptionId) {
        setMergedMembers([]);
        setMergedInto(
          await ModelAPI.getItem<TelemetryException>({
            id: exception.mergedIntoTelemetryExceptionId,
            modelType: TelemetryException,
            select: { _id: true, exceptionType: true, message: true },
          }),
        );
        return [];
      }

      setMergedInto(null);
      const members: Array<TelemetryException> = (
        await ModelAPI.getList<TelemetryException>({
          modelType: TelemetryException,
          query: { mergedIntoTelemetryExceptionId: props.telemetryExceptionId },
          select: MERGED_EXCEPTION_SELECT,
          limit: 100,
          skip: 0,
          sort: { mergedAt: SortOrder.Descending },
        })
      ).data;
      setMergedMembers(members);
      return members;
    } catch {
      setMergedMembers([]);
      return [];
    }
  };

  useEffect(() => {
    const load: () => Promise<void> = async (): Promise<void> => {
      try {
        setIsLoading(true);
        const exception: TelemetryException = await loadException();
        const members: Array<TelemetryException> =
          await loadMergeContext(exception);
        void loadSplitFrom(exception);
        void loadSplitInto(exception);
        loadSupplementaryData(
          exception,
          getMergedFingerprints({
            fingerprint: exception.fingerprint,
            members,
          }),
        );
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      }

      setIsLoading(false);
    };

    void load();
  }, [reloadKey]);

  const onTriageAction: (action: ExceptionTriageAction) => void = useCallback(
    (action: ExceptionTriageAction): void => {
      const run: () => Promise<void> = async (): Promise<void> => {
        setPendingActionId(action.id);
        setActionError(undefined);

        try {
          /*
           * Only the switch is sent - and, to resolve in the next release,
           * the release it waits out: the server records who turned it, and
           * when.
           */
          await ModelAPI.updateById<TelemetryException>({
            id: props.telemetryExceptionId,
            modelType: TelemetryException,
            data: getExceptionTriageWrite(action.id, {
              lastSeenInRelease: action.release,
            }),
          });

          bumpActivity();
          await loadException();
        } catch (err) {
          setActionError(API.getFriendlyMessage(err));
        }

        setPendingActionId(undefined);
      };

      void run();
    },
    [props.telemetryExceptionId],
  );

  /*
   * Assign it to one person or one team, or nobody: the write the header's
   * Assignee made, saved at once, the exception read again after. Settled
   * once it is saved or refused, so the list's picked row waits for it.
   */
  const onAssign: (write: ExceptionAssignmentWrite) => Promise<void> = async (
    write: ExceptionAssignmentWrite,
  ): Promise<void> => {
    setIsAssigning(true);
    setActionError(undefined);

    try {
      await ModelAPI.updateById<TelemetryException>({
        id: props.telemetryExceptionId,
        modelType: TelemetryException,
        data: {
          assignToUserId: write.assignToUserId,
          assignToTeamId: write.assignToTeamId,
        },
      });

      bumpActivity();
      await loadException();
    } catch (err) {
      setActionError(API.getFriendlyMessage(err));
    }

    setIsAssigning(false);
  };

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!telemetryException) {
    return <ErrorMessage message="Exception not found" />;
  }

  const isResolved: boolean = Boolean(telemetryException.isResolved);
  const isArchived: boolean = Boolean(telemetryException.isArchived);
  const mergedFingerprints: Array<string> = getMergedFingerprints({
    fingerprint: telemetryException.fingerprint,
    members: mergedMembers,
  });
  // A duplicate may be merged in by someone who may edit exceptions.
  const canMergeIntoThis: boolean =
    !telemetryException.mergedIntoTelemetryExceptionId &&
    PermissionGate.check(new TelemetryException(), ModelAction.Update)
      .isAllowed;
  const reload: () => void = (): void => {
    setReloadKey((key: number): number => {
      return key + 1;
    });
  };

  const getExceptionRoute: (pageMap: PageMap) => Route = (
    pageMap: PageMap,
  ): Route => {
    return RouteUtil.populateRouteParams(RouteMap[pageMap] as Route, {
      modelId: props.telemetryExceptionId,
    });
  };

  const errorTimeUnixMs: number | undefined = latestInstance?.time
    ? new Date(latestInstance.time).getTime()
    : telemetryException.lastSeenAt
      ? new Date(telemetryException.lastSeenAt).getTime()
      : undefined;

  /*
   * "Create monitor": an Exceptions monitor for this exception's type in
   * its service, alerting when it happens again (TelemetryMonitorLink).
   * Only for a reader who may create one.
   */
  const canCreateMonitor: boolean = PermissionGate.check(
    new Monitor(),
    ModelAction.Create,
  ).isAllowed;

  const canAddToDashboard: boolean = canAddTelemetryToDashboard();

  const canDeclareIncident: boolean = PermissionGate.check(
    new Incident(),
    ModelAction.Create,
  ).isAllowed;

  const primaryServiceId: string | undefined =
    telemetryException.primaryEntityId?.toString();
  const primaryServiceName: string | undefined = primaryServiceId
    ? services.find((svc: Service): boolean => {
        return svc._id?.toString() === primaryServiceId;
      })?.name
    : undefined;

  const navigateToCreateMonitor: () => void = (): void => {
    const params: Dictionary<string> = getTelemetryMonitorLinkParams({
      monitorType: MonitorType.Exceptions,
      query: {
        serviceIds: primaryServiceId ? [primaryServiceId] : undefined,
        exceptionTypes: telemetryException.exceptionType
          ? [telemetryException.exceptionType]
          : undefined,
      },
    });

    const currentUrl: URL = Navigation.getCurrentURL();
    const targetUrl: URL = new URL(
      currentUrl.protocol,
      currentUrl.hostname,
      RouteUtil.populateRouteParams(RouteMap[PageMap.MONITOR_CREATE]!),
    );

    for (const paramName of Object.keys(params)) {
      targetUrl.addQueryParam(paramName, params[paramName] as string, true);
    }

    Navigation.navigate(targetUrl);
  };

  const navigateToDeclareIncident: () => void = (): void => {
    const exceptionType: string =
      telemetryException.exceptionType?.trim() || "Exception";
    const exceptionMessage: string = telemetryException.message?.trim() || "";

    const summaryLines: Array<string> = [`**Exception:** \`${exceptionType}\``];
    if (exceptionMessage) {
      summaryLines.push(`**Message:** ${exceptionMessage}`);
    }
    if (telemetryException.occuranceCount) {
      summaryLines.push(
        `**Occurrences:** ${telemetryException.occuranceCount}`,
      );
    }
    if (telemetryException.lastSeenInRelease) {
      summaryLines.push(
        `**Release:** \`${telemetryException.lastSeenInRelease}\``,
      );
    }

    const title: string = primaryServiceName
      ? `${exceptionType} in ${primaryServiceName}`
      : exceptionMessage
        ? `${exceptionType}: ${exceptionMessage}`
        : exceptionType;

    const targetUrl: URL = buildTelemetryIncidentUrl({
      context: {
        signal: "exception",
        title,
        serviceId: primaryServiceId,
        serviceName: primaryServiceName,
        summaryLines,
        explorerUrl: Navigation.getCurrentURL().toString(),
      },
      currentUrl: Navigation.getCurrentURL(),
    });

    Navigation.navigate(targetUrl);
  };

  const renderSectionLoader: (title: string) => ReactElement = (
    title: string,
  ): ReactElement => {
    return (
      <Card title={title}>
        <div className="flex h-32 items-center justify-center">
          <TableSkeleton rows={3} hasHeader={false} />
        </div>
      </Card>
    );
  };

  return (
    <div className="mb-10 space-y-5">
      {telemetryException.mergedIntoTelemetryExceptionId ? (
        <ExceptionMergedPanel
          exception={telemetryException}
          mergedInto={mergedInto}
          members={[]}
          onChanged={reload}
        />
      ) : (
        <ExceptionSplitNotice
          exception={telemetryException}
          splitFrom={splitFrom}
          splitInto={splitInto}
          onMerged={reload}
        />
      )}
      <ExceptionSummary
        exception={telemetryException}
        services={services}
        {...(dataPlan.showHeaderActions
          ? {
              actions: {
                buttons: (
                  <ExceptionTriageActions
                    isResolved={isResolved}
                    isArchived={isArchived}
                    pendingActionId={pendingActionId}
                    onAction={onTriageAction}
                  />
                ),
                more: (
                  <ExceptionMoreActions
                    isResolved={isResolved}
                    isArchived={isArchived}
                    lastSeenInRelease={telemetryException.lastSeenInRelease}
                    pendingActionId={pendingActionId}
                    onAction={onTriageAction}
                    onCreateMonitor={
                      canCreateMonitor ? navigateToCreateMonitor : undefined
                    }
                    onAddToDashboard={
                      canAddToDashboard
                        ? () => {
                            setShowAddToDashboardModal(true);
                          }
                        : undefined
                    }
                    onDeclareIncident={
                      canDeclareIncident ? navigateToDeclareIncident : undefined
                    }
                  />
                ),
              },
            }
          : {})}
        assignee={
          <ExceptionAssignee
            exception={telemetryException}
            isSaving={isAssigning}
            onAssign={onAssign}
          />
        }
        recordLine={
          // Its ID, who created it and who last modified it (#10461).
          props.section === ExceptionDetailSection.Overview ? (
            <RecordActivityLine
              modelType={TelemetryException}
              recordId={props.telemetryExceptionId}
            />
          ) : undefined
        }
      />

      {actionError && dataPlan.showHeaderActions && (
        <div
          className="flex items-start gap-3 rounded-lg bg-red-50 px-4 py-3 text-sm text-red-800 ring-1 ring-inset ring-red-600/10"
          role="alert"
          data-testid="exception-triage-error"
        >
          <Icon
            icon={IconProp.Alert}
            className="mt-0.5 h-4 w-4 flex-shrink-0"
          />
          <p className="min-w-0 flex-1">
            <span className="font-medium">
              {translator.translateText("Could not update this exception.")}
            </span>{" "}
            <ErrorInSentence message={actionError} />
          </p>
          <button
            type="button"
            className="text-xs font-medium text-red-700 hover:text-red-900"
            onClick={() => {
              setActionError(undefined);
            }}
          >
            {translator.translateText("Dismiss")}
          </button>
        </div>
      )}

      {props.section === ExceptionDetailSection.Overview && (
        <>
          {/*
           * What happened, why and how to fix it, first: OneUptime AI's
           * explanation, or the button that asks for one.
           */}
          <ExceptionAIExplanation
            telemetryExceptionId={props.telemetryExceptionId}
            aiExplanation={telemetryException.aiExplanation}
            aiExplanationGeneratedAt={
              telemetryException.aiExplanationGeneratedAt
            }
          />
          {/*
           * Where in the code it was raised: the crash point and the
           * frames that called it, the full trace one click away.
           */}
          <ExceptionCrashPoint
            stackTrace={telemetryException.stackTrace}
            {...(latestInstance?.parsedFrames
              ? { parsedFrames: latestInstance.parsedFrames }
              : {})}
            {...(resolvedFrames ? { resolvedFrames: resolvedFrames } : {})}
            isLoading={isOccurrenceLoading}
            stackTraceRoute={getExceptionRoute(
              PageMap.EXCEPTIONS_VIEW_STACK_TRACE,
            )}
          />
          <ExceptionOccurrenceTrend
            fingerprint={telemetryException.fingerprint}
            mergedFingerprints={mergedFingerprints}
            primaryEntityId={telemetryException.primaryEntityId}
          />
          {/*
           * The latest occurrence as wide as the page. What the exception
           * is, where it runs and when it was first and last seen are in
           * the header above every page of it.
           */}
          <ExceptionLatestOccurrence
            instance={latestInstance}
            isLoading={isOccurrenceLoading}
            columns={3}
            links={[
              {
                title: "All occurrences",
                to: getExceptionRoute(PageMap.EXCEPTIONS_VIEW_OCCURRENCES),
                icon: IconProp.List,
              },
              {
                title: "View context",
                to: getExceptionRoute(PageMap.EXCEPTIONS_VIEW_CONTEXT),
                icon: IconProp.Activity,
              },
            ]}
          />
          {/*
           * Other exception groups that look like this one, and whether
           * OneUptime AI thinks they are the same bug; shown only when
           * there are some.
           */}
          <ExceptionSimilar
            telemetryExceptionId={props.telemetryExceptionId}
            canMerge={canMergeIntoThis}
            onMerged={reload}
          />
          {/* The exceptions merged into this one, each with Unmerge. */}
          <ExceptionMergedPanel
            exception={telemetryException}
            members={mergedMembers}
            onChanged={reload}
          />
          {/* Who changed it and when: the newest few, the rest folded. */}
          <ExceptionActivity
            exception={telemetryException}
            telemetryExceptionId={props.telemetryExceptionId}
            refreshKey={`${reloadKey}-${activityKey}`}
          />
        </>
      )}

      {props.section === ExceptionDetailSection.StackTrace && (
        <>
          {!telemetryException.stackTrace ? (
            <EmptySection
              title="Stack Trace"
              description="No stack trace was recorded for this exception."
              icon={IconProp.Code}
              message="Future occurrences will show their stack trace here when the telemetry source sends one."
              testId="exception-stack-trace-empty"
            />
          ) : isOccurrenceLoading ? (
            renderSectionLoader("Stack Trace")
          ) : (
            <StackFrameViewer
              stackTrace={telemetryException.stackTrace}
              {...(latestInstance?.parsedFrames
                ? { parsedFrames: latestInstance.parsedFrames }
                : {})}
              {...(resolvedFrames ? { resolvedFrames: resolvedFrames } : {})}
              skippedSourceMapCount={skippedSourceMapCount}
              sourceMapsRoute={
                telemetryException.primaryEntityId &&
                ObjectID.isValidUUID(
                  telemetryException.primaryEntityId.toString(),
                )
                  ? RouteUtil.populateRouteParams(
                      RouteMap[PageMap.SERVICE_VIEW_SOURCE_MAPS] as Route,
                      {
                        modelId: new ObjectID(
                          telemetryException.primaryEntityId.toString(),
                        ),
                      },
                    )
                  : RouteUtil.populateRouteParams(
                      RouteMap[
                        PageMap.EXCEPTIONS_SETTINGS_SOURCE_MAPS
                      ] as Route,
                    )
              }
              release={
                latestInstance?.release ||
                telemetryException.lastSeenInRelease ||
                undefined
              }
            />
          )}
        </>
      )}

      {props.section === ExceptionDetailSection.Occurrences && (
        <>
          {telemetryException.fingerprint ? (
            <ExceptionOccurrences
              exception={telemetryException}
              fingerprint={telemetryException.fingerprint}
              mergedFingerprints={mergedFingerprints}
            />
          ) : (
            <EmptySection
              title="Occurrences"
              description="No fingerprint is available to group occurrences for this exception."
              icon={IconProp.List}
              message="Occurrences will appear after the telemetry source supplies a stable exception fingerprint."
              testId="exception-occurrences-empty"
            />
          )}
        </>
      )}

      {props.section === ExceptionDetailSection.Context && (
        <>
          {(latestInstance || isOccurrenceLoading) && (
            <ExceptionLatestOccurrence
              instance={latestInstance}
              isLoading={isOccurrenceLoading}
              description="The session replay and breadcrumbs below come from this occurrence."
              links={[
                {
                  title: "View logs",
                  to: getExceptionRoute(PageMap.EXCEPTIONS_VIEW_LOGS),
                  icon: IconProp.Logs,
                },
                {
                  title: "View stack trace",
                  to: getExceptionRoute(PageMap.EXCEPTIONS_VIEW_STACK_TRACE),
                  icon: IconProp.Code,
                },
              ]}
            />
          )}

          {(latestInstance || isOccurrenceLoading) && (
            <ExceptionOccurrenceAttributes
              instance={latestInstance}
              isLoading={isOccurrenceLoading}
            />
          )}

          {telemetryException.fingerprint && (
            <ReplayCard
              fingerprint={telemetryException.fingerprint}
              primaryEntityId={telemetryException.primaryEntityId}
              primaryEntityType={telemetryException.primaryEntityType}
              /*
               * The occurrence's own session and id let the card pin the
               * search to that recording and link into the moment of error.
               */
              {...(latestInstance?.sessionId
                ? { sessionId: latestInstance.sessionId.toString() }
                : {})}
              {...(latestInstance?.id
                ? { exceptionInstanceId: latestInstance.id.toString() }
                : {})}
              {...(errorTimeUnixMs !== undefined ? { errorTimeUnixMs } : {})}
            />
          )}

          {breadcrumbEvents.length > 0 && (
            <BreadcrumbTimeline
              events={breadcrumbEvents}
              {...(latestInstance?.time
                ? { exceptionTime: new Date(latestInstance.time) }
                : telemetryException.lastSeenAt
                  ? { exceptionTime: new Date(telemetryException.lastSeenAt) }
                  : {})}
            />
          )}

          {!latestInstance && !isOccurrenceLoading && (
            <EmptySection
              title="No Recent Occurrence Context"
              description="No recent trace or breadcrumb data is available for this exception."
              icon={IconProp.Activity}
              message="A session replay can still appear above when a matching recording is available. New context will appear when another occurrence includes a trace or an application session."
              testId="exception-context-empty"
            />
          )}
        </>
      )}

      {props.section === ExceptionDetailSection.Logs && (
        <ExceptionLogs
          instance={latestInstance}
          isLoading={isOccurrenceLoading}
          primaryEntityType={telemetryException.primaryEntityType}
        />
      )}

      {props.section === ExceptionDetailSection.AIAssistance && (
        <ExceptionAIAssistance
          telemetryExceptionId={props.telemetryExceptionId}
          isResolved={isResolved}
          isArchived={isArchived}
          errorClass={telemetryException.errorClass}
        />
      )}

      {props.section === ExceptionDetailSection.Settings && (
        <ExceptionSettings
          exception={telemetryException}
          telemetryExceptionId={props.telemetryExceptionId}
          pendingActionId={pendingActionId}
          actionError={actionError}
          onDismissActionError={() => {
            setActionError(undefined);
          }}
          onAction={onTriageAction}
        />
      )}

      {/*
       * Who resolved, archived, assigned or merged it, and when: the
       * exception's audit log entries, under the summary every page of the
       * exception shows. A merge and an unmerge are entered on the exception
       * merged (TelemetryExceptionMerge.recordInAuditLog).
       */}
      {props.section === ExceptionDetailSection.AuditLogs && (
        <AuditLogsTable
          title="Exception Audit Logs"
          description="Every change made to this exception: who resolved, archived, assigned or merged it, when, and what changed."
          rootResourceId={props.telemetryExceptionId}
        />
      )}

      {showAddToDashboardModal ? (
        <AddTelemetryToDashboardModal
          buildComponent={() => {
            const exceptionType: string =
              telemetryException.exceptionType?.trim() || "Exceptions";
            return buildExceptionChartWidget({
              title: primaryServiceName
                ? `${exceptionType} · ${primaryServiceName}`
                : exceptionType,
              ...(primaryServiceName
                ? {
                    attributeFilters: {
                      "resource.service.name": primaryServiceName,
                    },
                  }
                : {}),
            });
          }}
          defaultNewDashboardName="Exceptions Dashboard"
          onClose={() => {
            setShowAddToDashboardModal(false);
          }}
        />
      ) : null}
    </div>
  );
};

export default ExceptionExplorer;
