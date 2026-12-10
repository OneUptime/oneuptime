import type TelemetryUtil from "../../../../Server/Utils/Telemetry";
import { describe, expect, jest, test } from "@jest/globals";

/*
 * AppMetrics is the single catalog of self-observability instruments the
 * OneUptime services emit. Dashboards and alerts are wired to these metric
 * NAMES and UNITS, so a rename or a unit change here silently breaks them —
 * these tests pin the catalog. They also pin the lazy-create-once caching the
 * module promises (importing it from many call sites must not register the
 * same instrument twice).
 */

jest.mock("../../../../Server/Utils/Telemetry", () => {
  return {
    __esModule: true,
    default: {
      getCounter: jest.fn((data: { name: string; unit: string }) => {
        return { __kind: "counter", ...data };
      }),
      getHistogram: jest.fn((data: { name: string; unit: string }) => {
        return { __kind: "histogram", ...data };
      }),
      getGauge: jest.fn((data: { name: string; unit: string }) => {
        return { __kind: "gauge", ...data };
      }),
      isMetricsEnabled: jest.fn(() => {
        return true;
      }),
      isMetricsRegistrationEnabled: jest.fn(() => {
        return true;
      }),
      getObservableGauge: jest.fn((data: { name: string; unit: string }) => {
        return { __kind: "observable-gauge", ...data };
      }),
    },
  };
});

type Factory = "getCounter" | "getHistogram" | "getGauge";

interface Instrument {
  getter: string;
  factory: Factory;
  kind: string;
  name: string;
  unit: string;
}

/*
 * The expected catalog, mirrored from AppMetrics. Kept as data so a new
 * instrument (or a changed name/unit) has to be reflected here deliberately.
 */
const CATALOG: Array<Instrument> = [
  {
    getter: "getHttpRequestCounter",
    factory: "getCounter",
    kind: "counter",
    name: "http.server.request.count",
    unit: "1",
  },
  {
    getter: "getHttpRequestDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "http.server.request.duration",
    unit: "ms",
  },
  {
    getter: "getHttpRequestsInFlight",
    factory: "getGauge",
    kind: "gauge",
    name: "http.server.active_requests",
    unit: "1",
  },
  {
    getter: "getHttpRequestBodySize",
    factory: "getHistogram",
    kind: "histogram",
    name: "http.server.request.body.size",
    unit: "By",
  },
  {
    getter: "getHttpResponseBodySize",
    factory: "getHistogram",
    kind: "histogram",
    name: "http.server.response.body.size",
    unit: "By",
  },
  {
    getter: "getWorkerJobCounter",
    factory: "getCounter",
    kind: "counter",
    name: "worker.job.count",
    unit: "1",
  },
  {
    getter: "getWorkerJobDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "worker.job.duration",
    unit: "ms",
  },
  {
    getter: "getWorkerJobsInFlight",
    factory: "getGauge",
    kind: "gauge",
    name: "worker.job.active",
    unit: "1",
  },
  {
    getter: "getProbeCheckCounter",
    factory: "getCounter",
    kind: "counter",
    name: "probe.monitor.check.count",
    unit: "1",
  },
  {
    getter: "getProbeCheckDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "probe.monitor.check.duration",
    unit: "ms",
  },
  {
    getter: "getProbeCertificateRevocationCacheCounter",
    factory: "getCounter",
    kind: "counter",
    name: "probe.certificate_revocation.cache.lookup.count",
    unit: "1",
  },
  {
    getter: "getNotificationCounter",
    factory: "getCounter",
    kind: "counter",
    name: "notification.send.count",
    unit: "1",
  },
  {
    getter: "getNotificationDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "notification.send.duration",
    unit: "ms",
  },
  {
    getter: "getNotificationTriggerCounter",
    factory: "getCounter",
    kind: "counter",
    name: "notification.trigger.count",
    unit: "1",
  },
  {
    getter: "getNotificationTimeToSend",
    factory: "getHistogram",
    kind: "histogram",
    name: "notification.time_to_send",
    unit: "ms",
  },
  {
    getter: "getNotificationSendLag",
    factory: "getHistogram",
    kind: "histogram",
    name: "notification.send.lag",
    unit: "ms",
  },
  {
    getter: "getNotificationDeliveryCounter",
    factory: "getCounter",
    kind: "counter",
    name: "notification.delivery.count",
    unit: "1",
  },
  {
    getter: "getNotificationDeliveryDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "notification.delivery.duration",
    unit: "ms",
  },
  {
    getter: "getOnCallPolicyStartFailureCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.on_call.policy_start.failure.count",
    unit: "1",
  },
  {
    getter: "getCreateChainsUnfinishedAtShutdownCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.create_chain.unfinished_at_shutdown.count",
    unit: "1",
  },
  {
    getter: "getUncaughtExceptionCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.process.uncaught_exception.count",
    unit: "1",
  },
  {
    getter: "getUnhandledRejectionCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.process.unhandled_rejection.count",
    unit: "1",
  },
  {
    getter: "getScheduledMaintenanceStateChangeFailureCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.scheduled_maintenance.state_change.failure.count",
    unit: "1",
  },
  {
    getter: "getIngestCounter",
    factory: "getCounter",
    kind: "counter",
    name: "telemetry.ingest.request.count",
    unit: "1",
  },
  {
    getter: "getIngestDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "telemetry.ingest.request.duration",
    unit: "ms",
  },
  {
    getter: "getIngestPayloadBytes",
    factory: "getHistogram",
    kind: "histogram",
    name: "telemetry.ingest.request.payload.size",
    unit: "By",
  },
  {
    getter: "getIngestBytesCounter",
    factory: "getCounter",
    kind: "counter",
    name: "telemetry.ingest.bytes",
    unit: "By",
  },
  {
    getter: "getIngestDecodedBytesCounter",
    factory: "getCounter",
    kind: "counter",
    name: "telemetry.ingest.decoded.bytes",
    unit: "By",
  },
  {
    getter: "getIngestDecodedSizeHistogram",
    factory: "getHistogram",
    kind: "histogram",
    name: "telemetry.ingest.decoded.size",
    unit: "By",
  },
  {
    getter: "getIngestRecordsCounter",
    factory: "getCounter",
    kind: "counter",
    name: "telemetry.ingest.records",
    unit: "1",
  },
  {
    getter: "getIngestPersistedBytesCounter",
    factory: "getCounter",
    kind: "counter",
    name: "telemetry.ingest.persisted.bytes",
    unit: "By",
  },
  {
    getter: "getIngestPersistedRowsCounter",
    factory: "getCounter",
    kind: "counter",
    name: "telemetry.ingest.persisted.rows",
    unit: "1",
  },
  {
    getter: "getIngestRejectedCounter",
    factory: "getCounter",
    kind: "counter",
    name: "telemetry.ingest.rejected.count",
    unit: "1",
  },
  {
    getter: "getMqttConnectionsActive",
    factory: "getGauge",
    kind: "gauge",
    name: "oneuptime.telemetry.mqtt.active_connections",
    unit: "1",
  },
  {
    getter: "getFanInFlushCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.telemetry.fanin.flush.count",
    unit: "1",
  },
  {
    getter: "getFanInFlushDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.telemetry.fanin.flush.duration",
    unit: "ms",
  },
  {
    getter: "getFanInBatchRows",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.telemetry.fanin.batch.rows",
    unit: "1",
  },
  {
    getter: "getFanInBatchBytes",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.telemetry.fanin.batch.bytes",
    unit: "By",
  },
  {
    getter: "getFanInRetryCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.telemetry.fanin.retry.count",
    unit: "1",
  },
  {
    getter: "getFanInTooManyPartitionsRowsCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.telemetry.fanin.too_many_partitions.rows",
    unit: "1",
  },
  {
    getter: "getTelemetryWriterShedCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.telemetry.writer.shed.count",
    unit: "1",
  },
  {
    getter: "getTelemetryWriterRequestCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.telemetry.writer.request.count",
    unit: "1",
  },
  {
    getter: "getTelemetryWriterRequestDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.telemetry.writer.request.duration",
    unit: "ms",
  },
  {
    getter: "getTelemetryWriterForwardBytesCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.telemetry.writer.forward.bytes",
    unit: "By",
  },
  {
    getter: "getTelemetryWriterForwardSplitsCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.telemetry.writer.forward.splits.count",
    unit: "1",
  },
  {
    getter: "getTelemetryBodyStoreOperationCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.telemetry.body_store.operation.count",
    unit: "1",
  },
  {
    getter: "getTelemetryBodyStoreOperationDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.telemetry.body_store.operation.duration",
    unit: "ms",
  },
  {
    getter: "getTelemetryBodyStoreBytesCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.telemetry.body_store.bytes",
    unit: "By",
  },
  {
    getter: "getDecodeBudgetWaitDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.telemetry.decode_budget.wait.duration",
    unit: "ms",
  },
  {
    getter: "getIngestDroppedCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.telemetry.ingest.dropped.count",
    unit: "1",
  },
  {
    getter: "getRealtimeBeforeWriteDecisionDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.realtime.before_write.decision.duration",
    unit: "ms",
  },
  {
    getter: "getRealtimeBeforeWriteDecisionsSkipped",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.realtime.before_write.decision.skipped.count",
    unit: "1",
  },
  {
    getter: "getOnCallCalendarRenderDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oncall_calendar_render_duration_ms",
    unit: "ms",
  },
  {
    getter: "getOnCallCalendarRenderEvents",
    factory: "getHistogram",
    kind: "histogram",
    name: "oncall_calendar_render_events",
    unit: "1",
  },
  {
    getter: "getDbOperationCounter",
    factory: "getCounter",
    kind: "counter",
    name: "db.client.operation.count",
    unit: "1",
  },
  {
    getter: "getDbOperationDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "db.client.operation.duration",
    unit: "ms",
  },
  {
    getter: "getDbErrorCounter",
    factory: "getCounter",
    kind: "counter",
    name: "db.client.error.count",
    unit: "1",
  },
  {
    getter: "getDbSlowQueryCounter",
    factory: "getCounter",
    kind: "counter",
    name: "db.client.slow_query.count",
    unit: "1",
  },
  {
    getter: "getDbLockContentionCounter",
    factory: "getCounter",
    kind: "counter",
    name: "db.client.lock_contention.count",
    unit: "1",
  },
  {
    getter: "getDbTimeoutCounter",
    factory: "getCounter",
    kind: "counter",
    name: "db.client.timeout.count",
    unit: "1",
  },
  {
    getter: "getRedisReconnectCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.redis.reconnect.count",
    unit: "1",
  },
  {
    getter: "getCacheRequestCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.cache.request.count",
    unit: "1",
  },
  {
    getter: "getCacheEvictionCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.cache.eviction.count",
    unit: "1",
  },
  {
    getter: "getRuleSetCacheGenerationCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.cache.rule_set.generation.count",
    unit: "1",
  },
  {
    getter: "getQueueEnqueueCounter",
    factory: "getCounter",
    kind: "counter",
    name: "queue.enqueue.count",
    unit: "1",
  },
  {
    getter: "getWorkerJobWaitDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "worker.job.wait.duration",
    unit: "ms",
  },
  {
    getter: "getWorkerJobRetryCounter",
    factory: "getCounter",
    kind: "counter",
    name: "worker.job.retry.count",
    unit: "1",
  },
  {
    getter: "getWorkerJobStalledCounter",
    factory: "getCounter",
    kind: "counter",
    name: "worker.job.stalled.count",
    unit: "1",
  },
  {
    getter: "getWorkerErrorCounter",
    factory: "getCounter",
    kind: "counter",
    name: "worker.error.count",
    unit: "1",
  },
  {
    getter: "getRealtimeJoinCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.realtime.join.count",
    unit: "1",
  },
  {
    getter: "getRealtimeConnectionCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.realtime.connection.count",
    unit: "1",
  },
  {
    getter: "getRealtimeEventCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.realtime.event.count",
    unit: "1",
  },
  {
    getter: "getRealtimeClusterRpcDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.realtime.cluster.rpc.duration",
    unit: "ms",
  },
  {
    getter: "getRealtimeClusterRpcTimeoutCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.realtime.cluster.rpc.timeout.count",
    unit: "1",
  },
  {
    getter: "getSemaphoreAcquireCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.semaphore.acquire.count",
    unit: "1",
  },
  {
    getter: "getSemaphoreAcquireDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.semaphore.acquire.duration",
    unit: "ms",
  },
  {
    getter: "getSemaphoreLockLostCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.semaphore.lock_lost.count",
    unit: "1",
  },
  {
    getter: "getHttpClientRequestCounter",
    factory: "getCounter",
    kind: "counter",
    name: "http.client.request.count",
    unit: "1",
  },
  {
    getter: "getHttpClientRequestDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "http.client.request.duration",
    unit: "ms",
  },
  {
    getter: "getCronRunCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.cron.run.count",
    unit: "1",
  },
  {
    getter: "getCronRunDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.cron.run.duration",
    unit: "ms",
  },
  {
    getter: "getCronSkippedCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.cron.skipped.count",
    unit: "1",
  },
  {
    getter: "getWorkflowRunCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.workflow.run.count",
    unit: "1",
  },
  {
    getter: "getWorkflowRunDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.workflow.run.duration",
    unit: "ms",
  },
  {
    getter: "getWorkflowComponentCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.workflow.component.count",
    unit: "1",
  },
  {
    getter: "getWorkflowComponentDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.workflow.component.duration",
    unit: "ms",
  },
  {
    getter: "getMcpToolCallCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.mcp.tool.call.count",
    unit: "1",
  },
  {
    getter: "getMcpToolCallDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.mcp.tool.call.duration",
    unit: "ms",
  },
  {
    getter: "getGenAiOperationCounter",
    factory: "getCounter",
    kind: "counter",
    name: "gen_ai.client.operation.count",
    unit: "1",
  },
  {
    getter: "getGenAiOperationDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "gen_ai.client.operation.duration",
    unit: "ms",
  },
  {
    getter: "getGenAiTokenUsageCounter",
    factory: "getCounter",
    kind: "counter",
    name: "gen_ai.client.token.usage",
    unit: "1",
  },
  {
    getter: "getAiToolCallCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.ai.tool.call.count",
    unit: "1",
  },
  {
    getter: "getAiToolCallDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.ai.tool.call.duration",
    unit: "ms",
  },
  {
    getter: "getRunbookExecutionCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.runbook.execution.count",
    unit: "1",
  },
  {
    getter: "getRunbookExecutionDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.runbook.execution.duration",
    unit: "ms",
  },
  {
    getter: "getRunbookStepCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.runbook.step.count",
    unit: "1",
  },
  {
    getter: "getRunbookStepDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.runbook.step.duration",
    unit: "ms",
  },
  {
    getter: "getProbeIngestBatchCounter",
    factory: "getCounter",
    kind: "counter",
    name: "probe.ingest.batch.count",
    unit: "1",
  },
  {
    getter: "getProbeIngestBatchDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "probe.ingest.batch.duration",
    unit: "ms",
  },
  {
    getter: "getProbeIngestBatchSize",
    factory: "getHistogram",
    kind: "histogram",
    name: "probe.ingest.batch.size",
    unit: "1",
  },
  {
    getter: "getProbeIngestBatchBytesCounter",
    factory: "getCounter",
    kind: "counter",
    name: "probe.ingest.batch.bytes",
    unit: "By",
  },
  {
    getter: "getProbeIngestDroppedCounter",
    factory: "getCounter",
    kind: "counter",
    name: "probe.ingest.dropped.count",
    unit: "1",
  },
  {
    getter: "getRunnerJobCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.runner.job.count",
    unit: "1",
  },
  {
    getter: "getRunnerJobDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.runner.job.duration",
    unit: "ms",
  },
  {
    getter: "getRunnerJobsActive",
    factory: "getGauge",
    kind: "gauge",
    name: "oneuptime.runner.job.active",
    unit: "1",
  },
  {
    getter: "getRateLimitRejectedCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.rate_limit.rejected.count",
    unit: "1",
  },
  {
    getter: "getRateLimitUnavailableCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.rate_limit.unavailable.count",
    unit: "1",
  },
  {
    getter: "getAuthAttemptCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.auth.attempt.count",
    unit: "1",
  },
  {
    getter: "getBillingWebhookCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.billing.webhook.count",
    unit: "1",
  },
  {
    getter: "getBillingMeteredReportCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.billing.metered_report.count",
    unit: "1",
  },
  {
    getter: "getBillingMeteredReportPassCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.billing.metered_report.pass.count",
    unit: "1",
  },
  {
    getter: "getBillingMeteredReportPassDuration",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.billing.metered_report.pass.duration",
    unit: "s",
  },
  {
    getter: "getMarketplaceUsageReportCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.marketplace.usage_report.count",
    unit: "1",
  },
  {
    getter: "getLicenseSyncCounter",
    factory: "getCounter",
    kind: "counter",
    name: "oneuptime.license.sync.count",
    unit: "1",
  },
  {
    getter: "getConnectionReadsLeftDue",
    factory: "getHistogram",
    kind: "histogram",
    name: "oneuptime.connection_read.due_unclaimed",
    unit: "1",
  },
];

// A factory as the module mock above stands it in: the real one's options in, a tagged fake instrument out.
type InstrumentFactory<Options> = jest.Mock<
  (data: Options) => { __kind: string; name: string }
>;

interface LoadedModules {
  Telemetry: {
    getCounter: InstrumentFactory<
      Parameters<typeof TelemetryUtil.getCounter>[0]
    >;
    getHistogram: InstrumentFactory<
      Parameters<typeof TelemetryUtil.getHistogram>[0]
    >;
    getGauge: InstrumentFactory<Parameters<typeof TelemetryUtil.getGauge>[0]>;
  };
  // A catalog of no-arg getters returning tagged fake instruments.
  AppMetrics: Record<string, () => { __kind: string; name: string }>;
}

/*
 * Re-import with a cleared module registry so AppMetrics' static instrument
 * cache starts empty and the mocked Telemetry factories start with a clean
 * call history — required to assert "created exactly once".
 */
async function loadFresh(): Promise<LoadedModules> {
  jest.resetModules();

  const Telemetry: LoadedModules["Telemetry"] = (
    (await import("../../../../Server/Utils/Telemetry")) as unknown as {
      default: LoadedModules["Telemetry"];
    }
  ).default;

  const AppMetrics: LoadedModules["AppMetrics"] = (
    (await import(
      "../../../../Server/Utils/Telemetry/AppMetrics"
    )) as unknown as { default: LoadedModules["AppMetrics"] }
  ).default;

  return { Telemetry, AppMetrics };
}

describe("AppMetrics catalog", () => {
  test.each(CATALOG)(
    "$getter creates $name via $factory with unit $unit",
    async (entry: Instrument) => {
      const { Telemetry, AppMetrics } = await loadFresh();

      const instrument: { __kind: string; name: string } =
        AppMetrics[entry.getter]!();

      expect(Telemetry[entry.factory]).toHaveBeenCalledTimes(1);
      expect(Telemetry[entry.factory]).toHaveBeenCalledWith(
        expect.objectContaining({ name: entry.name, unit: entry.unit }),
      );
      expect(instrument.__kind).toBe(entry.kind);
      expect(instrument.name).toBe(entry.name);
    },
  );

  test.each(CATALOG)(
    "$getter lazily creates the instrument only once and caches it",
    async (entry: Instrument) => {
      const { Telemetry, AppMetrics } = await loadFresh();

      const first: unknown = AppMetrics[entry.getter]!();
      const second: unknown = AppMetrics[entry.getter]!();
      const third: unknown = AppMetrics[entry.getter]!();

      // Same instance handed back every time.
      expect(second).toBe(first);
      expect(third).toBe(first);

      // The factory ran exactly once despite three getter calls.
      const totalFactoryCalls: number =
        Telemetry.getCounter.mock.calls.length +
        Telemetry.getHistogram.mock.calls.length +
        Telemetry.getGauge.mock.calls.length;
      expect(totalFactoryCalls).toBe(1);
    },
  );

  test("no getter accidentally routes through the wrong factory", async () => {
    const { Telemetry, AppMetrics } = await loadFresh();

    for (const entry of CATALOG) {
      AppMetrics[entry.getter]!();
    }

    const counterNames: Array<string> = Telemetry.getCounter.mock.calls.map(
      (c: Array<{ name: string }>) => {
        return c[0]!.name;
      },
    );
    const histogramNames: Array<string> = Telemetry.getHistogram.mock.calls.map(
      (c: Array<{ name: string }>) => {
        return c[0]!.name;
      },
    );
    const gaugeNames: Array<string> = Telemetry.getGauge.mock.calls.map(
      (c: Array<{ name: string }>) => {
        return c[0]!.name;
      },
    );

    expect(counterNames.sort()).toEqual(
      CATALOG.filter((e: Instrument) => {
        return e.kind === "counter";
      })
        .map((e: Instrument) => {
          return e.name;
        })
        .sort(),
    );
    expect(histogramNames.sort()).toEqual(
      CATALOG.filter((e: Instrument) => {
        return e.kind === "histogram";
      })
        .map((e: Instrument) => {
          return e.name;
        })
        .sort(),
    );
    expect(gaugeNames.sort()).toEqual(
      CATALOG.filter((e: Instrument) => {
        return e.kind === "gauge";
      })
        .map((e: Instrument) => {
          return e.name;
        })
        .sort(),
    );
  });

  test("the on-call calendar feed attribute key is bounded and named", async () => {
    /*
     * The two feed histograms are labelled by feed kind and nothing else --
     * never a token, user or project id. The attribute key is exported so the
     * renderer and any dashboard agree on it.
     */
    const { AppMetrics } = await loadFresh();

    const attribute: unknown = (
      AppMetrics as unknown as Record<string, unknown>
    )["ON_CALL_CALENDAR_FEED_KIND_ATTRIBUTE"];

    expect(attribute).toBe("oneuptime.oncall_calendar.feed_kind");
  });

  test("the notification latency histograms carry buckets that reach minutes", async () => {
    /*
     * The SDK's default buckets end at 10,000 (ms): a page sent 45 seconds
     * after its trigger would land in the overflow bucket with every page
     * sent an hour late, and no SLO could be read off it.
     */
    const { Telemetry, AppMetrics } = await loadFresh();

    AppMetrics["getNotificationTimeToSend"]!();
    AppMetrics["getNotificationDuration"]!();

    const bucketsByName: Record<string, Array<number>> = {};

    for (const call of Telemetry.getHistogram.mock.calls) {
      const options: {
        name: string;
        explicitBucketBoundaries?: Array<number>;
      } = call[0] as {
        name: string;
        explicitBucketBoundaries?: Array<number>;
      };
      bucketsByName[options.name] = options.explicitBucketBoundaries || [];
    }

    const timeToSend: Array<number> =
      bucketsByName["notification.time_to_send"]!;
    const sendDuration: Array<number> =
      bucketsByName["notification.send.duration"]!;

    for (const buckets of [timeToSend, sendDuration]) {
      expect(buckets.length).toBeGreaterThan(5);
      // Strictly increasing, as the SDK requires.
      for (let i: number = 1; i < buckets.length; i++) {
        expect(buckets[i]!).toBeGreaterThan(buckets[i - 1]!);
      }
    }

    // An SLO of "within 30 seconds" and "within 5 minutes" has a bucket edge.
    expect(timeToSend).toContain(30000);
    expect(timeToSend).toContain(300000);
    expect(timeToSend[timeToSend.length - 1]!).toBeGreaterThanOrEqual(3600000);
    // A provider call that takes a minute is not lost in the overflow.
    expect(sendDuration[sendDuration.length - 1]!).toBeGreaterThanOrEqual(
      60000,
    );
  });

  test("the final status histogram's buckets reach a day: an SMS can wait hours on a phone that is off", async () => {
    /*
     * notification.delivery.duration (issue #6648): a call is picked up in
     * seconds, an SMS is delivered in seconds - or hours later, when the
     * phone comes back on - and a carrier gives up after a day or so. An SLO
     * of "delivered within 30 seconds", "within 5 minutes" or "within an
     * hour" has a bucket edge to be read off.
     */
    const { Telemetry, AppMetrics } = await loadFresh();

    AppMetrics["getNotificationDeliveryDuration"]!();

    const options: {
      name: string;
      explicitBucketBoundaries?: Array<number>;
    } = Telemetry.getHistogram.mock.calls[0]![0] as {
      name: string;
      explicitBucketBoundaries?: Array<number>;
    };

    expect(options.name).toBe("notification.delivery.duration");

    const buckets: Array<number> = options.explicitBucketBoundaries || [];

    expect(buckets).toEqual([
      500, 1000, 2000, 5000, 10000, 15000, 30000, 60000, 120000, 300000, 600000,
      1800000, 3600000, 14400000, 86400000,
    ]);

    for (let i: number = 1; i < buckets.length; i++) {
      expect(buckets[i]!).toBeGreaterThan(buckets[i - 1]!);
    }

    // The catalog's own copy, which the histogram is made from.
    expect([
      ...(
        AppMetrics as unknown as {
          NOTIFICATION_DELIVERY_DURATION_BUCKETS_IN_MS: ReadonlyArray<number>;
        }
      ).NOTIFICATION_DELIVERY_DURATION_BUCKETS_IN_MS,
    ]).toEqual(buckets);
  });

  test("the send lag histogram's edges sit close around a minute, and reach an hour", async () => {
    /*
     * notification.send.lag (issue #6646): the workers that send what a
     * wait made due run once a minute, so one that keeps up sends within a
     * minute or so of the moment - an SLO of "within 90 seconds" has an
     * edge to be read off - and one that fell behind shows by how many
     * minutes, up to an hour.
     */
    const { Telemetry, AppMetrics } = await loadFresh();

    AppMetrics["getNotificationSendLag"]!();

    const options: {
      name: string;
      description: string;
      explicitBucketBoundaries?: Array<number>;
    } = Telemetry.getHistogram.mock.calls[0]![0] as {
      name: string;
      description: string;
      explicitBucketBoundaries?: Array<number>;
    };

    expect(options.name).toBe("notification.send.lag");

    const buckets: Array<number> = options.explicitBucketBoundaries || [];

    expect(buckets).toEqual([
      1000, 5000, 10000, 15000, 30000, 45000, 60000, 75000, 90000, 120000,
      180000, 300000, 600000, 1800000, 3600000,
    ]);

    for (let i: number = 1; i < buckets.length; i++) {
      expect(buckets[i]!).toBeGreaterThan(buckets[i - 1]!);
    }

    // The catalog's own copy, which the histogram is made from.
    expect([
      ...(
        AppMetrics as unknown as {
          NOTIFICATION_SEND_LAG_BUCKETS_IN_MS: ReadonlyArray<number>;
        }
      ).NOTIFICATION_SEND_LAG_BUCKETS_IN_MS,
    ]).toEqual(buckets);

    // It says what it times, and how it is told apart.
    expect(options.description).toContain("was due");
    expect(options.description).toContain(
      "Partitioned by channel, schedule and trigger type",
    );
  });

  test("the final status metrics say what they count", async () => {
    const { Telemetry, AppMetrics } = await loadFresh();

    AppMetrics["getNotificationDeliveryCounter"]!();
    AppMetrics["getNotificationDeliveryDuration"]!();

    const counter: { description: string } = Telemetry.getCounter.mock
      .calls[0]![0] as { description: string };
    const histogram: { description: string } = Telemetry.getHistogram.mock
      .calls[0]![0] as { description: string };

    expect(counter.description).toContain("Each message is counted once");
    expect(histogram.description).toContain("not timed");
  });

  test("every metric name in the catalog is unique", () => {
    const names: Array<string> = CATALOG.map((e: Instrument) => {
      return e.name;
    });
    expect(new Set(names).size).toBe(names.length);
  });

  /*
   * What a write waits for on account of live updates (#8964): the table,
   * the kind of write and how the decision ended - bounded, never a record
   * or a project - and buckets from a millisecond to past the most a write
   * waits (Realtime.BEFORE_WRITE_DECISION_TIMEOUT_IN_MS, 2 s).
   */
  test("the live-update decision metrics carry bounded attributes and buckets that reach past the wait's limit", async () => {
    const { Telemetry, AppMetrics } = await loadFresh();

    const attributes: Record<string, unknown> = AppMetrics as unknown as Record<
      string,
      unknown
    >;

    expect([
      attributes["REALTIME_TABLE_ATTRIBUTE"],
      attributes["REALTIME_EVENT_TYPE_ATTRIBUTE"],
      attributes["REALTIME_OUTCOME_ATTRIBUTE"],
    ]).toEqual([
      "oneuptime.realtime.table",
      "oneuptime.realtime.event_type",
      "oneuptime.realtime.outcome",
    ]);

    AppMetrics["getRealtimeBeforeWriteDecisionDuration"]!();

    const options: {
      explicitBucketBoundaries?: Array<number>;
      description: string;
    } = Telemetry.getHistogram.mock.calls[0]![0] as {
      explicitBucketBoundaries?: Array<number>;
      description: string;
    };
    const buckets: Array<number> = options.explicitBucketBoundaries || [];

    expect(buckets[0]).toBe(1);
    for (let i: number = 1; i < buckets.length; i++) {
      expect(buckets[i]!).toBeGreaterThan(buckets[i - 1]!);
    }
    expect(buckets).toContain(2000);
    expect(buckets[buckets.length - 1]!).toBeGreaterThan(2000);
    expect(options.description).toContain("before it was made");
  });
});

describe("the daily metered usage report's pass", () => {
  /*
   * The pass over every project is carried on by hourly runs (ee:
   * MeteredReportPass, #12340). Whether it finishes every day is read from
   * how long a pass took - hours to days - and how many projects are left.
   */
  test("its duration is in seconds, with buckets from minutes to days", async () => {
    const { Telemetry, AppMetrics } = await loadFresh();

    AppMetrics["getBillingMeteredReportPassDuration"]!();

    const buckets: Array<number> =
      (
        Telemetry.getHistogram.mock.calls[0]![0] as {
          explicitBucketBoundaries?: Array<number>;
        }
      ).explicitBucketBoundaries || [];

    for (let i: number = 1; i < buckets.length; i++) {
      expect(buckets[i]!).toBeGreaterThan(buckets[i - 1]!);
    }
    // A day, and a pass that took longer than one.
    expect(buckets).toContain(86400);
    expect(buckets[buckets.length - 1]!).toBeGreaterThan(86400);
  });

  test("its projects-left gauge is registered once, and observes only a count this server has", async () => {
    const { Telemetry, AppMetrics } = await loadFresh();

    const register: (read: () => number | null) => void = (
      AppMetrics as unknown as {
        registerBillingMeteredReportPassGauge: (
          read: () => number | null,
        ) => void;
      }
    ).registerBillingMeteredReportPassGauge.bind(AppMetrics);
    const getObservableGauge: jest.Mock = (
      Telemetry as unknown as { getObservableGauge: jest.Mock }
    ).getObservableGauge;

    getObservableGauge.mockClear();

    let projectsLeft: number | null = null;
    const read: () => number | null = (): number | null => {
      return projectsLeft;
    };

    register(read);
    register(read);

    expect(getObservableGauge).toHaveBeenCalledTimes(1);

    const options: {
      name: string;
      unit: string;
      callback: (result: { observe: (value: number) => void }) => void;
    } = getObservableGauge.mock.calls[0]![0] as {
      name: string;
      unit: string;
      callback: (result: { observe: (value: number) => void }) => void;
    };

    expect(options.name).toBe(
      "oneuptime.billing.metered_report.pass.projects_left",
    );
    expect(options.unit).toBe("1");

    const observed: Array<number> = [];
    const result: { observe: (value: number) => void } = {
      observe: (value: number): void => {
        observed.push(value);
      },
    };

    // Another server ran the report last: nothing to observe here.
    options.callback(result);
    projectsLeft = 1234;
    options.callback(result);
    projectsLeft = 0;
    options.callback(result);

    expect(observed).toEqual([1234, 0]);
  });
});

describe("the probe's certificate revocation caches", () => {
  /*
   * How full the probe's CRL cache is (#12306): how many CRLs it keeps and
   * the memory they take, which PROBE_CRL_CACHE_MAX_MB bounds.
   */
  test("its CRL cache gauges are registered once, and observe what the probe keeps now", async () => {
    const { Telemetry, AppMetrics } = await loadFresh();

    const register: (read: () => { entries: number; bytes: number }) => void = (
      AppMetrics as unknown as {
        registerProbeCrlCacheGauges: (
          read: () => { entries: number; bytes: number },
        ) => void;
      }
    ).registerProbeCrlCacheGauges.bind(AppMetrics);
    const getObservableGauge: jest.Mock = (
      Telemetry as unknown as { getObservableGauge: jest.Mock }
    ).getObservableGauge;

    getObservableGauge.mockClear();

    let kept: { entries: number; bytes: number } = { entries: 0, bytes: 0 };
    const read: () => { entries: number; bytes: number } = (): {
      entries: number;
      bytes: number;
    } => {
      return kept;
    };

    register(read);
    register(read);

    expect(getObservableGauge).toHaveBeenCalledTimes(2);

    const gauges: Array<{
      name: string;
      unit: string;
      callback: (result: { observe: (value: number) => void }) => void;
    }> = getObservableGauge.mock.calls.map((call: Array<unknown>) => {
      return call[0] as {
        name: string;
        unit: string;
        callback: (result: { observe: (value: number) => void }) => void;
      };
    });

    expect(
      gauges.map((gauge: { name: string; unit: string }): Array<string> => {
        return [gauge.name, gauge.unit];
      }),
    ).toEqual([
      ["probe.certificate_revocation.crl_cache.size", "1"],
      ["probe.certificate_revocation.crl_cache.bytes", "By"],
    ]);

    kept = { entries: 300, bytes: 55 * 1024 * 1024 };

    const observed: Array<number> = [];

    for (const gauge of gauges) {
      gauge.callback({
        observe: (value: number): void => {
          observed.push(value);
        },
      });
    }

    expect(observed).toEqual([300, 55 * 1024 * 1024]);
  });
});
