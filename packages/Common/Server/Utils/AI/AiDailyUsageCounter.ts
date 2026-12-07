import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";
import AiTokenCount, { AiTokenUsageSum } from "../../../Types/AI/AiTokenCount";
import ProjectAiDailyLimits from "../../../Types/AI/ProjectAiDailyLimits";
import ObjectID from "../../../Types/ObjectID";
import { createHash } from "crypto";

/*
 * TODAY'S AI USAGE OF A PROJECT, KEPT AS RUNNING COUNTERS IN VALKEY (#12384).
 *
 * A project's daily AI limits - its token and spend limits, and the daily
 * token limits of its incident and alert lanes - are checked before every
 * model call (AIService.executeWithLogging) and before AI work starts. Each
 * check summed the project's AI Logs since midnight UTC: a cost that grows
 * with the day's usage and is paid on every call, so a busy project's day
 * cost the square of its calls.
 *
 * The day's usage is now kept in a hash per project and UTC day, and one per
 * lane:
 *
 *   ai:daily-usage:<day>:project:<projectId>   every call's tokens, and the
 *                                              cents billed for them
 *   ai:daily-usage:<day>:incident:<projectId>  the incident lane's tokens
 *   ai:daily-usage:<day>:alert:<projectId>     the alert lane's tokens
 *
 * A hash holds what the AI Logs aggregates add up, as they add it up: for
 * each model, its tokens (field `t:` and the model's name as JSON), the
 * tokens read from the provider's prompt cache (`r:`) and those written to it
 * (`w:`), and the billed cents (`c`). The count is made from them the way the
 * aggregates make it (AiTokenCount, each model's day weighed once), so a hash
 * that is up to date counts exactly what the AI Logs say.
 *
 *   - A call that completes adds its tokens to the day's hashes that exist
 *     (recordCall), atomically, before its AI Log is written, so the next
 *     check on any server counts it.
 *   - A check reads the hash. When there is none - the day's first check, or
 *     Valkey lost it - it is built from the AI Logs. And once every
 *     AI_DAILY_USAGE_RECONCILE_EVERY_MS, one check, on whichever server comes
 *     first, sums the AI Logs again and raises every field that is below
 *     them. A field is never lowered: a day's usage only grows, and a call
 *     counted just before its AI Log is written must not be taken back by a
 *     sum that ran just before that.
 *   - A call that completes while its day's hash does not exist adds
 *     nothing: the hash is built from the AI Logs, which have the call once
 *     its AI Log is written, or will at the next reconcile.
 *   - Without Valkey every check sums the AI Logs, as it always did (the
 *     reads answer null).
 *
 * The AI Logs stay the record: the AI Features page and the AI Logs page
 * read them, never these counters.
 */

export const AI_DAILY_USAGE_KEY_PREFIX: string = "ai:daily-usage:";

// How often a check sums the AI Logs again, on any server.
export const AI_DAILY_USAGE_RECONCILE_EVERY_MS: number = 60 * 1000;

// How long a day's hash lives after it was last summed: past its day.
export const AI_DAILY_USAGE_TTL_SECONDS: number = 48 * 60 * 60;

// The lanes with daily token limits of their own (getAutonomousDailyBudgetStatus).
export enum AiDailyUsageLane {
  Incident = "incident",
  Alert = "alert",
}

// A day's usage: each model's tokens, and the cents billed for them.
export interface AiDayUsage {
  byModel: Array<AiTokenUsageSum>;
  billedCostInUSDCents: number;
}

// One model call that completed, as its AI Log records it.
export interface AiDailyUsageCall {
  projectId: ObjectID;
  // When it completed: the UTC day it counts in.
  now: Date;
  // LlmLog.modelName.
  modelName: string | null | undefined;
  totalTokens: number;
  cachedInputTokens: number;
  cacheCreationTokens: number;
  // LlmLog.costInUSDCents when it was billed (wasBilled), else 0.
  billedCostInUSDCents: number;
  // The lanes its tokens count in (AIService.getDailyUsageLanes).
  lanes: Array<AiDailyUsageLane>;
}

/*
 * KEYS[1] a day's hash, KEYS[2] its reconcile marker. ARGV[1] how long the
 * marker lives (ms). Answers { state, field, value, ... }: state 0 when
 * there is no hash (the caller builds it), 1 when this caller is to sum the
 * AI Logs again (the marker had expired, and this caller set it), 2 when the
 * hash is to be read as it is.
 */
export const AI_DAILY_USAGE_READ_SCRIPT: string = `
local fields = redis.call('HGETALL', KEYS[1])
if #fields == 0 then
  return {0}
end
local state = 2
if redis.call('SET', KEYS[2], '1', 'NX', 'PX', ARGV[1]) then
  state = 1
end
local reply = {state}
for i = 1, #fields do
  reply[i + 1] = fields[i]
end
return reply
`;

/*
 * Raise a day's hash to what the AI Logs say. KEYS[1] the hash, KEYS[2] its
 * reconcile marker. ARGV[1] the hash's TTL (s), ARGV[2] the marker's (ms),
 * then field/value pairs: each field is set to its value when it holds less.
 * `n` marks the hash built, so a day with no usage yet is not built again on
 * every check. Answers the hash's fields afterwards.
 */
export const AI_DAILY_USAGE_MERGE_SCRIPT: string = `
for i = 3, #ARGV, 2 do
  local value = tonumber(ARGV[i + 1]) or 0
  local current = tonumber(redis.call('HGET', KEYS[1], ARGV[i]) or '0') or 0
  if value > current then
    redis.call('HSET', KEYS[1], ARGV[i], ARGV[i + 1])
  end
end
redis.call('HSETNX', KEYS[1], 'n', '1')
redis.call('EXPIRE', KEYS[1], ARGV[1])
redis.call('SET', KEYS[2], '1', 'PX', ARGV[2])
return redis.call('HGETALL', KEYS[1])
`;

/*
 * Count a completed call. KEYS: the day's hashes it counts in, the
 * project's first. ARGV[1] the number of field/amount pairs every hash
 * takes, then those pairs, then the pairs only the project's hash takes
 * (its billed cents). A hash that does not exist is left alone.
 */
export const AI_DAILY_USAGE_RECORD_SCRIPT: string = `
local shared = tonumber(ARGV[1])
for k = 1, #KEYS do
  if redis.call('EXISTS', KEYS[k]) == 1 then
    for i = 2, 1 + shared * 2, 2 do
      redis.call('HINCRBY', KEYS[k], ARGV[i], ARGV[i + 1])
    end
    if k == 1 then
      for i = 2 + shared * 2, #ARGV, 2 do
        redis.call('HINCRBY', KEYS[k], ARGV[i], ARGV[i + 1])
      end
    end
  end
end
return 1
`;

const sha1: (script: string) => string = (script: string): string => {
  return createHash("sha1").update(script).digest("hex");
};

const READ_SCRIPT_SHA: string = sha1(AI_DAILY_USAGE_READ_SCRIPT);
const MERGE_SCRIPT_SHA: string = sha1(AI_DAILY_USAGE_MERGE_SCRIPT);
const RECORD_SCRIPT_SHA: string = sha1(AI_DAILY_USAGE_RECORD_SCRIPT);

const TOKENS_FIELD: string = "t:";
const CACHE_READ_FIELD: string = "r:";
const CACHE_WRITE_FIELD: string = "w:";
const BILLED_CENTS_FIELD: string = "c";

// The read script's states.
const NO_HASH: number = 0;
const SUM_AGAIN: number = 1;

// One line a minute while Valkey fails: enough to see it, not to bury it.
const UNAVAILABLE_LOG_INTERVAL_MS: number = 60 * 1000;

// A count as a whole, non-negative number: SQL sums and Valkey answer strings.
const toCount: (value: unknown) => number = (value: unknown): number => {
  return AiTokenCount.toTokenCount(value);
};

export default class AiDailyUsageCounter {
  private static unavailableLastLoggedAt: number = 0;

  // The UTC day `at` falls in, as the keys name it: 2026-12-03.
  public static getDayId(at: Date): string {
    return ProjectAiDailyLimits.getDayStart(at).toISOString().substring(0, 10);
  }

  public static getProjectKey(projectId: ObjectID, dayId: string): string {
    return `${AI_DAILY_USAGE_KEY_PREFIX}${dayId}:project:${projectId.toString()}`;
  }

  public static getLaneKey(
    projectId: ObjectID,
    lane: AiDailyUsageLane,
    dayId: string,
  ): string {
    return `${AI_DAILY_USAGE_KEY_PREFIX}${dayId}:${lane}:${projectId.toString()}`;
  }

  // Set while the hash was summed within AI_DAILY_USAGE_RECONCILE_EVERY_MS.
  public static getMarkerKey(hashKey: string): string {
    return `${hashKey}:summed`;
  }

  /*
   * A day's tokens as OneUptime counts them: each model's sums weighed at
   * its own prices, once (as LlmLogService's aggregates count them).
   */
  public static countTokens(byModel: Array<AiTokenUsageSum>): number {
    return byModel.reduce((total: number, sum: AiTokenUsageSum): number => {
      return total + AiTokenCount.count(sum);
    }, 0);
  }

  /*
   * Count a completed call in its day's hashes, on every server at once.
   * Never throws: a call that could not be counted is counted at the next
   * reconcile, from its AI Log.
   */
  public static async recordCall(call: AiDailyUsageCall): Promise<void> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return;
    }

    const model: string = this.toModelField(call.modelName);
    const everyHash: Array<string> = [];
    const projectHashOnly: Array<string> = [];

    this.pushAmount(everyHash, `${TOKENS_FIELD}${model}`, call.totalTokens);
    this.pushAmount(
      everyHash,
      `${CACHE_READ_FIELD}${model}`,
      call.cachedInputTokens,
    );
    this.pushAmount(
      everyHash,
      `${CACHE_WRITE_FIELD}${model}`,
      call.cacheCreationTokens,
    );
    this.pushAmount(
      projectHashOnly,
      BILLED_CENTS_FIELD,
      call.billedCostInUSDCents,
    );

    if (everyHash.length === 0 && projectHashOnly.length === 0) {
      return;
    }

    const dayId: string = this.getDayId(call.now);
    const keys: Array<string> = [
      this.getProjectKey(call.projectId, dayId),
      ...call.lanes.map((lane: AiDailyUsageLane): string => {
        return this.getLaneKey(call.projectId, lane, dayId);
      }),
    ];

    try {
      await this.runScript({
        client,
        script: AI_DAILY_USAGE_RECORD_SCRIPT,
        sha: RECORD_SCRIPT_SHA,
        keys,
        args: [String(everyHash.length / 2), ...everyHash, ...projectHashOnly],
      });
    } catch (err) {
      this.logUnavailable(
        "AI: could not count an AI call in today's usage in Valkey; the next sum of the AI Logs counts it",
        err,
      );
    }
  }

  /*
   * The project's usage today: every call's tokens, and the cents billed.
   * `sumAiLogs` is the AI Logs' own sum, run when the hash has to be built or
   * summed again. null without Valkey: the caller sums the AI Logs itself.
   */
  public static async readProjectDay(data: {
    projectId: ObjectID;
    now: Date;
    sumAiLogs: () => Promise<AiDayUsage>;
  }): Promise<{ totalTokens: number; billedCostInUSDCents: number } | null> {
    const usage: AiDayUsage | null = await this.readDay({
      key: this.getProjectKey(data.projectId, this.getDayId(data.now)),
      sumAiLogs: data.sumAiLogs,
      withBilledCents: true,
    });

    if (!usage) {
      return null;
    }

    return {
      totalTokens: this.countTokens(usage.byModel),
      billedCostInUSDCents: usage.billedCostInUSDCents,
    };
  }

  // A lane's tokens today, as readProjectDay reads the project's.
  public static async readLaneDay(data: {
    projectId: ObjectID;
    lane: AiDailyUsageLane;
    now: Date;
    sumAiLogs: () => Promise<Array<AiTokenUsageSum>>;
  }): Promise<number | null> {
    const usage: AiDayUsage | null = await this.readDay({
      key: this.getLaneKey(data.projectId, data.lane, this.getDayId(data.now)),
      sumAiLogs: async (): Promise<AiDayUsage> => {
        return { byModel: await data.sumAiLogs(), billedCostInUSDCents: 0 };
      },
      withBilledCents: false,
    });

    return usage ? this.countTokens(usage.byModel) : null;
  }

  private static async readDay(data: {
    key: string;
    sumAiLogs: () => Promise<AiDayUsage>;
    withBilledCents: boolean;
  }): Promise<AiDayUsage | null> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return null;
    }

    const markerKey: string = this.getMarkerKey(data.key);
    let reply: unknown;

    try {
      reply = await this.runScript({
        client,
        script: AI_DAILY_USAGE_READ_SCRIPT,
        sha: READ_SCRIPT_SHA,
        keys: [data.key, markerKey],
        args: [String(AI_DAILY_USAGE_RECONCILE_EVERY_MS)],
      });
    } catch (err) {
      this.logUnavailable(
        "AI: could not read today's AI usage from Valkey; the daily AI limits are checked against the AI Logs",
        err,
      );
      return null;
    }

    const answer: Array<unknown> = Array.isArray(reply) ? reply : [NO_HASH];
    const state: number = Number(answer[0]);
    const counted: Array<unknown> = answer.slice(1);

    if (state !== NO_HASH && state !== SUM_AGAIN) {
      return this.toUsage(counted);
    }

    let summed: AiDayUsage;

    if (state === NO_HASH) {
      // Nothing to fall back on: an error here is the check's, as it was.
      summed = await data.sumAiLogs();
    } else {
      try {
        summed = await data.sumAiLogs();
      } catch (err) {
        // The hash still counts every call since it was last summed.
        logger.error(
          "AI: could not sum today's AI Logs again; the running count in Valkey is used",
        );
        logger.error(err);
        return this.toUsage(counted);
      }
    }

    try {
      const merged: unknown = await this.runScript({
        client,
        script: AI_DAILY_USAGE_MERGE_SCRIPT,
        sha: MERGE_SCRIPT_SHA,
        keys: [data.key, markerKey],
        args: [
          String(AI_DAILY_USAGE_TTL_SECONDS),
          String(AI_DAILY_USAGE_RECONCILE_EVERY_MS),
          ...this.toFields(summed, data.withBilledCents),
        ],
      });

      return this.toUsage(Array.isArray(merged) ? merged : []);
    } catch (err) {
      this.logUnavailable(
        "AI: could not keep today's AI usage in Valkey; this check used the AI Logs' sum",
        err,
      );
      return summed;
    }
  }

  // A day's usage as field/value pairs, as the hash keeps it.
  private static toFields(
    usage: AiDayUsage,
    withBilledCents: boolean,
  ): Array<string> {
    const fields: Array<string> = [];

    for (const sum of usage.byModel) {
      const model: string = this.toModelField(sum.modelName);

      this.pushAmount(fields, `${TOKENS_FIELD}${model}`, sum.totalTokens);
      this.pushAmount(
        fields,
        `${CACHE_READ_FIELD}${model}`,
        sum.cachedInputTokens,
      );
      this.pushAmount(
        fields,
        `${CACHE_WRITE_FIELD}${model}`,
        sum.cacheCreationTokens,
      );
    }

    if (withBilledCents) {
      this.pushAmount(fields, BILLED_CENTS_FIELD, usage.billedCostInUSDCents);
    }

    return fields;
  }

  // A hash's fields (a flat field, value, ... list) as a day's usage.
  private static toUsage(fields: Array<unknown>): AiDayUsage {
    const byModel: Map<string, AiTokenUsageSum> = new Map();
    let billedCostInUSDCents: number = 0;

    for (let index: number = 0; index + 1 < fields.length; index += 2) {
      const field: string = String(fields[index]);
      const value: number = toCount(fields[index + 1]);

      if (field === BILLED_CENTS_FIELD) {
        billedCostInUSDCents = value;
        continue;
      }

      const part: string = field.substring(0, TOKENS_FIELD.length);

      if (
        part !== TOKENS_FIELD &&
        part !== CACHE_READ_FIELD &&
        part !== CACHE_WRITE_FIELD
      ) {
        continue;
      }

      const model: string = field.substring(TOKENS_FIELD.length);
      let sum: AiTokenUsageSum | undefined = byModel.get(model);

      if (!sum) {
        sum = {
          totalTokens: 0,
          cachedInputTokens: 0,
          cacheCreationTokens: 0,
          modelName: this.fromModelField(model),
        };
        byModel.set(model, sum);
      }

      if (part === TOKENS_FIELD) {
        sum.totalTokens = value;
      } else if (part === CACHE_READ_FIELD) {
        sum.cachedInputTokens = value;
      } else {
        sum.cacheCreationTokens = value;
      }
    }

    return { byModel: Array.from(byModel.values()), billedCostInUSDCents };
  }

  /*
   * A model's name as a field names it: JSON, so a call that named no model
   * (NULL in the AI Logs, which group it apart) is `null`, and "" is `""`.
   */
  private static toModelField(modelName: string | null | undefined): string {
    return JSON.stringify(typeof modelName === "string" ? modelName : null);
  }

  private static fromModelField(model: string): string | null {
    try {
      const parsed: unknown = JSON.parse(model);

      return typeof parsed === "string" ? parsed : null;
    } catch {
      return model;
    }
  }

  // A whole, positive amount, as a field/amount pair; none is left out.
  private static pushAmount(
    pairs: Array<string>,
    field: string,
    amount: number,
  ): void {
    const whole: number = toCount(amount);

    if (whole > 0) {
      pairs.push(field, String(whole));
    }
  }

  /*
   * EVALSHA, and EVAL the first time a server sees the script (NOSCRIPT):
   * the script crosses the wire once per Valkey restart, not per call.
   */
  private static async runScript(data: {
    client: ClientType;
    script: string;
    sha: string;
    keys: Array<string>;
    args: Array<string>;
  }): Promise<unknown> {
    try {
      return await data.client.evalsha(
        data.sha,
        data.keys.length,
        ...data.keys,
        ...data.args,
      );
    } catch (err) {
      const message: string = err instanceof Error ? err.message : String(err);

      if (!message.includes("NOSCRIPT")) {
        throw err;
      }

      return await data.client.eval(
        data.script,
        data.keys.length,
        ...data.keys,
        ...data.args,
      );
    }
  }

  private static logUnavailable(message: string, err: unknown): void {
    const now: number = Date.now();

    if (now - this.unavailableLastLoggedAt < UNAVAILABLE_LOG_INTERVAL_MS) {
      return;
    }

    this.unavailableLastLoggedAt = now;
    logger.warn(message);
    logger.warn(err);
  }
}
