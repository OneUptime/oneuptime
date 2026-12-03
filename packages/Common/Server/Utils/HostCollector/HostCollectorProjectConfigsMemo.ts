import GlobalCache from "../../Infrastructure/GlobalCache";
import InProcessMemo from "../InProcessMemo";
import logger from "../Logger";
import ObjectID from "../../../Types/ObjectID";
import { HostCollectorOsType } from "../../../Types/HostCollector/HostCollector";

/*
 * A project's Collector Configs as a managed host's poll reads them
 * (HostCollectorAgent), kept by each process for half a minute, so the
 * project's hosts share one read.
 *
 * A saved config reaches its hosts at their next poll, whichever process
 * answers it. A host asks every 2 minutes (HOST_COLLECTOR_POLL_INTERVAL_SECONDS
 * in OpAmpExchange), so an answer from configs kept from before the save
 * would leave it on the old config 2 minutes more. So each save also gives
 * the project a new stamp in the shared cache (forget, which
 * HostCollectorConfigService calls), and a poll reads the stamp before the
 * configs: configs kept under another stamp are read again. When the
 * shared cache cannot be read, the configs kept are used, for their half
 * minute.
 */

export interface HostCollectorProjectConfig {
  id: string;
  osType: HostCollectorOsType;
  labelIds: Array<string>;
  // Its place in the list, or null when it has none (it then comes last).
  order: number | null;
  configYaml: string;
  configHash: string;
}

/*
 * A project's stamp: null when it has none (no config saved lately),
 * undefined when the shared cache could not be read.
 */
export type HostCollectorProjectConfigsStamp = string | null | undefined;

const PROJECT_CONFIGS_MEMO_TTL_MS: number = 30 * 1000;
const PROJECT_CONFIGS_MEMO_MAX_ENTRIES: number = 5000;

const STAMP_NAMESPACE: string = "host-collector-project-configs-stamp";

/*
 * Longer than configs are kept: configs kept from before a save are gone
 * before the save's stamp is.
 */
const STAMP_TTL_SECONDS: number = 60 * 60;

interface KeptConfigs {
  configs: Array<HostCollectorProjectConfig>;
  stamp: HostCollectorProjectConfigsStamp;
}

const memo: InProcessMemo<KeptConfigs> = new InProcessMemo<KeptConfigs>({
  ttlInMs: PROJECT_CONFIGS_MEMO_TTL_MS,
  maxEntries: PROJECT_CONFIGS_MEMO_MAX_ENTRIES,
});

export default class HostCollectorProjectConfigsMemo {
  public static async getStamp(
    projectId: string,
  ): Promise<HostCollectorProjectConfigsStamp> {
    try {
      return await GlobalCache.getString(STAMP_NAMESPACE, projectId);
    } catch (err) {
      logger.debug(err);
      return undefined;
    }
  }

  /*
   * The configs kept for the project, if they were read under this stamp.
   * Without a stamp (the shared cache could not be read), whatever is kept.
   */
  public static get(
    projectId: string,
    stamp?: HostCollectorProjectConfigsStamp,
  ): Array<HostCollectorProjectConfig> | undefined {
    const kept: KeptConfigs | undefined = memo.get(projectId);

    if (!kept) {
      return undefined;
    }

    if (stamp !== undefined && kept.stamp !== stamp) {
      return undefined;
    }

    return kept.configs;
  }

  // The configs read for the project, with the stamp read before them.
  public static set(
    projectId: string,
    configs: Array<HostCollectorProjectConfig>,
    stamp?: HostCollectorProjectConfigsStamp,
  ): void {
    memo.set(projectId, { configs: configs, stamp: stamp });
  }

  /*
   * A config of the project was saved, moved or deleted: this process
   * forgets the configs it keeps, and the others read them again at their
   * next poll.
   */
  public static async forget(projectId: string): Promise<void> {
    memo.delete(projectId);
    await HostCollectorProjectConfigsMemo.changeStamp(projectId);
  }

  // A new stamp for the project: every process reads its configs again.
  public static async changeStamp(projectId: string): Promise<void> {
    try {
      await GlobalCache.setString(
        STAMP_NAMESPACE,
        projectId,
        ObjectID.generate().toString(),
        { expiresInSeconds: STAMP_TTL_SECONDS },
      );
    } catch (err) {
      logger.debug(err);
    }
  }

  public static clear(): void {
    memo.clear();
  }
}
