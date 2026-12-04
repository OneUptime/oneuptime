import Incident from "../../../Models/DatabaseModels/Incident";
import OnCallPageTiming from "../OnCall/OnCallPageTiming";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import IncomingMonitorRequest from "../../../Types/Monitor/IncomingMonitor/IncomingMonitorRequest";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import ObjectID from "../../../Types/ObjectID";
import ProbeMonitorResponse from "../../../Types/Probe/ProbeMonitorResponse";
import { TelemetryQuery } from "../../../Types/Telemetry/TelemetryQuery";
import { DisableAutomaticIncidentCreation } from "../../EnvironmentConfig";
import IncidentService from "../../Services/IncidentService";
import IncidentStateService from "../../Services/IncidentStateService";
import QueryHelper from "../../Types/Database/QueryHelper";
import IncidentSeverityService from "../../Services/IncidentSeverityService";
import LabelService from "../../Services/LabelService";
import OnCallDutyPolicyService from "../../Services/OnCallDutyPolicyService";
import DatabaseService from "../../Services/DatabaseService";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ProjectScopedReferenceValidator from "../Database/ProjectScopedReferenceValidator";
import { toStorableJson } from "../Database/PostgresStorableValue";
import IncidentStateTimelineService from "../../Services/IncidentStateTimelineService";
import NetworkDeviceOwnerUserService, {
  NetworkDeviceOwners,
} from "../../Services/NetworkDeviceOwnerUserService";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import DataToProcess from "./DataToProcess";
import MonitorTemplateUtil from "./MonitorTemplateUtil";
import ExceptionMonitorTemplateExceptions from "./ExceptionMonitorTemplateExceptions";
import MonitorRecordEvidence from "./MonitorRecordEvidence";
import MonitorStoredCheck from "./MonitorStoredCheck";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorEvaluationDetailsCapture, {
  GetEvaluationDetails,
} from "./MonitorEvaluationDetailsCapture";
import MonitorRecordText, {
  MonitorRecordTextResult,
} from "./MonitorRecordText";
import MonitorDependencySuppression, {
  DependencySuppressionResult,
} from "./MonitorDependencySuppression";
import MonitorDependencyRule from "../../../Utils/Monitor/MonitorDependencyRule";
import { JSONObject } from "../../../Types/JSON";
import OneUptimeDate from "../../../Types/Date";
import EvaluationEventText from "./EvaluationEventText";
import EvaluationEventSeries from "./EvaluationEventSeries";
import { translatableSentence } from "../../../Types/Monitor/EvaluationSentence";
import SeriesLabelDisplay from "../../../Types/Monitor/SeriesContext/SeriesLabelDisplay";
import MonitorEvaluationSummary from "../../../Types/Monitor/MonitorEvaluationSummary";
import MonitorSummarySnapshot from "../../../Types/Monitor/MonitorSummarySnapshot";
import MonitorSummarySnapshotUtil from "../../../Utils/Monitor/MonitorSummarySnapshotUtil";
import {
  CriteriaIncident,
  IncidentMemberRoleAssignment,
} from "../../../Types/Monitor/CriteriaIncident";
import { PerSeriesCriteriaMatch } from "../../../Types/Probe/ProbeApiIngestResponse";
import MonitorResourceContextUtil, {
  MonitorRecordResources,
} from "./MonitorResourceContext";
import PerSeriesResolutionRootCause from "./PerSeriesResolutionRootCause";
import OpenStackAlertContext, {
  OpenStackSeriesDescription,
} from "../OpenStack/OpenStackAlertContext";
import OpenStackProjectNotices, {
  OpenStackIncidentNotices,
} from "../OpenStack/OpenStackProjectNotices";
import OpenStackScopedRules, {
  OpenStackScopedRulesMatch,
} from "../OpenStack/OpenStackScopedRules";
import SeriesResourceLinker from "./SeriesResourceLinker";
import SeriesResourceLabels from "./SeriesResourceLabels";
import MonitorCreateAdditionsUtil from "./MonitorCreateAdditions";
import HandedOverOwners from "../RecordCreatedFollowUp/HandedOverOwners";
import CreateBy from "../../Types/Database/CreateBy";
import MonitorOpenRecords from "./MonitorOpenRecords";
import MonitorSeriesRollup, {
  MAX_SERIES_RECORDS_PER_EVALUATION,
} from "./MonitorSeriesRollup";
import { EventLoopBudget } from "../EventLoop";

export default class MonitorIncident {
  @CaptureSpan()
  public static async checkOpenIncidentsAndCloseIfResolved(input: {
    monitorId: ObjectID;
    /*
     * The monitor's project: its incident states say which of the monitor's
     * incidents are still open (Common/Utils/ResolvedState).
     */
    projectId: ObjectID;
    autoResolveCriteriaInstanceIdIncidentIdsDictionary: Dictionary<
      Array<string>
    >;
    rootCause: string;
    criteriaInstance: MonitorCriteriaInstance | null;
    dataToProcess: DataToProcess;
    evaluationSummary?: MonitorEvaluationSummary | undefined;
    /**
     * When set, the fingerprint set of series still breaching on this
     * tick. Any open per-series incident whose fingerprint is NOT in
     * this set is auto-resolved — that's how a series returning to
     * normal closes its incident independently of other series on the
     * same monitor. Undefined means "legacy mode" and per-series
     * incidents are treated like any other for dedupe/resolve.
     */
    breachingSeriesFingerprints?: Set<string> | undefined;
    /**
     * The breaching fingerprints of EACH criteria evaluated on this
     * tick, keyed by criteria id — a criteria that ran and matched
     * nothing maps to an empty set.
     *
     * Without this, "is this series still breaching?" was answered from
     * the winning criteria's set alone, so a host held critical by
     * criteria A silently auto-resolved another host's still-valid
     * incident from criteria B. A criteria absent from this dictionary
     * was not evaluated at all, and its open incidents are left alone.
     */
    breachingSeriesFingerprintsByCriteriaId?:
      | Dictionary<Set<string>>
      | undefined;
    /**
     * Event-driven (incoming-request / webhook) mode. When true, an open
     * incident carrying a seriesFingerprint is never auto-resolved here —
     * webhooks resolve per-key only via resolveSeriesIncidentsByFingerprint,
     * never by absence. Must be passed on BOTH the criteria-met and the
     * no-criteria-met code paths for grouped incoming-request monitors.
     */
    disableSeriesAbsenceResolution?: boolean | undefined;
    /**
     * Every criteria on the monitor, keyed by id. Used to name the
     * criteria a recovered series no longer satisfies when its incident
     * is resolved per series; without it the resolution text falls back
     * to "the criteria that raised it".
     */
    criteriaInstancesById?: Dictionary<MonitorCriteriaInstance> | undefined;
    /*
     * Whether the monitor keeps response content on its records
     * (Monitor.keepResponseContent): the state timeline's copy of a check
     * that resolves one keeps no body and no headers when it does not.
     * Kept when absent.
     */
    keepResponseContent?: boolean | undefined;
    // The step the check ran: the state timeline's copy names its destination.
    monitorStep?: MonitorStep | undefined;
    /*
     * Called before each write: throws, and so stops the evaluation, once
     * its monitor's lock is lost (MonitorEvaluationLock, #10108).
     */
    keepEvaluationLock?: (() => Promise<void>) | undefined;
  }): Promise<Array<Incident>> {
    /*
     * check active incidents and if there are open incidents, do not create
     * another incident. Open: in a state above the project's resolved state
     * - an incident in a state placed after Resolved is over, and a new one
     * is declared.
     */
    const openIncidents: Array<Incident> = await IncidentService.findBy({
      query: {
        monitors: [input.monitorId],
        currentIncidentStateId: QueryHelper.any(
          await IncidentStateService.getUnresolvedIncidentStateIds(
            input.projectId,
          ),
        ),
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      select: {
        _id: true,
        title: true,
        createdAt: true,
        createdCriteriaId: true,
        createdIncidentTemplateId: true,
        projectId: true,
        incidentNumber: true,
        incidentNumberWithPrefix: true,
        currentIncidentStateId: true,
        seriesFingerprint: true,
        seriesLabels: true,
        rolledUpSeriesFingerprints: true,
      },
      props: {
        isRoot: true,
      },
    });

    // check if should close the incident.

    const resolvedIncidentIds: Set<string> = new Set<string>();

    for (const openIncident of openIncidents) {
      const shouldClose: boolean = this.shouldCloseIncident({
        openIncident,
        autoResolveCriteriaInstanceIdIncidentIdsDictionary:
          input.autoResolveCriteriaInstanceIdIncidentIdsDictionary,
        criteriaInstance: input.criteriaInstance,
        breachingSeriesFingerprints: input.breachingSeriesFingerprints,
        breachingSeriesFingerprintsByCriteriaId:
          input.breachingSeriesFingerprintsByCriteriaId,
        disableSeriesAbsenceResolution: input.disableSeriesAbsenceResolution,
      });

      if (shouldClose) {
        resolvedIncidentIds.add(openIncident.id!.toString());

        /*
         * A series resolved per series closes on a tick where other series
         * may still breach, and input.rootCause describes those. Record why
         * THIS series resolved instead. Whole-monitor resolves keep the
         * caller's root cause.
         */
        const isPerSeriesResolution: boolean =
          input.breachingSeriesFingerprints !== undefined &&
          Boolean(openIncident.seriesFingerprint);

        // One that stood for many series says so (MonitorSeriesRollup).
        const rolledUpSeriesCount: number =
          MonitorSeriesRollup.getRolledUpFingerprints(openIncident).length;

        const rootCause: string = isPerSeriesResolution
          ? PerSeriesResolutionRootCause.build({
              seriesLabels: openIncident.seriesLabels,
              createdCriteriaId:
                openIncident.createdCriteriaId?.toString() || undefined,
              criteriaInstancesById: input.criteriaInstancesById,
              seriesFingerprint: openIncident.seriesFingerprint || undefined,
              rolledUpSeriesCount:
                rolledUpSeriesCount > 0 ? rolledUpSeriesCount : undefined,
            })
          : input.rootCause;

        // then resolve incident.
        await input.keepEvaluationLock?.();

        await this.resolveOpenIncident({
          openIncident: openIncident,
          rootCause: rootCause,
          dataToProcess: input.dataToProcess,
          keepResponseContent: input.keepResponseContent,
          monitorStep: input.monitorStep,
        });

        input.evaluationSummary?.events.push({
          type: "incident-resolved",
          ...EvaluationEventSeries.of(openIncident.seriesFingerprint),
          ...EvaluationEventText.from({
            title: translatableSentence("Incident resolved: {{title}}", {
              title: String(openIncident.title || openIncident.id?.toString()),
            }),
            message: translatableSentence(
              "Incident auto-resolved because autoresolve is enabled for this criteria.",
            ),
          }),
          relatedIncidentId: openIncident.id?.toString(),
          relatedIncidentNumber: openIncident.incidentNumber,
          relatedIncidentNumberWithPrefix:
            openIncident.incidentNumberWithPrefix,
          relatedCriteriaId: input.criteriaInstance?.data?.id,
          at: OneUptimeDate.getCurrentDate(),
        });
      }
    }

    /*
     * Return the incidents still open AFTER this pass. The create path
     * dedupes against this list, and an incident this pass just resolved
     * must not count as "already active" — that combination resolved a
     * stale whole-monitor incident and then refused to create the
     * per-series incidents meant to replace it.
     */
    if (resolvedIncidentIds.size === 0) {
      return openIncidents;
    }

    return openIncidents.filter((openIncident: Incident) => {
      return !resolvedIncidentIds.has(openIncident.id!.toString());
    });
  }

  /**
   * Event-driven (incoming-request / webhook) resolution: resolve the
   * open incidents for the given payload-derived fingerprints — and only
   * those — when the criteria that created them has auto-resolve enabled.
   *
   * Unlike the metric snapshot model, this never resolves an incident by
   * absence: a webhook describes only the keys in its payload, so a
   * missing key is not a recovery signal. The caller passes exactly the
   * fingerprints the payload explicitly classified as resolved (see
   * IncomingRequestIncidentGrouping.collectRecoveries).
   *
   * `wholeMonitor`, when given, resolves in the same pass the open
   * incidents with no fingerprint of those grouped criteria: the incident a
   * grouped criteria opens for the whole monitor, for a request that names
   * no value (IncomingRequestIncidentGrouping.decideForMatchedCriteria),
   * once a request it matches reports its items without a value recovered.
   *
   * `fingerprintsByCriteriaId`, when given, holds each criteria to its own
   * recoveries: an incident resolves only when the criteria that opened it
   * reads its value recovered (an Incoming Request monitor's recoveries,
   * #10585).
   */
  @CaptureSpan()
  public static async resolveSeriesIncidentsByFingerprint(input: {
    monitor: Monitor;
    fingerprints: Array<string>;
    /*
     * The values each criteria reads recovered, by its id. Without it, a
     * value in `fingerprints` resolves an incident of any criteria - a Logs
     * monitor's groups, which a log resolves.
     */
    fingerprintsByCriteriaId?: Dictionary<Array<string>> | undefined;
    rootCause: string;
    // What the evaluation summary says of each incident resolved here.
    resolvedMessage?: string | undefined;
    wholeMonitor?:
      | {
          criteriaIds: Array<string>;
          rootCause: string;
        }
      | undefined;
    dataToProcess: DataToProcess;
    autoResolveCriteriaInstanceIdIncidentIdsDictionary: Dictionary<
      Array<string>
    >;
    evaluationSummary?: MonitorEvaluationSummary | undefined;
    /*
     * The monitor log names each open incident a recovery was reported for
     * but left open, because its criteria's incident has Auto Resolve
     * Incident off (an Incoming Request monitor's recoveries, #10550). The
     * grouping settings ask for the resolve and the switch withholds it:
     * without this, the log said only that the request opened nothing new.
     */
    noteLeftOpen?: boolean | undefined;
  }): Promise<void> {
    const fingerprintSet: Set<string> = new Set<string>(
      input.fingerprints || [],
    );
    const wholeMonitorCriteriaIds: Set<string> = new Set<string>(
      input.wholeMonitor?.criteriaIds || [],
    );

    if (fingerprintSet.size === 0 && wholeMonitorCriteriaIds.size === 0) {
      return;
    }

    const openIncidents: Array<Incident> = await IncidentService.findBy({
      query: {
        monitors: [input.monitor.id!],
        currentIncidentStateId: QueryHelper.any(
          await IncidentStateService.getUnresolvedIncidentStateIds(
            input.monitor.projectId!,
          ),
        ),
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      select: {
        _id: true,
        title: true,
        createdAt: true,
        createdCriteriaId: true,
        createdIncidentTemplateId: true,
        projectId: true,
        incidentNumber: true,
        incidentNumberWithPrefix: true,
        seriesFingerprint: true,
        rolledUpSeriesFingerprints: true,
      },
      props: {
        isRoot: true,
      },
    });

    for (const openIncident of openIncidents) {
      const fingerprint: string | undefined =
        openIncident.seriesFingerprint || undefined;

      // Whether the criteria that opened this incident reads a value recovered.
      const isRecovered: (value: string) => boolean = (
        value: string,
      ): boolean => {
        return input.fingerprintsByCriteriaId
          ? (
              input.fingerprintsByCriteriaId[
                openIncident.createdCriteriaId?.toString() || ""
              ] || []
            ).includes(value)
          : fingerprintSet.has(value);
      };

      /*
       * An incident that stands for many series (MonitorSeriesRollup)
       * resolves once each of them has been reported recovered. Until then
       * it stands for those not reported yet: the series left. Its own
       * fingerprint is no series', and is never reported.
       */
      const rolledUpFingerprints: Array<string> =
        MonitorSeriesRollup.getRolledUpFingerprints(openIncident);
      const seriesLeft: Array<string> | null =
        MonitorSeriesRollup.seriesLeftAfterRecoveries({
          rolledUpFingerprints: rolledUpFingerprints,
          isRecovered: isRecovered,
        });

      const isRecoveredValue: boolean =
        rolledUpFingerprints.length > 0
          ? seriesLeft !== null
          : Boolean(fingerprint && isRecovered(fingerprint));
      const isRecoveredWholeMonitor: boolean =
        !fingerprint &&
        wholeMonitorCriteriaIds.has(
          openIncident.createdCriteriaId?.toString() || "",
        );

      if (!isRecoveredValue && !isRecoveredWholeMonitor) {
        continue;
      }

      // Only auto-resolve when the creating criteria opted into it.
      if (
        !this.isAutoResolveConfiguredForIncident({
          openIncident: openIncident,
          autoResolveCriteriaInstanceIdIncidentIdsDictionary:
            input.autoResolveCriteriaInstanceIdIncidentIdsDictionary,
        })
      ) {
        if (input.noteLeftOpen) {
          input.evaluationSummary?.events.push({
            type: "incident-skipped",
            ...EvaluationEventSeries.of(fingerprint),
            ...EvaluationEventText.from({
              title: translatableSentence("Incident left open: {{title}}", {
                title: String(
                  openIncident.title || openIncident.id?.toString(),
                ),
              }),
              message: translatableSentence(
                "A request reported this incident recovered, but Auto Resolve Incident is off in its criteria, so the incident stays open. Turn on Auto Resolve Incident, under More fields in the criteria's incident, to resolve it on recovery.",
              ),
            }),
            relatedCriteriaId:
              openIncident.createdCriteriaId?.toString() || undefined,
            relatedIncidentId: openIncident.id?.toString(),
            relatedIncidentNumber: openIncident.incidentNumber,
            relatedIncidentNumberWithPrefix:
              openIncident.incidentNumberWithPrefix,
            relatedIncidentCreatedAt: openIncident.createdAt,
            at: OneUptimeDate.getCurrentDate(),
          });
        }

        continue;
      }

      if (seriesLeft && seriesLeft.length > 0) {
        // OneUptime's own record of what it stands for: nobody is told.
        await IncidentService.updateOneById({
          id: openIncident.id!,
          data: {
            rolledUpSeriesFingerprints: seriesLeft,
          },
          props: {
            isRoot: true,
            ignoreHooks: true,
          },
        });

        continue;
      }

      await this.resolveOpenIncident({
        openIncident: openIncident,
        rootCause:
          isRecoveredValue || !input.wholeMonitor
            ? input.rootCause
            : input.wholeMonitor.rootCause,
        dataToProcess: input.dataToProcess,
        keepResponseContent: MonitorRecordEvidence.keepsResponseContent(
          input.monitor,
        ),
        monitorStep: MonitorRecordEvidence.findCheckStep({
          monitor: input.monitor,
          check: input.dataToProcess,
        }),
      });

      input.evaluationSummary?.events.push({
        type: "incident-resolved",
        ...EvaluationEventSeries.of(fingerprint),
        ...EvaluationEventText.from({
          title: translatableSentence("Incident resolved: {{title}}", {
            title: String(openIncident.title || openIncident.id?.toString()),
          }),
          /*
           * A caller's own message is one of its fixed sentences
           * (LogGroupCriteriaFanOut): a template without values.
           */
          message:
            isRecoveredValue || !input.wholeMonitor
              ? input.resolvedMessage
                ? translatableSentence(input.resolvedMessage)
                : translatableSentence(
                    "Incident auto-resolved because the incoming payload reported this key as resolved.",
                  )
              : translatableSentence(
                  "Incident auto-resolved because a request with no value to group by reported recovered.",
                ),
        }),
        relatedIncidentId: openIncident.id?.toString(),
        relatedIncidentNumber: openIncident.incidentNumber,
        relatedIncidentNumberWithPrefix: openIncident.incidentNumberWithPrefix,
        at: OneUptimeDate.getCurrentDate(),
      });
    }
  }

  @CaptureSpan()
  public static async criteriaMetCreateIncidentsAndUpdateMonitorStatus(input: {
    criteriaInstance: MonitorCriteriaInstance;
    monitor: Monitor;
    dataToProcess: DataToProcess;
    rootCause: string;
    autoResolveCriteriaInstanceIdIncidentIdsDictionary: Dictionary<
      Array<string>
    >;
    evaluationSummary?: MonitorEvaluationSummary | undefined;
    /**
     * The Monitor Summary as it stood at this evaluation, captured by
     * MonitorSummaryCapture before this call. Stored on every incident
     * created below so the incident page can render the same card the
     * monitor page shows, long after the monitor log has aged out.
     */
    monitorSummary?: MonitorSummarySnapshot | null | undefined;
    /*
     * The same, built the first time an incident is really created, once for
     * every record of the evaluation (MonitorResource): used when no
     * monitorSummary is passed.
     */
    getMonitorSummary?:
      | (() => Promise<MonitorSummarySnapshot | null>)
      | undefined;
    /**
     * The evaluation details of the criteria this call acts on, built
     * the first time an incident is really created
     * (MonitorEvaluationDetailsCapture). Stored on every incident the
     * details describe: not on one series of a grouped metric criteria.
     */
    getEvaluationDetails?: GetEvaluationDetails | undefined;
    /*
     * What the records of this evaluation are about beyond their series -
     * the resources the monitor's config names and those it was linked to
     * by hand - read once for every incident and alert the evaluation opens
     * (MonitorResource hands the same to both creators, issue #8118). Read
     * here, once for this call, when not given.
     */
    recordResources?: MonitorRecordResources | undefined;
    props: {
      telemetryQuery?: TelemetryQuery | undefined;
    };
    /**
     * When set, create one incident per series instead of one per
     * monitor. Each entry gets its own rootCause, seriesFingerprint,
     * and seriesLabels so the incident title + description can
     * reference `{{host.name}}` etc. via the template engine.
     */
    matchesPerSeries?: Array<PerSeriesCriteriaMatch> | undefined;
    /**
     * The still-open incidents, when the caller has already run the
     * resolve pass itself.
     *
     * A single evaluation can fan out across several matching criteria
     * (host A critical while host B is only warning). The resolve pass
     * has to run exactly once, with every criteria's breaching set in
     * hand — running it once per criteria would let each criteria
     * absence-resolve the others' incidents. So MonitorResource runs it
     * up front and hands the survivors here.
     */
    openIncidents?: Array<Incident> | undefined;
    /**
     * Per-criteria breaching fingerprints, forwarded to the resolve pass
     * when this method runs it itself. See
     * checkOpenIncidentsAndCloseIfResolved.
     */
    breachingSeriesFingerprintsByCriteriaId?:
      | Dictionary<Set<string>>
      | undefined;
    /**
     * Series fingerprints whose underlying resource (host, docker host,
     * kubernetes cluster, or service) is inside an ongoing scheduled
     * maintenance window. The monitor itself keeps evaluating — it is
     * not attached to the maintenance — but incidents for these series
     * are suppressed at creation time. See MonitorMaintenanceSuppression.
     */
    suppressedSeriesFingerprints?: Set<string> | undefined;
    /**
     * Alert-dependency suppression: when set and isSuppressed, a parent
     * monitor this monitor depends on is currently in a suppressing
     * status, so ALL incident creation for this evaluation is skipped.
     * Only creation — already-open incidents still follow the normal
     * resolve path above. See MonitorDependencySuppression.
     */
    dependencySuppression?: DependencySuppressionResult | undefined;
    /**
     * Event-driven monitors (incoming-request / webhook fan-out) must not
     * use the metric snapshot model where a series absent from this tick's
     * breaching set is auto-resolved — a single webhook only describes the
     * keys in that payload, not the full firing set, so absence is not
     * recovery. When true, the per-series absence-resolve pass is skipped;
     * those incidents are resolved explicitly elsewhere (see
     * IncomingRequestIncidentGrouping + resolveSeriesIncidentsByFingerprint).
     * Per-key create + dedupe still happen via matchesPerSeries.
     */
    disableSeriesAbsenceResolution?: boolean | undefined;
    /*
     * Called before each write: throws, and so stops the evaluation, once
     * its monitor's lock is lost (MonitorEvaluationLock, #10108).
     */
    keepEvaluationLock?: (() => Promise<void>) | undefined;
  }): Promise<void> {
    const incidentLogAttributes: LogAttributes = {
      projectId: input.monitor.projectId?.toString(),
    };

    // check open incidents
    logger.debug(
      `${input.monitor.id?.toString()} - Check open incidents.`,
      incidentLogAttributes,
    );

    /*
     * Per-series mode: close any open incident for a series that's no
     * longer breaching *before* we look at the remaining open set, so
     * dedupe decisions below match the post-resolve state.
     */
    const breachingSeriesFingerprints: Set<string> | undefined =
      input.matchesPerSeries && !input.disableSeriesAbsenceResolution
        ? new Set<string>(
            input.matchesPerSeries.map((m: PerSeriesCriteriaMatch) => {
              return m.fingerprint;
            }),
          )
        : undefined;

    // check active incidents and if there are open incidents, do not cretae anothr incident.
    const openIncidents: Array<Incident> =
      input.openIncidents !== undefined
        ? input.openIncidents
        : await this.checkOpenIncidentsAndCloseIfResolved({
            monitorId: input.monitor.id!,
            projectId: input.monitor.projectId!,
            autoResolveCriteriaInstanceIdIncidentIdsDictionary:
              input.autoResolveCriteriaInstanceIdIncidentIdsDictionary,
            rootCause: input.rootCause,
            criteriaInstance: input.criteriaInstance,
            dataToProcess: input.dataToProcess,
            evaluationSummary: input.evaluationSummary,
            keepResponseContent: MonitorRecordEvidence.keepsResponseContent(
              input.monitor,
            ),
            monitorStep: MonitorRecordEvidence.findCheckStep({
              monitor: input.monitor,
              check: input.dataToProcess,
            }),
            breachingSeriesFingerprints,
            breachingSeriesFingerprintsByCriteriaId:
              input.breachingSeriesFingerprintsByCriteriaId,
            disableSeriesAbsenceResolution:
              input.disableSeriesAbsenceResolution,
            keepEvaluationLock: input.keepEvaluationLock,
          });

    if (!input.criteriaInstance.data?.createIncidents) {
      return;
    }

    /*
     * Checked once, up front. It used to be tested deep inside the
     * template x series loops with a `return`, which on a grouped
     * monitor abandoned every series after the first.
     */
    if (DisableAutomaticIncidentCreation) {
      input.evaluationSummary?.events.push({
        type: "incident-skipped",
        ...EvaluationEventText.from({
          title: translatableSentence("Incident creation skipped"),
          message: translatableSentence(
            "Automatic incident creation is disabled by environment configuration.",
          ),
        }),
        relatedCriteriaId: input.criteriaInstance.data?.id,
        at: OneUptimeDate.getCurrentDate(),
      });

      return;
    }

    /*
     * Alert-dependency suppression: a parent monitor is in a suppressing
     * status (offline by default), so skip creating any incident for this
     * evaluation. Placed after the open-incident resolve pass above on
     * purpose — an incident raised before the parent went down must still
     * resolve normally; only new creation is silenced.
     */
    if (
      MonitorDependencyRule.isWholeMonitorSuppressed(
        input.dependencySuppression,
      )
    ) {
      const suppressionReason: string =
        MonitorDependencySuppression.buildSuppressionReason(
          input.dependencySuppression!.suppressingParents,
        );

      logger.debug(
        `${input.monitor.id?.toString()} - Skipping incident creation: ${suppressionReason}.`,
        incidentLogAttributes,
      );

      input.evaluationSummary?.events.push({
        type: "incident-skipped",
        ...EvaluationEventText.from({
          title: translatableSentence(
            "Incident suppressed by monitor dependency",
          ),
          message: translatableSentence(
            "Skipped creating incidents because {{reason}}. This monitor's status still updates normally; open incidents still auto-resolve.",
            {
              reason:
                MonitorDependencySuppression.buildSuppressionReasonSentence(
                  input.dependencySuppression!.suppressingParents,
                ),
            },
          ),
        }),
        relatedCriteriaId: input.criteriaInstance.data?.id,
        at: OneUptimeDate.getCurrentDate(),
      });

      return;
    }

    /*
     * The resources this monitor's own config names — its host, cluster,
     * fleet, telemetry services, or the resource its metric filters scope
     * it to — and what someone linked the monitor to by hand (Monitor >
     * Overview > Linked Resources), so every incident created below is
     * attached to them. Series labels cannot supply this: they only exist
     * for grouped criteria, and most monitors (every shipped Host/Docker/
     * Podman template, all Logs/Traces/Exceptions monitors) are ungrouped.
     * Each is read only once an incident is really being created - a
     * monitor that stays down keeps evaluating with its incident already
     * open - and once for every incident and alert of the evaluation
     * (MonitorRecordResources).
     */
    const recordResources: MonitorRecordResources =
      input.recordResources ||
      MonitorResourceContextUtil.forEvaluation({ monitor: input.monitor });

    /*
     * Series-less path: one incident per criteriaIncident template as
     * before. Series-aware path: one incident per (series × template).
     */
    /*
     * `undefined` matchesPerSeries → legacy single-incident path. A
     * defined (even empty) array → per-series mode: iterate exactly the
     * matches. An empty array therefore creates nothing — used by a grouped
     * incoming-request criteria on a request whose values all recovered, or
     * that the background check re-read (IncomingRequestIncidentGrouping).
     * One with nothing to group by acts for the whole monitor instead.
     */
    const seriesToProcess: Array<PerSeriesCriteriaMatch | undefined> =
      input.matchesPerSeries !== undefined
        ? input.matchesPerSeries
        : [undefined];

    /*
     * Owners of the network device this monitor watches (if any), resolved
     * lazily on first incident creation and reused for the rest of the
     * evaluation — the device is configured per monitor step, so it is
     * constant across the criteria/series loops below. Merged into every
     * created incident's owners alongside the criteria-configured ones.
     */
    let networkDeviceOwners: NetworkDeviceOwners | null = null;

    /*
     * This criteria's open incidents by their series (undefined: the whole
     * monitor's), in the order they were read: a series is looked up, not
     * searched for in every open incident (#10108).
     */
    const criteriaId: string | undefined =
      input.criteriaInstance.data?.id?.toString() || undefined;
    const openIncidentsBySeries: Map<
      string | undefined,
      Array<Incident>
    > = new Map<string | undefined, Array<Incident>>();

    for (const incident of openIncidents) {
      if ((incident.createdCriteriaId || undefined) !== criteriaId) {
        continue;
      }

      const seriesKey: string | undefined =
        incident.seriesFingerprint || undefined;
      const ofSeries: Array<Incident> =
        openIncidentsBySeries.get(seriesKey) || [];

      ofSeries.push(incident);
      openIncidentsBySeries.set(seriesKey, ofSeries);
    }

    /*
     * And each series an open incident of this criteria stands for, beside
     * the others past the incidents an evaluation opens at once
     * (MonitorSeriesRollup): open for its template as if the series had its
     * own, which comes first.
     */
    for (const incident of openIncidents) {
      if ((incident.createdCriteriaId || undefined) !== criteriaId) {
        continue;
      }

      for (const fingerprint of MonitorSeriesRollup.getRolledUpFingerprints(
        incident,
      )) {
        const ofSeries: Array<Incident> =
          openIncidentsBySeries.get(fingerprint) || [];

        ofSeries.push(incident);
        openIncidentsBySeries.set(fingerprint, ofSeries);
      }
    }

    /*
     * The resources of every series this pass will open an incident for,
     * read together before it: one read per resource kind, where each
     * series used to read its own (#10315), and once for the incidents and
     * the alerts of the evaluation (MonitorRecordResources). A series the
     * pass skips after all costs nothing more, and one it opens that this
     * did not foresee reads its own, as before.
     */
    if ((input.criteriaInstance.data?.incidents || []).length > 0) {
      await recordResources.seriesResources.resolve(
        await this.getLabelsOfSeriesToOpen({
          seriesToProcess: seriesToProcess,
          templates: input.criteriaInstance.data?.incidents || [],
          openIncidentsBySeries: openIncidentsBySeries,
          suppressedSeriesFingerprints: input.suppressedSeriesFingerprints,
          dependencySuppression: input.dependencySuppression,
        }),
      );
    }

    for (const criteriaIncident of input.criteriaInstance.data?.incidents ||
      []) {
      /*
       * At most MAX_SERIES_RECORDS_PER_EVALUATION series open an incident of
       * this template here; those past them are held back, and one more
       * incident, opened after the others, stands for them all
       * (MonitorSeriesRollup, #12327).
       */
      const rollup: MonitorSeriesRollup = new MonitorSeriesRollup();

      for (const seriesMatch of rollup.over(seriesToProcess)) {
        // Outside the catch below: a lost lock stops every series.
        await input.keepEvaluationLock?.();

        try {
          // The series held back, when this is the incident that stands for them.
          const rolledUpSeries: ReadonlyArray<PerSeriesCriteriaMatch> | null =
            rollup.summaryOf(seriesMatch);
          const seriesFingerprint: string | undefined =
            seriesMatch?.fingerprint;
          const seriesLabels: JSONObject | undefined = seriesMatch?.labels;
          // Which device it is, for the words only (#9925): never its identity.
          const seriesContext: JSONObject | undefined = seriesMatch?.context;
          const seriesRootCause: string = rolledUpSeries
            ? MonitorSeriesRollup.buildRootCause({
                rolledUpSeries: rolledUpSeries,
                rootCause: input.rootCause,
              })
            : seriesMatch?.rootCause || input.rootCause;

          /*
           * Per-series scheduled-maintenance suppression: this series'
           * resource is inside an ongoing maintenance window, so skip
           * creating an incident for it. Other series on the same monitor
           * whose resources are not under maintenance still get incidents.
           * Note: we only suppress *new* creation — any incident already
           * open for this series is left to the normal resolve path
           * (checkOpenIncidentsAndCloseIfResolved still sees the full
           * breaching set), so a real incident raised before maintenance
           * is not silently closed. The incident for the series held back is
           * past this: each of them was looked at already.
           */
          if (
            !rolledUpSeries &&
            seriesFingerprint &&
            input.suppressedSeriesFingerprints?.has(seriesFingerprint)
          ) {
            logger.debug(
              `${input.monitor.id?.toString()} - Skipping incident for series ${seriesFingerprint}: its resource is under an active scheduled maintenance window.`,
              incidentLogAttributes,
            );

            input.evaluationSummary?.events.push({
              type: "incident-skipped",
              ...EvaluationEventSeries.of(seriesFingerprint),
              ...EvaluationEventText.from({
                title: translatableSentence(
                  "Incident suppressed by scheduled maintenance",
                ),
                message: translatableSentence(
                  "Skipped creating an incident because the resource for this series is under an active scheduled maintenance window.",
                ),
              }),
              relatedCriteriaId: input.criteriaInstance.data?.id,
              at: OneUptimeDate.getCurrentDate(),
            });
            continue;
          }

          /*
           * The same, for a parent that speaks for only some of this
           * monitor's series.
           */
          if (
            !rolledUpSeries &&
            MonitorDependencyRule.isSeriesSuppressed({
              suppression: input.dependencySuppression,
              labels: seriesLabels,
            })
          ) {
            input.evaluationSummary?.events.push({
              type: "incident-skipped",
              ...EvaluationEventSeries.of(seriesFingerprint),
              ...EvaluationEventText.from({
                title: translatableSentence(
                  "Incident suppressed by monitor dependency",
                ),
                message: translatableSentence(
                  "Skipped creating an incident for this series because {{reason}}. This monitor's status still updates normally; open incidents still auto-resolve.",
                  {
                    reason:
                      MonitorDependencySuppression.buildSuppressionReasonSentence(
                        input.dependencySuppression!.suppressingParents,
                      ),
                  },
                ),
              }),
              relatedCriteriaId: input.criteriaInstance.data?.id,
              at: OneUptimeDate.getCurrentDate(),
            });
            continue;
          }

          /*
           * Dedupe match must mirror the create path below (which sets
           * `createdCriteriaId` / `createdIncidentTemplateId` only when the
           * corresponding id is present). A criteria incident template can be
           * missing its `id` (legacy/API-authored criteria), so guard the
           * `.toString()` with `?.` — an unguarded call previously threw
           * "Cannot read properties of undefined (reading 'toString')" here and
           * failed the probe/telemetry queue job on every cycle for the affected
           * monitor. Normalise both sides to `undefined` on missing so a created
           * incident (whose template id was left NULL) still matches itself next
           * cycle instead of being recreated as a duplicate.
           *
           * An incident with no template id stands for every template of its
           * criteria: it was raised before the server gave templates ids, and
           * once its template has one it must still be found, or a second
           * incident would open beside it while the first is still open.
           */
          const alreadyOpenIncident: Incident | undefined = (
            openIncidentsBySeries.get(seriesFingerprint) || []
          ).find((incident: Incident) => {
            return (
              !incident.createdIncidentTemplateId ||
              incident.createdIncidentTemplateId ===
                (criteriaIncident.id?.toString() || undefined)
            );
          });

          const hasAlreadyOpenIncident: boolean = Boolean(alreadyOpenIncident);

          logger.debug(
            `${input.monitor.id?.toString()} - Open Incident ${alreadyOpenIncident?.id?.toString()}`,
            incidentLogAttributes,
          );

          logger.debug(
            `${input.monitor.id?.toString()} - Has open incident ${hasAlreadyOpenIncident}`,
            incidentLogAttributes,
          );

          if (hasAlreadyOpenIncident) {
            /*
             * Use the open incident's already-rendered title when
             * available — the template (`criteriaIncident.title`) still
             * contains unresolved `{{…}}` placeholders because it's the
             * criterion's template string, not the instance's rendered
             * output. Falling back to the template only when the open
             * incident somehow has no title.
             */
            const renderedTitle: string =
              alreadyOpenIncident?.title || criteriaIncident.title;

            /*
             * The open incident that blocks this one is the one for this
             * criteria AND this series. Name the series, or "for this
             * criteria" reads as if one disk's open incident held back the
             * incidents of every other disk on the host.
             */
            const seriesSummary: string =
              SeriesLabelDisplay.buildInlineSummary(seriesLabels);

            input.evaluationSummary?.events.push({
              type: "incident-skipped",
              ...EvaluationEventSeries.of(seriesFingerprint),
              ...EvaluationEventText.from({
                title: translatableSentence(
                  "Incident already active: {{title}}",
                  {
                    title: String(renderedTitle),
                  },
                ),
                message: seriesSummary
                  ? translatableSentence(
                      "Skipped creating a new incident because an active incident exists for this criteria and series ({{series}}).",
                      { series: seriesSummary },
                    )
                  : translatableSentence(
                      "Skipped creating a new incident because an active incident exists for this criteria.",
                    ),
              }),
              relatedCriteriaId: input.criteriaInstance.data?.id,
              relatedIncidentId: alreadyOpenIncident?.id?.toString(),
              relatedIncidentNumber: alreadyOpenIncident?.incidentNumber,
              relatedIncidentNumberWithPrefix:
                alreadyOpenIncident?.incidentNumberWithPrefix,
              relatedIncidentCreatedAt: alreadyOpenIncident?.createdAt,
              at: OneUptimeDate.getCurrentDate(),
            });
            continue;
          }

          // Past the limit: held back, for the incident that stands for the rest.
          if (rollup.holdsBack(seriesMatch)) {
            continue;
          }

          logger.debug(
            `${input.monitor.id?.toString()} - Create incident.`,
            incidentLogAttributes,
          );

          const incident: Incident = new Incident();
          /*
           * What an Exceptions monitor's incident can say of the
           * exceptions it is about (#12517): read now that it is really
           * opened, only when its templates name them, once for every
           * record of this check. [] for any other monitor.
           */
          const exceptions: Awaited<
            ReturnType<typeof ExceptionMonitorTemplateExceptions.read>
          > = await ExceptionMonitorTemplateExceptions.read({
            dataToProcess: input.dataToProcess,
            criteriaInstance: input.criteriaInstance,
            templates: [
              criteriaIncident.title,
              criteriaIncident.description,
              criteriaIncident.remediationNotes,
            ],
          });
          const storageMap: JSONObject =
            MonitorTemplateUtil.buildTemplateStorageMap({
              monitorType: input.monitor.monitorType!,
              dataToProcess: input.dataToProcess,
              monitor: input.monitor,
              seriesLabels,
              seriesContext,
              exceptions: exceptions,
            });
          /*
           * The incident for the series held back is rendered as if for
           * the whole monitor. What its templates would say only of one
           * series is said of the first of them instead
           * (MonitorSeriesRollup, #12730), from what that series' own
           * incident would be rendered with.
           */
          const firstRolledUpSeries: PerSeriesCriteriaMatch | undefined =
            rolledUpSeries?.[0];
          const firstSeriesStorageMap: JSONObject | null = firstRolledUpSeries
            ? MonitorTemplateUtil.buildTemplateStorageMap({
                monitorType: input.monitor.monitorType!,
                dataToProcess: input.dataToProcess,
                monitor: input.monitor,
                seriesLabels: firstRolledUpSeries.labels,
                seriesContext: firstRolledUpSeries.context,
                exceptions: exceptions,
              })
            : null;

          /*
           * Render the criteria's template, then make it say WHICH
           * series it is about (MonitorRecordText). MonitorAlert renders
           * there too - the two must agree, or the same breach reads
           * differently depending on whether the criteria was configured
           * to raise an alert or an incident. See SeriesContextEnricher
           * for why this is not done inside the template itself.
           */
          const text: MonitorRecordTextResult = MonitorRecordText.render({
            titleTemplate: criteriaIncident.title,
            descriptionTemplate: criteriaIncident.description,
            monitorType: input.monitor.monitorType!,
            storageMap,
            seriesLabels,
            seriesContext,
            metricNames: MonitorTemplateUtil.getMetricNamesReadBy(
              input.dataToProcess,
            ),
          });

          if (!text.title.trim()) {
            /*
             * IncidentService requires a non-blank title (and blank/whitespace
             * titles would otherwise fail create or collide on an empty slug).
             * Throwing here would fail the entire probe/telemetry ingest or
             * stale-poll job and retry forever over a misconfiguration the
             * worker cannot fix. Skip incident creation and log instead,
             * matching missing severity.
             */
            logger.error(
              `${input.monitor.id?.toString()} - Cannot create incident: rendered incident title is blank for criteria "${
                input.criteriaInstance.data?.name
              }". Skipping incident creation.`,
            );

            input.evaluationSummary?.events.push({
              type: "incident-skipped",
              ...EvaluationEventSeries.of(seriesFingerprint),
              ...EvaluationEventText.from({
                title: translatableSentence("Incident creation skipped"),
                message: translatableSentence(
                  "Skipped creating an incident because the incident title is blank.",
                ),
              }),
              relatedCriteriaId: input.criteriaInstance.data?.id,
              at: OneUptimeDate.getCurrentDate(),
            });
            continue;
          }

          /*
           * The incident for the series held back says how many, and names
           * them - never a series' placeholder as written (#12730).
           */
          incident.title = rolledUpSeries
            ? MonitorSeriesRollup.buildTitle({
                title: text.title,
                seriesCount: rolledUpSeries.length,
                titleTemplate: criteriaIncident.title,
                criteriaName: input.criteriaInstance.data?.name,
                monitorName: input.monitor.name,
              })
            : text.title;
          incident.description = rolledUpSeries
            ? MonitorSeriesRollup.buildDescription({
                description: text.description,
                rolledUpSeries: rolledUpSeries,
                recordKind: "incident",
                descriptionTemplate: criteriaIncident.description,
                descriptionForFirstSeries: firstSeriesStorageMap
                  ? MonitorTemplateUtil.processMarkdownTemplateString({
                      value: criteriaIncident.description,
                      storageMap: firstSeriesStorageMap,
                    })
                  : "",
              })
            : text.description;

          /*
           * Resolve the incident severity. `criteriaIncident.incidentSeverityId`
           * can be a truthy-but-EMPTY ObjectID (id === "") — a stored
           * `{"_type":"ObjectID","value":""}` deserializes to `new ObjectID("")`,
           * which is an object so `!incidentSeverityId` is false. That empty id
           * serializes to "" for the `uuid` (not-null) column and lands as NULL,
           * throwing 23502 inside the probe-ingest worker and retrying forever.
           * Use `?.toString()` truthiness so an empty/blank ObjectID is treated
           * the same as "missing" and falls through to the project-default lookup.
           */
          /*
           * A criteria severity that belongs to *another* project is rejected by
           * IncidentService on create. Throwing here would fail the whole
           * probe/telemetry ingest job for this monitor — no incident, and no
           * payload or monitor log persisted either, because those run after the
           * create. Treat it as "missing" and fall back to this project's own
           * default, which is also what stops the bad id spreading onto new
           * incidents. monitorSteps can still hold one: the 1785240000000
           * repair skipped ids it could not resolve.
           */
          const isCriteriaSeverityUsable: boolean =
            await ProjectScopedReferenceValidator.isUsableInProject({
              projectId: input.monitor.projectId!,
              id: criteriaIncident.incidentSeverityId,
              service: IncidentSeverityService,
            });

          if (
            criteriaIncident.incidentSeverityId?.toString() &&
            !isCriteriaSeverityUsable
          ) {
            logger.error(
              `${input.monitor.id?.toString()} - Criteria "${
                input.criteriaInstance.data?.name
              }" references incident severity ${criteriaIncident.incidentSeverityId.toString()}, which does not belong to project ${input.monitor.projectId?.toString()}. Falling back to this project's default severity.`,
            );
          }

          if (!isCriteriaSeverityUsable) {
            // pick the critical (first/lowest-order root) severity.

            const severity: IncidentSeverity | null =
              await IncidentSeverityService.findOneBy({
                query: {
                  projectId: input.monitor.projectId!,
                  // A default OneUptime picks itself: never an archived severity.
                  isArchived: false,
                },
                sort: {
                  order: SortOrder.Ascending,
                },
                props: {
                  isRoot: true,
                },
                select: {
                  _id: true,
                },
              });

            if (!severity?.id?.toString()) {
              /*
               * The project has no incident severity configured. Throwing here
               * would fail the entire probe/telemetry ingest job, which then
               * retries forever for a misconfiguration the worker cannot fix.
               * Skip incident creation gracefully and log instead.
               */
              logger.error(
                `${input.monitor.id?.toString()} - Cannot create incident: project ${input.monitor.projectId?.toString()} has no incident severity configured. Skipping incident creation for criteria "${
                  input.criteriaInstance.data?.name
                }".`,
              );

              input.evaluationSummary?.events.push({
                type: "incident-skipped",
                ...EvaluationEventSeries.of(seriesFingerprint),
                ...EvaluationEventText.from({
                  title: translatableSentence("Incident creation skipped"),
                  message: translatableSentence(
                    "Skipped creating an incident because the project has no incident severity configured.",
                  ),
                }),
                relatedCriteriaId: input.criteriaInstance.data?.id,
                at: OneUptimeDate.getCurrentDate(),
              });
              continue;
            }

            incident.incidentSeverityId = severity.id!;
          } else {
            incident.incidentSeverityId = criteriaIncident.incidentSeverityId!;
          }

          incident.monitors = [input.monitor];
          incident.projectId = input.monitor.projectId!;
          incident.rootCause = seriesRootCause;
          /*
           * The jsonb columns below get storable copies: one NUL in the
           * check's payload (a binary response body, a webhook field) would
           * otherwise make Postgres refuse the insert, and the incident
           * would never open. Inputs stay as they are - they are still
           * being read for this and the next incident.
           */
          /*
           * Redacted as the monitor's own log is, and without its body and
           * headers when the monitor keeps no response content
           * (MonitorRecordEvidence).
           */
          incident.createdStateLog = MonitorStoredCheck.toStoredCheck({
            dataToProcess: input.dataToProcess,
            keepResponseContent: MonitorRecordEvidence.keepsResponseContent(
              input.monitor,
            ),
            monitorStep: MonitorRecordEvidence.findCheckStep({
              monitor: input.monitor,
              check: input.dataToProcess,
            }),
            seriesFingerprint: seriesFingerprint,
            // The whole check for the series held back: theirs first.
            firstFingerprints: rolledUpSeries
              ? new Set<string>(
                  rolledUpSeries.map((series: PerSeriesCriteriaMatch) => {
                    return series.fingerprint;
                  }),
                )
              : undefined,
          });

          /*
           * Same capture on every incident this evaluation opens - they all
           * came from the one check. Made storable after serialize(), which
           * is what keeps its Dates as Dates when the page reads it back.
           */
          const serializedMonitorSummary: JSONObject | null = toStorableJson(
            MonitorSummarySnapshotUtil.serialize(
              input.monitorSummary !== undefined
                ? input.monitorSummary
                : await input.getMonitorSummary?.(),
            ),
          );

          if (serializedMonitorSummary) {
            incident.monitorSummary = serializedMonitorSummary;
          }

          /*
           * Why it opened: the criteria's filters, what the check found
           * and where, redacted and bounded. Built once, when the first
           * record of this criteria is created.
           */
          if (
            input.getEvaluationDetails &&
            MonitorEvaluationDetailsCapture.describesRecord({
              monitorType: input.monitor.monitorType,
              seriesFingerprint: seriesFingerprint,
            })
          ) {
            const evaluationDetails: JSONObject | null =
              await input.getEvaluationDetails();

            if (evaluationDetails) {
              incident.evaluationDetails = evaluationDetails;
            }
          }

          /*
           * Guard against missing ids — these are optional reference fields and
           * must not crash incident creation (which runs inside the probe /
           * telemetry queue workers). A missing id previously threw
           * "Cannot read properties of undefined (reading 'toString')" and failed
           * the job on every cycle for the affected monitor.
           */
          if (input.criteriaInstance.data?.id) {
            incident.createdCriteriaId =
              input.criteriaInstance.data.id.toString();
          }

          if (criteriaIncident.id) {
            incident.createdIncidentTemplateId = criteriaIncident.id.toString();
          }

          if (seriesFingerprint) {
            incident.seriesFingerprint = seriesFingerprint;
          }

          if (rolledUpSeries) {
            incident.rolledUpSeriesFingerprints = rolledUpSeries.map(
              (series: PerSeriesCriteriaMatch): string => {
                return series.fingerprint;
              },
            );
          }

          if (seriesLabels && Object.keys(seriesLabels).length > 0) {
            incident.seriesLabels = toStorableJson(seriesLabels);

            /*
             * Read with the pass's other series, above, by what the series
             * is about: a PromQL series' attributes, not its labels (#10559).
             */
            await recordResources.seriesResources.linkSeriesResourcesToModel({
              model: incident,
              seriesLabels:
                SeriesResourceLabels.identityOf(seriesMatch!) || seriesLabels,
            });
          }

          /*
           * Deterministic resource link from the monitor's step config
           * (resolved once above). Runs for both grouped and ungrouped
           * incidents and merges with anything the series-label path
           * resolved, so the per-resource Activity tabs always see
           * monitor-created incidents.
           */
          SeriesResourceLinker.attachResolvedResources({
            model: incident,
            resolved: await recordResources.getResourceContext(),
          });

          // And what the monitor was linked to by hand, merged the same way.
          SeriesResourceLinker.attachResolvedResources({
            model: incident,
            resolved: await recordResources.getLinkedResources(),
          });

          // What a part of an OpenStack cloud takes with it, and whose that is.
          const openStackSeries: OpenStackSeriesDescription =
            await OpenStackAlertContext.describeSeries({
              description: incident.description,
              projectId: input.monitor.projectId!,
              clouds: incident.openStackClouds,
              seriesLabels: seriesLabels,
              monitorSteps: input.monitor.monitorSteps,
            });

          if (openStackSeries.description !== undefined) {
            incident.description = openStackSeries.description;
          }

          const openStackRules: OpenStackScopedRulesMatch =
            await OpenStackScopedRules.read({
              projectId: input.monitor.projectId!,
              openStackCloudId: openStackSeries.openStackCloudId,
              reached: openStackSeries.reached,
            });

          /*
           * On-call policies and labels from the criteria. IncidentService
           * rejects any that belong to another project or no longer exist,
           * and monitorSteps can still hold such ids (see the severity above).
           * Drop those here rather than fail the whole ingest job; a
           * criteria with a stale policy still pages its remaining ones.
           */
          const onCallPolicyIds: Array<ObjectID | string> =
            await this.getCriteriaIdsUsableInProject({
              monitor: input.monitor,
              criteriaName: input.criteriaInstance.data?.name,
              modelName: "on-call policy",
              ids: criteriaIncident.onCallPolicyIds,
              service: OnCallDutyPolicyService,
            });

          incident.onCallDutyPolicies = onCallPolicyIds.map(
            (id: ObjectID | string) => {
              const onCallPolicy: OnCallDutyPolicy = new OnCallDutyPolicy();
              onCallPolicy._id = id.toString();
              return onCallPolicy;
            },
          );

          // Set labels from criteria
          const labelIds: Array<ObjectID | string> =
            await this.getCriteriaIdsUsableInProject({
              monitor: input.monitor,
              criteriaName: input.criteriaInstance.data?.name,
              modelName: "label",
              ids: criteriaIncident.labelIds,
              service: LabelService,
            });

          incident.labels = labelIds.map((id: ObjectID | string) => {
            const label: Label = new Label();
            label._id = id.toString();
            return label;
          });

          OpenStackScopedRules.addLabels(incident, openStackRules);

          incident.isCreatedAutomatically = true;

          // Set status page visibility (defaults to true if not specified)
          if (criteriaIncident.showIncidentOnStatusPage !== undefined) {
            incident.isVisibleOnStatusPage =
              criteriaIncident.showIncidentOnStatusPage;
          }

          if (criteriaIncident.isPrivate === true) {
            incident.isPrivate = true;
          }

          if (input.props.telemetryQuery) {
            incident.telemetryQuery = input.props.telemetryQuery;
          }

          if (
            input.dataToProcess &&
            (input.dataToProcess as ProbeMonitorResponse).probeId
          ) {
            incident.createdByProbeId = (
              input.dataToProcess as ProbeMonitorResponse
            ).probeId;
          }

          if (criteriaIncident.remediationNotes) {
            const notes: string =
              MonitorTemplateUtil.processMarkdownTemplateString({
                value: criteriaIncident.remediationNotes,
                storageMap,
              });

            incident.remediationNotes = rolledUpSeries
              ? MonitorSeriesRollup.buildRemediationNotes({
                  notes: notes,
                  notesTemplate: criteriaIncident.remediationNotes,
                  notesForFirstSeries: firstSeriesStorageMap
                    ? MonitorTemplateUtil.processMarkdownTemplateString({
                        value: criteriaIncident.remediationNotes,
                        storageMap: firstSeriesStorageMap,
                      })
                    : "",
                  rolledUpSeries: rolledUpSeries,
                })
              : notes;
          }

          /*
           * Its owners: those the criteria names, merged (deduped) with the
           * owners of the network device this monitor watches, so device
           * ownership flows into the incidents its monitor raises. Read
           * before the create, which hands them over. Should the device's
           * not be read, it opens with the criteria's.
           */
          if (networkDeviceOwners === null) {
            networkDeviceOwners = await this.readNetworkDeviceOwners({
              monitor: input.monitor,
              dataToProcess: input.dataToProcess,
              logAttributes: incidentLogAttributes,
            });
          }

          const ownerUserIds: Array<ObjectID> = this.mergeOwnerIds(
            criteriaIncident.ownerUserIds || [],
            networkDeviceOwners?.ownerUserIds || [],
          );

          const ownerTeamIds: Array<ObjectID> = this.mergeOwnerIds(
            criteriaIncident.ownerTeamIds || [],
            networkDeviceOwners?.ownerTeamIds || [],
          );

          // Whoever asked to hear about a project this reaches, once they have seen who that tells.
          const openStackNotices: OpenStackIncidentNotices | null =
            await OpenStackProjectNotices.prepareForIncident({
              projectId: input.monitor.projectId!,
              isPrivate: incident.isPrivate,
              series: openStackSeries,
              monitorSteps: input.monitor.monitorSteps,
            });

          /*
           * What the monitor adds to the incident goes with its create, and
           * the incident's first steps add it - here, or in its follow-up
           * job should this server stop first - so that a stop right after
           * the create loses none of it (#12533): its owners, notified, whom
           * its owners' "Incident Created" notification waits for
           * (CreatedNotificationHold), and the rest (MonitorCreateAdditions):
           * what the rules on an OpenStack project or domain add, who is to
           * be told of it, and the criteria's member roles - a user who has
           * since left the project gets none.
           */
          const createBy: CreateBy<Incident> = {
            data: incident,
            miscDataProps: {
              ...HandedOverOwners.toMiscDataProps({
                userIds: ownerUserIds,
                teamIds: ownerTeamIds,
              }),
              ...MonitorCreateAdditionsUtil.toMiscDataProps({
                monitorName: input.monitor.name?.toString() || undefined,
                memberRoles: MonitorCreateAdditionsUtil.memberRolesOf(
                  criteriaIncident.incidentMemberRoles as
                    | Array<IncidentMemberRoleAssignment>
                    | undefined,
                ),
                openStackRules: openStackRules,
                openStackNotices: openStackNotices || undefined,
              }),
            },
            props: {
              isRoot: true,
            },
          };

          /*
           * Its pages start when OneUptime received the data that tripped
           * the monitor, when it knows it (OnCallPageTiming).
           */
          const createdIncident: Incident =
            await OnCallPageTiming.runAsMonitorTriggered(
              {
                dataReceivedAt: OnCallPageTiming.getMonitorDataReceivedAt(
                  input.dataToProcess,
                ),
              },
              (): Promise<Incident> => {
                return IncidentService.create(createBy);
              },
            );

          /*
           * An open incident this monitor's criteria raised: what was known
           * of its open incidents no longer counts, so the next result reads
           * them - and resolves this one when it recovers
           * (MonitorOpenRecords). IncidentService's own update hook says the same
           * once the incident's state is set; this says it before anything
           * else can go wrong.
           */
          await MonitorOpenRecords.forgetMonitors([input.monitor.id]);

          input.evaluationSummary?.events.push({
            type: "incident-created",
            ...EvaluationEventSeries.of(seriesFingerprint),
            ...EvaluationEventText.from({
              title: translatableSentence("Incident created: {{title}}", {
                title: String(createdIncident.title || criteriaIncident.title),
              }),
              message: rolledUpSeries
                ? translatableSentence(
                    'Incident triggered from criteria "{{criteria}}" for {{count}} more series: an evaluation opens at most {{limit}} incidents of a criteria at once, and this one stands for the rest.',
                    {
                      criteria: EvaluationEventText.criteriaName(
                        input.criteriaInstance.data?.name,
                      ),
                      count: rolledUpSeries.length,
                      limit: MAX_SERIES_RECORDS_PER_EVALUATION,
                    },
                  )
                : translatableSentence(
                    'Incident triggered from criteria "{{criteria}}".',
                    {
                      criteria: EvaluationEventText.criteriaName(
                        input.criteriaInstance.data?.name,
                      ),
                    },
                  ),
            }),
            relatedCriteriaId: input.criteriaInstance.data?.id,
            relatedIncidentId: createdIncident.id?.toString(),
            relatedIncidentNumber: createdIncident.incidentNumber,
            relatedIncidentNumberWithPrefix:
              createdIncident.incidentNumberWithPrefix,
            at: createdIncident.createdAt || OneUptimeDate.getCurrentDate(),
          });
        } catch (err) {
          /*
           * One series must not take the rest of the fleet down with it.
           * Everything in this loop happens per host/container/key and
           * touches the database; an error thrown from here used to
           * propagate out of MonitorResource (which has no catch, only a
           * `finally` that releases the lock) and abandon every series
           * after the failing one, plus the monitor log for the tick.
           */
          // The incident for the series held back is about no one series.
          const failedSeries: string | undefined = rollup.summaryOf(seriesMatch)
            ? undefined
            : seriesMatch?.fingerprint;

          logger.error(
            `${input.monitor.id?.toString()} - Failed to create incident${
              failedSeries ? ` for series ${failedSeries}` : ""
            }.`,
          );
          logger.error(err);

          // The error is said as it was thrown, in English.
          const error: string =
            err instanceof Error ? err.message : String(err);

          input.evaluationSummary?.events.push({
            type: "incident-skipped",
            ...EvaluationEventSeries.of(failedSeries),
            ...EvaluationEventText.from({
              title: translatableSentence("Incident creation failed"),
              message: failedSeries
                ? translatableSentence(
                    "Could not create an incident for series {{series}}: {{error}}",
                    { series: failedSeries, error: error },
                  )
                : translatableSentence(
                    "Could not create an incident: {{error}}",
                    { error: error },
                  ),
            }),
            relatedCriteriaId: input.criteriaInstance.data?.id,
            at: OneUptimeDate.getCurrentDate(),
          });

          continue;
        }
      }
    }
  }

  /*
   * The labels of each series the create pass will open an incident for:
   * one not under a maintenance window or a parent's suppression, with a
   * template of this criteria that has no incident open for it (as the pass
   * looks it up) and has not opened as many as the pass opens at once
   * (MonitorSeriesRollup) - of those, each with labels. The pass decides
   * again, series by series; this only says whose resources to read before
   * it (#10315). Hands the event loop back between series, as the pass does.
   */
  private static async getLabelsOfSeriesToOpen(input: {
    seriesToProcess: Array<PerSeriesCriteriaMatch | undefined>;
    templates: Array<CriteriaIncident>;
    openIncidentsBySeries: Map<string | undefined, Array<Incident>>;
    suppressedSeriesFingerprints?: Set<string> | undefined;
    dependencySuppression?: DependencySuppressionResult | undefined;
  }): Promise<Array<JSONObject>> {
    const budget: EventLoopBudget = new EventLoopBudget();
    const labelsToOpen: Array<JSONObject> = [];

    // How many series each template opens an incident for, as the pass counts them.
    const openedByTemplate: Array<number> = input.templates.map((): number => {
      return 0;
    });

    for (const seriesMatch of input.seriesToProcess) {
      if (budget.isSpent()) {
        await budget.handBack();
      }

      if (
        !seriesMatch ||
        (seriesMatch.fingerprint &&
          input.suppressedSeriesFingerprints?.has(seriesMatch.fingerprint)) ||
        MonitorDependencyRule.isSeriesSuppressed({
          suppression: input.dependencySuppression,
          labels: seriesMatch.labels,
        })
      ) {
        continue;
      }

      const openForSeries: Array<Incident> =
        input.openIncidentsBySeries.get(seriesMatch.fingerprint) || [];

      let opensOne: boolean = false;

      for (let index: number = 0; index < input.templates.length; index++) {
        const template: CriteriaIncident = input.templates[index]!;
        const opened: number = openedByTemplate[index]!;

        // The pass holds back the rest of this template's series.
        if (opened >= MAX_SERIES_RECORDS_PER_EVALUATION) {
          continue;
        }

        const isOpen: boolean = openForSeries.some(
          (incident: Incident): boolean => {
            return (
              !incident.createdIncidentTemplateId ||
              incident.createdIncidentTemplateId ===
                (template.id?.toString() || undefined)
            );
          },
        );

        if (!isOpen) {
          openedByTemplate[index] = opened + 1;
          opensOne = true;
        }
      }

      if (!opensOne) {
        // Every template has opened all it opens at once: their resources are never read.
        if (
          openedByTemplate.every((opened: number): boolean => {
            return opened >= MAX_SERIES_RECORDS_PER_EVALUATION;
          })
        ) {
          break;
        }

        continue;
      }

      const seriesLabels: JSONObject | undefined = seriesMatch.labels;

      if (!seriesLabels || Object.keys(seriesLabels).length === 0) {
        continue;
      }

      // What it is linked by: a PromQL series' attributes (#10559).
      labelsToOpen.push(
        SeriesResourceLabels.identityOf(seriesMatch) || seriesLabels,
      );
    }

    return labelsToOpen;
  }

  /*
   * The ids in a criteria list that this monitor's project can use, logging
   * the ones it drops. See ProjectScopedReferenceValidator.filterUsableInProject.
   */
  private static async getCriteriaIdsUsableInProject(input: {
    monitor: Monitor;
    criteriaName: string | undefined;
    modelName: string;
    ids: Array<ObjectID> | undefined;
    service: DatabaseService<DatabaseBaseModel>;
  }): Promise<Array<ObjectID | string>> {
    if (!input.ids || input.ids.length === 0) {
      return [];
    }

    const result: {
      usableIds: Array<ObjectID | string>;
      droppedIds: Array<ObjectID | string>;
    } = await ProjectScopedReferenceValidator.filterUsableInProject({
      projectId: input.monitor.projectId,
      ids: input.ids,
      service: input.service,
    });

    if (result.droppedIds.length > 0) {
      logger.error(
        `${input.monitor.id?.toString()} - Criteria "${
          input.criteriaName
        }" references ${input.modelName} ${result.droppedIds
          .map((id: ObjectID | string) => {
            return id.toString();
          })
          .join(
            ", ",
          )}, which does not exist in project ${input.monitor.projectId?.toString()}. Creating the incident without it.`,
        {
          projectId: input.monitor.projectId?.toString(),
          monitorId: input.monitor.id?.toString(),
        } as LogAttributes,
      );
    }

    return result.usableIds;
  }

  /*
   * The owners of the network device the monitor watches, for its new
   * incidents' owners. Null when they could not be read: the incident opens
   * with its criteria's owners, and the next one reads them again.
   */
  private static async readNetworkDeviceOwners(data: {
    monitor: Monitor;
    dataToProcess: DataToProcess;
    logAttributes: LogAttributes;
  }): Promise<NetworkDeviceOwners | null> {
    try {
      return await NetworkDeviceOwnerUserService.getDeviceOwnersForMonitor({
        monitor: data.monitor,
        monitorStepId: (
          data.dataToProcess as ProbeMonitorResponse
        ).monitorStepId?.toString(),
      });
    } catch (error) {
      logger.error(
        `${data.monitor.id?.toString()} - Could not read the owners of the network device this monitor watches. Its incident opens with its criteria's owners: ${error}`,
        data.logAttributes,
      );

      return null;
    }
  }

  /*
   * Merges two owner id lists, deduping by string value. Criteria-authored
   * ids can arrive as plain strings from stored JSON, so normalise through
   * toString() for both the comparison and the returned ObjectIDs.
   */
  private static mergeOwnerIds(
    primary: Array<ObjectID>,
    additional: Array<ObjectID>,
  ): Array<ObjectID> {
    const seenIds: Set<string> = new Set<string>();
    const mergedIds: Array<ObjectID> = [];

    for (const ownerId of [...primary, ...additional]) {
      if (!ownerId) {
        continue;
      }

      const ownerIdAsString: string = ownerId.toString();

      if (!ownerIdAsString || seenIds.has(ownerIdAsString)) {
        continue;
      }

      seenIds.add(ownerIdAsString);
      mergedIds.push(new ObjectID(ownerIdAsString));
    }

    return mergedIds;
  }

  private static async resolveOpenIncident(input: {
    openIncident: Incident;
    rootCause: string;
    dataToProcess:
      | ProbeMonitorResponse
      | IncomingMonitorRequest
      | DataToProcess;
    keepResponseContent?: boolean | undefined;
    monitorStep?: MonitorStep | undefined;
  }): Promise<void> {
    const resolvedStateId: ObjectID =
      await IncidentStateTimelineService.getResolvedStateIdForProject(
        input.openIncident.projectId!,
      );

    const incidentStateTimeline: IncidentStateTimeline =
      new IncidentStateTimeline();
    incidentStateTimeline.incidentId = input.openIncident.id!;
    incidentStateTimeline.incidentStateId = resolvedStateId;
    incidentStateTimeline.projectId = input.openIncident.projectId!;

    if (input.rootCause) {
      incidentStateTimeline.rootCause =
        "Incident autoresolved because autoresolve is set to true in monitor criteria. " +
        input.rootCause;
    }

    if (input.dataToProcess) {
      /*
       * Redacted, storable and bounded, as createdStateLog above: the
       * resolving series only, when the incident is about one.
       */
      incidentStateTimeline.stateChangeLog = MonitorStoredCheck.toStoredCheck({
        dataToProcess: input.dataToProcess as DataToProcess,
        keepResponseContent: input.keepResponseContent !== false,
        monitorStep: input.monitorStep,
        seriesFingerprint: input.openIncident.seriesFingerprint,
      });
    }

    try {
      await IncidentStateTimelineService.create({
        data: incidentStateTimeline,
        props: {
          isRoot: true,
        },
      });
    } catch (err) {
      /*
       * Idempotent concurrency race: two probe/ingest results for the same monitor
       * can both decide to auto-resolve the same open incident near-simultaneously.
       * The loser's IncidentStateTimelineService.onBeforeCreate dedupe check throws
       * this exact BadDataException (incident is already in the resolved state).
       * Treat as a no-op at debug level instead of failing the job and logging a
       * full ERROR stack. Match the exact message so unrelated BadDataExceptions
       * (e.g. state-order validation) still propagate.
       */
      if (
        err instanceof BadDataException &&
        err.message === "Incident state cannot be same as previous state."
      ) {
        logger.debug(
          `${input.openIncident.id?.toString()} - Incident already in resolved state; skipping duplicate state timeline (concurrent race).`,
        );
      } else {
        throw err;
      }
    }
  }

  /**
   * Is `openIncident`'s series still breaching the criteria that raised
   * it?
   *
   * Prefers the per-criteria dictionary, which answers the question for
   * the criteria that actually owns this incident. The single-set
   * fallback only knows the winning criteria's breaches, so it has to
   * approximate with `createIncidents` — a criteria that creates no
   * incidents is a recovery criteria whose "matches" are healthy series,
   * and counting those as breaches would pin an offline incident open
   * forever.
   */
  private static isSeriesStillBreaching(input: {
    openIncident: Incident;
    criteriaInstance: MonitorCriteriaInstance | null;
    openSeriesFingerprint: string;
    breachingSeriesFingerprints: Set<string>;
    breachingSeriesFingerprintsByCriteriaId?:
      | Dictionary<Set<string>>
      | undefined;
  }): boolean {
    const owningCriteriaId: string | undefined =
      input.openIncident.createdCriteriaId?.toString() || undefined;

    if (input.breachingSeriesFingerprintsByCriteriaId && owningCriteriaId) {
      return Boolean(
        input.breachingSeriesFingerprintsByCriteriaId[owningCriteriaId]?.has(
          input.openSeriesFingerprint,
        ),
      );
    }

    const matchedCriteriaCreatesIncidents: boolean =
      input.criteriaInstance?.data?.createIncidents === true;

    return (
      matchedCriteriaCreatesIncidents &&
      input.breachingSeriesFingerprints.has(input.openSeriesFingerprint)
    );
  }

  private static wasCriteriaEvaluated(input: {
    openIncident: Incident;
    breachingSeriesFingerprintsByCriteriaId: Dictionary<Set<string>>;
  }): boolean {
    const owningCriteriaId: string | undefined =
      input.openIncident.createdCriteriaId?.toString() || undefined;

    if (!owningCriteriaId) {
      return true;
    }

    return (
      input.breachingSeriesFingerprintsByCriteriaId[owningCriteriaId] !==
      undefined
    );
  }

  /**
   * Did the criteria that raised this incident opt into auto-resolve for
   * the template that raised it?
   *
   * An incident whose `createdIncidentTemplateId` is missing (legacy or
   * API-authored criteria whose template carries no id) is matched
   * against the criteria as a whole. Requiring an exact template id
   * there meant such an incident could never auto-resolve — and, because
   * it stayed open, its criteria could never raise a new one either.
   *
   * Turning monitoring off asks the same (MonitorTurnedOff): it resolves
   * exactly the incidents this says the monitor would have resolved.
   */
  public static isAutoResolveConfiguredForIncident(input: {
    openIncident: Incident;
    autoResolveCriteriaInstanceIdIncidentIdsDictionary: Dictionary<
      Array<string>
    >;
  }): boolean {
    const createdCriteriaId: string | undefined =
      input.openIncident.createdCriteriaId?.toString() || undefined;

    if (!createdCriteriaId) {
      return false;
    }

    const autoResolveTemplates: Array<string> | undefined =
      input.autoResolveCriteriaInstanceIdIncidentIdsDictionary[
        createdCriteriaId
      ];

    if (!autoResolveTemplates || autoResolveTemplates.length === 0) {
      return false;
    }

    const createdTemplateId: string | undefined =
      input.openIncident.createdIncidentTemplateId?.toString() || undefined;

    if (!createdTemplateId) {
      return true;
    }

    return autoResolveTemplates.includes(createdTemplateId);
  }

  private static shouldCloseIncident(input: {
    openIncident: Incident;
    autoResolveCriteriaInstanceIdIncidentIdsDictionary: Dictionary<
      Array<string>
    >;
    criteriaInstance: MonitorCriteriaInstance | null; // null if no criteia met.
    breachingSeriesFingerprints?: Set<string> | undefined;
    breachingSeriesFingerprintsByCriteriaId?:
      | Dictionary<Set<string>>
      | undefined;
    disableSeriesAbsenceResolution?: boolean | undefined;
  }): boolean {
    const openSeriesFingerprint: string | undefined =
      input.openIncident.seriesFingerprint || undefined;

    /*
     * Event-driven (incoming-request / webhook) per-key incidents must
     * NEVER be resolved by absence — only explicitly, via
     * resolveSeriesIncidentsByFingerprint, when the payload reports the
     * key as recovered. A single webhook describes only the keys in its
     * own payload, so neither the per-series breaching-set path nor the
     * legacy cross-criteria path below may close a series incident here.
     * Without this guard, a heartbeat-timeout cron tick or a webhook that
     * the grouping criteria rejects would bulk-resolve all open per-key
     * incidents by absence.
     */
    if (input.disableSeriesAbsenceResolution && openSeriesFingerprint) {
      return false;
    }

    // Per-series mode: this evaluation knows which series are breaching.
    if (input.breachingSeriesFingerprints !== undefined) {
      /*
       * A whole-monitor incident (no fingerprint) on a monitor that now
       * raises incidents per series. It was raised before the monitor
       * was grouped, and nothing can ever dedupe against it again —
       * every incident from here on carries a fingerprint. Left alone it
       * stays open forever while its replacements come and go. Resolve
       * it, on the same auto-resolve terms as any other incident from
       * its criteria.
       */
      if (!openSeriesFingerprint) {
        if (input.disableSeriesAbsenceResolution) {
          return false;
        }

        return MonitorIncident.isAutoResolveConfiguredForIncident({
          openIncident: input.openIncident,
          autoResolveCriteriaInstanceIdIncidentIdsDictionary:
            input.autoResolveCriteriaInstanceIdIncidentIdsDictionary,
        });
      }

      /*
       * Per-series auto-resolve: resolve whenever this fingerprint is no
       * longer breaching the criteria that raised it — regardless of
       * whether some *other* series is still breaching. That is the
       * whole point of per-host incidents. One that stands for many
       * series (MonitorSeriesRollup) stays open while any of them still
       * breaches.
       */
      const rolledUpFingerprints: Array<string> =
        MonitorSeriesRollup.getRolledUpFingerprints(input.openIncident);
      const breachingSeriesFingerprints: Set<string> =
        input.breachingSeriesFingerprints;

      const isStillBreaching: (fingerprint: string) => boolean = (
        fingerprint: string,
      ): boolean => {
        return MonitorIncident.isSeriesStillBreaching({
          openIncident: input.openIncident,
          criteriaInstance: input.criteriaInstance,
          openSeriesFingerprint: fingerprint,
          breachingSeriesFingerprints: breachingSeriesFingerprints,
          breachingSeriesFingerprintsByCriteriaId:
            input.breachingSeriesFingerprintsByCriteriaId,
        });
      };

      if (
        rolledUpFingerprints.length > 0
          ? rolledUpFingerprints.some(isStillBreaching)
          : isStillBreaching(openSeriesFingerprint)
      ) {
        return false;
      }

      /*
       * The criteria that raised this incident was not evaluated on this
       * tick at all (disabled, deleted, or the monitor stops at its
       * first match). Absence of a breaching set for it is not evidence
       * of recovery, so leave the incident alone.
       */
      if (
        input.breachingSeriesFingerprintsByCriteriaId &&
        !MonitorIncident.wasCriteriaEvaluated({
          openIncident: input.openIncident,
          breachingSeriesFingerprintsByCriteriaId:
            input.breachingSeriesFingerprintsByCriteriaId,
        })
      ) {
        return false;
      }

      /*
       * Series no longer breaching. Only auto-close if the criteria was
       * configured to auto-resolve in the first place; otherwise stay
       * open so a human can acknowledge.
       */
      return MonitorIncident.isAutoResolveConfiguredForIncident({
        openIncident: input.openIncident,
        autoResolveCriteriaInstanceIdIncidentIdsDictionary:
          input.autoResolveCriteriaInstanceIdIncidentIdsDictionary,
      });
    }

    if (
      input.openIncident.createdCriteriaId?.toString() ===
      input.criteriaInstance?.data?.id?.toString()
    ) {
      // same incident active. So, do not close.
      return false;
    }

    /*
     * Another criteria (or none) is active: close the incident when the
     * criteria that raised it opted into auto-resolve. An incident raised
     * from a template that had no id - every criteria an API client such as
     * the Terraform provider wrote, before the server gave templates ids -
     * carries no createdIncidentTemplateId and is matched on its criteria,
     * as the per-series path already does. Requiring the template id here is
     * what left those incidents open after the monitor recovered.
     */
    return MonitorIncident.isAutoResolveConfiguredForIncident({
      openIncident: input.openIncident,
      autoResolveCriteriaInstanceIdIncidentIdsDictionary:
        input.autoResolveCriteriaInstanceIdIncidentIdsDictionary,
    });
  }
}
