import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import SessionReplayUsage from "Common/Server/Utils/SessionReplay/SessionReplayUsage";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import {
  SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
  SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE,
} from "../Config";
import ValkeyScript from "./ValkeyScript";

/*
 * Per-project rate and byte-budget counters for session replay ingest.
 *
 * Built on Redis INCRBY + EXPIRE, run in one Lua script (COUNTERS_SCRIPT).
 * This is net-new machinery: the only rate-limiting precedent in the repo
 * (PushRelay) is a per-process in-memory per-IP window, which is useless
 * behind a load balancer with autoscaled app pods. GlobalCache is not an
 * option either - it has no counter primitive at all, only get/set, so a
 * read-modify-write there would lose increments under concurrency.
 *
 * The two counters answer different questions and therefore fail
 * differently:
 *
 *  - the per-minute chunk counter protects the queue and the cluster from a
 *    burst; over it we answer 429 with Retry-After so the recorder backs off
 *    and comes back.
 *  - the per-day byte counter is a hard budget; over it we answer 204 with
 *    directive "stop" so the recorder stands down for the rest of the day
 *    rather than retry-storming against a quota it cannot satisfy.
 *
 * Both fail CLOSED when Redis is unavailable, reported as a distinct
 * outcome so the caller can answer 503 (retryable) rather than silently
 * dropping. That is the honest answer: without a counter we cannot honour a
 * budget whose entire purpose is stopping an unmetered self-hosted install
 * from pushing ClickHouse into capacity pruning.
 *
 * A chunk is charged to its counters in one call (consumeChunk, #12294):
 * the chunk rate, the project's day and, while the application has a
 * budget of its own, its month. They were three calls, each an INCRBY and,
 * on a new window, an EXPIRE - up to six round trips on the request path
 * of every chunk a recorder uploads. The script runs the same commands in
 * the same order, and stops and refunds where the calls did: a counter that
 * refuses or cannot be read stops the request there, so a rate-limited
 * request charges no budget, and a request the month refuses gives its
 * bytes back to the day.
 */

const CHUNK_RATE_KEY_PREFIX: string = "replay:rate:chunks:";

/*
 * Two minutes, so the counter for a minute bucket outlives the bucket it
 * belongs to and a request landing at the boundary cannot read a key that
 * was reclaimed mid-window.
 */
const CHUNK_RATE_TTL_SECONDS: number = 120;

/* Two days, for the same boundary reason applied to a UTC day bucket. */
const BYTE_BUDGET_TTL_SECONDS: number = 2 * 24 * 60 * 60;

/*
 * The monthly key is created by whichever chunk lands first in the month,
 * possibly on day 1, and must survive to the end of a 31-day month plus the
 * same boundary margin. 40 days is one small integer per application per
 * month - the memory cost is nothing.
 */
const MONTHLY_BYTE_BUDGET_TTL_SECONDS: number = 40 * 24 * 60 * 60;

export enum SessionReplayLimitOutcome {
  /* Within both limits. */
  Allowed = "allowed",

  /* Over the per-minute chunk rate. Retryable. */
  RateLimited = "rate-limited",

  /* Over the per-project daily byte budget. Not retryable today. */
  BudgetExhausted = "budget-exhausted",

  /* Counters unavailable, so no limit can be honoured. Retryable. */
  CounterUnavailable = "counter-unavailable",
}

// The limits a chunk is charged to, in the order they are charged.
export enum SessionReplayLimit {
  // The project's chunks this minute.
  ChunkRate = "chunk-rate",
  // The project's bytes this UTC day.
  DailyBytes = "daily-bytes",
  // The application's bytes this UTC month, while it has a budget.
  MonthlyBytes = "monthly-bytes",
}

export interface SessionReplayLimitDecision {
  outcome: SessionReplayLimitOutcome;
  retryAfterSeconds?: number | undefined;
  /*
   * The limit that refused the request, or whose counter could not be
   * charged. Absent when the request was allowed.
   */
  limit?: SessionReplayLimit | undefined;
}

// An application's own monthly budget, which its chunks are charged to.
export interface SessionReplayMonthlyBudget {
  rumApplicationId: ObjectID;
  budgetBytes: number;
}

/*
 * One counter a request is charged to, as COUNTERS_SCRIPT reads it, and
 * what is logged when it cannot be charged or refunded.
 */
interface SessionReplayCounter {
  limit: SessionReplayLimit;
  key: string;
  amount: number;
  ttlSeconds: number;
  max: number;
  /*
   * A request refused while this counter was already past `max` gives its
   * amount back; the request that crossed it keeps its charge
   * (refundBytesAlreadyOverBudget's rule, below). False for the chunk
   * rate, which is never given back.
   */
  refundsPastMax: boolean;
  // Given back when a counter after it refuses the request, or fails.
  refundedWhenLaterRefuses: boolean;
  failedMessage: string;
  refundFailedMessage: string;
  laterRefundFailedMessage: string;
}

/*
 * COUNTERS_SCRIPT: KEYS are the counters, in the order they are charged.
 * ARGV holds five values per counter: the amount, the TTL set when the
 * increment creates the key, the most it may hold, and two flags (1 or 0):
 * whether a request refused past the most gives its amount back, and
 * whether the counter is given back when a later one refuses.
 *
 * Each counter is INCRBY'd, and EXPIREd when that created it. A counter
 * over its most refuses the request: with its own amount given back when it
 * was already over before this request (the crossing request stays
 * charged), and the earlier counters that are given back given back. A
 * command that fails (redis.pcall answers an error) stops the request at
 * that counter the same way, as an awaited call that threw stopped it.
 * Nothing after the counter that stopped it is charged.
 *
 * The commands are given the amounts and TTLs as the client sent them,
 * text, as INCRBY and EXPIRE were sent before; they are read as numbers
 * only to be compared. A refund goes back to the key that was charged: a
 * refund the gate made with a call of its own built the day's key again,
 * so one made just after 00:00 UTC came off the new day.
 *
 * Answers { index, code, failure, own refund failure, earlier refund
 * failure }: index 0 and code 0 when every counter allowed it; otherwise
 * the 1-based index of the counter that stopped it, with code 1 over its
 * most or 2 failed, and the error of each command that failed ('' for
 * none).
 */
export const COUNTERS_SCRIPT: string = `
local function failed(reply)
  return type(reply) == 'table' and reply.err ~= nil
end

local function refundEarlier(upTo)
  local failure = ''
  for j = 1, upTo - 1 do
    if ARGV[5 * j] == '1' and tonumber(ARGV[5 * j - 4]) > 0 then
      local reply = redis.pcall('DECRBY', KEYS[j], ARGV[5 * j - 4])
      if failed(reply) and failure == '' then
        failure = reply.err
      end
    end
  end
  return failure
end

for i = 1, #KEYS do
  local amount = tonumber(ARGV[5 * i - 4])
  local most = tonumber(ARGV[5 * i - 2])

  local total = redis.pcall('INCRBY', KEYS[i], ARGV[5 * i - 4])
  if failed(total) then
    return {i, 2, total.err, '', refundEarlier(i)}
  end

  if total == amount then
    local reply = redis.pcall('EXPIRE', KEYS[i], ARGV[5 * i - 3])
    if failed(reply) then
      return {i, 2, reply.err, '', refundEarlier(i)}
    end
  end

  if total > most then
    local ownRefundFailure = ''
    if ARGV[5 * i - 1] == '1' and total - amount >= most then
      local reply = redis.pcall('DECRBY', KEYS[i], ARGV[5 * i - 4])
      if failed(reply) then
        ownRefundFailure = reply.err
      end
    end
    return {i, 1, '', ownRefundFailure, refundEarlier(i)}
  end
end

return {0, 0, '', '', ''}
`;

const COUNTERS: ValkeyScript = new ValkeyScript(COUNTERS_SCRIPT);

export default class SessionReplayRateLimiter {
  /*
   * Charge one request's chunks and bytes, in one round trip: `chunkCount`
   * to the project's per-minute allowance, `bytes` to its daily budget and,
   * when the application has one, to its monthly budget.
   *
   * Counted before the body is staged, so a burst is rejected before it
   * costs anything. The chunk counter is incremented even on the rejecting
   * request - that is intentional and standard for a fixed-window limiter:
   * a client that keeps hammering keeps the window pinned rather than being
   * handed a fresh allowance for free. A request the chunk rate refuses
   * charges no budget, and one the daily budget refuses charges no month.
   *
   * The daily budget is checked AFTER the increment, so the request that
   * crosses the line is the first one refused and the counter is left
   * sitting AT OR OVER the limit. That resting place is load-bearing, not an
   * accounting accident: exhaustion has no flag of its own, so every
   * surface that has to SAY "this budget is spent" - the /config endpoint's
   * budget pause, the health card's daily-budget-spent state - decides it
   * by comparing this counter with the same limit. Refunding the crossing
   * request would drop the counter back under the limit and make all of
   * those states unreachable, so the gate would refuse every chunk for the
   * rest of the day while /config kept answering enabled:true and every
   * page load kept buffering and posting into a 204.
   *
   * Every refusal AFTER the crossing one is refunded, so a recorder that
   * keeps posting cannot inflate the figure the Dashboard renders as "used
   * today" (audit finding ingest-7): the counter stays pinned at the
   * crossing value instead of growing with traffic that was never stored.
   *
   * The instance-wide daily cap and the application's monthly budget answer
   * different questions: the daily cap protects the operator's ClickHouse
   * from any single project, while the monthly one enforces the spend
   * ceiling the customer set on their own application - it is the only
   * control a customer can actually turn. The monthly one has the same
   * crossing-request rule and the same fail-closed answer. When it refuses
   * a request, or cannot be charged, the daily counter gives back the bytes
   * it took for it, so one exhausted application does not eat its sibling
   * applications' daily headroom (audit finding ingest-7).
   */
  public static async consumeChunk(data: {
    projectId: ObjectID;
    chunkCount: number;
    bytes: number;
    // The application's own monthly budget; null when it has none.
    monthly: SessionReplayMonthlyBudget | null;
  }): Promise<SessionReplayLimitDecision> {
    const counters: Array<SessionReplayCounter> = [
      this.chunkRateCounter(data.projectId, data.chunkCount),
      this.dailyBytesCounter(data.projectId, data.bytes),
    ];

    if (data.monthly) {
      counters.push(
        this.monthlyBytesCounter({
          projectId: data.projectId,
          rumApplicationId: data.monthly.rumApplicationId,
          bytes: data.bytes,
          budgetBytes: data.monthly.budgetBytes,
        }),
      );
    }

    return await this.charge(counters);
  }

  /*
   * Consume `bytes` from the project's daily budget alone, with the rules
   * consumeChunk charges it by.
   */
  public static async consumeByteBudget(data: {
    projectId: ObjectID;
    bytes: number;
  }): Promise<SessionReplayLimitDecision> {
    return await this.charge([
      this.dailyBytesCounter(data.projectId, data.bytes),
    ]);
  }

  /*
   * Consume `bytes` from one application's customer-configured MONTHLY
   * budget alone, with the rules consumeChunk charges it by.
   */
  public static async consumeApplicationMonthlyBudget(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    bytes: number;
    budgetBytes: number;
  }): Promise<SessionReplayLimitDecision> {
    return await this.charge([this.monthlyBytesCounter(data)]);
  }

  private static chunkRateCounter(
    projectId: ObjectID,
    chunkCount: number,
  ): SessionReplayCounter {
    const minuteBucket: number = Math.floor(Date.now() / 60000);

    return {
      limit: SessionReplayLimit.ChunkRate,
      key: `${CHUNK_RATE_KEY_PREFIX}${projectId.toString()}:${minuteBucket}`,
      amount: chunkCount,
      /*
       * Set the expiry only on the write that created the key. Re-issuing
       * EXPIRE on every increment would slide the window forward forever
       * under sustained load, so the counter would never reset.
       */
      ttlSeconds: CHUNK_RATE_TTL_SECONDS,
      max: SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE,
      refundsPastMax: false,
      refundedWhenLaterRefuses: false,
      failedMessage: `SessionReplayRateLimiter: chunk counter failed for project ${projectId.toString()}`,
      refundFailedMessage: "",
      laterRefundFailedMessage: "",
    };
  }

  private static dailyBytesCounter(
    projectId: ObjectID,
    bytes: number,
  ): SessionReplayCounter {
    return {
      limit: SessionReplayLimit.DailyBytes,
      key: SessionReplayUsage.getDailyProjectByteKey(projectId),
      amount: bytes,
      ttlSeconds: BYTE_BUDGET_TTL_SECONDS,
      max: SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
      refundsPastMax: true,
      refundedWhenLaterRefuses: true,
      failedMessage: `SessionReplayRateLimiter: byte budget counter failed for project ${projectId.toString()}`,
      refundFailedMessage: `SessionReplayRateLimiter: could not refund refused bytes for project ${projectId.toString()}`,
      laterRefundFailedMessage: `SessionReplayRateLimiter: could not refund ${bytes} refused bytes for project ${projectId.toString()}`,
    };
  }

  /*
   * Refund every refused request EXCEPT the one that crossed the line, for
   * the reasons in refundBytesAlreadyOverBudget's rule: this counter is read
   * back as "usage" by the ingest-status endpoint and accumulates for up to
   * 31 days, so post-exhaustion attempts must not inflate it - and it is
   * ALSO the only evidence the health card has that the monthly budget is
   * spent (isMonthlyBudgetPaused ignores budgetExceededAt as soon as usage
   * sits under the budget), so it must not be refunded back under the
   * ceiling either.
   */
  private static monthlyBytesCounter(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    bytes: number;
    budgetBytes: number;
  }): SessionReplayCounter {
    return {
      limit: SessionReplayLimit.MonthlyBytes,
      key: SessionReplayUsage.getMonthlyApplicationByteKey({
        projectId: data.projectId,
        rumApplicationId: data.rumApplicationId,
      }),
      amount: data.bytes,
      ttlSeconds: MONTHLY_BYTE_BUDGET_TTL_SECONDS,
      max: data.budgetBytes,
      refundsPastMax: true,
      refundedWhenLaterRefuses: true,
      failedMessage: `SessionReplayRateLimiter: monthly budget counter failed for application ${data.rumApplicationId.toString()}`,
      refundFailedMessage: `SessionReplayRateLimiter: could not refund refused bytes for application ${data.rumApplicationId.toString()}`,
      laterRefundFailedMessage: `SessionReplayRateLimiter: could not refund ${data.bytes} refused bytes for application ${data.rumApplicationId.toString()}`,
    };
  }

  /*
   * Charge the counters in order, in one call of COUNTERS_SCRIPT, and say
   * which of them stopped the request, if one did.
   *
   * refundBytesAlreadyOverBudget's rule, which the script applies to the
   * byte counters: give back the bytes of a refused request, but ONLY when
   * the counter was already at or over the limit before this request
   * touched it. Both halves of audit finding ingest-7 matter and they pull
   * in opposite directions:
   *
   *  - a counter that keeps growing on every post-exhaustion attempt
   *    overstates stored bytes without bound, and a mid-month budget raise
   *    would find its new headroom already eaten by chunks nobody kept;
   *  - a counter that is refunded ALL the way back under the limit erases
   *    the only evidence that the budget is spent, which is what /config
   *    and the health card read.
   *
   * Keeping the crossing request's bytes charged satisfies both: the
   * counter rests just over the limit (by at most one chunk) and stays
   * there. A refund that fails is logged and the request is refused all the
   * same: a lost refund overstates usage by one chunk, which is better than
   * failing the refusal path over bookkeeping.
   */
  private static async charge(
    counters: Array<SessionReplayCounter>,
  ): Promise<SessionReplayLimitDecision> {
    const first: SessionReplayCounter = counters[0]!;
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return {
        outcome: SessionReplayLimitOutcome.CounterUnavailable,
        limit: first.limit,
      };
    }

    let answer: unknown;

    try {
      answer = await COUNTERS.run({
        client: client,
        keys: counters.map((counter: SessionReplayCounter): string => {
          return counter.key;
        }),
        args: counters.flatMap(
          (counter: SessionReplayCounter): Array<number> => {
            return [
              counter.amount,
              counter.ttlSeconds,
              counter.max,
              counter.refundsPastMax ? 1 : 0,
              counter.refundedWhenLaterRefuses ? 1 : 0,
            ];
          },
        ),
      });
    } catch (err) {
      // Not one counter could be charged: the first one failed.
      logger.warn(first.failedMessage);
      logger.warn(err);

      return {
        outcome: SessionReplayLimitOutcome.CounterUnavailable,
        limit: first.limit,
      };
    }

    const reply: Array<unknown> = Array.isArray(answer) ? answer : [];
    const index: number = Number(reply[0]);
    const code: number = Number(reply[1]);
    const stoppedBy: SessionReplayCounter | undefined = counters[index - 1];

    if (index === 0 && code === 0) {
      return { outcome: SessionReplayLimitOutcome.Allowed };
    }

    if (!stoppedBy || (code !== 1 && code !== 2)) {
      logger.warn(first.failedMessage);
      logger.warn(
        new Error(
          `The session replay counters script answered ${JSON.stringify(answer)}`,
        ),
      );

      return {
        outcome: SessionReplayLimitOutcome.CounterUnavailable,
        limit: first.limit,
      };
    }

    if (code === 2) {
      logger.warn(stoppedBy.failedMessage);
      logger.warn(new Error(String(reply[2])));
    }

    if (reply[3]) {
      logger.warn(stoppedBy.refundFailedMessage);
      logger.warn(new Error(String(reply[3])));
    }

    if (reply[4]) {
      for (const earlier of counters.slice(0, index - 1)) {
        if (earlier.refundedWhenLaterRefuses) {
          logger.warn(earlier.laterRefundFailedMessage);
          logger.warn(new Error(String(reply[4])));
        }
      }
    }

    if (code === 2) {
      return {
        outcome: SessionReplayLimitOutcome.CounterUnavailable,
        limit: stoppedBy.limit,
      };
    }

    if (stoppedBy.limit === SessionReplayLimit.ChunkRate) {
      /*
       * Retry-After is the remaining seconds in this fixed window PLUS a
       * small randomized spread (0-14s). Returning the exact remaining
       * seconds alone synchronizes every rate-limited browser and mobile
       * client onto the :00 minute boundary, creating a recurring thundering
       * herd at the start of every minute.
       */
      const secondsIntoWindow: number = Math.floor((Date.now() % 60000) / 1000);
      const jitterSeconds: number = Math.floor(Math.random() * 15);

      return {
        outcome: SessionReplayLimitOutcome.RateLimited,
        retryAfterSeconds: Math.max(1, 60 - secondsIntoWindow) + jitterSeconds,
        limit: stoppedBy.limit,
      };
    }

    return {
      outcome: SessionReplayLimitOutcome.BudgetExhausted,
      limit: stoppedBy.limit,
    };
  }

  /*
   * Bytes already consumed today. Read-only, used by the ingest-status
   * endpoint so a Dashboard can surface "quota exhausted" as a state rather
   * than leaving the customer to infer it from missing recordings. The
   * actual read lives in Common (SessionReplayUsage) so the Dashboard API
   * and this consumer can never disagree on the key.
   */
  public static async getBytesUsedToday(
    projectId: ObjectID,
  ): Promise<number | null> {
    return SessionReplayUsage.getProjectBytesUsedToday(projectId);
  }
}
