import Alert from "../../../Models/DatabaseModels/Alert";
import OnCallPageTiming from "../OnCall/OnCallPageTiming";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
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
import { DisableAutomaticAlertCreation } from "../../EnvironmentConfig";
import AlertService from "../../Services/AlertService";
import AlertStateService from "../../Services/AlertStateService";
import QueryHelper from "../../Types/Database/QueryHelper";
import AlertSeverityService from "../../Services/AlertSeverityService";
import LabelService from "../../Services/LabelService";
import OnCallDutyPolicyService from "../../Services/OnCallDutyPolicyService";
import DatabaseService from "../../Services/DatabaseService";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ProjectScopedReferenceValidator from "../Database/ProjectScopedReferenceValidator";
import { toStorableJson } from "../Database/PostgresStorableValue";
import AlertStateTimelineService from "../../Services/AlertStateTimelineService";
import NetworkDeviceOwnerUserService, {
  NetworkDeviceOwners,
} from "../../Services/NetworkDeviceOwnerUserService";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import DataToProcess from "./DataToProcess";
import MonitorResourceContextUtil, {
  MonitorRecordResources,
} from "./MonitorResourceContext";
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
import OpenStackAlertContext, {
  OpenStackSeriesDescription,
} from "../OpenStack/OpenStackAlertContext";
import OpenStackScopedRules, {
  OpenStackScopedRulesMatch,
} from "../OpenStack/OpenStackScopedRules";
import SeriesResourceLinker from "./SeriesResourceLinker";
import SeriesResourceLabels from "./SeriesResourceLabels";
import MonitorDependencySuppression, {
  DependencySuppressionResult,
} from "./MonitorDependencySuppression";
import MonitorDependencyRule from "../../../Utils/Monitor/MonitorDependencyRule";
import PerSeriesResolutionRootCause from "./PerSeriesResolutionRootCause";
import DataAlertCause, {
  DataAlertSubject,
} from "../DataObservability/DataAlertCause";
import { JSONObject } from "../../../Types/JSON";
import OneUptimeDate from "../../../Types/Date";
import EvaluationEventText from "./EvaluationEventText";
import EvaluationEventSeries from "./EvaluationEventSeries";
import { translatableSentence } from "../../../Types/Monitor/EvaluationSentence";
import SeriesLabelDisplay from "../../../Types/Monitor/SeriesContext/SeriesLabelDisplay";
import MonitorEvaluationSummary from "../../../Types/Monitor/MonitorEvaluationSummary";
import MonitorSummarySnapshot from "../../../Types/Monitor/MonitorSummarySnapshot";
import MonitorSummarySnapshotUtil from "../../../Utils/Monitor/MonitorSummarySnapshotUtil";
import { PerSeriesCriteriaMatch } from "../../../Types/Probe/ProbeApiIngestResponse";
import MonitorCreateAdditionsUtil from "./MonitorCreateAdditions";
import HandedOverOwners from "../RecordCreatedFollowUp/HandedOverOwners";
import CreateBy from "../../Types/Database/CreateBy";
import MonitorOpenRecords from "./MonitorOpenRecords";
import MonitorSeriesRollup, {
  MAX_SERIES_RECORDS_PER_EVALUATION,
} from "./MonitorSeriesRollup";
import { EventLoopBudget } from "../EventLoop";

export default class MonitorAlert {
  @CaptureSpan()
  public static async checkOpenAlertsAndCloseIfResolved(input: {
    monitorId: ObjectID;
    /*
     * The monitor's project: its alert states say which of the monitor's
     * alerts are still open (Common/Utils/ResolvedState).
     */
    projectId: ObjectID;
    autoResolveCriteriaInstanceIdAlertIdsDictionary: Dictionary<Array<string>>;
    rootCause: string;
    criteriaInstance: MonitorCriteriaInstance | null;
    dataToProcess: DataToProcess;
    evaluationSummary?: MonitorEvaluationSummary | undefined;
    breachingSeriesFingerprints?: Set<string> | undefined;
    /**
     * The breaching fingerprints of EACH criteria evaluated on this
     * tick, keyed by criteria id — a criteria that ran and matched
     * nothing maps to an empty set.
     *
     * Without this, "is this series still breaching?" was answered from
     * the winning criteria's set alone, so a host held critical by
     * criteria A silently auto-resolved another host's still-valid alert
     * from criteria B. A criteria absent from this dictionary was not
     * evaluated at all, and its open alerts are left untouched.
     */
    breachingSeriesFingerprintsByCriteriaId?:
      | Dictionary<Set<string>>
      | undefined;
    /**
     * Event-driven (incoming-request / webhook) mode. When true, an open
     * alert carrying a seriesFingerprint is never auto-resolved here —
     * webhooks resolve per-key only via resolveSeriesAlertsByFingerprint,
     * never by absence. Passed on BOTH the criteria-met and no-criteria-met
     * code paths for grouped incoming-request monitors.
     */
    disableSeriesAbsenceResolution?: boolean | undefined;
    /**
     * Every criteria on the monitor, keyed by id. Used to name the
     * criteria a recovered series no longer satisfies when its alert is
     * resolved per series; without it the resolution text falls back to
     * "the criteria that raised it".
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
  }): Promise<Array<Alert>> {
    /*
     * check active alerts and if there are open alerts, do not create another
     * alert. Open: in a state above the project's resolved state - an alert
     * in a state placed after Resolved is over, and a new one is raised.
     */
    const openAlerts: Array<Alert> = await AlertService.findBy({
      query: {
        monitor: input.monitorId!,
        currentAlertStateId: QueryHelper.any(
          await AlertStateService.getUnresolvedAlertStateIds(input.projectId),
        ),
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      select: {
        _id: true,
        title: true,
        createdAt: true,
        createdCriteriaId: true,
        projectId: true,
        alertNumber: true,
        alertNumberWithPrefix: true,
        currentAlertStateId: true,
        seriesFingerprint: true,
        seriesLabels: true,
        rolledUpSeriesFingerprints: true,
      },
      props: {
        isRoot: true,
      },
    });

    // check if should close the alert.

    const resolvedAlertIds: Set<string> = new Set<string>();

    for (const openAlert of openAlerts) {
      const shouldClose: boolean = this.shouldCloseAlert({
        openAlert,
        autoResolveCriteriaInstanceIdAlertIdsDictionary:
          input.autoResolveCriteriaInstanceIdAlertIdsDictionary,
        criteriaInstance: input.criteriaInstance,
        breachingSeriesFingerprints: input.breachingSeriesFingerprints,
        breachingSeriesFingerprintsByCriteriaId:
          input.breachingSeriesFingerprintsByCriteriaId,
        disableSeriesAbsenceResolution: input.disableSeriesAbsenceResolution,
      });

      if (shouldClose) {
        resolvedAlertIds.add(openAlert.id!.toString());

        /*
         * A series resolved per series closes on a tick where other series
         * may still breach, and input.rootCause describes those. Record why
         * THIS series resolved instead. Whole-monitor resolves keep the
         * caller's root cause.
         */
        const isPerSeriesResolution: boolean =
          input.breachingSeriesFingerprints !== undefined &&
          Boolean(openAlert.seriesFingerprint);

        // One that stood for many series says so (MonitorSeriesRollup).
        const rolledUpSeriesCount: number =
          MonitorSeriesRollup.getRolledUpFingerprints(openAlert).length;

        const rootCause: string = isPerSeriesResolution
          ? PerSeriesResolutionRootCause.build({
              seriesLabels: openAlert.seriesLabels,
              createdCriteriaId:
                openAlert.createdCriteriaId?.toString() || undefined,
              criteriaInstancesById: input.criteriaInstancesById,
              seriesFingerprint: openAlert.seriesFingerprint || undefined,
              rolledUpSeriesCount:
                rolledUpSeriesCount > 0 ? rolledUpSeriesCount : undefined,
            })
          : input.rootCause;

        // then resolve alert.
        await input.keepEvaluationLock?.();

        await this.resolveOpenAlert({
          openAlert: openAlert,
          rootCause: rootCause,
          dataToProcess: input.dataToProcess,
          keepResponseContent: input.keepResponseContent,
          monitorStep: input.monitorStep,
        });

        input.evaluationSummary?.events.push({
          type: "alert-resolved",
          ...EvaluationEventSeries.of(openAlert.seriesFingerprint),
          ...EvaluationEventText.from({
            title: translatableSentence("Alert resolved: {{title}}", {
              title: String(openAlert.title || openAlert.id?.toString()),
            }),
            message: translatableSentence(
              "Alert auto-resolved because autoresolve is enabled for this criteria.",
            ),
          }),
          relatedAlertId: openAlert.id?.toString(),
          relatedAlertNumber: openAlert.alertNumber,
          relatedAlertNumberWithPrefix: openAlert.alertNumberWithPrefix,
          relatedCriteriaId: input.criteriaInstance?.data?.id,
          at: OneUptimeDate.getCurrentDate(),
        });
      }
    }

    /*
     * Return the alerts that are still open AFTER this pass. The create
     * path dedupes against this list, and an alert this pass just
     * resolved must not count as "already active" — that combination
     * resolved a stale whole-monitor alert and then refused to create
     * the per-series alerts meant to replace it.
     */
    if (resolvedAlertIds.size === 0) {
      return openAlerts;
    }

    return openAlerts.filter((openAlert: Alert) => {
      return !resolvedAlertIds.has(openAlert.id!.toString());
    });
  }

  /**
   * Event-driven (incoming-request / webhook) resolution: resolve the open
   * alerts for the given payload-derived fingerprints — and only those —
   * when the criteria that created them has auto-resolve enabled. Mirrors
   * MonitorIncident.resolveSeriesIncidentsByFingerprint; never resolves by
   * absence (a webhook describes only the keys in its payload),
   * `wholeMonitor` resolves a grouped criteria's alert for the whole
   * monitor in the same pass, and `fingerprintsByCriteriaId` holds each
   * criteria to its own recoveries (#10585).
   */
  @CaptureSpan()
  public static async resolveSeriesAlertsByFingerprint(input: {
    monitor: Monitor;
    fingerprints: Array<string>;
    /*
     * The values each criteria reads recovered, by its id: an alert
     * resolves only when the criteria that opened it reads its value
     * recovered. Without it, a value in `fingerprints` resolves an alert of
     * any criteria - a Logs monitor's groups, which a log resolves.
     */
    fingerprintsByCriteriaId?: Dictionary<Array<string>> | undefined;
    rootCause: string;
    // What the evaluation summary says of each alert resolved here.
    resolvedMessage?: string | undefined;
    wholeMonitor?:
      | {
          criteriaIds: Array<string>;
          rootCause: string;
        }
      | undefined;
    dataToProcess: DataToProcess;
    autoResolveCriteriaInstanceIdAlertIdsDictionary: Dictionary<Array<string>>;
    evaluationSummary?: MonitorEvaluationSummary | undefined;
    /*
     * The monitor log names each open alert a recovery was reported for
     * but left open, because its criteria's alert has Auto Resolve Alert
     * off (an Incoming Request monitor's recoveries, #10550). The grouping
     * settings ask for the resolve and the switch withholds it: without
     * this, the log said only that the request opened nothing new.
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

    const openAlerts: Array<Alert> = await AlertService.findBy({
      query: {
        monitor: input.monitor.id!,
        currentAlertStateId: QueryHelper.any(
          await AlertStateService.getUnresolvedAlertStateIds(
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
        projectId: true,
        alertNumber: true,
        alertNumberWithPrefix: true,
        seriesFingerprint: true,
        rolledUpSeriesFingerprints: true,
      },
      props: {
        isRoot: true,
      },
    });

    for (const openAlert of openAlerts) {
      const fingerprint: string | undefined =
        openAlert.seriesFingerprint || undefined;

      const createdCriteriaId: string | undefined =
        openAlert.createdCriteriaId?.toString();

      if (!createdCriteriaId) {
        continue;
      }

      // Whether the criteria that opened this alert reads a value recovered.
      const isRecovered: (value: string) => boolean = (
        value: string,
      ): boolean => {
        return input.fingerprintsByCriteriaId
          ? (input.fingerprintsByCriteriaId[createdCriteriaId] || []).includes(
              value,
            )
          : fingerprintSet.has(value);
      };

      /*
       * An alert that stands for many series (MonitorSeriesRollup) resolves
       * once each of them has been reported recovered. Until then it stands
       * for those not reported yet: the series left. Its own fingerprint is
       * no series', and is never reported.
       */
      const rolledUpFingerprints: Array<string> =
        MonitorSeriesRollup.getRolledUpFingerprints(openAlert);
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
        !fingerprint && wholeMonitorCriteriaIds.has(createdCriteriaId);

      if (!isRecoveredValue && !isRecoveredWholeMonitor) {
        continue;
      }

      // Only auto-resolve when the creating criteria opted into it.
      if (
        !this.isAutoResolveConfiguredForAlert({
          openAlert: openAlert,
          autoResolveCriteriaInstanceIdAlertIdsDictionary:
            input.autoResolveCriteriaInstanceIdAlertIdsDictionary,
        })
      ) {
        if (input.noteLeftOpen) {
          input.evaluationSummary?.events.push({
            type: "alert-skipped",
            ...EvaluationEventSeries.of(fingerprint),
            ...EvaluationEventText.from({
              title: translatableSentence("Alert left open: {{title}}", {
                title: String(openAlert.title || openAlert.id?.toString()),
              }),
              message: translatableSentence(
                "A request reported this alert recovered, but Auto Resolve Alert is off in its criteria, so the alert stays open. Turn on Auto Resolve Alert, under More fields in the criteria's alert, to resolve it on recovery.",
              ),
            }),
            relatedCriteriaId: createdCriteriaId,
            relatedAlertId: openAlert.id?.toString(),
            relatedAlertNumber: openAlert.alertNumber,
            relatedAlertNumberWithPrefix: openAlert.alertNumberWithPrefix,
            relatedAlertCreatedAt: openAlert.createdAt,
            at: OneUptimeDate.getCurrentDate(),
          });
        }

        continue;
      }

      if (seriesLeft && seriesLeft.length > 0) {
        // OneUptime's own record of what it stands for: nobody is told.
        await AlertService.updateOneById({
          id: openAlert.id!,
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

      await this.resolveOpenAlert({
        openAlert: openAlert,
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
        type: "alert-resolved",
        ...EvaluationEventSeries.of(fingerprint),
        ...EvaluationEventText.from({
          title: translatableSentence("Alert resolved: {{title}}", {
            title: String(openAlert.title || openAlert.id?.toString()),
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
                    "Alert auto-resolved because the incoming payload reported this key as resolved.",
                  )
              : translatableSentence(
                  "Alert auto-resolved because a request with no value to group by reported recovered.",
                ),
        }),
        relatedAlertId: openAlert.id?.toString(),
        relatedAlertNumber: openAlert.alertNumber,
        relatedAlertNumberWithPrefix: openAlert.alertNumberWithPrefix,
        at: OneUptimeDate.getCurrentDate(),
      });
    }
  }

  @CaptureSpan()
  public static async criteriaMetCreateAlertsAndUpdateMonitorStatus(input: {
    criteriaInstance: MonitorCriteriaInstance;
    monitor: Monitor;
    dataToProcess: DataToProcess;
    rootCause: string;
    autoResolveCriteriaInstanceIdAlertIdsDictionary: Dictionary<Array<string>>;
    evaluationSummary?: MonitorEvaluationSummary | undefined;
    /**
     * The Monitor Summary as it stood at this evaluation, captured by
     * MonitorSummaryCapture before this call. Stored on every alert
     * created below so the alert page can render the same card the
     * monitor page shows, long after the monitor log has aged out.
     */
    monitorSummary?: MonitorSummarySnapshot | null | undefined;
    /*
     * The same, built the first time an alert is really created, once for
     * every record of the evaluation (MonitorResource): used when no
     * monitorSummary is passed.
     */
    getMonitorSummary?:
      | (() => Promise<MonitorSummarySnapshot | null>)
      | undefined;
    /**
     * The evaluation details of the criteria this call acts on, built
     * the first time an alert is really created
     * (MonitorEvaluationDetailsCapture). Stored on every alert the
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
    matchesPerSeries?: Array<PerSeriesCriteriaMatch> | undefined;
    /**
     * The still-open alerts, when the caller has already run the
     * resolve pass itself.
     *
     * A single evaluation can fan out across several matching criteria
     * (host A critical while host B is only warning). The resolve pass
     * has to run exactly once, with every criteria's breaching set in
     * hand — running it once per criteria would let each criteria
     * absence-resolve the others' alerts. So MonitorResource runs it up
     * front and hands the survivors here.
     */
    openAlerts?: Array<Alert> | undefined;
    /**
     * Per-criteria breaching fingerprints, forwarded to the resolve pass
     * when this method runs it itself. See
     * checkOpenAlertsAndCloseIfResolved.
     */
    breachingSeriesFingerprintsByCriteriaId?:
      | Dictionary<Set<string>>
      | undefined;
    /**
     * Series fingerprints whose underlying resource is inside an
     * ongoing scheduled maintenance window. Alerts for these series are
     * suppressed at creation time even though the monitor keeps
     * evaluating. See MonitorMaintenanceSuppression.
     */
    suppressedSeriesFingerprints?: Set<string> | undefined;
    /**
     * Alert-dependency suppression: when set and isSuppressed, a parent
     * monitor this monitor depends on is currently in a suppressing
     * status, so ALL alert creation for this evaluation is skipped. Only
     * creation — already-open alerts still follow the normal resolve
     * path above. See MonitorDependencySuppression.
     */
    dependencySuppression?: DependencySuppressionResult | undefined;
    /**
     * Event-driven monitors (incoming-request / webhook fan-out) must not
     * use the metric snapshot model where a series absent from this tick's
     * breaching set is auto-resolved — a single webhook only describes the
     * keys in that payload, so absence is not recovery. When true, the
     * per-series absence-resolve pass is skipped; those alerts are resolved
     * explicitly elsewhere (see IncomingRequestIncidentGrouping +
     * resolveSeriesAlertsByFingerprint). Per-key create + dedupe still run.
     */
    disableSeriesAbsenceResolution?: boolean | undefined;
    /*
     * Called before each write: throws, and so stops the evaluation, once
     * its monitor's lock is lost (MonitorEvaluationLock, #10108).
     */
    keepEvaluationLock?: (() => Promise<void>) | undefined;
  }): Promise<void> {
    const alertLogAttributes: LogAttributes = {
      projectId: input.monitor.projectId?.toString(),
    };

    // check open alerts
    logger.debug(
      `${input.monitor.id?.toString()} - Check open alerts.`,
      alertLogAttributes,
    );

    const breachingSeriesFingerprints: Set<string> | undefined =
      input.matchesPerSeries && !input.disableSeriesAbsenceResolution
        ? new Set<string>(
            input.matchesPerSeries.map((m: PerSeriesCriteriaMatch) => {
              return m.fingerprint;
            }),
          )
        : undefined;

    // check active alerts and if there are open alerts, do not cretae anothr alert.
    const openAlerts: Array<Alert> =
      input.openAlerts !== undefined
        ? input.openAlerts
        : await this.checkOpenAlertsAndCloseIfResolved({
            monitorId: input.monitor.id!,
            projectId: input.monitor.projectId!,
            autoResolveCriteriaInstanceIdAlertIdsDictionary:
              input.autoResolveCriteriaInstanceIdAlertIdsDictionary,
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

    if (!input.criteriaInstance.data?.createAlerts) {
      return;
    }

    /*
     * Checked once, up front. It used to be tested deep inside the
     * template x series loops with a `return`, which on a grouped
     * monitor abandoned every series after the first.
     */
    if (DisableAutomaticAlertCreation) {
      input.evaluationSummary?.events.push({
        type: "alert-skipped",
        ...EvaluationEventText.from({
          title: translatableSentence("Alert creation skipped"),
          message: translatableSentence(
            "Automatic alert creation is disabled by environment configuration.",
          ),
        }),
        relatedCriteriaId: input.criteriaInstance.data?.id,
        at: OneUptimeDate.getCurrentDate(),
      });

      return;
    }

    /*
     * Alert-dependency suppression: a parent monitor is in a suppressing
     * status (offline by default), so skip creating any alert for this
     * evaluation. Placed after the open-alert resolve pass above on
     * purpose — an alert raised before the parent went down must still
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
        `${input.monitor.id?.toString()} - Skipping alert creation: ${suppressionReason}.`,
        alertLogAttributes,
      );

      input.evaluationSummary?.events.push({
        type: "alert-skipped",
        ...EvaluationEventText.from({
          title: translatableSentence("Alert suppressed by monitor dependency"),
          message: translatableSentence(
            "Skipped creating alerts because {{reason}}. This monitor's status still updates normally; open alerts still auto-resolve.",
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
     * Overview > Linked Resources), so every alert created below is
     * attached to them. Series labels cannot supply this: they only exist
     * for grouped criteria, and most monitors (every shipped Host/Docker/
     * Podman template, all Logs/Traces/Exceptions monitors) are ungrouped.
     * Each is read only once an alert is really being created - a monitor
     * that stays down keeps evaluating with its alert already open - and
     * once for every incident and alert of the evaluation
     * (MonitorRecordResources).
     */
    const recordResources: MonitorRecordResources =
      input.recordResources ||
      MonitorResourceContextUtil.forEvaluation({ monitor: input.monitor });

    /*
     * `undefined` matchesPerSeries → legacy single-alert path. A defined
     * (even empty) array → per-series mode: iterate exactly the matches.
     * An empty array therefore creates nothing — used by a grouped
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
     * lazily on first alert creation and reused for the rest of the
     * evaluation — the device is configured per monitor step, so it is
     * constant across the criteria/series loops below. Merged into every
     * created alert's owners alongside the criteria-configured ones.
     */
    let networkDeviceOwners: NetworkDeviceOwners | null = null;

    /*
     * This criteria's open alerts by their series (undefined: the whole
     * monitor's), the first of each in the order they were read - the one a
     * search of the list for the series met first. Read once: a grouped
     * monitor's series were each searched for in every open alert (#10108).
     */
    const criteriaId: string | undefined =
      input.criteriaInstance.data?.id?.toString() || undefined;
    const openAlertsBySeries: Map<string | undefined, Alert> = new Map<
      string | undefined,
      Alert
    >();

    for (const alert of openAlerts) {
      const seriesKey: string | undefined =
        alert.seriesFingerprint || undefined;

      if (
        (alert.createdCriteriaId || undefined) === criteriaId &&
        !openAlertsBySeries.has(seriesKey)
      ) {
        openAlertsBySeries.set(seriesKey, alert);
      }
    }

    /*
     * And each series an open alert of this criteria stands for, beside
     * the others past the alerts an evaluation opens at once
     * (MonitorSeriesRollup): open as if it had its own, which comes first.
     */
    for (const alert of openAlerts) {
      if ((alert.createdCriteriaId || undefined) !== criteriaId) {
        continue;
      }

      for (const fingerprint of MonitorSeriesRollup.getRolledUpFingerprints(
        alert,
      )) {
        if (!openAlertsBySeries.has(fingerprint)) {
          openAlertsBySeries.set(fingerprint, alert);
        }
      }
    }

    /*
     * The resources of every series this pass will open an alert for, read
     * together before it: one read per resource kind, where each series
     * used to read its own (#10315). A series the pass skips after all
     * costs nothing more, and one it opens that this did not foresee reads
     * its own, as before.
     */
    if ((input.criteriaInstance.data?.alerts || []).length > 0) {
      await recordResources.seriesResources.resolve(
        await this.getLabelsOfSeriesToOpen({
          seriesToProcess: seriesToProcess,
          openAlertsBySeries: openAlertsBySeries,
          suppressedSeriesFingerprints: input.suppressedSeriesFingerprints,
          dependencySuppression: input.dependencySuppression,
        }),
      );
    }

    for (const criteriaAlert of input.criteriaInstance.data?.alerts || []) {
      /*
       * At most MAX_SERIES_RECORDS_PER_EVALUATION series open an alert of
       * this template here; those past them are held back, and one more
       * alert, opened after the others, stands for them all
       * (MonitorSeriesRollup, #12327).
       */
      const rollup: MonitorSeriesRollup = new MonitorSeriesRollup();

      for (const seriesMatch of rollup.over(seriesToProcess)) {
        // Outside the catch below: a lost lock stops every series.
        await input.keepEvaluationLock?.();

        try {
          // The series held back, when this is the alert that stands for them.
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
           * Per-series scheduled-maintenance suppression: skip creating an
           * alert for a series whose resource is inside an ongoing
           * maintenance window. Other series on the same monitor are
           * unaffected. Only *new* creation is suppressed — existing open
           * alerts follow the normal resolve path. The alert for the series
           * held back is past this: each of them was looked at already.
           */
          if (
            !rolledUpSeries &&
            seriesFingerprint &&
            input.suppressedSeriesFingerprints?.has(seriesFingerprint)
          ) {
            logger.debug(
              `${input.monitor.id?.toString()} - Skipping alert for series ${seriesFingerprint}: its resource is under an active scheduled maintenance window.`,
              alertLogAttributes,
            );

            input.evaluationSummary?.events.push({
              type: "alert-skipped",
              ...EvaluationEventSeries.of(seriesFingerprint),
              ...EvaluationEventText.from({
                title: translatableSentence(
                  "Alert suppressed by scheduled maintenance",
                ),
                message: translatableSentence(
                  "Skipped creating an alert because the resource for this series is under an active scheduled maintenance window.",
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
              labels: seriesMatch?.labels,
            })
          ) {
            input.evaluationSummary?.events.push({
              type: "alert-skipped",
              ...EvaluationEventSeries.of(seriesFingerprint),
              ...EvaluationEventText.from({
                title: translatableSentence(
                  "Alert suppressed by monitor dependency",
                ),
                message: translatableSentence(
                  "Skipped creating an alert for this series because {{reason}}. This monitor's status still updates normally; open alerts still auto-resolve.",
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
           * Mirror the create path: `createdCriteriaId` is only set when the
           * criteria has an `id`. Guard the `.toString()` with `?.` (a criteria
           * with a missing id otherwise threw "Cannot read properties of
           * undefined (reading 'toString')" and failed the queue job every
           * cycle) and normalise both sides to `undefined` on missing so dedupe
           * stays correct instead of creating a duplicate alert each cycle.
           */
          const alreadyOpenAlert: Alert | undefined =
            openAlertsBySeries.get(seriesFingerprint);

          const hasAlreadyOpenAlert: boolean = Boolean(alreadyOpenAlert);

          logger.debug(
            `${input.monitor.id?.toString()} - Open Alert ${alreadyOpenAlert?.id?.toString()}`,
            alertLogAttributes,
          );

          logger.debug(
            `${input.monitor.id?.toString()} - Has open alert ${hasAlreadyOpenAlert}`,
            alertLogAttributes,
          );

          if (hasAlreadyOpenAlert) {
            const renderedAlertTitle: string =
              alreadyOpenAlert?.title || criteriaAlert.title;

            /*
             * The open alert that blocks this one is the one for this
             * criteria AND this series. Name the series, or "for this
             * criteria" reads as if one disk's open alert held back the
             * alerts of every other disk on the host.
             */
            const seriesSummary: string =
              SeriesLabelDisplay.buildInlineSummary(seriesLabels);

            input.evaluationSummary?.events.push({
              type: "alert-skipped",
              ...EvaluationEventSeries.of(seriesFingerprint),
              ...EvaluationEventText.from({
                title: translatableSentence("Alert already active: {{title}}", {
                  title: String(renderedAlertTitle),
                }),
                message: seriesSummary
                  ? translatableSentence(
                      "Skipped creating a new alert because an active alert exists for this criteria and series ({{series}}).",
                      { series: seriesSummary },
                    )
                  : translatableSentence(
                      "Skipped creating a new alert because an active alert exists for this criteria.",
                    ),
              }),
              relatedCriteriaId: input.criteriaInstance.data?.id,
              relatedAlertId: alreadyOpenAlert?.id?.toString(),
              relatedAlertNumber: alreadyOpenAlert?.alertNumber,
              relatedAlertNumberWithPrefix:
                alreadyOpenAlert?.alertNumberWithPrefix,
              relatedAlertCreatedAt: alreadyOpenAlert?.createdAt,
              at: OneUptimeDate.getCurrentDate(),
            });
            continue;
          }

          // Past the limit: held back, for the alert that stands for the rest.
          if (rollup.holdsBack(seriesMatch)) {
            continue;
          }

          // create alert here.

          logger.debug(
            `${input.monitor.id?.toString()} - Create alert.`,
            alertLogAttributes,
          );

          const alert: Alert = new Alert();
          /*
           * What an Exceptions monitor's alert can say of the exceptions
           * it is about (#12517): read now that it is really opened, only
           * when its templates name them, once for every record of this
           * check. [] for any other monitor.
           */
          const exceptions: Awaited<
            ReturnType<typeof ExceptionMonitorTemplateExceptions.read>
          > = await ExceptionMonitorTemplateExceptions.read({
            dataToProcess: input.dataToProcess,
            criteriaInstance: input.criteriaInstance,
            templates: [
              criteriaAlert.title,
              criteriaAlert.description,
              criteriaAlert.remediationNotes,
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
           * The alert for the series held back is rendered as if for the
           * whole monitor. What its templates would say only of one series
           * is said of the first of them instead (MonitorSeriesRollup,
           * #12730), from what that series' own alert would be rendered
           * with.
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
           * series it is about (MonitorRecordText, as MonitorIncident
           * renders it).
           *
           * The criteria title is one fixed string shared by every
           * series on the monitor, so without the enricher a cluster
           * with fifty saturated pods produced fifty alerts whose
           * titles were character-for-character identical - and the
           * alert list, the Slack message and the phone notification
           * all showed the same undifferentiated line. The enricher is
           * a no-op when the monitor is not grouped, and when the
           * rendered text already names the series (because the user
           * put `{{seriesResourceSuffix}}` or the raw label variables
           * in their own template).
           */
          const text: MonitorRecordTextResult = MonitorRecordText.render({
            titleTemplate: criteriaAlert.title,
            descriptionTemplate: criteriaAlert.description,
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
             * AlertService requires a non-blank title. Throwing here would fail
             * the entire probe/telemetry ingest or stale-poll job — retrying
             * forever over a misconfiguration the worker cannot fix (such as a
             * recovery criteria left with Create Alerts enabled and an empty
             * title). Skip this alert and log instead, matching missing severity.
             */
            logger.error(
              `${input.monitor.id?.toString()} - Cannot create alert: rendered alert title is blank for criteria "${
                input.criteriaInstance.data?.name
              }". Skipping alert creation.`,
            );

            input.evaluationSummary?.events.push({
              type: "alert-skipped",
              ...EvaluationEventSeries.of(seriesFingerprint),
              ...EvaluationEventText.from({
                title: translatableSentence("Alert creation skipped"),
                message: translatableSentence(
                  "Skipped creating an alert because the alert title is blank.",
                ),
              }),
              relatedCriteriaId: input.criteriaInstance.data?.id,
              at: OneUptimeDate.getCurrentDate(),
            });
            continue;
          }

          /*
           * The alert for the series held back says how many, and names
           * them - never a series' placeholder as written (#12730).
           */
          alert.title = rolledUpSeries
            ? MonitorSeriesRollup.buildTitle({
                title: text.title,
                seriesCount: rolledUpSeries.length,
                titleTemplate: criteriaAlert.title,
                criteriaName: input.criteriaInstance.data?.name,
                monitorName: input.monitor.name,
              })
            : text.title;
          alert.description = rolledUpSeries
            ? MonitorSeriesRollup.buildDescription({
                description: text.description,
                rolledUpSeries: rolledUpSeries,
                recordKind: "alert",
                descriptionTemplate: criteriaAlert.description,
                descriptionForFirstSeries: firstSeriesStorageMap
                  ? MonitorTemplateUtil.processMarkdownTemplateString({
                      value: criteriaAlert.description,
                      storageMap: firstSeriesStorageMap,
                    })
                  : "",
              })
            : text.description;

          /*
           * A criteria severity belonging to *another* project is rejected by
           * AlertService on create. Throwing here would fail the whole
           * probe/telemetry ingest job for this monitor, so treat it as
           * "missing" and fall back to this project's own default — which is
           * also what stops the bad id spreading onto new alerts. See the same
           * fallback in MonitorIncident.
           */
          const isCriteriaSeverityUsable: boolean =
            await ProjectScopedReferenceValidator.isUsableInProject({
              projectId: input.monitor.projectId!,
              id: criteriaAlert.alertSeverityId,
              service: AlertSeverityService,
            });

          if (
            criteriaAlert.alertSeverityId?.toString() &&
            !isCriteriaSeverityUsable
          ) {
            logger.error(
              `${input.monitor.id?.toString()} - Criteria "${
                input.criteriaInstance.data?.name
              }" references alert severity ${criteriaAlert.alertSeverityId.toString()}, which does not belong to project ${input.monitor.projectId?.toString()}. Falling back to this project's default severity.`,
            );
          }

          if (!isCriteriaSeverityUsable) {
            // pick the critical criteria.

            const severity: AlertSeverity | null =
              await AlertSeverityService.findOneBy({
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
               * The project has no alert severity configured. Throwing here
               * would fail the entire probe/telemetry ingest job — which
               * then retries forever over a misconfiguration the worker
               * cannot fix, and takes every other series on this monitor
               * down with it. Skip this alert and log instead, exactly as
               * the incident path does.
               */
              logger.error(
                `${input.monitor.id?.toString()} - Cannot create alert: project ${input.monitor.projectId?.toString()} has no alert severity configured. Skipping alert creation for criteria "${
                  input.criteriaInstance.data?.name
                }".`,
              );

              input.evaluationSummary?.events.push({
                type: "alert-skipped",
                ...EvaluationEventSeries.of(seriesFingerprint),
                ...EvaluationEventText.from({
                  title: translatableSentence("Alert creation skipped"),
                  message: translatableSentence(
                    "Skipped creating an alert because the project has no alert severity configured.",
                  ),
                }),
                relatedCriteriaId: input.criteriaInstance.data?.id,
                at: OneUptimeDate.getCurrentDate(),
              });
              continue;
            }

            alert.alertSeverityId = severity.id!;
          } else {
            alert.alertSeverityId = criteriaAlert.alertSeverityId!;
          }

          alert.monitor = input.monitor;
          alert.projectId = input.monitor.projectId!;
          alert.rootCause = seriesRootCause;
          /*
           * The jsonb columns below get storable copies: one NUL in the
           * check's payload (a binary response body, a webhook field) would
           * otherwise make Postgres refuse the insert, and the alert would
           * never open. Inputs stay as they are - they are still being read
           * for this and the next alert.
           */
          /*
           * Redacted as the monitor's own log is, and without its body and
           * headers when the monitor keeps no response content
           * (MonitorRecordEvidence). An alert about one series keeps that
           * series, never the whole evaluation, and no check is kept past
           * its size limit (MonitorStoredCheck, #9189).
           */
          alert.createdStateLog = MonitorStoredCheck.toStoredCheck({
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
           * Same capture on every alert this evaluation opens - they all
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
            alert.monitorSummary = serializedMonitorSummary;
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
              alert.evaluationDetails = evaluationDetails;
            }
          }

          if (input.criteriaInstance.data?.id) {
            alert.createdCriteriaId = input.criteriaInstance.data.id.toString();
          }

          if (seriesFingerprint) {
            alert.seriesFingerprint = seriesFingerprint;
          }

          if (rolledUpSeries) {
            alert.rolledUpSeriesFingerprints = rolledUpSeries.map(
              (series: PerSeriesCriteriaMatch): string => {
                return series.fingerprint;
              },
            );
          }

          if (seriesLabels && Object.keys(seriesLabels).length > 0) {
            alert.seriesLabels = toStorableJson(seriesLabels);

            /*
             * Attach every resource this series identifies — host, docker
             * host, podman host, k8s cluster, service, storage array, and
             * the Proxmox / VMware vCenter / Ceph / Swarm / IoT clusters —
             * resolved from the shared label
             * key map. Same call the incident path makes, so the two can't
             * drift apart again. Read with the pass's other series, above.
             */
            await recordResources.seriesResources.linkSeriesResourcesToModel({
              model: alert,
              // A PromQL series by its attributes, not its labels (#10559).
              seriesLabels:
                SeriesResourceLabels.identityOf(seriesMatch!) || seriesLabels,
            });
          }

          /*
           * Deterministic resource link from the monitor's step config
           * (resolved once above). For most monitor types this — not the
           * label path above — is what makes the per-resource Activity
           * tabs and badge counts see monitor-created alerts, because
           * their criteria are ungrouped and emit no series labels at
           * all. Runs for both grouped and ungrouped alerts, and merges
           * with whatever the labels resolved.
           */
          SeriesResourceLinker.attachResolvedResources({
            model: alert,
            resolved: await recordResources.getResourceContext(),
          });

          // And what the monitor was linked to by hand, merged the same way.
          SeriesResourceLinker.attachResolvedResources({
            model: alert,
            resolved: await recordResources.getLinkedResources(),
          });

          // What a part of an OpenStack cloud takes with it, and whose that is.
          const openStackSeries: OpenStackSeriesDescription =
            await OpenStackAlertContext.describeSeries({
              description: alert.description,
              projectId: input.monitor.projectId!,
              clouds: alert.openStackClouds,
              seriesLabels: seriesLabels,
              monitorSteps: input.monitor.monitorSteps,
            });

          if (openStackSeries.description !== undefined) {
            alert.description = openStackSeries.description;
          }

          const openStackRules: OpenStackScopedRulesMatch =
            await OpenStackScopedRules.read({
              projectId: input.monitor.projectId!,
              openStackCloudId: openStackSeries.openStackCloudId,
              reached: openStackSeries.reached,
            });

          /*
           * On-call policies and labels from the criteria. AlertService
           * rejects any that belong to another project or no longer exist,
           * and monitorSteps can still hold such ids (see the severity above).
           * Drop those here rather than fail the alert for this series; a
           * criteria with a stale policy still pages its remaining ones.
           */
          const onCallPolicyIds: Array<ObjectID | string> =
            await this.getCriteriaIdsUsableInProject({
              monitor: input.monitor,
              criteriaName: input.criteriaInstance.data?.name,
              modelName: "on-call policy",
              ids: criteriaAlert.onCallPolicyIds,
              service: OnCallDutyPolicyService,
            });

          alert.onCallDutyPolicies = onCallPolicyIds.map(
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
              ids: criteriaAlert.labelIds,
              service: LabelService,
            });

          alert.labels = labelIds.map((id: ObjectID | string) => {
            const label: Label = new Label();
            label._id = id.toString();
            return label;
          });

          OpenStackScopedRules.addLabels(alert, openStackRules);

          alert.isCreatedAutomatically = true;

          if (criteriaAlert.isPrivate === true) {
            alert.isPrivate = true;
          }

          if (input.props.telemetryQuery) {
            alert.telemetryQuery = input.props.telemetryQuery;
          }

          if (
            input.dataToProcess &&
            (input.dataToProcess as ProbeMonitorResponse).probeId
          ) {
            alert.createdByProbeId = (
              input.dataToProcess as ProbeMonitorResponse
            ).probeId;
          }

          if (criteriaAlert.remediationNotes) {
            const notes: string =
              MonitorTemplateUtil.processMarkdownTemplateString({
                value: criteriaAlert.remediationNotes,
                storageMap,
              });

            alert.remediationNotes = rolledUpSeries
              ? MonitorSeriesRollup.buildRemediationNotes({
                  notes: notes,
                  notesTemplate: criteriaAlert.remediationNotes,
                  notesForFirstSeries: firstSeriesStorageMap
                    ? MonitorTemplateUtil.processMarkdownTemplateString({
                        value: criteriaAlert.remediationNotes,
                        storageMap: firstSeriesStorageMap,
                      })
                    : "",
                  rolledUpSeries: rolledUpSeries,
                })
              : notes;
          }

          /*
           * A data alert whose cause is already open upstream - on a table
           * its table is built from, say - is that alert's consequence: it
           * starts acknowledged, so nobody is paged twice for one problem
           * (DataAlertCause). Never in the way of the alert itself.
           */
          let dataSubject: DataAlertSubject | null = null;
          let dataCause: Alert | null = null;

          try {
            dataSubject = await DataAlertCause.getSubject({
              projectId: input.monitor.projectId!,
              monitorSteps: input.monitor.monitorSteps,
              seriesLabels: seriesLabels || null,
            });

            dataCause = dataSubject
              ? await DataAlertCause.findCause({
                  projectId: input.monitor.projectId!,
                  subject: dataSubject,
                })
              : null;

            const acknowledgedStateId: ObjectID | null = dataCause
              ? await DataAlertCause.getAcknowledgedStateId(
                  input.monitor.projectId!,
                )
              : null;

            if (acknowledgedStateId) {
              alert.currentAlertStateId = acknowledgedStateId;
            }
          } catch (error) {
            logger.error(
              `${input.monitor.id?.toString()} - Could not look for the upstream cause of a data alert.`,
              alertLogAttributes,
            );
            logger.error(error, alertLogAttributes);
          }

          /*
           * Its owners: those the criteria names, merged (deduped) with the
           * owners of the network device this monitor watches, so device
           * ownership flows into the alerts its monitor raises. Read before
           * the create, which hands them over. Should the device's not be
           * read, it opens with the criteria's.
           */
          if (networkDeviceOwners === null) {
            networkDeviceOwners = await this.readNetworkDeviceOwners({
              monitor: input.monitor,
              dataToProcess: input.dataToProcess,
              logAttributes: alertLogAttributes,
            });
          }

          const ownerUserIds: Array<ObjectID> = this.mergeOwnerIds(
            criteriaAlert.ownerUserIds || [],
            networkDeviceOwners?.ownerUserIds || [],
          );

          const ownerTeamIds: Array<ObjectID> = this.mergeOwnerIds(
            criteriaAlert.ownerTeamIds || [],
            networkDeviceOwners?.ownerTeamIds || [],
          );

          /*
           * What the monitor adds to the alert goes with its create, and the
           * alert's first steps add it - here, or in its follow-up job should
           * this server stop first - so that a stop right after the create
           * loses none of it (#12533): its owners, notified, whom its owners'
           * "Alert Created" notification waits for
           * (CreatedNotificationHold), and the rest (MonitorCreateAdditions):
           * what the rules on an OpenStack project or domain add, and what a
           * data alert is about, with its data asset's owners.
           */
          const createBy: CreateBy<Alert> = {
            data: alert,
            miscDataProps: {
              ...HandedOverOwners.toMiscDataProps({
                userIds: ownerUserIds,
                teamIds: ownerTeamIds,
              }),
              ...MonitorCreateAdditionsUtil.toMiscDataProps({
                openStackRules: openStackRules,
                ...(dataSubject
                  ? {
                      dataAlert: {
                        dataAssetId:
                          dataSubject.dataAssetId?.toString() || null,
                        dataPipelineId:
                          dataSubject.dataPipelineId?.toString() || null,
                        dataStoreId:
                          dataSubject.dataStoreId?.toString() || null,
                        causeAlertId: dataCause?.id?.toString() || null,
                      },
                    }
                  : {}),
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
          const createdAlert: Alert =
            await OnCallPageTiming.runAsMonitorTriggered(
              {
                dataReceivedAt: OnCallPageTiming.getMonitorDataReceivedAt(
                  input.dataToProcess,
                ),
              },
              (): Promise<Alert> => {
                return AlertService.create(createBy);
              },
            );

          /*
           * An open alert this monitor's criteria raised: what was known
           * of its open alerts no longer counts, so the next result reads
           * them - and resolves this one when it recovers
           * (MonitorOpenRecords). AlertService's own update hook says the same
           * once the alert's state is set; this says it before anything
           * else can go wrong.
           */
          await MonitorOpenRecords.forgetMonitors([input.monitor.id]);

          input.evaluationSummary?.events.push({
            type: "alert-created",
            ...EvaluationEventSeries.of(seriesFingerprint),
            ...EvaluationEventText.from({
              title: translatableSentence("Alert created: {{title}}", {
                title: String(createdAlert.title || criteriaAlert.title),
              }),
              message: rolledUpSeries
                ? translatableSentence(
                    'Alert triggered from criteria "{{criteria}}" for {{count}} more series: an evaluation opens at most {{limit}} alerts of a criteria at once, and this one stands for the rest.',
                    {
                      criteria: EvaluationEventText.criteriaName(
                        input.criteriaInstance.data?.name,
                      ),
                      count: rolledUpSeries.length,
                      limit: MAX_SERIES_RECORDS_PER_EVALUATION,
                    },
                  )
                : translatableSentence(
                    'Alert triggered from criteria "{{criteria}}".',
                    {
                      criteria: EvaluationEventText.criteriaName(
                        input.criteriaInstance.data?.name,
                      ),
                    },
                  ),
            }),
            relatedCriteriaId: input.criteriaInstance.data?.id,
            relatedAlertId: createdAlert.id?.toString(),
            relatedAlertNumber: createdAlert.alertNumber,
            relatedAlertNumberWithPrefix: createdAlert.alertNumberWithPrefix,
            at: createdAlert.createdAt || OneUptimeDate.getCurrentDate(),
          });
        } catch (err) {
          /*
           * One series must not take the rest of the fleet down with it.
           * Everything below this loop happens per host/container/key and
           * touches the database; an error thrown from here used to
           * propagate out of MonitorResource (which has no catch, only a
           * `finally` that releases the lock) and abandon every series
           * after the failing one, plus the monitor log for the tick.
           */
          // The alert for the series held back is about no one series.
          const failedSeries: string | undefined = rollup.summaryOf(seriesMatch)
            ? undefined
            : seriesMatch?.fingerprint;

          logger.error(
            `${input.monitor.id?.toString()} - Failed to create alert${
              failedSeries ? ` for series ${failedSeries}` : ""
            }.`,
          );
          logger.error(err);

          // The error is said as it was thrown, in English.
          const error: string =
            err instanceof Error ? err.message : String(err);

          input.evaluationSummary?.events.push({
            type: "alert-skipped",
            ...EvaluationEventSeries.of(failedSeries),
            ...EvaluationEventText.from({
              title: translatableSentence("Alert creation failed"),
              message: failedSeries
                ? translatableSentence(
                    "Could not create an alert for series {{series}}: {{error}}",
                    { series: failedSeries, error: error },
                  )
                : translatableSentence("Could not create an alert: {{error}}", {
                    error: error,
                  }),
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
   * The labels of each series the create pass will open an alert for: one
   * not under a maintenance window or a parent's suppression, with no alert
   * of this criteria open, and within the alerts the pass opens at once
   * (MonitorSeriesRollup) - of those, each with labels. The pass decides
   * again, series by series; this only says whose resources to read before
   * it (#10315). Hands the event loop back between series, as the pass does.
   */
  private static async getLabelsOfSeriesToOpen(input: {
    seriesToProcess: Array<PerSeriesCriteriaMatch | undefined>;
    openAlertsBySeries: Map<string | undefined, Alert>;
    suppressedSeriesFingerprints?: Set<string> | undefined;
    dependencySuppression?: DependencySuppressionResult | undefined;
  }): Promise<Array<JSONObject>> {
    const budget: EventLoopBudget = new EventLoopBudget();
    const labelsToOpen: Array<JSONObject> = [];
    let seriesToOpen: number = 0;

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
        }) ||
        input.openAlertsBySeries.has(seriesMatch.fingerprint)
      ) {
        continue;
      }

      // The pass holds back the rest; their resources are never read.
      if (seriesToOpen >= MAX_SERIES_RECORDS_PER_EVALUATION) {
        break;
      }

      seriesToOpen++;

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
          )}, which does not exist in project ${input.monitor.projectId?.toString()}. Creating the alert without it.`,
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
   * alerts' owners. Null when they could not be read: the alert opens with
   * its criteria's owners, and the next one reads them again.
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
        `${data.monitor.id?.toString()} - Could not read the owners of the network device this monitor watches. Its alert opens with its criteria's owners: ${error}`,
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

  private static async resolveOpenAlert(input: {
    openAlert: Alert;
    rootCause: string;
    dataToProcess:
      | ProbeMonitorResponse
      | IncomingMonitorRequest
      | DataToProcess;
    keepResponseContent?: boolean | undefined;
    monitorStep?: MonitorStep | undefined;
  }): Promise<void> {
    const resolvedStateId: ObjectID =
      await AlertStateTimelineService.getResolvedStateIdForProject(
        input.openAlert.projectId!,
      );

    const alertStateTimeline: AlertStateTimeline = new AlertStateTimeline();
    alertStateTimeline.alertId = input.openAlert.id!;
    alertStateTimeline.alertStateId = resolvedStateId;
    alertStateTimeline.projectId = input.openAlert.projectId!;

    if (input.rootCause) {
      alertStateTimeline.rootCause =
        "Alert autoresolved because autoresolve is set to true in monitor criteria. " +
        input.rootCause;
    }

    if (input.dataToProcess) {
      /*
       * Redacted, storable and bounded, as createdStateLog above: the
       * resolving series only, when the alert is about one.
       */
      alertStateTimeline.stateChangeLog = MonitorStoredCheck.toStoredCheck({
        dataToProcess: input.dataToProcess as DataToProcess,
        keepResponseContent: input.keepResponseContent !== false,
        monitorStep: input.monitorStep,
        seriesFingerprint: input.openAlert.seriesFingerprint,
      });
    }

    try {
      await AlertStateTimelineService.create({
        data: alertStateTimeline,
        props: {
          isRoot: true,
        },
      });
    } catch (err) {
      /*
       * Idempotent concurrency race: two evaluations for the same monitor
       * (e.g. the explicit per-key resolveSeriesAlertsByFingerprint path and
       * the checkOpenAlertsAndCloseIfResolved path) can both decide to resolve
       * the same open alert near-simultaneously. The loser's onBeforeCreate
       * dedupe throws this exact BadDataException. Treat as a no-op at debug
       * level instead of failing the queue job. Mirrors resolveOpenIncident.
       */
      if (
        err instanceof BadDataException &&
        err.message === "Alert state cannot be same as previous state."
      ) {
        logger.debug(
          `${input.openAlert.id?.toString()} - Alert already in resolved state; skipping duplicate state timeline (concurrent race).`,
        );
      } else {
        throw err;
      }
    }
  }

  /**
   * Is `openAlert`'s series still breaching the criteria that raised it?
   *
   * Prefers the per-criteria dictionary, which answers the question for
   * the criteria that actually owns this alert. The single-set fallback
   * only knows the winning criteria's breaches, so it has to approximate
   * with `createAlerts` — a criteria that creates no alerts is a
   * recovery criteria whose "matches" are healthy series, and counting
   * those as breaches would pin an offline alert open forever.
   */
  private static isSeriesStillBreaching(input: {
    openAlert: Alert;
    criteriaInstance: MonitorCriteriaInstance | null;
    openSeriesFingerprint: string;
    breachingSeriesFingerprints: Set<string>;
    breachingSeriesFingerprintsByCriteriaId?:
      | Dictionary<Set<string>>
      | undefined;
  }): boolean {
    const owningCriteriaId: string | undefined =
      input.openAlert.createdCriteriaId?.toString() || undefined;

    if (input.breachingSeriesFingerprintsByCriteriaId && owningCriteriaId) {
      return Boolean(
        input.breachingSeriesFingerprintsByCriteriaId[owningCriteriaId]?.has(
          input.openSeriesFingerprint,
        ),
      );
    }

    const matchedCriteriaCreatesAlerts: boolean =
      input.criteriaInstance?.data?.createAlerts === true;

    return (
      matchedCriteriaCreatesAlerts &&
      input.breachingSeriesFingerprints.has(input.openSeriesFingerprint)
    );
  }

  private static wasCriteriaEvaluated(input: {
    openAlert: Alert;
    breachingSeriesFingerprintsByCriteriaId: Dictionary<Set<string>>;
  }): boolean {
    const owningCriteriaId: string | undefined =
      input.openAlert.createdCriteriaId?.toString() || undefined;

    if (!owningCriteriaId) {
      return true;
    }

    return (
      input.breachingSeriesFingerprintsByCriteriaId[owningCriteriaId] !==
      undefined
    );
  }

  /**
   * Alert auto-resolve lists templates by criteria; the presence of any
   * template for a criteria means "this criteria's alerts are configured
   * to auto-resolve".
   *
   * Turning monitoring off asks the same (MonitorTurnedOff): it resolves
   * exactly the alerts this says the monitor would have resolved.
   */
  public static isAutoResolveConfiguredForAlert(input: {
    openAlert: Alert;
    autoResolveCriteriaInstanceIdAlertIdsDictionary: Dictionary<Array<string>>;
  }): boolean {
    const createdCriteriaId: string | undefined =
      input.openAlert.createdCriteriaId?.toString() || undefined;

    if (!createdCriteriaId) {
      return false;
    }

    const autoResolveTemplates: Array<string> | undefined =
      input.autoResolveCriteriaInstanceIdAlertIdsDictionary[createdCriteriaId];

    return Boolean(autoResolveTemplates && autoResolveTemplates.length > 0);
  }

  private static shouldCloseAlert(input: {
    openAlert: Alert;
    autoResolveCriteriaInstanceIdAlertIdsDictionary: Dictionary<Array<string>>;
    criteriaInstance: MonitorCriteriaInstance | null; // null if no criteia met.
    breachingSeriesFingerprints?: Set<string> | undefined;
    breachingSeriesFingerprintsByCriteriaId?:
      | Dictionary<Set<string>>
      | undefined;
    disableSeriesAbsenceResolution?: boolean | undefined;
  }): boolean {
    const openSeriesFingerprint: string | undefined =
      input.openAlert.seriesFingerprint || undefined;

    /*
     * Event-driven (incoming-request / webhook) per-key alerts must NEVER
     * be resolved by absence — only explicitly, via
     * resolveSeriesAlertsByFingerprint, when the payload reports the key as
     * recovered. Mirrors MonitorIncident.shouldCloseIncident. Without this
     * guard, a heartbeat-timeout cron tick or a rejected webhook would
     * bulk-resolve all open per-key alerts by absence.
     */
    if (input.disableSeriesAbsenceResolution && openSeriesFingerprint) {
      return false;
    }

    // Per-series mode: this evaluation knows which series are breaching.
    if (input.breachingSeriesFingerprints !== undefined) {
      /*
       * A whole-monitor alert (no fingerprint) on a monitor that now
       * alerts per series. It was raised before the monitor was grouped,
       * and nothing can ever dedupe against it again — every alert from
       * here on carries a fingerprint. Left alone it stays open forever
       * while its replacements come and go. Resolve it, on the same
       * auto-resolve terms as any other alert from its criteria.
       */
      if (!openSeriesFingerprint) {
        if (input.disableSeriesAbsenceResolution) {
          return false;
        }

        return MonitorAlert.isAutoResolveConfiguredForAlert({
          openAlert: input.openAlert,
          autoResolveCriteriaInstanceIdAlertIdsDictionary:
            input.autoResolveCriteriaInstanceIdAlertIdsDictionary,
        });
      }

      /*
       * An alert that stands for many series (MonitorSeriesRollup) stays
       * open while any of them still breaches; one series' alert, while
       * its series does.
       */
      const rolledUpFingerprints: Array<string> =
        MonitorSeriesRollup.getRolledUpFingerprints(input.openAlert);
      const breachingSeriesFingerprints: Set<string> =
        input.breachingSeriesFingerprints;

      const isStillBreaching: (fingerprint: string) => boolean = (
        fingerprint: string,
      ): boolean => {
        return MonitorAlert.isSeriesStillBreaching({
          openAlert: input.openAlert,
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
       * The criteria that raised this alert was not evaluated on this
       * tick at all (disabled, deleted, or the monitor stops at its
       * first match). Absence of a breaching set for it is not evidence
       * of recovery, so leave the alert alone.
       */
      if (
        input.breachingSeriesFingerprintsByCriteriaId &&
        !MonitorAlert.wasCriteriaEvaluated({
          openAlert: input.openAlert,
          breachingSeriesFingerprintsByCriteriaId:
            input.breachingSeriesFingerprintsByCriteriaId,
        })
      ) {
        return false;
      }

      return MonitorAlert.isAutoResolveConfiguredForAlert({
        openAlert: input.openAlert,
        autoResolveCriteriaInstanceIdAlertIdsDictionary:
          input.autoResolveCriteriaInstanceIdAlertIdsDictionary,
      });
    }

    if (
      input.openAlert.createdCriteriaId?.toString() ===
      input.criteriaInstance?.data?.id?.toString()
    ) {
      // same alert active. So, do not close.
      return false;
    }

    // If antoher criteria is active then, check if the alert id is present in the map.

    if (!input.openAlert.createdCriteriaId?.toString()) {
      return false;
    }

    if (
      input.autoResolveCriteriaInstanceIdAlertIdsDictionary[
        input.openAlert.createdCriteriaId?.toString()
      ]
    ) {
      return true;
    }

    return false;
  }
}
