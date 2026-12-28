import OverviewCustomFields from "../../../Components/CustomFields/OverviewCustomFields";
import EventOverviewSkeleton from "../../../Components/EventView/EventOverviewSkeleton";
import DependencySuppressionWarning from "../../../Components/Monitor/DependencySuppressionWarning";
import MonitorConditionWithoutQueryNotice from "../../../Components/Monitor/MonitorConditionWithoutQueryNotice";
import VMwareLegacySwapMonitorNotice from "../../../Components/Monitor/VMwareLegacySwapMonitorNotice";
import MonitorActivityCard from "../../../Components/Monitor/Overview/MonitorActivityCard";
import MonitorConnectionCard from "../../../Components/Monitor/Overview/MonitorConnectionCard";
import MonitorLinkedResourcesCard from "../../../Components/Monitor/Overview/MonitorLinkedResourcesCard";
import MonitorMetricsCard from "../../../Components/Monitor/MetricMonitor/MonitorMetricsCard";
import MonitorManualGuideCard from "../../../Components/Monitor/Overview/MonitorManualGuideCard";
import MonitorOpenWorkCard from "../../../Components/Monitor/Overview/MonitorOpenWorkCard";
import MonitorOverviewDetailsCard from "../../../Components/Monitor/Overview/MonitorOverviewDetailsCard";
import MonitorOverviewHero from "../../../Components/Monitor/Overview/MonitorOverviewHero";
import {
  getTelemetryLastCheckedAt,
  getTelemetryLastCheckedLabel,
  isMonitorScheduled,
  toPresentationInput,
} from "../../../Components/Monitor/Overview/MonitorOverviewInput";
import HeartbeatSweepSchedule from "Common/Utils/Monitor/HeartbeatSweepSchedule";
import MonitorCheckScheduleUtil from "Common/Utils/Monitor/MonitorCheckScheduleUtil";
import MonitorOverviewStatBar from "../../../Components/Monitor/Overview/MonitorOverviewStatBar";
import {
  MonitorOpenWork,
  MonitorOverviewProbeData,
} from "../../../Components/Monitor/Overview/MonitorOverviewTypes";
import MonitorProbesCard from "../../../Components/Monitor/Overview/MonitorProbesCard";
import MonitorResponseTimeCard from "../../../Components/Monitor/Overview/MonitorResponseTimeCard";
import MonitorSeriesCard from "../../../Components/Monitor/Overview/MonitorSeriesCard";
import MonitorSetupCard from "../../../Components/Monitor/Overview/MonitorSetupCard";
import MonitorStatusChangesCard from "../../../Components/Monitor/Overview/MonitorStatusChangesCard";
import MonitorTelemetryPreview from "../../../Components/Monitor/Overview/MonitorTelemetryPreview";
import MonitorUptimeHistoryCard from "../../../Components/Monitor/Overview/MonitorUptimeHistoryCard";
import MonitorWhoIsToldCard from "../../../Components/Monitor/Overview/MonitorWhoIsToldCard";
import { getMonitorPageRoute } from "../../../Components/Monitor/Overview/MonitorOverviewLinks";
import {
  MonitorOverviewStatusReason,
  getMonitorStatusReason,
  isStatusExplained,
} from "../../../Components/Monitor/Overview/MonitorStatusReasonView";
import useMonitorStatusCause, {
  MonitorStatusCause,
} from "../../../Components/Monitor/Overview/useMonitorStatusCause";
import PageMap from "../../../Utils/PageMap";
import MonitorStatusTimeline from "Common/Models/DatabaseModels/MonitorStatusTimeline";
import UsedByCard from "../../../Components/UsedBy/UsedByCard";
import useMonitorOpenWork from "../../../Components/Monitor/Overview/useMonitorOpenWork";
import useMonitorOverviewData, {
  MONITOR_OVERVIEW_NOT_FOUND_MESSAGE,
  MONITOR_OVERVIEW_UPTIME_POLLS_PER_RELOAD,
  UseMonitorOverviewDataResult,
} from "../../../Components/Monitor/Overview/useMonitorOverviewData";
import useMonitorOwners, {
  UseMonitorOwnersResult,
} from "../../../Components/Monitor/Overview/useMonitorOwners";
import useMonitorUptimeSummary, {
  UseMonitorUptimeSummaryResult,
} from "../../../Components/Monitor/Overview/useMonitorUptimeSummary";
import Summary from "../../../Components/Monitor/SummaryView/Summary";
import PageComponentProps from "../../PageComponentProps";
import MonitorViewOutletContext from "./MonitorViewOutletContext";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorCustomField from "Common/Models/DatabaseModels/MonitorCustomField";
import Probe from "Common/Models/DatabaseModels/Probe";
import OneUptimeDate from "Common/Types/Date";
import IncomingEmailMonitorRequest from "Common/Types/Monitor/IncomingEmailMonitor/IncomingEmailMonitorRequest";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ProbeStatusMonitorUtil from "Common/Utils/Monitor/ProbeStatusMonitorUtil";
import ObjectID from "Common/Types/ObjectID";
import { UsedByRecordKind } from "Common/Types/UsedBy/UsedBy";
import { SecurityConnectionKind } from "Common/Types/SecurityCase/SecurityConnection";
import { getMonitorTargetHosts } from "Common/Utils/SecurityCase/SecurityConnectionMatch";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import CardSections from "Common/UI/Components/Card/CardSections";
import FoldedSection from "Common/UI/Components/FoldedSection/FoldedSection";
import { foldedSectionItem } from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import IconProp from "Common/Types/Icon/IconProp";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import MonitorOverviewPresentationUtil, {
  MonitorOverviewPresentation,
  MonitorOverviewPresentationInput,
  MonitorOverviewSections,
} from "Common/Utils/Monitor/MonitorOverviewPresentationUtil";
import { MonitorEvaluationByProbe } from "Common/Utils/Monitor/MonitorOverviewProbeUtil";
import { MonitorUptimeCaveat } from "Common/Utils/Monitor/MonitorUptimeSummaryUtil";
import React, {
  Fragment,
  FunctionComponent,
  lazy,
  MutableRefObject,
  ReactElement,
  Suspense,
  useEffect,
  useRef,
  useState,
} from "react";
import { useOutletContext } from "react-router-dom";

/*
 * What Security Events found about the monitor's hosts downloads when the
 * card draws (#12616): its API reads the setup model, which brings the
 * detection rule library (115 KB) with it.
 */
const ResourceSecurityCard: React.LazyExoticComponent<
  typeof import("../../../Components/SecurityConnections/ResourceSecurityCard").default
> = lazy(() => {
  return import("../../../Components/SecurityConnections/ResourceSecurityCard");
});

/*
 * Monitor Overview: "is this monitor healthy, and is it actually checking?"
 *
 * Top to bottom: the dependency notice; the hero, which owns the state (run
 * state, status, what is checked and when, owners); the uptime and open-work
 * stat bar; then the house two-thirds / one-third grid. The main column
 * holds what the monitor measured (setup while it waits for data, a metric
 * monitor's metrics with its thresholds, 90 days of uptime, response time,
 * the latest summary, a telemetry preview, activity);
 * the side column holds what is open, recent status changes, the family's
 * own card (probes, connection or the manual guide), the editable details
 * and custom fields.
 *
 * Which sections a monitor gets is decided by the pure presentation model in
 * Common (MonitorOverviewPresentationUtil), per monitor family, so nothing
 * type-specific is decided here.
 *
 * Data comes from ONE poll (useMonitorOverviewData). The uptime, open-work
 * and owner hooks have no timers of their own; they reload on tokens derived
 * from that poll below. Everything but the Monitor row is a section that can
 * be forbidden or fail on its own, so Viewer, MonitorViewer and
 * ReadProjectMonitor can all open the page.
 */
const MonitorView: FunctionComponent<PageComponentProps> = (): ReactElement => {
  // The hero, its facts and its sections are written in the reader's language.
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  const modelIdString: string = modelId.toString();

  const outlet: MonitorViewOutletContext | undefined = useOutletContext<
    MonitorViewOutletContext | undefined
  >();

  const data: UseMonitorOverviewDataResult = useMonitorOverviewData({
    monitorId: modelId,
  });

  const monitor: Monitor | null = data.monitor;

  /*
   * The moment the page is judged at: when the data on screen was
   * committed, on the server's clock.
   * - The commit, not the render: a render between polls (a refresh
   *   starting, the tab coming back after an hour) must not age results
   *   the page has not re-read yet, or the hero would flash "overdue" until
   *   the new data lands. Every poll's commit moves it on, so a real
   *   "overdue" still shows within a poll.
   * - The server's clock: every time the monitor carries was stamped by the
   *   server, so a browser clock minutes fast would read every check as late.
   * Probe results held after a failed read are judged as of that read
   * instead (getJudgedAt). Every health judgement on the page, the Probes
   * card's included, comes from presentationInput, so no card can disagree
   * with the hero; only "is the next check still ahead" is asked of the
   * commit. The ticking relative times ("2 minutes ago") keep the reader's
   * clock, like the rest of the dashboard.
   */
  const now: Date = new Date(
    (data.lastLoadedAt || OneUptimeDate.getCurrentDate()).getTime() +
      data.serverClockOffsetMs,
  );

  const presentationInput: MonitorOverviewPresentationInput | null = monitor
    ? toPresentationInput({
        monitor: monitor,
        probes: data.probes,
        statusRows: data.statusRows,
        evaluation: data.evaluation,
        now: now,
        serverClockOffsetMs: data.serverClockOffsetMs,
      })
    : null;

  let presentation: MonitorOverviewPresentation | null = null;
  let presentationError: string = "";

  if (presentationInput) {
    try {
      presentation = MonitorOverviewPresentationUtil.build({
        ...presentationInput,
        translator: translator,
      });
    } catch (err) {
      /*
       * A monitor type this build of the dashboard does not know has no
       * overview family. The page says so below instead of going down.
       */
      presentationError = err instanceof Error ? err.message : "";
    }
  }

  /*
   * Why a status that is not operational holds (#9592): the current status
   * event's root cause, read once per event - only while the hero leads
   * with a status that needs explaining - and the probes behind it.
   */
  const currentStatusRow: MonitorStatusTimeline | undefined =
    data.statusRows.value?.[0];
  const isReasonWanted: boolean = Boolean(
    presentation &&
      presentationInput &&
      isStatusExplained({
        presentation: presentation,
        currentStatus: presentationInput.currentStatus,
      }) &&
      currentStatusRow &&
      !currentStatusRow.endsAt &&
      currentStatusRow.monitorStatusId?.toString() ===
        presentationInput.currentStatus?.id,
  );
  const statusCause: MonitorStatusCause = useMonitorStatusCause({
    rowId: isReasonWanted ? currentStatusRow?._id?.toString() : undefined,
  });

  /*
   * The uptime aggregate reloads every fifth poll, when the status changes
   * and on the Refresh button. It follows the status change COUNT rather
   * than the fingerprint: the fingerprint goes from "" to its first value
   * when the page loads, which would read the aggregate a second time on
   * every visit. While the page hides the uptime sections (a monitor still
   * waiting for its first data) it is read once and not reloaded. Its
   * server time is the page's measure of the server's clock.
   */
  const uptime: UseMonitorUptimeSummaryResult = useMonitorUptimeSummary({
    monitorId: modelId,
    refreshKey: [
      data.statusChangeCount,
      Math.floor(data.pollCount / MONITOR_OVERVIEW_UPTIME_POLLS_PER_RELOAD),
      data.manualRefreshCount,
    ].join("|"),
    isShown: presentation ? presentation.sections.showUptime : true,
    onServerClockOffset: data.setServerClockOffset,
  });

  /*
   * What is open changes with every check, so it reloads on every poll, on
   * a status change and on Refresh. Not on the data hook's refreshCount:
   * that moves when the first load lands, which would read both lists twice
   * on every visit.
   */
  const openWork: MonitorOpenWork = useMonitorOpenWork({
    monitorId: modelId,
    refreshToken:
      data.pollCount + data.statusChangeCount + data.manualRefreshCount,
  });

  /*
   * Bumped each time the hero's Add owners list added an owner, so the
   * owners and the feed (which says who added them) are read again.
   */
  const [ownersChangeCount, setOwnersChangeCount] = useState<number>(0);

  // Owners change rarely: once per monitor, again on Refresh and once added.
  const ownersResult: UseMonitorOwnersResult = useMonitorOwners({
    monitorId: modelId,
    refreshToken: data.manualRefreshCount + ownersChangeCount,
  });

  // Bumped when the details card saves, so the feed shows the edit.
  const [detailsSaveCount, setDetailsSaveCount] = useState<number>(0);

  /*
   * The monitor the page is on now. A save from the details card of the
   * monitor the reader just left can land after the switch; its refresh
   * would cancel this monitor's first load, so it is ignored.
   */
  const currentModelIdRef: MutableRefObject<string> =
    useRef<string>(modelIdString);

  useEffect(() => {
    currentModelIdRef.current = modelIdString;
  }, [modelIdString]);

  if (!data.hasLoaded) {
    return (
      <EventOverviewSkeleton statCount={4} loadingText="Loading monitor" />
    );
  }

  if (data.error || !monitor) {
    return (
      <ErrorMessage
        message={data.error || MONITOR_OVERVIEW_NOT_FOUND_MESSAGE}
        onRefreshClick={data.retryFirstLoad}
      />
    );
  }

  if (!presentationInput || !presentation) {
    return (
      <ErrorMessage
        message={`This monitor's overview cannot be shown. ${presentationError}`.trim()}
      />
    );
  }

  const monitorType: MonitorType = presentationInput.monitorType;
  const sections: MonitorOverviewSections = presentation.sections;

  const statusReason: MonitorOverviewStatusReason | undefined =
    (isReasonWanted &&
      getMonitorStatusReason({
        translator: translator,
        presentation: presentation,
        currentStatus: presentationInput.currentStatus,
        statusSince: presentationInput.statusSince,
        cause: statusCause,
        probes: presentationInput.probes,
        evaluation: data.evaluation.value,
        monitorSteps: monitor.monitorSteps,
        monitorType: monitorType,
        now: now,
        statusTimelineRoute: getMonitorPageRoute({
          pageMap: PageMap.MONITOR_VIEW_STATUS_TIMELINE,
          monitorId: modelId,
        }),
        checksRoute: getMonitorPageRoute({
          pageMap: PageMap.MONITOR_VIEW_LOGS,
          monitorId: modelId,
        }),
      })) ||
    undefined;

  const probeData: MonitorOverviewProbeData | null = data.probes.value;
  const evaluation: MonitorEvaluationByProbe | null = data.evaluation.value;
  const probes: Array<Probe> = probeData?.attached.probes || [];
  const disabledProbeIds: Array<string> =
    probeData?.attached.disabledProbeIds || [];

  /*
   * Probe rows that could not be read (forbidden, or failed with nothing
   * kept) are not "no probes attached", which is what the Summary card
   * would otherwise say.
   */
  const probeLoadError: string | undefined =
    !probeData &&
    (data.probes.status === "error" || data.probes.status === "forbidden")
      ? data.probes.error
      : undefined;

  /*
   * What every uptime window must add about time it counts but nothing
   * measured: paused, nothing checking, or no check completed yet. It
   * follows the run state, so a Manual monitor, which has no checks to
   * pause, never gets one.
   */
  const uptimeCaveat: MonitorUptimeCaveat | null =
    MonitorOverviewPresentationUtil.getUptimeCaveat(presentation);

  const feedRefreshToken: number =
    data.manualRefreshCount +
    data.statusChangeCount +
    detailsSaveCount +
    ownersChangeCount;

  const onDetailsSaved: () => void = (): void => {
    if (currentModelIdRef.current !== modelIdString) {
      return;
    }

    // The hero, the page header and the feed all show what was just edited.
    data.refresh({ reason: "details-saved" });
    outlet?.refreshHeader();
    setDetailsSaveCount((count: number) => {
      return count + 1;
    });
  };

  return (
    <Fragment>
      <DependencySuppressionWarning
        monitorId={modelId}
        refreshToggle={`${data.statusChangeCount}|${data.manualRefreshCount}`}
      />

      {/*
       * A VMware monitor made to fire on any swapped memory, as VM Memory
       * Swapping did before it read the swap-out rate (#11468): what it
       * fires on, and the update.
       */}
      {monitorType === MonitorType.VMware ? (
        <VMwareLegacySwapMonitorNotice
          monitorId={modelId}
          refreshToggle={`${data.manualRefreshCount}|${detailsSaveCount}`}
          onUpdated={onDetailsSaved}
        />
      ) : (
        <></>
      )}

      <MonitorConditionWithoutQueryNotice
        monitorId={modelId}
        monitorType={monitorType}
        monitorSteps={monitor.monitorSteps}
      />

      <div className="mb-5">
        <MonitorOverviewHero
          statusReason={statusReason}
          monitorId={modelId}
          monitorType={monitorType}
          monitorSteps={monitor.monitorSteps}
          probes={probes}
          disabledProbeIds={disabledProbeIds}
          probeLoadError={probeLoadError}
          presentation={presentation}
          owners={ownersResult.owners}
          isRefreshing={data.isRefreshing}
          refreshError={data.refreshError}
          lastLoadedAt={data.lastLoadedAt}
          onRefresh={() => {
            data.refresh();
          }}
          /*
           * The hero's "Turn monitoring on" is an edit of the monitor: the
           * hero and the feed show it as the details card's saves do.
           */
          onMonitoringTurnedOn={onDetailsSaved}
          /*
           * So is a status picked from its More actions menu: the hero, the
           * status changes, uptime and the feed all show the new status.
           */
          currentStatusId={presentationInput.currentStatus?.id}
          onStatusChanged={onDetailsSaved}
          onOwnersChanged={() => {
            if (currentModelIdRef.current !== modelIdString) {
              return;
            }

            setOwnersChangeCount((count: number) => {
              return count + 1;
            });
          }}
        />
      </div>

      {sections.showUptime ? (
        <MonitorOverviewStatBar
          className="mb-5"
          monitorId={modelId}
          summary={uptime.summary}
          caveat={uptimeCaveat}
          openWork={openWork}
        />
      ) : (
        <></>
      )}

      <div className="grid grid-cols-1 items-start gap-6 xl:grid-cols-3">
        <div className="min-w-0 xl:col-span-2">
          {sections.setup !== null ? (
            <MonitorSetupCard
              monitorId={modelId}
              kind={sections.setup}
              monitor={monitor}
            />
          ) : (
            <></>
          )}

          {/*
           * A metric monitor's metrics, with the values it alerts at, are
           * what its readers look for first (issue #5759). They are read
           * again on Refresh and when the status changes, not on every
           * poll.
           */}
          {sections.showMetricCharts ? (
            <MonitorMetricsCard
              monitorId={modelId}
              monitorType={monitorType}
              monitorSteps={monitor.monitorSteps}
              refreshToken={data.statusChangeCount + data.manualRefreshCount}
            />
          ) : (
            <></>
          )}

          {/*
           * A grouped monitor's series, as its last check read them, with
           * what is open for each (#10062). Draws nothing for a monitor that
           * does not group: its checks read no series.
           */}
          <MonitorSeriesCard
            monitorId={modelId}
            evaluationSummary={evaluation?.latest?.summary}
            refreshToken={`${data.pollCount}|${data.statusChangeCount}|${data.manualRefreshCount}`}
          />

          {sections.showUptime ? (
            <MonitorUptimeHistoryCard
              summary={uptime.summary}
              incidents={uptime.incidents}
              maintenance={uptime.maintenance}
              monitorCreatedAt={monitor.createdAt}
              onRetry={uptime.retry}
            />
          ) : (
            <></>
          )}

          {sections.responseTimeMetric !== null ? (
            <MonitorResponseTimeCard
              monitorId={modelId}
              monitorType={monitorType}
              metric={sections.responseTimeMetric}
              probes={probes}
              monitorSteps={monitor.monitorSteps}
              responseTime={presentationInput.probes?.responseTime ?? null}
            />
          ) : (
            <></>
          )}

          {sections.summary.isShown ? (
            <Summary
              monitorType={monitorType}
              probes={probes}
              disabledProbeIds={disabledProbeIds}
              monitorSteps={monitor.monitorSteps}
              /*
               * Lets the card offer "Test Monitor" from here (issue #3867).
               * The id is what the server needs to resolve this monitor's
               * secrets for the test run, so the test exercises the same
               * request the monitor really makes.
               */
              monitorId={modelId}
              description={sections.summary.description}
              probeLoadError={probeLoadError}
              probeMonitorResponses={probeData?.attached.probeResponses}
              evaluationSummariesByProbeId={evaluation?.byProbeId}
              evaluationSummary={evaluation?.latest?.summary}
              /*
               * A Probe Status monitor's summary is the probes its newest
               * evaluation found, from the same log row as the verdict.
               */
              probeStatusMonitorResponse={
                monitorType === MonitorType.ProbeStatus
                  ? ProbeStatusMonitorUtil.parseResponse(
                      evaluation?.latestLogBody,
                    ) || undefined
                  : undefined
              }
              incomingMonitorRequest={monitor.incomingMonitorRequest}
              incomingRequestMonitorHeartbeatCheckedAt={
                monitor.incomingRequestMonitorHeartbeatCheckedAt
              }
              incomingEmailMonitorRequest={
                monitor.incomingEmailMonitorRequest as
                  | IncomingEmailMonitorRequest
                  | undefined
              }
              incomingEmailMonitorHeartbeatCheckedAt={
                monitor.incomingEmailMonitorHeartbeatCheckedAt
              }
              /*
               * The sweep stamps "status checked at" only every few
               * minutes: while the stamp is as recent as a running sweep
               * leaves it, the card says the schedule, as the hero does
               * (HeartbeatSweepSchedule, issue #8123). Judged on the
               * server's clock, which wrote the stamp.
               */
              isHeartbeatCheckOnSchedule={
                isMonitorScheduled(monitor) &&
                HeartbeatSweepSchedule.isStampOnSchedule({
                  checkedAt: MonitorCheckScheduleUtil.parseDate(
                    monitorType === MonitorType.IncomingEmail
                      ? monitor.incomingEmailMonitorHeartbeatCheckedAt
                      : monitor.incomingRequestMonitorHeartbeatCheckedAt,
                  ),
                  now: now,
                })
              }
              serverMonitorResponse={monitor.serverMonitorResponse}
              /*
               * The last check is the newest evaluation in the log when
               * there is one, as in the hero: the scheduler's stamp moves
               * even when no evaluation lands.
               */
              telemetryMonitorSummary={{
                lastCheckedAt: getTelemetryLastCheckedAt({
                  monitor: monitor,
                  evaluation: data.evaluation,
                }),
                lastCheckedLabel: getTelemetryLastCheckedLabel({
                  evaluation: data.evaluation,
                }),
                nextCheckAt: monitor.telemetryMonitorNextMonitorAt,
              }}
            />
          ) : (
            <></>
          )}

          {sections.telemetryPreview !== null ? (
            <MonitorTelemetryPreview
              monitorType={monitorType}
              monitorSteps={monitor.monitorSteps}
            />
          ) : (
            <></>
          )}

          <MonitorActivityCard
            monitorId={modelId}
            refreshToken={feedRefreshToken}
          />
        </div>

        <div className="min-w-0">
          <MonitorOpenWorkCard monitorId={modelId} openWork={openWork} />

          {/*
           * "When this goes down": what happens when this monitor fails and
           * who is told, with every break in the chain named (#6810). Read
           * again when the monitor is edited or refreshed.
           */}
          <MonitorWhoIsToldCard
            monitorId={modelId}
            refreshToken={`${detailsSaveCount}|${data.manualRefreshCount}`}
          />

          {/*
           * Status & Checks: groups recent status changes with the family's
           * own card (probes, connection, or manual guide) into one card so
           * the narrow side column stays scannable (4 focused cards total).
           */}
          <div
            className="mb-5"
            data-testid="monitor-overview-status-checks-card"
          >
            <FoldedSection
              title="Status & Checks"
              icon={IconProp.Signal}
              description="Recent status changes and how this monitor runs."
              items={[
                foldedSectionItem("Recent status changes"),
                ...(sections.sideCard === "probes"
                  ? [foldedSectionItem("Probes")]
                  : sections.sideCard === "connection"
                    ? [foldedSectionItem("Connection")]
                    : sections.sideCard === "manual"
                      ? [foldedSectionItem("Manual monitor")]
                      : []),
              ]}
              defaultCollapsed={false}
              isElevated={true}
              isBodyFlush={true}
            >
              <CardSections>
                <MonitorStatusChangesCard
                  monitorId={modelId}
                  statusRows={data.statusRows}
                />

                {/* The family's own card: at most one of these three. */}
                {sections.sideCard === "probes" ? (
                  <MonitorProbesCard
                    monitorId={modelId}
                    probes={data.probes}
                    summary={presentationInput.probes}
                    /*
                     * Row health comes from the summary. The card only asks
                     * whether a row's next check is still ahead, which is a
                     * question about the commit, not about when held results
                     * were read.
                     */
                    now={now}
                    minimumProbeAgreement={
                      presentationInput.minimumProbeAgreement
                    }
                  />
                ) : (
                  <></>
                )}

                {sections.sideCard === "connection" &&
                sections.connection !== null ? (
                  <MonitorConnectionCard
                    monitorId={modelId}
                    kind={sections.connection}
                    monitor={monitor}
                  />
                ) : (
                  <></>
                )}

                {sections.sideCard === "manual" ? (
                  <MonitorManualGuideCard monitorId={modelId} />
                ) : (
                  <></>
                )}
              </CardSections>
            </FoldedSection>
          </div>

          {/*
           * Details & Connections: consolidates monitor metadata, Used by,
           * Security connections, Linked Resources, and Custom Fields into
           * one collapsible card so secondary reference cards do not crowd
           * out triage information.
           */}
          <div
            className="mb-5"
            data-testid="monitor-overview-details-connections-card"
          >
            <FoldedSection
              title="Details & Connections"
              icon={IconProp.Cog}
              description="Monitor details, references, linked resources, and custom fields."
              items={[
                foldedSectionItem("Monitor Details"),
                foldedSectionItem("Used by"),
                ...(getMonitorTargetHosts(monitor.monitorSteps).length > 0
                  ? [foldedSectionItem("Security")]
                  : []),
                foldedSectionItem("Linked Resources"),
                foldedSectionItem("Custom Fields"),
              ]}
              defaultCollapsed={true}
              isElevated={true}
              isBodyFlush={true}
            >
              <CardSections>
                <MonitorOverviewDetailsCard
                  monitorId={modelId}
                  refresher={data.manualRefreshCount % 2 === 1}
                  onSaveSuccess={onDetailsSaved}
                  monitorType={monitor?.monitorType}
                  isMadeForDevice={Boolean(
                    monitor?.autoProvisionedNetworkDeviceId,
                  )}
                />

                {/*
                 * "Used by" (#6813): the status pages, monitor groups, SLOs,
                 * maintenance, monitors, workflows and dashboards that refer
                 * to this monitor - beside who is told, the other half of what
                 * it is connected to. Read again on Refresh.
                 */}
                <UsedByCard
                  recordKind={UsedByRecordKind.Monitor}
                  recordId={modelId}
                  refreshToken={data.manualRefreshCount}
                  headerLayout="stacked"
                />

                {/*
                 * What Security Events found about the hosts it checks this
                 * week, for whoever may read it - only for a monitor that
                 * checks a host (a website, an API, a ping, a port, a
                 * certificate, a DNS name or a domain). Nothing shows while
                 * its code downloads, as nothing does while it reads.
                 */}
                {getMonitorTargetHosts(monitor.monitorSteps).length > 0 ? (
                  <Suspense fallback={<></>}>
                    <ResourceSecurityCard
                      kind={SecurityConnectionKind.Monitor}
                      modelId={modelId}
                      refreshToken={data.manualRefreshCount}
                      headerLayout="stacked"
                    />
                  </Suspense>
                ) : (
                  <></>
                )}

                <MonitorLinkedResourcesCard monitorId={modelId} />

                <OverviewCustomFields
                  modelId={modelId}
                  modelType={Monitor}
                  customFieldType={MonitorCustomField}
                  resourceName="Monitor"
                  headerLayout="stacked"
                />
              </CardSections>
            </FoldedSection>
          </div>
        </div>
      </div>
    </Fragment>
  );
};

export default MonitorView;
