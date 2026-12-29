import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import ModelListCache from "Common/UI/Utils/ModelListCache";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import { ONLY_FOR_LABELS_SELECT } from "Common/Utils/StateLabels";
import { StateListType } from "Common/Utils/StateOrder";

export default class IncidentStateUtil {
  /*
   * The project's incident states, top first, with their place and the
   * resolved flag - what tells which of them count as resolved
   * (Common/Utils/ResolvedState).
   *
   * Served through ModelListCache: Header, Home and OverviewStats all ask
   * for this list on the same mount, and states change ~never - one request
   * (per project, per minute) covers them all.
   */
  public static async getIncidentStates(
    projectId: ObjectID,
  ): Promise<Array<IncidentState>> {
    const incidentStates: ListResult<IncidentState> =
      await ModelListCache.getList<IncidentState>({
        modelType: IncidentState,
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

    return incidentStates.data;
  }

  /*
   * The project's incident states as an incident's page draws them (#12443):
   * its header's buttons and state menu, the state timeline, the response
   * times and the metrics panel - name, colour, place, archived, every flag,
   * and the labels a state is only for (Common/Utils/StateLabels). Through
   * ModelListCache: opening one incident after another reads them once a
   * minute, not once per incident. The Incident States settings page drops
   * them when it changes one.
   */
  public static async getIncidentStatesToDraw(
    projectId: ObjectID | null,
  ): Promise<Array<IncidentState>> {
    const incidentStates: ListResult<IncidentState> =
      await ModelListCache.getList<IncidentState>({
        modelType: IncidentState,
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

    return incidentStates.data;
  }

  /*
   * The states an incident (or incident episode) is still open in: every
   * state above the project's resolved state. The resolved state and any
   * state placed after it - flagged or not - count as resolved.
   */
  public static async getUnresolvedIncidentStates(
    projectId: ObjectID,
  ): Promise<IncidentState[]> {
    return ResolvedStateUtil.getUnresolvedStates({
      list: StateListType.IncidentState,
      states: await this.getIncidentStates(projectId),
    });
  }
}
