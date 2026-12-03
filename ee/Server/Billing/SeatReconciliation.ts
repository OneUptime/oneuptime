import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger, { LogAttributes } from "Common/Server/Utils/Logger";
import SubscriptionPlan from "Common/Types/Billing/SubscriptionPlan";
import DatabaseNotConnectedException from "Common/Types/Exception/DatabaseNotConnectedException";
import ObjectID from "Common/Types/ObjectID";
import { StatementRunner } from "./MeteredReportVisits";

/*
 * THE PROJECTS WHOSE SEATS THE PAYMENT PROVIDER HOLDS WRONG, FOUND IN ONE
 * STATEMENT (#12371).
 *
 * A project's seats are synced with its subscription after each change of
 * its people (TeamMemberSeatSyncJob), and the seat reconciliation catches
 * the rare one missed: a sync that failed for good, a job lost with
 * Valkey, a provider call that timed out after it applied (the seats are
 * marked unknown, null, before each call). It used to sync every
 * subscribed project, one after another, every fifteen minutes: a Valkey
 * lock, a read of the project, a count of its people - on OneUptime Cloud
 * every project, 96 times a day, for usually nothing.
 *
 * Now one statement finds the projects whose acknowledged seats
 * (Project.paymentProviderSubscriptionSeats) are not the people they have
 * (TeamMemberService.getUniqueTeamMemberCountInProject: the distinct users
 * with any membership, a pending invitation included, none deleted) - the
 * null "unknown" seats among them, as IS DISTINCT FROM tells null from
 * any count - and only those are synced, through the same seat sync as
 * ever. A run with nothing drifted is that one statement: no lock, no
 * payment provider call.
 *
 * Only projects the seat sync can sync are read: a subscription and a plan
 * this installation knows (SubscriptionPlan), which is what the sync itself
 * asks before it does anything. A project on a plan it does not know would
 * otherwise be found, and passed over by the sync, on every run.
 *
 * The projects come in pages, in id order, each read after the last id of
 * the page before, so a project whose sync fails is not read again in the
 * same run; the next run tries it again. A run stops at its deadline
 * (JobDeadline), between projects, and the next run picks up what it left.
 */

export const DRIFTED_SEATS_STATEMENT: string = `SELECT project."_id" AS "projectId"
  FROM "Project" project
 WHERE project."deletedAt" IS NULL
   AND project."paymentProviderSubscriptionId" IS NOT NULL
   AND project."paymentProviderPlanId" = ANY($1::text[])
   AND project."_id" > $2::uuid
   AND project."paymentProviderSubscriptionSeats" IS DISTINCT FROM (
         SELECT COUNT(DISTINCT member."userId")::int
           FROM "TeamMember" member
          WHERE member."projectId" = project."_id"
            AND member."deletedAt" IS NULL
       )
 ORDER BY project."_id"
 LIMIT $3`;

// Before every project id: where the first page starts.
export const FIRST_PAGE_AFTER: string = "00000000-0000-0000-0000-000000000000";

export interface SeatReconciliationResult {
  // How many pages the statement read.
  pagesRead: number;
  // Projects found whose seats had drifted.
  drifted: number;
  // Of those, the ones whose seats were synced.
  synced: number;
  // Of those, the ones whose sync failed: the next run tries them again.
  failed: number;
  // Whether the run stopped at its deadline before it was done.
  stoppedAtDeadline: boolean;
}

export default class SeatReconciliation {
  // How many drifted projects one read finds at most.
  public static PAGE_SIZE: number = 500;

  public static async reconcile(data: {
    deadline: JobDeadline;
    runner?: StatementRunner | undefined;
  }): Promise<SeatReconciliationResult> {
    const result: SeatReconciliationResult = {
      pagesRead: 0,
      drifted: 0,
      synced: 0,
      failed: 0,
      stoppedAtDeadline: false,
    };

    const planIds: Array<string> = this.getPlanIds();

    // No plan, no project the seat sync could sync.
    if (planIds.length === 0) {
      return result;
    }

    let after: string = FIRST_PAGE_AFTER;

    for (;;) {
      if (data.deadline.hasPassed()) {
        result.stoppedAtDeadline = true;
        break;
      }

      const projectIds: Array<string> = await this.readDriftedProjectIds({
        planIds: planIds,
        after: after,
        limit: this.PAGE_SIZE,
        runner: data.runner,
      });

      result.pagesRead++;

      for (const projectId of projectIds) {
        if (data.deadline.hasPassed()) {
          result.stoppedAtDeadline = true;
          break;
        }

        result.drifted++;

        try {
          await TeamMemberService.updateSubscriptionSeatsByUniqueTeamMembersInProject(
            new ObjectID(projectId),
          );
          result.synced++;
        } catch (err) {
          result.failed++;
          logger.error(
            "Could not reconcile subscription seats. The next scheduled sweep will retry this project.",
            { projectId: projectId } as LogAttributes,
          );
          logger.error(err, { projectId: projectId } as LogAttributes);
        }
      }

      if (result.stoppedAtDeadline || projectIds.length < this.PAGE_SIZE) {
        break;
      }

      after = projectIds[projectIds.length - 1]!;
    }

    if (result.drifted > 0 || result.stoppedAtDeadline) {
      logger.info(
        `Seat reconciliation: ${result.synced} of ${result.drifted} projects whose seats had drifted were synced, ${result.failed} failed${result.stoppedAtDeadline ? "; stopped at the run's deadline, the next run goes on" : ""}.`,
      );
    }

    return result;
  }

  /*
   * A page of the projects whose seats have drifted, after `after`, in id
   * order: one statement.
   */
  public static async readDriftedProjectIds(data: {
    planIds: Array<string>;
    after: string;
    limit: number;
    runner?: StatementRunner | undefined;
  }): Promise<Array<string>> {
    const runner: StatementRunner = data.runner || this.getRunner();

    const rows: Array<{ projectId: unknown }> = (await runner.query(
      DRIFTED_SEATS_STATEMENT,
      [data.planIds, data.after, data.limit],
    )) as Array<{ projectId: unknown }>;

    const projectIds: Array<string> = [];

    for (const row of rows) {
      if (typeof row.projectId === "string" && row.projectId) {
        projectIds.push(row.projectId);
      }
    }

    return projectIds;
  }

  /*
   * The price ids of every plan this installation knows, monthly and
   * yearly, Free included: the plans the seat sync syncs, read from the
   * same place it reads them (SubscriptionPlan.getSubscriptionPlanById).
   */
  public static getPlanIds(): Array<string> {
    const planIds: Set<string> = new Set<string>();

    for (const plan of SubscriptionPlan.getSubscriptionPlans()) {
      for (const planId of [plan.getMonthlyPlanId(), plan.getYearlyPlanId()]) {
        if (planId) {
          planIds.add(planId);
        }
      }
    }

    return Array.from(planIds);
  }

  private static getRunner(): StatementRunner {
    if (!PostgresAppInstance.isConnected()) {
      throw new DatabaseNotConnectedException();
    }

    const runner: StatementRunner | undefined =
      PostgresAppInstance.getDataSource()?.manager;

    if (!runner) {
      throw new DatabaseNotConnectedException();
    }

    return runner;
  }
}
