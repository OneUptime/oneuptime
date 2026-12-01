import DataMigrationBase from "./DataMigrationBase";
import PolicyMonitorsLetGoEarlier from "Common/Server/Utils/NetworkDevice/PolicyMonitorsLetGoEarlier";
import logger from "Common/Server/Utils/Logger";

/*
 * THE ALERT POLICY EACH MONITOR A PERSON TOOK WAS LET GO FROM, ON AN EXISTING
 * INSTALL (#11541).
 *
 * From this release on, the write that lets an alert policy's monitor go -
 * a person moving it to another template, or unlinking it - keeps the
 * policy on it, so the policy gives its device no second monitor whatever
 * template it is pointed at later. A monitor let go before this release is
 * known only by the template it was created from being the policy's; this
 * records the policy for each such monitor (PolicyMonitorsLetGoEarlier),
 * before anyone points the policy elsewhere. After the schema migration that
 * adds the column; Postgres only, idempotent, one statement.
 */
export default class RecordPoliciesMonitorsWereLetGoFrom extends DataMigrationBase {
  public constructor() {
    super("RecordPoliciesMonitorsWereLetGoFrom");
  }

  public override async migrate(): Promise<void> {
    const recorded: number = await PolicyMonitorsLetGoEarlier.record();

    logger.info(
      `RecordPoliciesMonitorsWereLetGoFrom: ${recorded} monitors a person moved off an alert policy have the policy they were let go from recorded.`,
    );
  }

  public override async rollback(): Promise<void> {
    /*
     * Nothing to undo: the column only tells the engine what it already
     * read from the template each monitor was created from.
     */
    return;
  }
}
