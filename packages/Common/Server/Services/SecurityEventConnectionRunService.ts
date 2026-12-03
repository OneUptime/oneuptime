import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/SecurityEventConnectionRun";
import { SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES } from "../../Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";

/*
 * How long a security event connection's runs are kept, by when each was
 * made, on every install (#12204). A connection gets a run every time it
 * is due - 288 a day at the default five minutes, 1,440 at one minute -
 * and every test, preview and import is one too, each with its request,
 * its result and its error. They used to be kept for good. The
 * Diagnostics run history shows a connection's latest 20, which 30 days
 * always cover while the connection is enabled.
 */
export const SECURITY_EVENT_CONNECTION_RUN_RETENTION_IN_DAYS: number = 30;

/*
 * A security event connection's runs (Models/DatabaseModels/
 * SecurityEventConnectionRun): written by the run executor and the
 * connection tester, and deleted once
 * SECURITY_EVENT_CONNECTION_RUN_RETENTION_IN_DAYS old by the daily clean-up
 * every such table has (HardDelete:HardDeleteOlderItemsInDatabase,
 * OlderRowsPurge), or with their connection.
 */
export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
    this.hardDeleteItemsOlderThanInDays(
      "createdAt",
      SECURITY_EVENT_CONNECTION_RUN_RETENTION_IN_DAYS,
    );
  }

  /*
   * A run still queued or running stays, however old: the stale-run sweep
   * (SecurityEventConnectionRunExecutor.enqueueDueConnections) fails one
   * idle for 20 minutes, and the purge takes it with the rest after that.
   */
  public override getRowsPurgedByAge(): Query<Model> {
    return {
      status: QueryHelper.notInOrNull([
        ...SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES,
      ]),
    };
  }
}

export default new Service();
