import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import ObjectID from "../../../Types/ObjectID";
import {
  KEEP_EVERY_LOG_RETENTION,
  LOG_RETENTION_POLICIES,
  LogRetentionInDays,
  readLogRetentionInDays,
} from "../../../Types/Retention/LogRetention";
import GlobalConfigService from "../../Services/GlobalConfigService";

/*
 * HOW LONG THIS SERVER KEEPS ITS NOTIFICATION AND RUN LOGS (issue #12202),
 * AND ITS AI HISTORY (#12205), as its master admin set it under Admin
 * Dashboard > Settings > Data Retention: read from GlobalConfig for a run of
 * the daily purge by age (OlderRowsPurge), where billing is off.
 * Types/Retention/LogRetention says which tables each kind holds, and how a
 * length is read: empty, 0 or anything that is not a number of days keeps
 * every log of its kind.
 */
export default class ServerLogRetention {
  public static async read(): Promise<LogRetentionInDays> {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        notificationLogRetentionInDays: true,
        runLogRetentionInDays: true,
        aiHistoryRetentionInDays: true,
      },
      props: {
        isRoot: true,
      },
    });

    const lengths: LogRetentionInDays = { ...KEEP_EVERY_LOG_RETENTION };

    // No settings yet - a server whose first start has not made them: every log stays.
    if (!config) {
      return lengths;
    }

    for (const policy of LOG_RETENTION_POLICIES) {
      lengths[policy.kind] = readLogRetentionInDays(
        policy,
        config.getColumnValue(policy.column),
      );
    }

    return lengths;
  }
}
