import RunCron from "../../Utils/Cron";
import { EVERY_HOUR } from "Common/Utils/CronTime";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import AdaptiveAutonomyEvaluator, {
  ADAPTIVE_AUTONOMY_TIME_LIMIT_IN_MS,
  AdaptiveAutonomySweepResult,
} from "Common/Server/Utils/AI/Outcomes/AdaptiveAutonomyEvaluator";

export const ADAPTIVE_AUTONOMY_JOB_NAME: string = "AI:EvaluateAdaptiveAutonomy";

export async function evaluateAdaptiveAutonomy(
  deadline: JobDeadline = JobDeadline.none(),
): Promise<AdaptiveAutonomySweepResult> {
  return await AdaptiveAutonomyEvaluator.evaluateAllProjects({
    deadline,
    jobName: ADAPTIVE_AUTONOMY_JOB_NAME,
  });
}

/*
 * Closes the Eval-to-Policy adaptive autonomy loop (Issue #13196):
 * evaluates rolling remediation verification outcomes, auto-demotes
 * chronically failing FullAuto rules back to Suggest (approval required)
 * with hysteresis and owner notification, computes promotion-readiness
 * recommendations for Suggest rules, and tunes per-(project, detector)
 * AIInsight sensitivity thresholds from human verdicts.
 *
 * Keyset-paged over projects with Valkey cursor rotation and stops cleanly
 * before its deadline so hourly runs never overlap.
 */
RunCron(
  ADAPTIVE_AUTONOMY_JOB_NAME,
  {
    schedule: EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: ADAPTIVE_AUTONOMY_TIME_LIMIT_IN_MS,
  },
  async (deadline?: JobDeadline): Promise<void> => {
    await evaluateAdaptiveAutonomy(deadline);
  },
);
