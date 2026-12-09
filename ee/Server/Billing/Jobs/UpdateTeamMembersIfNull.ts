import RunCron from "App/FeatureSet/Workers/Utils/Cron";
import CronRunReport from "App/FeatureSet/Workers/Utils/CronRunReport";
import { EVERY_FIFTEEN_MINUTE, EVERY_MINUTE } from "Common/Utils/CronTime";
import {
  IsBillingEnabled,
  IsDevelopment,
} from "Common/Server/EnvironmentConfig";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import SeatReconciliation, {
  SeatReconciliationResult,
} from "../SeatReconciliation";

/*
 * Keep the existing name so previously registered repeatable jobs still have a
 * handler. Reconciles the subscribed projects whose acknowledged seats are
 * not the people they have: a missed membership-triggered sync can leave an
 * older count, a failed provider call an unknown (null) one. One statement
 * finds them (SeatReconciliation, #12371); a run with nothing drifted calls
 * no lock and no payment provider. It stops at its deadline, between
 * projects. A project whose seats could not be synced is tried again next
 * run, and the run ends as failed (#13052): each is logged where it failed.
 */
RunCron(
  "PaymentProvider:UpdateTeamMembersIfNull",
  {
    schedule: IsDevelopment ? EVERY_MINUTE : EVERY_FIFTEEN_MINUTE,
    runOnStartup: false,
  },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    if (!IsBillingEnabled) {
      return;
    }

    const result: SeatReconciliationResult = await SeatReconciliation.reconcile(
      { deadline: deadline },
    );

    report.partial({
      failed: result.failed,
      done: result.synced,
      what: "projects whose seats had drifted",
    });
  },
);
