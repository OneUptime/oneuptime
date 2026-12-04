import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import ObjectID from "../../../Types/ObjectID";
import {
  KEEP_EVERY_LOG_RETENTION,
  LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION,
  LOG_RETENTION_POLICIES,
  LogRetentionInDays,
  LogRetentionKind,
  RetentionLengthChoices,
  readLogRetentionInDays,
} from "../../../Types/Retention/LogRetention";
import { MONITOR_STATUS_HISTORY_RETENTION } from "../../../Types/Retention/MonitorStatusHistoryRetention";
import GlobalConfigService from "../../Services/GlobalConfigService";

// A kind's length as GlobalConfig keeps it: its kind, its column, its choices.
type ServerRetentionPolicy = RetentionLengthChoices & {
  kind: LogRetentionKind;
  column: string;
};

/*
 * Every length a server keeps in GlobalConfig, by kind: its notification
 * and run logs and its AI history, and its monitors' status history
 * (#12211).
 */
const SERVER_RETENTION_POLICIES: ReadonlyArray<ServerRetentionPolicy> = [
  ...LOG_RETENTION_POLICIES,
  MONITOR_STATUS_HISTORY_RETENTION,
];

/*
 * HOW LONG THIS SERVER KEEPS ITS NOTIFICATION AND RUN LOGS (issue #12202),
 * ITS AI HISTORY (#12205) AND ITS MONITORS' STATUS HISTORY (#12211), as its
 * master admin set it under Admin Dashboard > Settings > Data Retention:
 * read from GlobalConfig for a run of the daily purge by age
 * (OlderRowsPurge). Types/Retention/LogRetention says which tables each kind
 * holds, and how a length is read: empty, 0 or anything that is not a
 * number of days keeps every row of its kind.
 */
export default class ServerLogRetention {
  public static async read(): Promise<LogRetentionInDays> {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        notificationLogRetentionInDays: true,
        runLogRetentionInDays: true,
        aiHistoryRetentionInDays: true,
        monitorStatusHistoryRetentionInDays: true,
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

    for (const policy of SERVER_RETENTION_POLICIES) {
      lengths[policy.kind] = readLogRetentionInDays(
        policy,
        config.getColumnValue(policy.column),
      );
    }

    return lengths;
  }

  /*
   * The lengths a run of the daily purge follows: every kind's where
   * billing is off. Where it is on - OneUptime Cloud, which keeps its own
   * windows for its logs - only the kinds that apply on every installation:
   * monitor status history (LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION).
   */
  public static forPurge(
    lengths: LogRetentionInDays,
    isBillingEnabled: boolean,
  ): Partial<LogRetentionInDays> {
    if (!isBillingEnabled) {
      return { ...lengths };
    }

    const onEveryInstallation: Partial<LogRetentionInDays> = {};

    for (const kind of LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION) {
      onEveryInstallation[kind] = lengths[kind];
    }

    return onEveryInstallation;
  }
}
