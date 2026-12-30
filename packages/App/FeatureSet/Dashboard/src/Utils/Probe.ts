import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { APP_API_URL } from "Common/UI/Config";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import Probe from "Common/Models/DatabaseModels/Probe";
import ProjectUtil from "Common/UI/Utils/Project";
import Select from "Common/Types/BaseDatabase/Select";
import Sort from "Common/Types/BaseDatabase/Sort";

// How a form's dropdown offers the project's own probes (getProjectProbeDropdown).
export interface ProjectProbeDropdown {
  dropdownModal?:
    | {
        type: typeof Probe;
        labelField: string;
        valueField: string;
        sort: { [columnName: string]: SortOrder };
      }
    | undefined;
  fetchDropdownOptions?: (() => Promise<Array<DropdownOption>>) | undefined;
}

export default class ProbeUtil {
  /*
   * Every probe this project can monitor with: its own custom probes plus the
   * global ones (which are not project rows, so they come from their own
   * endpoint).
   */
  public static async getAllProbes(): Promise<Array<Probe>> {
    // The two lists are independent, so fetch them in parallel.
    const [projectProbes, globalProbeList]: [Array<Probe>, ListResult<Probe>] =
      await Promise.all([
        ProbeUtil.getProjectProbes({
          select: {
            name: true,
            _id: true,
            shouldAutoEnableProbeOnNewMonitors: true,
          },
        }),
        ModelAPI.getList<Probe>({
          modelType: Probe,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            name: true,
            _id: true,
            shouldAutoEnableProbeOnNewMonitors: true,
            /*
             * A global probe gone for more than a day is not pre-selected for a
             * new monitor (MonitorProbeSelectionUtil.isGoneGlobalProbe, #12952).
             */
            connectionStatus: true,
            lastAlive: true,
          },
          sort: {},
          requestOptions: {
            overrideRequestUrl: URL.fromString(APP_API_URL.toString()).addRoute(
              "/probe/global-probes",
            ),
          },
        }),
      ]);

    for (const probe of projectProbes) {
      probe.isGlobalProbe = false;
    }

    /*
     * The global-probes endpoint does not select isGlobalProbe, but every row
     * it returns is one by definition - and callers need the flag to know
     * which probes a project's "disable global probes" setting applies to.
     */
    for (const probe of globalProbeList.data) {
      probe.isGlobalProbe = true;
    }

    return [...projectProbes, ...globalProbeList.data];
  }

  /*
   * The project's own probes, for whoever picks one of them.
   *
   * Who reads the list of probes - who may read, create or edit monitors, a
   * monitor's probes or network devices among them (Probe's read list) - is
   * given what `data` selects of each. Whoever else sees something that a
   * probe works for, as a VMware Member does a vCenter, is told what they
   * are called (getProbesToPick), and anybody else is told of none.
   *
   * The permission snapshot says who reads the list, once it has landed.
   * Until then - the first paint after a login or a project switch - the
   * list is asked for, and a permission refusal (422) is taken as the answer
   * the snapshot would have given. A refusal of a list the snapshot says the
   * user may read is an error, and is thrown as one.
   */
  public static async getProjectProbes(data: {
    select: Select<Probe>;
    sort?: Sort<Probe> | undefined;
  }): Promise<Array<Probe>> {
    const hasSnapshot: boolean = PermissionGate.hasPermissionSnapshot();

    if (hasSnapshot && !ProbeUtil.readsTheList()) {
      return ProbeUtil.getProbesToPick();
    }

    try {
      const list: ListResult<Probe> = await ModelAPI.getList<Probe>({
        modelType: Probe,
        query: {
          projectId: ProjectUtil.getCurrentProjectId()!,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: data.select,
        sort: data.sort || {},
      });

      return list.data;
    } catch (err) {
      if (
        !hasSnapshot &&
        err instanceof HTTPErrorResponse &&
        err.statusCode === 422
      ) {
        return ProbeUtil.getProbesToPick();
      }

      throw err;
    }
  }

  /*
   * How a form's dropdown offers the project's own probes, by name: who reads
   * their list searches it as any other list of records, and whoever else may
   * pick one picks from the ones the server names.
   */
  public static getProjectProbeDropdown(): ProjectProbeDropdown {
    if (!PermissionGate.hasPermissionSnapshot() || ProbeUtil.readsTheList()) {
      return {
        dropdownModal: {
          type: Probe,
          labelField: "name",
          valueField: "_id",
          sort: { name: SortOrder.Ascending },
        },
      };
    }

    return {
      fetchDropdownOptions: async (): Promise<Array<DropdownOption>> => {
        return ProbeUtil.toDropdownOptions(await ProbeUtil.getProbesToPick());
      },
    };
  }

  // Each probe as a dropdown lists it, under the name it was given.
  public static toDropdownOptions(probes: Array<Probe>): Array<DropdownOption> {
    return probes
      .filter((probe: Probe): boolean => {
        return Boolean(probe.id);
      })
      .map((probe: Probe): DropdownOption => {
        return {
          value: probe.id!.toString(),
          label: probe.name || probe.id!.toString(),
          isUserContent: true,
        };
      });
  }

  private static readsTheList(): boolean {
    return PermissionGate.check(new Probe(), ModelAction.Read).isAllowed;
  }

  /*
   * The project's probes that the person may pick from, for something they
   * set up or to filter a list by: what each is called and whether it is
   * connected, by name. The server gives them to whoever sees something a
   * probe works for, and none to anybody else.
   */
  private static async getProbesToPick(): Promise<Array<Probe>> {
    const list: ListResult<Probe> = await ModelAPI.getList<Probe>({
      modelType: Probe,
      query: {},
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: { _id: true, name: true, connectionStatus: true },
      sort: {},
      requestOptions: {
        overrideRequestUrl: URL.fromString(APP_API_URL.toString()).addRoute(
          "/probe/probes-to-pick",
        ),
      },
    });

    return list.data;
  }
}
