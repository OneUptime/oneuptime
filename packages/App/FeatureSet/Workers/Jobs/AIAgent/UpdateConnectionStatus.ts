import RunCron from "../../Utils/Cron";
import { forEachWithConcurrency } from "../../Utils/BatchedWork";
import CronRunReport from "../../Utils/CronRunReport";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import AIAgentService from "Common/Server/Services/AIAgentService";
import Query from "Common/Server/Types/Database/Query";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import ReceivingCoverage from "Common/Server/Utils/Telemetry/ReceivingCoverage";
import AIAgent, {
  AIAgentConnectionStatus,
} from "Common/Models/DatabaseModels/AIAgent";

const AI_AGENT_STATUS_FLIP_CONCURRENCY: number = 10;

async function findAllAIAgentsPaginated(
  baseQuery: Query<AIAgent>,
): Promise<Array<AIAgent>> {
  const results: Array<AIAgent> = [];
  let cursor: ObjectID | null = null;

  for (;;) {
    const query: Query<AIAgent> = cursor
      ? {
          ...baseQuery,
          _id: QueryHelper.greaterThan(cursor),
        }
      : baseQuery;

    const page: Array<AIAgent> = await AIAgentService.findBy({
      query: query,
      select: {
        _id: true,
        projectId: true,
      },
      sort: {
        _id: SortOrder.Ascending,
      },
      skip: 0,
      limit: LIMIT_MAX,
      props: {
        isRoot: true,
      },
    });

    if (page.length === 0) {
      break;
    }

    results.push(...page);

    if (page.length < LIMIT_MAX) {
      break;
    }

    const lastId: ObjectID | null | undefined = page[page.length - 1]?.id;
    if (!lastId || (cursor && lastId.toString() <= cursor.toString())) {
      break;
    }
    cursor = lastId;
  }

  return results;
}

/*
 * Staleness cutoff, chosen for exact parity with the historical in-process
 * check `OneUptimeDate.getDifferenceInMinutes(now, lastAlive) > 2`:
 * moment's diff-in-minutes truncates, so "difference > 2 minutes" was only
 * true once an agent was >= 3 whole minutes stale. The SQL predicate
 * `lastAlive <= now - 3 minutes` flips at exactly the same instant.
 */
const STALE_CUTOFF_IN_MINUTES: number = 3;

type FlipCandidate = {
  aiAgent: AIAgent;
  newStatus: AIAgentConnectionStatus;
};

RunCron(
  "AIAgent:UpdateConnectionStatus",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (
    _deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    logger.debug("Checking AIAgent:UpdateConnectionStatus", {
      service: "workers",
    });

    /*
     * Three minutes of silence while OneUptime was receiving: an AI agent
     * cannot check in while OneUptime itself is restarting, upgrading or
     * catching up on its ingest queue, so that time does not make it
     * Disconnected (issue #2825). With no such time it is exactly three
     * minutes ago.
     */
    const staleCutoff: Date = await ReceivingCoverage.getSilenceCutoff({
      silenceInMinutes: STALE_CUTOFF_IN_MINUTES,
    });

    /*
     * Fetch ONLY the agents whose stored status disagrees with what their
     * lastAlive implies, paginated by _id cursor so large fleets never hit
     * the 1,000-row LIMIT_MAX ceiling (#12030). On a steady-state deployment
     * both queries return zero rows — the common case costs two
     * indexed-predicate SELECTs and nothing else.
     *
     * A NULL connectionStatus (agent that never had one stamped) counts as
     * "disagrees" for both directions, mirroring the old in-process
     * comparison `aiAgent.connectionStatus !== computedStatus`. The
     * notify-owners hook (AIAgentService.onBeforeUpdate) independently skips
     * NULL→anything transitions, so no extra notifications are introduced.
     */
    const toDisconnect: Array<AIAgent> = await findAllAIAgentsPaginated({
      // Stale OR never seen at all.
      lastAlive: QueryHelper.lessThanEqualToOrNull(staleCutoff),
      connectionStatus: QueryHelper.notInOrNull([
        AIAgentConnectionStatus.Disconnected,
      ]),
    });

    const toConnect: Array<AIAgent> = await findAllAIAgentsPaginated({
      lastAlive: QueryHelper.greaterThan(staleCutoff),
      connectionStatus: QueryHelper.notInOrNull([
        AIAgentConnectionStatus.Connected,
      ]),
    });

    /*
     * An agent can appear in BOTH lists in one narrow case: its
     * connectionStatus is NULL (matches neither notInOrNull filter) and a
     * heartbeat landed between the two SELECTs, moving it from stale to
     * fresh. The connect query ran later, so its verdict is the fresher
     * one — drop the disconnect flip rather than writing both.
     */
    const toConnectIds: Set<string> = new Set(
      toConnect.map((aiAgent: AIAgent) => {
        return aiAgent.id?.toString() || "";
      }),
    );

    const flips: Array<FlipCandidate> = [
      ...toDisconnect
        .filter((aiAgent: AIAgent) => {
          return !toConnectIds.has(aiAgent.id?.toString() || "");
        })
        .map((aiAgent: AIAgent) => {
          return {
            aiAgent,
            newStatus: AIAgentConnectionStatus.Disconnected,
          };
        }),
      ...toConnect.map((aiAgent: AIAgent) => {
        return {
          aiAgent,
          newStatus: AIAgentConnectionStatus.Connected,
        };
      }),
    ];

    if (flips.length === 0) {
      return;
    }

    logger.debug(
      `Found ${toDisconnect.length} AI agent(s) to mark Disconnected and ${toConnect.length} to mark Connected`,
      { service: "workers" },
    );

    await forEachWithConcurrency<FlipCandidate>({
      items: flips,
      concurrency: AI_AGENT_STATUS_FLIP_CONCURRENCY,
      // An agent left with the wrong status fails the run (#13052).
      report: report,
      what: "AI agent status changes",
      work: async (flip: FlipCandidate): Promise<void> => {
        if (!flip.aiAgent.id) {
          return;
        }

        /*
         * Full-pipeline update on purpose: the status flip is what fires
         * AIAgentService's hooks (owner notifications). Those hooks are the
         * expensive part, which is exactly why the queries above make sure
         * this only ever runs for agents that actually changed state.
         */
        await AIAgentService.updateOneById({
          id: flip.aiAgent.id,
          data: {
            connectionStatus: flip.newStatus,
          },
          props: {
            isRoot: true,
          },
        });
      },
      onError: (flip: FlipCandidate, error: unknown): void => {
        logger.error(
          `AIAgent:UpdateConnectionStatus: could not mark AI agent ${flip.aiAgent.id?.toString()} ${flip.newStatus}; the next run tries again.`,
          {
            service: "workers",
            projectId: flip.aiAgent.projectId?.toString(),
          },
        );
        logger.error(error, {
          service: "workers",
          projectId: flip.aiAgent.projectId?.toString(),
        });
      },
    });
  },
);
