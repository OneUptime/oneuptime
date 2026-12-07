import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import { ProfileInsightEvidence } from "../../../../Types/AI/AIInsightEvidence";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import {
  ExternalPullRequestWatchMetadata,
  ProfileFixBaseline,
} from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import {
  getOwnCodeValue,
  getShareOfWindow,
} from "../../../../Utils/Profiles/ProfileHotspot";
import AIInsightService from "../../../Services/AIInsightService";
import ProfileAggregationService, {
  FunctionFocusResult,
} from "../../../Services/ProfileAggregationService";
import ProfileEvidence, { ProfileKind } from "../../Profile/ProfileEvidence";
import FixProductionSideEffectGuard from "./FixProductionSideEffectGuard";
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
  PROFILE_FIX_THRESHOLDS,
  ProfileMeasure,
  decideProfileBaseline,
  decideProfileVerdict,
  describeProfileCategory,
  describeProfileFunction,
} from "./ProfileFixVerdict";

/*
 * A merged profile optimization fix (ProfileHotspot), watched in production:
 * the Profile check of FixProductionVerifier (#13177).
 *
 * What it measures is decided once, on the fix's first check, from its
 * originating ProfileHotspot insight and kept with its own-code share in the
 * week before the merge (ProfileFixBaseline). Then the deploy that ships it
 * is found like any fix's, the function's own-code share after the deploy's
 * rollout grace is measured once it has run a day and about hourly after,
 * and ProfileFixVerdict decides. On Verified the originating insight is
 * resolved; on Regressed it is reopened.
 */

interface ProfileTarget {
  serviceId: ObjectID;
  functionName: string;
  fileName: string;
  profileType: string;
  category: string;
  insightId?: ObjectID | undefined;
}

export default class ProfileFixWatch {
  public static async verify(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
  ): Promise<void> {
    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);
    let baseline: ProfileFixBaseline | undefined =
      fix.productionBaseline?.profile;

    if (!baseline) {
      const target: ProfileTarget | FixProductionVerdict =
        await ProfileFixWatch.readTarget(fix);

      if ("status" in target) {
        await FixProductionVerifier.settle(fix, run, target);
        return;
      }

      const from: Date = OneUptimeDate.addRemoveDurationInDays(
        mergedAt,
        -PROFILE_FIX_THRESHOLDS.baselineDays,
      );
      const measure: ProfileMeasure | null =
        await FixProductionVerifier.readOrSettle({
          fix,
          run,
          isOver: Boolean(decideDeployWait({ mergedAt, now: run.now })),
          summary:
            "The service's profiles in the week before the merge could not be read in the 14 days after the fix merged, so whether it made the code faster cannot be told.",
          read: (): Promise<ProfileMeasure> => {
            return ProfileFixWatch.measureFunction({
              projectId: fix.projectId!,
              serviceId: target.serviceId,
              functionName: target.functionName,
              fileName: target.fileName,
              profileType: target.profileType,
              from,
              to: mergedAt,
            });
          },
        });

      if (!measure) {
        return;
      }

      baseline = {
        serviceId: target.serviceId.toString(),
        functionName: target.functionName,
        fileName: target.fileName,
        profileType: target.profileType,
        category: target.category,
        ...(target.insightId ? { insightId: target.insightId.toString() } : {}),
        ownShare: measure.ownShare,
        windowSampleCount: measure.windowSampleCount,
        functionSampleCount: measure.functionSampleCount,
        from: from.toISOString(),
        to: mergedAt.toISOString(),
      };

      await FixProductionVerifier.saveBaseline(fix, { profile: baseline });

      const thin: FixProductionVerdict | null = decideProfileBaseline({
        baseline: measure,
        functionLabel: describeProfileFunction(baseline),
        categoryNoun: describeProfileCategory(baseline.category),
      });

      if (thin) {
        await FixProductionVerifier.settle(fix, run, thin);
        return;
      }
    }

    const serviceId: ObjectID = new ObjectID(baseline.serviceId);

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
      rolloutGraceMinutes: PROFILE_FIX_THRESHOLDS.rolloutGraceMinutes,
    });
    const hasRunADay: boolean =
      watched >= PROFILE_FIX_THRESHOLDS.minWatchHours * HOUR_IN_MS;

    // Past the first day, measured about hourly: in between there is nothing new.
    if (
      hasRunADay &&
      !shipped.isNew &&
      !isMeasureDue({
        watchedMs: watched,
        minWatchHours: PROFILE_FIX_THRESHOLDS.minWatchHours,
        maxWatchDays: PROFILE_FIX_THRESHOLDS.maxWatchDays,
      })
    ) {
      return;
    }

    let sinceDeploy: ProfileMeasure | null = null;

    if (hasRunADay) {
      const measured: ProfileFixBaseline = baseline;

      sinceDeploy = await FixProductionVerifier.readOrSettle({
        fix,
        run,
        isOver:
          watched >= PROFILE_FIX_THRESHOLDS.maxWatchDays * 24 * HOUR_IN_MS,
        summary:
          "The service's profiles since the deploy could not be read before the watch ended, so whether the fix reduced the function's share cannot be told.",
        read: (): Promise<ProfileMeasure> => {
          return ProfileFixWatch.measureFunction({
            projectId: fix.projectId!,
            serviceId,
            functionName: measured.functionName,
            fileName: measured.fileName,
            profileType: measured.profileType,
            from: FixProductionVerifier.sinceDeployWindowStart({ shipped }),
            to: run.now,
          });
        },
      });

      if (!sinceDeploy) {
        return;
      }
    }

    const targetVerdict: FixProductionVerdict = decideProfileVerdict({
      deployedAt: shipped.deployedAt,
      now: run.now,
      baseline: {
        ownShare: baseline.ownShare,
        windowSampleCount: baseline.windowSampleCount,
        functionSampleCount: baseline.functionSampleCount,
      },
      sinceDeploy,
      deployLabel: FixProductionVerifier.deployLabelOf(shipped),
      functionLabel: describeProfileFunction(baseline),
      categoryNoun: describeProfileCategory(baseline.category),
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

  /*
   * Measures one function's own-code share of a service's profile window.
   * Calls ProfileAggregationService.getFunctionFocus directly so a function
   * that was completely optimized away (0 samples) still reports the service's
   * windowSampleCount and ownShare = 0.
   */
  public static async measureFunction(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    functionName: string;
    fileName: string;
    profileType: string;
    from: Date;
    to: Date;
  }): Promise<ProfileMeasure> {
    if (data.to.getTime() <= data.from.getTime()) {
      return { ownShare: 0, windowSampleCount: 0, functionSampleCount: 0 };
    }

    const serviceFilter: { serviceIds: Array<ObjectID> } = {
      serviceIds: [data.serviceId],
    };
    const kind: ProfileKind | null = await ProfileEvidence.resolveKind({
      projectId: data.projectId,
      window: { startTime: data.from, endTime: data.to },
      serviceFilter,
      selection: data.profileType,
    });

    if (!kind) {
      return { ownShare: 0, windowSampleCount: 0, functionSampleCount: 0 };
    }

    const focus: FunctionFocusResult =
      await ProfileAggregationService.getFunctionFocus({
        projectId: data.projectId,
        functionName: data.functionName,
        fileName: data.fileName,
        startTime: data.from,
        endTime: data.to,
        ...serviceFilter,
        profileTypes: kind.queryTypes,
      });

    const ownValue: number =
      focus.totalValue > 0 ? getOwnCodeValue(focus.callees) : 0;

    return {
      ownShare: getShareOfWindow(ownValue, focus.windowTotal),
      windowSampleCount: focus.windowSampleCount,
      functionSampleCount: focus.sampleCount,
    };
  }

  // What the profile fix targets, or the verdict that it cannot be measured.
  public static async readTarget(
    fix: AIAgentTaskPullRequest,
  ): Promise<ProfileTarget | FixProductionVerdict> {
    const aiRun: AIRun | null = await FixProductionVerifier.readRun(fix);
    const externalWatch: ExternalPullRequestWatchMetadata | undefined =
      fix.productionBaseline?.externalWatch;

    if (!aiRun && externalWatch) {
      if (
        externalWatch.targetServiceId &&
        ObjectID.isValidUUID(externalWatch.targetServiceId) &&
        externalWatch.targetFunctionName
      ) {
        const profileType: string = externalWatch.targetProfileType || "cpu";

        return {
          serviceId: new ObjectID(externalWatch.targetServiceId),
          functionName: externalWatch.targetFunctionName,
          fileName: externalWatch.targetFileName || "",
          profileType,
          category: profileType,
          ...(externalWatch.targetInsightId &&
          ObjectID.isValidUUID(externalWatch.targetInsightId)
            ? { insightId: new ObjectID(externalWatch.targetInsightId) }
            : {}),
        };
      }

      if (
        !externalWatch.targetInsightId ||
        !ObjectID.isValidUUID(externalWatch.targetInsightId)
      ) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "This watched pull request names no service and function to measure in profiles.",
        };
      }
    }

    if (!aiRun && !externalWatch) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The task that opened this fix no longer exists, so the profiled function it optimized cannot be measured.",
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
          "The task that opened this fix names no profile insight, so the function it optimized cannot be measured.",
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
        evidence: true,
      },
      props: { isRoot: true },
    });

    const evidence: ProfileInsightEvidence | undefined =
      insight?.evidence?.profile;

    if (
      !insight?.id ||
      insight.insightType !== AIInsightType.ProfileHotspot ||
      !evidence ||
      !evidence.functionName
    ) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The profile insight this fix was opened for no longer exists or names no function, so it cannot be verified.",
      };
    }

    const serviceId: ObjectID | undefined =
      insight.telemetryServiceId ||
      (evidence.serviceId && ObjectID.isValidUUID(evidence.serviceId)
        ? new ObjectID(evidence.serviceId)
        : undefined);

    if (!serviceId) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The profile insight this fix was opened for names no service, so its profiles cannot be measured.",
      };
    }

    return {
      serviceId,
      functionName: evidence.functionName,
      fileName: evidence.fileName || "",
      profileType: evidence.profileType || "cpu",
      category: evidence.category || evidence.profileType || "cpu",
      insightId: insight.id,
    };
  }
}
