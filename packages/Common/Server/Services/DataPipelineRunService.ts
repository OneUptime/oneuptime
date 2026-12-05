import ProjectReferencesService from "./ProjectReferencesService";
import DataPipelineRun from "../../Models/DatabaseModels/DataPipelineRun";
import { IsBillingEnabled } from "../EnvironmentConfig";
import { LogRetentionKind } from "../../Types/Retention/LogRetention";
import { ServerLogRetentionOfTable } from "./DatabaseService";

/*
 * Each run of a pipeline, from OpenLineage events. OneUptime writes them;
 * on OneUptime's cloud, runs older than 90 days are deleted.
 */
export class Service extends ProjectReferencesService<DataPipelineRun> {
  public constructor() {
    super(DataPipelineRun);

    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("createdAt", 90);
    }
  }

  // A self-hosted server keeps them as long as its admin sets for run logs (#12202).
  public override get serverLogRetention(): ServerLogRetentionOfTable {
    return {
      kind: LogRetentionKind.RunLogs,
      columnName: "createdAt",
    };
  }

  // Written from ingested events, whose project the ingestion key proved.
  protected override checksServerWrites(): boolean {
    return false;
  }
}

export default new Service();
