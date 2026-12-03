import Incident from "../../../Models/DatabaseModels/Incident";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../Types/BaseDatabase/Includes";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import ArrayUtil from "../../../Utils/Array";
import IncidentStateService from "../../Services/IncidentStateService";
import Query from "../../Types/Database/Query";
import QueryHelper from "../../Types/Database/QueryHelper";

/*
 * THE INCIDENTS THAT ARE NOT RESOLVED YET, IN ONE PROJECT OR IN EVERY
 * PROJECT THE CALLER BELONGS TO (#12604).
 *
 * IncidentAPI's /incident/active/get-list and /incident/active/count read
 * them, and the Dashboard's Active Incidents across projects lists them.
 *
 * Whether an incident is resolved is one rule (Common/Utils/ResolvedState):
 * its state is the project's resolved state or one after it. Each project
 * has states of its own, in an order of its own, so the rule is no filter
 * on a state's columns. It is the states each project counts as not
 * resolved (IncidentStateService.getUnresolvedIncidentStateIds, read as
 * OneUptime from what each process keeps of them), and the read keeps the
 * incidents in one of them. A state is one project's own, so the states of
 * every project together keep each project's incidents by its own states.
 * They go as ONE array parameter (QueryHelper.anyOfIds): a read across
 * projects repeats the condition in each project's query, and a bind value
 * per state in each would soon pass Postgres's 65,535.
 *
 * Only the read is narrowed here. What the caller may read is decided after,
 * as for every read of incidents: project by project, with the caller's own
 * roles, labels, owners and private incidents there (TenantPermission,
 * IncidentPrivacyFilter). A project the caller may not read adds nothing,
 * whatever states it has, and the states are never sent back.
 */
export default class ActiveIncidentsQuery {
  // How many projects' states are looked up at a time.
  public static readonly PROJECT_CONCURRENCY: number = 4;

  public static readonly STATE_FILTER_MESSAGE: string =
    "This list reads incidents that are not resolved yet. Filter it by the IDs of incident states, one ID or a list of IDs (Includes), or leave currentIncidentStateId out.";

  /*
   * The query the caller sent, kept to the incidents that are not resolved
   * yet in the projects the read is of. A currentIncidentStateId the caller
   * sent - one state, or a list of them - keeps the states it names that
   * are not resolved. Anything else in the query is left as it is.
   */
  public static async narrowToActive(data: {
    query: Query<Incident> | null | undefined;
    props: DatabaseCommonInteractionProps;
  }): Promise<Query<Incident>> {
    const query: Query<Incident> = { ...(data.query || {}) };

    const statesAsked: Set<string> | null = ActiveIncidentsQuery.getStatesAsked(
      (query as Record<string, unknown>)["currentIncidentStateId"],
    );

    let stateIds: Array<ObjectID> =
      await ActiveIncidentsQuery.getUnresolvedStateIds(
        ActiveIncidentsQuery.getProjectIdsOfRead(data.props),
      );

    if (statesAsked) {
      stateIds = stateIds.filter((stateId: ObjectID): boolean => {
        return statesAsked.has(stateId.toString().toLowerCase());
      });
    }

    // No state left matches no incident (anyOfIds of none is TRUE = FALSE).
    query.currentIncidentStateId = QueryHelper.anyOfIds(stateIds);

    return query;
  }

  /*
   * The projects a read is of: the one the request is for, or, read across
   * projects (is-multi-tenant-query) or for no project, every project the
   * caller belongs to - the projects TenantPermission goes through, each
   * with the caller's permissions there. None for a caller with neither,
   * which then reads nothing.
   */
  public static getProjectIdsOfRead(
    props: DatabaseCommonInteractionProps,
  ): Array<ObjectID> {
    if (props.tenantId && !props.isMultiTenantRequest) {
      return [props.tenantId];
    }

    const seen: Set<string> = new Set<string>();
    const projectIds: Array<ObjectID> = [];

    for (const projectId of props.userGlobalAccessPermission?.projectIds ||
      []) {
      const key: string = projectId.toString().toLowerCase();

      if (!key || seen.has(key)) {
        continue;
      }

      seen.add(key);
      projectIds.push(new ObjectID(projectId.toString()));
    }

    return projectIds;
  }

  /*
   * Every state of these projects an incident is still open in, by each
   * project's own list (ResolvedStateUtil), a few projects at a time.
   */
  public static async getUnresolvedStateIds(
    projectIds: Array<ObjectID>,
  ): Promise<Array<ObjectID>> {
    const stateIdsByProject: Array<Array<ObjectID>> =
      await ArrayUtil.mapWithConcurrency(
        projectIds,
        ActiveIncidentsQuery.PROJECT_CONCURRENCY,
        (projectId: ObjectID): Promise<Array<ObjectID>> => {
          return IncidentStateService.getUnresolvedIncidentStateIds(projectId);
        },
      );

    return stateIdsByProject.flat();
  }

  /*
   * The states a caller's own currentIncidentStateId names, lower-cased: one
   * ID, or a list of them. Null when it names none. Any other condition on
   * the state is refused rather than read as a list it is not.
   */
  private static getStatesAsked(value: unknown): Set<string> | null {
    if (value === undefined) {
      return null;
    }

    const ids: Array<unknown> =
      value instanceof Includes ? [...value.values] : [value];

    const asked: Set<string> = new Set<string>();

    for (const id of ids) {
      if (
        !(id instanceof ObjectID || typeof id === "string") ||
        !ObjectID.isValidUUID(id.toString())
      ) {
        throw new BadDataException(ActiveIncidentsQuery.STATE_FILTER_MESSAGE);
      }

      asked.add(id.toString().toLowerCase());
    }

    return asked;
  }
}
