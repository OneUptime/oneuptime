import RunCron from "../../Utils/Cron";
import { EVERY_FIFTEEN_MINUTE } from "Common/Utils/CronTime";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import InsightScanner, {
  INSIGHT_SCAN_TIME_LIMIT_IN_MS,
} from "Common/Server/Utils/AI/SRE/Insights/InsightScanner";

/*
 * AI Insights watch loop: runs the deterministic telemetry detectors
 * for every project with AI Insights on (enableAiInsights, on for new
 * projects) or a telemetry lane on, and dedupes the findings into the quiet
 * insights inbox. Detectors are statistical sensors — no LLM runs in this
 * loop; budgeted triage/fix work is enqueued per NEW finding afterwards.
 *
 * A run scans a few projects at a time and starts none once its deadline is
 * near; the next run carries on after the last project it started
 * (InsightScanner.scanAllProjects). The time limit, with its grace, is
 * shorter than the 15-minute tick, so runs never overlap.
 */
RunCron(
  "AIInsight:ScanForInsights",
  {
    schedule: EVERY_FIFTEEN_MINUTE,
    runOnStartup: false,
    timeoutInMS: INSIGHT_SCAN_TIME_LIMIT_IN_MS,
  },
  async (deadline?: JobDeadline) => {
    await InsightScanner.scanAllProjects(deadline);
  },
);
