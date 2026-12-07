import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Service from "../../../../Models/DatabaseModels/Service";
import {
  MetricDriftInsightEvidence,
  MetricInsightEvidence,
} from "../../../../Types/AI/AIInsightEvidence";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import {
  ExternalPullRequestWatchMetadata,
  MetricHealthFixBaseline,
  MetricHealthFixKind,
  TelemetryFixSignal,
} from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import {
  METRIC_INSIGHT_REQUEST_METRIC_PREFIXES,
  MetricCardinalityShape,
  MetricShapeReading,
  pickHistogramReading,
} from "../../../../Utils/Metrics/MetricInsight";
import AIInsightService from "../../../Services/AIInsightService";
import MetricAggregationService, {
  MetricAttributeCardinalityRow,
  MetricShapeRow,
} from "../../../Services/MetricAggregationService";
import ServiceService from "../../../Services/ServiceService";
import FixProductionSideEffectGuard from "./FixProductionSideEffectGuard";
import FixProductionTelemetry from "./FixProductionTelemetry";
import {
  FixProductionVerdict,
  HOUR_IN_MS,
  decideDeployWait,
  isMeasureDue,
  watchedMilliseconds,
} from "./FixProductionVerdict";
import FixProductionVerifier, {
  ShippedFix,
  VerifierRun,
} from "./FixProductionVerifier";
import {
  METRIC_FIX_THRESHOLDS,
  MetricMeasure,
  decideMetricBaseline,
  decideMetricVerdict,
  describeMetricSubject,
  measureHistogramShape,
} from "./MetricFixVerdict";
import { TelemetrySignalCounts } from "./TelemetryFixVerdict";

/*
 * A merged metric fix (MetricHighCardinality, MetricHistogramBuckets,
 * MetricMissingMetrics, MetricMissingRequestMetrics, MetricDrift), watched
 * in production: the MetricHealth check of FixProductionVerifier (#13177).
 *
 * Captures the pre-merge baseline once on the first check, waits for the
 * deploy, then measures post-deploy metric health once the fix has run a day
 * and about hourly thereafter. Cardinality checks compare equal 24-hour
 * windows (24h before merge vs most recent 24h after deploy) so distinct
 * counts are strictly apples-to-apples. Resolves the originating insight on
 * Verified and reopens it on Regressed.
 */

interface MetricTarget {
  kind: MetricHealthFixKind;
  serviceId?: ObjectID | undefined;
  serviceName?: string | undefined;
  metricName?: string | undefined;
  attributeKey?: string | undefined;
  namePattern?: string | undefined;
  bucketProblem?: string | undefined;
  targetValue?: number | undefined;
  insightId?: ObjectID | undefined;
}

export default class MetricFixWatch {
  public static async verify(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
  ): Promise<void> {
    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);
    let baseline: MetricHealthFixBaseline | undefined =
      fix.productionBaseline?.metricHealth;

    if (!baseline) {
      const target: MetricTarget | FixProductionVerdict =
        await MetricFixWatch.readTarget(fix);

      if ("status" in target) {
        await FixProductionVerifier.settle(fix, run, target);
        return;
      }

      const isCardinality: boolean = MetricFixWatch.isCardinalityKind(
        target.kind,
      );
      const from: Date = isCardinality
        ? new Date(
            mergedAt.getTime() -
              METRIC_FIX_THRESHOLDS.cardinalityWindowHours * HOUR_IN_MS,
          )
        : OneUptimeDate.addRemoveDurationInDays(
            mergedAt,
            -METRIC_FIX_THRESHOLDS.baselineDays,
          );

      const measure: MetricMeasure | null =
        await FixProductionVerifier.readOrSettle({
          fix,
          run,
          isOver: Boolean(decideDeployWait({ mergedAt, now: run.now })),
          summary:
            "The metric baseline before the merge could not be read in the 14 days after the fix merged, so whether the metric issue improved cannot be told.",
          read: (): Promise<MetricMeasure> => {
            return MetricFixWatch.measureWindow({
              projectId: fix.projectId!,
              kind: target.kind,
              serviceId: target.serviceId,
              metricName: target.metricName,
              attributeKey: target.attributeKey,
              namePattern: target.namePattern,
              from,
              to: mergedAt,
            });
          },
        });

      if (!measure) {
        return;
      }

      baseline = {
        kind: target.kind,
        ...(target.serviceId ? { serviceId: target.serviceId.toString() } : {}),
        ...(target.insightId ? { insightId: target.insightId.toString() } : {}),
        ...(target.metricName ? { metricName: target.metricName } : {}),
        ...(target.attributeKey ? { attributeKey: target.attributeKey } : {}),
        ...(target.namePattern ? { namePattern: target.namePattern } : {}),
        ...(target.bucketProblem
          ? { bucketProblem: target.bucketProblem }
          : {}),
        baselineValue: measure.value,
        ...(target.targetValue !== undefined
          ? { targetValue: target.targetValue }
          : {}),
        sampleCount: measure.sampleCount,
        ...(measure.hasNoBuckets ? { hasNoBuckets: true } : {}),
        from: from.toISOString(),
        to: mergedAt.toISOString(),
      };

      await FixProductionVerifier.saveBaseline(fix, { metricHealth: baseline });

      const thin: FixProductionVerdict | null = decideMetricBaseline({
        kind: baseline.kind,
        baseline: measure,
        targetValue: baseline.targetValue,
        subjectLabel: describeMetricSubject({
          kind: baseline.kind,
          metricName: baseline.metricName,
          attributeKey: baseline.attributeKey,
          namePattern: baseline.namePattern,
          serviceName: target.serviceName,
        }),
      });

      if (thin) {
        await FixProductionVerifier.settle(fix, run, thin);
        return;
      }
    }

    const serviceId: ObjectID | undefined = baseline.serviceId
      ? new ObjectID(baseline.serviceId)
      : undefined;

    const shipped: ShippedFix | null = await FixProductionVerifier.awaitDeploy({
      fix,
      run,
      serviceId,
      mergedAt,
    });

    if (!shipped) {
      return;
    }

    const watched: number = watchedMilliseconds({
      deployedAt: shipped.deployedAt,
      now: run.now,
      rolloutGraceMinutes: METRIC_FIX_THRESHOLDS.rolloutGraceMinutes,
    });
    const hasRunADay: boolean =
      watched >= METRIC_FIX_THRESHOLDS.minWatchHours * HOUR_IN_MS;

    if (
      hasRunADay &&
      !shipped.isNew &&
      !isMeasureDue({
        watchedMs: watched,
        minWatchHours: METRIC_FIX_THRESHOLDS.minWatchHours,
        maxWatchDays: METRIC_FIX_THRESHOLDS.maxWatchDays,
      })
    ) {
      return;
    }

    let sinceDeploy: MetricMeasure | null = null;

    if (hasRunADay) {
      const measured: MetricHealthFixBaseline = baseline;

      sinceDeploy = await FixProductionVerifier.readOrSettle({
        fix,
        run,
        isOver: watched >= METRIC_FIX_THRESHOLDS.maxWatchDays * 24 * HOUR_IN_MS,
        summary:
          "The metric data since the deploy could not be read before the watch ended, so whether the fix improved it cannot be told.",
        read: async (): Promise<MetricMeasure> => {
          const version: string | undefined =
            await FixProductionVerifier.versionToRead({
              projectId: fix.projectId!,
              serviceId,
              shipped,
              now: run.now,
            });
          const sinceStart: Date = FixProductionVerifier.sinceDeployWindowStart(
            {
              shipped,
              version,
            },
          );
          /*
           * For cardinality checks, read an equal-length window (the most
           * recent cardinalityWindowHours inside [sinceStart, now]) so
           * distinct counts match the baseline window's duration.
           */
          const from: Date = MetricFixWatch.isCardinalityKind(measured.kind)
            ? new Date(
                Math.max(
                  sinceStart.getTime(),
                  run.now.getTime() -
                    METRIC_FIX_THRESHOLDS.cardinalityWindowHours * HOUR_IN_MS,
                ),
              )
            : sinceStart;

          return MetricFixWatch.measureWindow({
            projectId: fix.projectId!,
            kind: measured.kind,
            serviceId,
            metricName: measured.metricName,
            attributeKey: measured.attributeKey,
            namePattern: measured.namePattern,
            from,
            to: run.now,
            version,
          });
        },
      });

      if (!sinceDeploy) {
        return;
      }
    }

    const targetVerdict: FixProductionVerdict = decideMetricVerdict({
      kind: baseline.kind,
      deployedAt: shipped.deployedAt,
      now: run.now,
      baseline: {
        value: baseline.baselineValue,
        sampleCount: baseline.sampleCount,
        ...(baseline.hasNoBuckets ? { hasNoBuckets: true } : {}),
      },
      targetValue: baseline.targetValue,
      sinceDeploy,
      deployLabel: FixProductionVerifier.deployLabelOf(shipped),
      subjectLabel: describeMetricSubject({
        kind: baseline.kind,
        metricName: baseline.metricName,
        attributeKey: baseline.attributeKey,
        namePattern: baseline.namePattern,
        serviceName: await MetricFixWatch.serviceNameOf(fix, baseline),
      }),
    });

    const verdict: FixProductionVerdict =
      await FixProductionSideEffectGuard.guardVerdict({
        verdict: targetVerdict,
        projectId: fix.projectId!,
        serviceId,
        shipped,
        now: run.now,
      });

    await FixProductionVerifier.settle(
      fix,
      run,
      verdict,
      shipped.isNew ? shipped : undefined,
    );

    if (
      baseline.insightId &&
      (verdict.status === FixProductionStatus.Verified ||
        verdict.status === FixProductionStatus.Regressed)
    ) {
      await FixProductionVerifier.markInsight({
        fix,
        insightId: new ObjectID(baseline.insightId),
        status: verdict.status,
      });
    }
  }

  public static async measureWindow(data: {
    projectId: ObjectID;
    kind: MetricHealthFixKind;
    serviceId?: ObjectID | undefined;
    metricName?: string | undefined;
    attributeKey?: string | undefined;
    namePattern?: string | undefined;
    from: Date;
    to: Date;
    version?: string | undefined;
  }): Promise<MetricMeasure> {
    if (data.to.getTime() <= data.from.getTime()) {
      return { value: 0, sampleCount: 0 };
    }

    switch (data.kind) {
      case MetricHealthFixKind.HighCardinalityAttribute: {
        if (!data.serviceId || !data.metricName || !data.attributeKey) {
          return { value: 0, sampleCount: 0 };
        }

        const key: { metricName: string; serviceId: string } = {
          metricName: data.metricName,
          serviceId: data.serviceId.toString(),
        };

        const [shapes, attributes]: [
          Array<MetricShapeRow>,
          Array<MetricAttributeCardinalityRow>,
        ] = await Promise.all([
          MetricAggregationService.getMetricShapes({
            projectId: data.projectId,
            startTime: data.from,
            endTime: data.to,
            metrics: [key],
          }),
          MetricAggregationService.getMetricAttributeCardinality({
            projectId: data.projectId,
            startTime: data.from,
            endTime: data.to,
            metrics: [key],
            minValueCount: 1,
            sampleSize: 1,
          }),
        ]);

        const sampleCount: number = shapes.reduce(
          (sum: number, row: MetricShapeRow): number => {
            return sum + (row.dataPointCount || 0);
          },
          0,
        );
        const match: MetricAttributeCardinalityRow | undefined =
          attributes.find((row: MetricAttributeCardinalityRow): boolean => {
            return row.key === data.attributeKey;
          });

        return {
          value: match?.valueCount || 0,
          sampleCount,
        };
      }

      case MetricHealthFixKind.HighCardinalityName: {
        if (!data.serviceId || !data.namePattern) {
          return { value: 0, sampleCount: 0 };
        }

        return FixProductionTelemetry.measureExplodedMetricNames({
          projectId: data.projectId,
          serviceId: data.serviceId,
          namePattern: data.namePattern,
          from: data.from,
          to: data.to,
          version: data.version,
        });
      }

      case MetricHealthFixKind.HistogramBuckets: {
        if (!data.serviceId || !data.metricName) {
          return { value: 0, sampleCount: 0 };
        }

        const shapes: Array<MetricShapeRow> =
          await MetricAggregationService.getMetricShapes({
            projectId: data.projectId,
            startTime: data.from,
            endTime: data.to,
            metrics: [
              {
                metricName: data.metricName,
                serviceId: data.serviceId.toString(),
              },
            ],
          });
        const histogram: MetricShapeReading | null =
          pickHistogramReading(shapes);

        return measureHistogramShape(histogram);
      }

      case MetricHealthFixKind.MissingMetrics:
      case MetricHealthFixKind.MissingRequestMetrics: {
        if (!data.serviceId) {
          return { value: 0, sampleCount: 0 };
        }

        const [metricCount, signals]: [number, TelemetrySignalCounts] =
          await Promise.all([
            FixProductionTelemetry.measureServiceMetrics({
              projectId: data.projectId,
              serviceId: data.serviceId,
              from: data.from,
              to: data.to,
              version: data.version,
              ...(data.kind === MetricHealthFixKind.MissingRequestMetrics
                ? { namePrefixes: METRIC_INSIGHT_REQUEST_METRIC_PREFIXES }
                : {}),
            }),
            FixProductionTelemetry.countSignals(
              {
                projectId: data.projectId,
                serviceId: data.serviceId,
                from: data.from,
                to: data.to,
                version: data.version,
              },
              [TelemetryFixSignal.Spans],
            ),
          ]);

        return {
          value: metricCount,
          sampleCount: signals.spans,
        };
      }

      case MetricHealthFixKind.MetricDrift: {
        if (!data.metricName) {
          return { value: 0, sampleCount: 0 };
        }

        return FixProductionTelemetry.measureMetricMean({
          projectId: data.projectId,
          serviceId: data.serviceId,
          metricName: data.metricName,
          from: data.from,
          to: data.to,
          version: data.version,
        });
      }
    }
  }

  public static async readTarget(
    fix: AIAgentTaskPullRequest,
  ): Promise<MetricTarget | FixProductionVerdict> {
    const aiRun: AIRun | null = await FixProductionVerifier.readRun(fix);
    const externalWatch: ExternalPullRequestWatchMetadata | undefined =
      fix.productionBaseline?.externalWatch;

    if (!aiRun && externalWatch && !externalWatch.targetInsightId) {
      const kind: MetricHealthFixKind | undefined =
        externalWatch.targetMetricKind;
      const serviceId: ObjectID | undefined =
        externalWatch.targetServiceId &&
        ObjectID.isValidUUID(externalWatch.targetServiceId)
          ? new ObjectID(externalWatch.targetServiceId)
          : undefined;

      if (!kind) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "This watched pull request names no metric health check kind to verify in production.",
        };
      }

      const service: Service | null = serviceId
        ? await ServiceService.findOneBy({
            query: { _id: serviceId.toString(), projectId: fix.projectId! },
            select: { _id: true, name: true },
            props: { isRoot: true },
          })
        : null;

      if (kind !== MetricHealthFixKind.MetricDrift && !serviceId) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "This watched pull request names no service for the requested metric check.",
        };
      }

      if (
        kind === MetricHealthFixKind.HighCardinalityAttribute &&
        (!externalWatch.targetMetricName ||
          !externalWatch.targetMetricAttributeKey)
      ) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "This watched pull request names no metric or attribute key for high-cardinality verification.",
        };
      }

      if (
        kind === MetricHealthFixKind.HighCardinalityName &&
        !externalWatch.targetMetricNamePattern
      ) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "This watched pull request names no metric name pattern for high-cardinality verification.",
        };
      }

      if (
        (kind === MetricHealthFixKind.HistogramBuckets ||
          kind === MetricHealthFixKind.MetricDrift) &&
        !externalWatch.targetMetricName
      ) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "This watched pull request names no metric name for production verification.",
        };
      }

      return {
        kind,
        ...(serviceId ? { serviceId } : {}),
        ...(service?.name ? { serviceName: service.name } : {}),
        ...(externalWatch.targetMetricName
          ? { metricName: externalWatch.targetMetricName }
          : {}),
        ...(externalWatch.targetMetricAttributeKey
          ? { attributeKey: externalWatch.targetMetricAttributeKey }
          : {}),
        ...(externalWatch.targetMetricNamePattern
          ? { namePattern: externalWatch.targetMetricNamePattern }
          : {}),
        ...(externalWatch.targetMetricBucketProblem
          ? { bucketProblem: externalWatch.targetMetricBucketProblem }
          : {}),
        ...(externalWatch.targetMetricTargetValue !== undefined
          ? { targetValue: externalWatch.targetMetricTargetValue }
          : {}),
      };
    }

    if (!aiRun && !externalWatch) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The task that opened this fix no longer exists, so the metric issue it fixed cannot be measured.",
      };
    }

    const insightId: ObjectID | undefined =
      aiRun?.triggeredByAiInsightId ||
      (externalWatch?.targetInsightId &&
      ObjectID.isValidUUID(externalWatch.targetInsightId)
        ? new ObjectID(externalWatch.targetInsightId)
        : undefined);

    if (!insightId) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The task that opened this fix names no metric insight, so it cannot be verified.",
      };
    }

    const insight: AIInsight | null = await AIInsightService.findOneBy({
      query: {
        _id: insightId.toString(),
        projectId: fix.projectId!,
      },
      select: {
        _id: true,
        insightType: true,
        telemetryServiceId: true,
        serviceName: true,
        metricName: true,
        evidence: true,
      },
      props: { isRoot: true },
    });

    if (!insight?.id) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The metric insight this fix was opened for no longer exists, so it cannot be verified.",
      };
    }

    if (insight.insightType === AIInsightType.MetricDrift) {
      const drift: MetricDriftInsightEvidence | undefined =
        insight.evidence?.metricDrift;
      const metricName: string | undefined =
        drift?.metricName || insight.metricName || undefined;

      if (!metricName || !drift) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "The metric drift insight carries no metric name or prior baseline, so recovery cannot be verified.",
        };
      }

      const serviceId: ObjectID | undefined =
        insight.telemetryServiceId ||
        (drift.primaryEntityId && ObjectID.isValidUUID(drift.primaryEntityId)
          ? new ObjectID(drift.primaryEntityId)
          : undefined);

      return {
        kind: MetricHealthFixKind.MetricDrift,
        serviceId,
        serviceName: insight.serviceName || undefined,
        metricName,
        targetValue: drift.priorWeekMean,
        insightId: insight.id,
      };
    }

    const evidence: MetricInsightEvidence | undefined =
      insight.evidence?.metric;
    const serviceId: ObjectID | undefined =
      insight.telemetryServiceId ||
      (evidence?.serviceId && ObjectID.isValidUUID(evidence.serviceId)
        ? new ObjectID(evidence.serviceId)
        : undefined);

    if (!serviceId || !evidence) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The metric insight this fix was opened for names no service or evidence, so it cannot be verified.",
      };
    }

    if (insight.insightType === AIInsightType.MetricHighCardinality) {
      if (evidence.shape === MetricCardinalityShape.Name) {
        if (!evidence.namePattern) {
          return {
            status: FixProductionStatus.Unverifiable,
            summary:
              "The high-cardinality insight names no metric name pattern to watch in production.",
          };
        }

        return {
          kind: MetricHealthFixKind.HighCardinalityName,
          serviceId,
          serviceName: insight.serviceName || undefined,
          namePattern: evidence.namePattern,
          insightId: insight.id,
        };
      }

      const metricName: string | undefined =
        evidence.metricName || insight.metricName || undefined;

      if (!metricName || !evidence.attributeKey) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "The high-cardinality insight names no metric or attribute key to watch in production.",
        };
      }

      return {
        kind: MetricHealthFixKind.HighCardinalityAttribute,
        serviceId,
        serviceName: insight.serviceName || undefined,
        metricName,
        attributeKey: evidence.attributeKey,
        insightId: insight.id,
      };
    }

    if (insight.insightType === AIInsightType.MetricHistogramBuckets) {
      const metricName: string | undefined =
        evidence.metricName || insight.metricName || undefined;

      if (!metricName) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "The histogram bucket insight names no metric to watch in production.",
        };
      }

      return {
        kind: MetricHealthFixKind.HistogramBuckets,
        serviceId,
        serviceName: insight.serviceName || undefined,
        metricName,
        bucketProblem: evidence.bucketProblem,
        insightId: insight.id,
      };
    }

    if (insight.insightType === AIInsightType.MetricMissingMetrics) {
      return {
        kind: MetricHealthFixKind.MissingMetrics,
        serviceId,
        serviceName: insight.serviceName || undefined,
        insightId: insight.id,
      };
    }

    if (insight.insightType === AIInsightType.MetricMissingRequestMetrics) {
      return {
        kind: MetricHealthFixKind.MissingRequestMetrics,
        serviceId,
        serviceName: insight.serviceName || undefined,
        insightId: insight.id,
      };
    }

    return {
      status: FixProductionStatus.Unverifiable,
      summary:
        "The insight this fix was opened for is not a metric problem that can be verified.",
    };
  }

  private static isCardinalityKind(kind: MetricHealthFixKind): boolean {
    return (
      kind === MetricHealthFixKind.HighCardinalityAttribute ||
      kind === MetricHealthFixKind.HighCardinalityName
    );
  }

  private static async serviceNameOf(
    fix: AIAgentTaskPullRequest,
    baseline: MetricHealthFixBaseline,
  ): Promise<string | undefined> {
    if (!baseline.serviceId || baseline.metricName || baseline.namePattern) {
      return undefined;
    }

    const service: Service | null = await ServiceService.findOneBy({
      query: {
        _id: baseline.serviceId,
        projectId: fix.projectId!,
      },
      select: { _id: true, name: true },
      props: { isRoot: true },
    });

    return service?.name || undefined;
  }
}
