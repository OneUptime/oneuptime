import Redis from "Common/Server/Infrastructure/Redis";
import FleetProcessRegistry from "Common/Server/Utils/Fleet/FleetProcessRegistry";
import {
  RedisInfoSnapshot,
  getQueueRedisInfoSnapshot,
  getRedisInfoSnapshot,
} from "Common/Server/Utils/InstanceHealth/RedisHealth";
import logger from "Common/Server/Utils/Logger";
import { FleetProcessesAnswer } from "Common/Types/Fleet/FleetProcess";
import { JSONObject } from "Common/Types/JSON";
import { scrubSecretsFromMessage } from "./AdminHealthProbes";

/*
 * EVERY RUNNING ONEUPTIME PROCESS, AND VALKEY'S RELEASE (#12796): what
 * GET /admin/health/running-processes answers - the Running Processes card
 * of OneUptime Health > Support Bundle - and the support bundle's
 * `runningProcesses`.
 *
 * The processes say themselves which they are (Fleet/FleetProcessRegistry):
 * every process of the App image, the global probes and the global
 * Runner, each with its role, its hostname and its release, and whether
 * they all run one. Valkey's release is what its INFO says (RedisHealth),
 * and the queue Valkey's too where it is a server of its own. Never
 * throws: a release that cannot be read is null, and processes that cannot
 * be read are the answering process alone, saying why.
 */

const readRelease: (
  read: () => Promise<RedisInfoSnapshot | null>,
  what: string,
) => Promise<JSONObject | null> = async (
  read: () => Promise<RedisInfoSnapshot | null>,
  what: string,
): Promise<JSONObject | null> => {
  try {
    const snapshot: RedisInfoSnapshot | null = await read();

    return snapshot?.version
      ? { engine: snapshot.engine || "valkey", version: snapshot.version }
      : null;
  } catch (err) {
    logger.debug(`AdminHealth: could not read the release of ${what}`);
    logger.debug(err);
    return null;
  }
};

export async function getFleetProcesses(): Promise<JSONObject> {
  const isQueueValkeySeparate: boolean = Redis.isQueueValkeySeparate();

  const [answer, valkey, queueValkey]: [
    FleetProcessesAnswer,
    JSONObject | null,
    JSONObject | null,
  ] = await Promise.all([
    FleetProcessRegistry.read(),
    readRelease((): Promise<RedisInfoSnapshot | null> => {
      return getRedisInfoSnapshot();
    }, "Valkey"),
    isQueueValkeySeparate
      ? readRelease(getQueueRedisInfoSnapshot, "the queue Valkey")
      : Promise.resolve(null),
  ]);

  return {
    ...(JSON.parse(JSON.stringify(answer)) as JSONObject),
    // Valkey's own error, scrubbed as a log line is: one can quote its URL.
    unavailableReason: answer.unavailableReason
      ? scrubSecretsFromMessage(answer.unavailableReason)
      : null,
    valkey,
    ...(isQueueValkeySeparate ? { queueValkey } : {}),
  };
}
