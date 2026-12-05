import PositiveNumber from "../../Types/PositiveNumber";
import CountBy from "../Types/Database/CountBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import DatabaseService, { ServerLogRetentionOfTable } from "./DatabaseService";
import Model from "../../Models/DatabaseModels/AIConversation";
import { IsBillingEnabled } from "../EnvironmentConfig";
import OneUptimeDate from "../../Types/Date";
import {
  CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
  LogRetentionKind,
} from "../../Types/Retention/LogRetention";
import Query from "../Types/Database/Query";
import { getAIConversationsPurgedByAge } from "../Utils/Retention/AIHistoryRetention";
import { pinQueryToRequestingUser } from "../Utils/AI/AIChatPrivacyFilter";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";

export class Service extends DatabaseService<Model> {
  // countBy rewrites the query as onBeforeFind does: list and count run at once.
  public override supportsParallelListCount: boolean = true;

  public constructor() {
    super(Model);

    // OneUptime Cloud keeps AI history for a window of its own (#12205).
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays(
        "createdAt",
        CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
      );
    }
  }

  /*
   * A self-hosted server keeps OneUptime AI's chats - with their messages -
   * as long as its admin sets for AI history (#12205).
   */
  public override get serverLogRetention(): ServerLogRetentionOfTable {
    return {
      kind: LogRetentionKind.AIHistory,
      columnName: "createdAt",
    };
  }

  /*
   * Of the chats older than the cutoff, the purge takes only those no one
   * wrote in since, once their runs are gone (AIHistoryRetention).
   */
  public override getRowsPurgedByAge(cutoff?: Date): Query<Model> {
    return getAIConversationsPurgedByAge(
      cutoff || OneUptimeDate.getCurrentDate(),
    );
  }

  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    findBy.query = pinQueryToRequestingUser(
      findBy.query,
      findBy.props,
      "createdByUserId",
    );
    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = pinQueryToRequestingUser(
      countBy.query,
      countBy.props,
      "createdByUserId",
    );
    return super.countBy(countBy);
  }

  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    updateBy.query = pinQueryToRequestingUser(
      updateBy.query,
      updateBy.props,
      "createdByUserId",
    );
    return { updateBy, carryForward: null };
  }

  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    deleteBy.query = pinQueryToRequestingUser(
      deleteBy.query,
      deleteBy.props,
      "createdByUserId",
    );
    return { deleteBy, carryForward: null };
  }
}

export default new Service();
