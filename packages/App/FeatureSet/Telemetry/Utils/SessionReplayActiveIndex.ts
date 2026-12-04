import { ClientType } from "Common/Server/Infrastructure/Redis";
import ValkeyScript from "./ValkeyScript";

/*
 * THE FINALIZER'S INDEX OF A JOB'S TABS, WRITTEN IN ONE ROUND TRIP (#12294).
 *
 * Once a job's chunk rows have landed, its tabs are listed for the
 * finalizer (SessionReplayIngestService.recordActiveSessions): every tab in
 * the project's active set, the project in the finalizer's project index,
 * and the tabs whose chunk ended them in the project's ended set, under the
 * same score. That was up to five commands, each awaited before the next:
 * ZADD, EXPIRE and SADD for the active tabs, then ZADD and EXPIRE for the
 * ended ones. ACTIVE_INDEX_SCRIPT runs the same commands, in the same
 * order, in one call - and goes on or stops where the awaited commands
 * did, as each is run with redis.pcall and answers for itself:
 *
 *  - a failed active ZADD stops everything after it: no TTL, no project in
 *    the index, and no ended member without its active one;
 *  - a failed active EXPIRE skips the SADD after it, and the ended members
 *    are still written, as the active ZADD took;
 *  - a failed SADD does not stop the ended members either;
 *  - a failed ended ZADD skips its EXPIRE.
 *
 * The SADD runs on every job, as it did: the finalizer and the cleanup job
 * take a project out of the index once its sessions drain, and this SADD is
 * what puts it back the moment a chunk of it lands. A process that
 * remembered having added it would not.
 *
 * KEYS: the project's active set, the finalizer's project index, the
 * project's ended set. ARGV: the score, the TTL in seconds, the project id,
 * the number of active members, the active members, then the ended ones.
 *
 * Answers { active registered (1 or 0), the active writes' error, the
 * ended writes' error }, each error '' for none.
 */
export const ACTIVE_INDEX_SCRIPT: string = `
local function failed(reply)
  return type(reply) == 'table' and reply.err ~= nil
end

local score = ARGV[1]
local ttl = ARGV[2]
local activeCount = tonumber(ARGV[4])

local active = {}
for i = 5, 4 + activeCount do
  active[#active + 1] = score
  active[#active + 1] = ARGV[i]
end

local reply = redis.pcall('ZADD', KEYS[1], unpack(active))
if failed(reply) then
  return {0, reply.err, ''}
end

local activeFailure = ''
reply = redis.pcall('EXPIRE', KEYS[1], ttl)
if failed(reply) then
  activeFailure = reply.err
else
  reply = redis.pcall('SADD', KEYS[2], ARGV[3])
  if failed(reply) then
    activeFailure = reply.err
  end
end

if #ARGV <= 4 + activeCount then
  return {1, activeFailure, ''}
end

local ended = {}
for i = 5 + activeCount, #ARGV do
  ended[#ended + 1] = score
  ended[#ended + 1] = ARGV[i]
end

reply = redis.pcall('ZADD', KEYS[3], unpack(ended))
if failed(reply) then
  return {1, activeFailure, reply.err}
end

reply = redis.pcall('EXPIRE', KEYS[3], ttl)
if failed(reply) then
  return {1, activeFailure, reply.err}
end

return {1, activeFailure, ''}
`;

const ACTIVE_INDEX: ValkeyScript = new ValkeyScript(ACTIVE_INDEX_SCRIPT);

export interface SessionReplayActiveIndexWrite {
  // The active ZADD took, so the tabs are listed for the finalizer.
  isActiveRegistered: boolean;
  // Why the active writes (ZADD, EXPIRE, SADD) did not all take; null when they did.
  activeFailure: Error | null;
  // Why the ended writes (ZADD, EXPIRE) did not both take; null when they did, or there were none.
  endedFailure: Error | null;
}

export default class SessionReplayActiveIndex {
  /*
   * List a job's tabs for the finalizer, in one call. Throws only when the
   * call itself does - Valkey could not be reached, or did not answer -
   * which leaves what was written unknown, as a ZADD that threw did.
   */
  public static async record(data: {
    client: ClientType;
    activeKey: string;
    projectsKey: string;
    endedKey: string;
    projectId: string;
    // One score for both sets: the finalizer depends on the two being equal.
    score: number;
    ttlSeconds: number;
    // At least one.
    activeMembers: ReadonlyArray<string>;
    // Each also an active member.
    endedMembers: ReadonlyArray<string>;
  }): Promise<SessionReplayActiveIndexWrite> {
    const answer: unknown = await ACTIVE_INDEX.run({
      client: data.client,
      keys: [data.activeKey, data.projectsKey, data.endedKey],
      args: [
        data.score,
        data.ttlSeconds,
        data.projectId,
        data.activeMembers.length,
        ...data.activeMembers,
        ...data.endedMembers,
      ],
    });

    if (!Array.isArray(answer) || answer.length < 3) {
      throw new Error(
        `The session replay active index script answered ${JSON.stringify(answer)}`,
      );
    }

    return {
      isActiveRegistered: Number(answer[0]) === 1,
      activeFailure: answer[1] ? new Error(String(answer[1])) : null,
      endedFailure: answer[2] ? new Error(String(answer[2])) : null,
    };
  }
}
