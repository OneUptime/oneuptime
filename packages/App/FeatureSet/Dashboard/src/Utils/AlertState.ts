import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import ModelListCache from "Common/UI/Utils/ModelListCache";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import { ONLY_FOR_LABELS_SELECT } from "Common/Utils/StateLabels";
import { StateListType } from "Common/Utils/StateOrder";

export default class AlertStateUtil {
  /*
   * The project's alert states, top first, with their place and the
   * resolved flag - what tells which of them count as resolved
   * (Common/Utils/ResolvedState).
   *
   * Served through ModelListCache: the Header and OverviewStats both ask
   * for this list on the same mount, and states change ~never - one request
   * (per project, per minute) covers them all.
   */
  public static async getAlertStates(
    projectId: ObjectID,
  ): Promise<Array<AlertState>> {
    const alertStates: ListResult<AlertState> =
      await ModelListCache.getList<AlertState>({
        modelType: AlertState,
        query: {
          projectId: projectId,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        sort: {
          order: SortOrder.Ascending,
        },
        select: {
          _id: true,
          isResolvedState: true,
          order: true,
        },
        projectId: projectId,
      });

    return alertStates.data;
  }

  /*
   * The project's alert states as an alert's page draws them (#12443): its
   * header's buttons and state menu, the state timeline, the response times
   * and the metrics panel - name, colour, place, archived, every flag, and
   * the labels a state is only for (Common/Utils/StateLabels). Through
   * ModelListCache: opening one alert after another reads them once a
   * minute, not once per alert. The Alert States settings page drops them
   * when it changes one.
   */
  public static async getAlertStatesToDraw(
    projectId: ObjectID | null,
  ): Promise<Array<AlertState>> {
    const alertStates: ListResult<AlertState> =
      await ModelListCache.getList<AlertState>({
        modelType: AlertState,
        query: projectId ? { projectId: projectId } : {},
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        sort: {
          order: SortOrder.Ascending,
        },
        select: {
          _id: true,
          name: true,
          color: true,
          order: true,
          isCreatedState: true,
          isAcknowledgedState: true,
          isResolvedState: true,
          isArchived: true,
          ...ONLY_FOR_LABELS_SELECT,
        },
        projectId: projectId,
      });

    return alertStates.data;
  }

  /*
   * The states an alert (or alert episode) is still open in: every state
   * above the project's resolved state. The resolved state and any state
   * placed after it - flagged or not - count as resolved.
   */
  public static async getUnresolvedAlertStates(
    projectId: ObjectID,
  ): Promise<AlertState[]> {
    return ResolvedStateUtil.getUnresolvedStates({
      list: StateListType.AlertState,
      states: await this.getAlertStates(projectId),
    });
  }
}
