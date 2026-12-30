import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ProbeUtil, {
  ProjectProbeDropdown,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/Probe";
import Probe from "../../../Models/DatabaseModels/Probe";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { getProjectPermissionsStorageKey } from "../../../UI/Utils/Permission";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Where a probe picker asks for the project's own probes, decided by the
 * real permission snapshot (PermissionGate.check on Probe's read list): the
 * list of probes, for the probe readers and whoever may read, create or edit
 * monitors, a monitor's probes or network devices; and for anyone else the
 * probes they may pick (POST /probe/probes-to-pick), which the server gives
 * to whoever sets up something a probe works for, such as a VMware Member,
 * and which is empty for the rest. A refusal of a list the snapshot says the
 * user may read is an error.
 */

const USER_ID: string = "aaaaaaaa-1111-4111-8111-111111111111";
const PROJECT_ID: string = "dddddddd-4444-4444-8444-444444444444";

const OFFICE_PROBE_ID: string = "eeeeeeee-5555-4555-8555-555555555555";

let getListMock: MockFunction;

// Whom the server tells of the project's probes on the route for pickers.
let isGivenProbesToPick: boolean;

function holdInProject(
  permissions: Array<Permission>,
  blocked: Array<Permission> = [],
): void {
  localStorage.setItem("user_id", USER_ID);
  localStorage.setItem("is_master_admin", "false");
  sessionStorage.setItem("current_project_id", PROJECT_ID);
  // The snapshot the browser keeps for the project the tab shows.
  localStorage.setItem(
    getProjectPermissionsStorageKey(PROJECT_ID)!,
    JSON.stringify({
      projectId: PROJECT_ID,
      permissions: [
        ...permissions.map((permission: Permission) => {
          return { permission: permission };
        }),
        ...blocked.map((permission: Permission) => {
          return {
            permission: permission,
            labelIds: [],
            isBlockPermission: true,
          };
        }),
      ],
    }),
  );
}

function namedProbe(name: string): Probe {
  const probe: Probe = new Probe();
  probe.name = name;
  return probe;
}

function officeProbe(): Probe {
  const probe: Probe = namedProbe("Office probe");
  probe.id = new ObjectID(OFFICE_PROBE_ID);
  return probe;
}

function listOf(probes: Array<Probe>): ListResult<Probe> {
  return { data: probes, count: probes.length, skip: 0, limit: probes.length };
}

enum Asked {
  GlobalProbes = "the global probes",
  ProbesToPick = "the probes to pick",
  ListOfProbes = "the list of probes",
}

// Which of the three a request is for: the list itself has no URL of its own.
function whatIsAsked(args: unknown): Asked {
  const requestUrl: string =
    (
      args as {
        requestOptions?: { overrideRequestUrl?: { toString: () => string } };
      }
    ).requestOptions?.overrideRequestUrl?.toString() || "";

  if (requestUrl.endsWith("/probe/global-probes")) {
    return Asked.GlobalProbes;
  }

  if (requestUrl.endsWith("/probe/probes-to-pick")) {
    return Asked.ProbesToPick;
  }

  expect(requestUrl).toBe("");

  return Asked.ListOfProbes;
}

// What was asked of the project's own probes, in order.
function askedOfTheProject(): Array<Asked> {
  return getListMock.mock.calls
    .map((call: Array<unknown>): Asked => {
      return whatIsAsked(call[0]);
    })
    .filter((asked: Asked): boolean => {
      return asked !== Asked.GlobalProbes;
    });
}

function namesOf(probes: Array<Probe>): Array<string | undefined> {
  return probes.map((probe: Probe): string | undefined => {
    return probe.name;
  });
}

function refusedList(): HTTPErrorResponse {
  return new HTTPErrorResponse(
    422,
    { message: "You do not have permissions to read Probe." },
    {},
  );
}

// The server refuses the list of probes, and answers the rest.
function refuseTheList(refusal: HTTPErrorResponse): void {
  getListMock.mockImplementation(async (args: unknown) => {
    if (whatIsAsked(args) === Asked.ListOfProbes) {
      throw refusal;
    }

    return answer(args);
  });
}

async function answer(args: unknown): Promise<ListResult<Probe>> {
  switch (whatIsAsked(args)) {
    case Asked.GlobalProbes:
      return listOf([namedProbe("US East")]);
    case Asked.ProbesToPick:
      return listOf(isGivenProbesToPick ? [officeProbe()] : []);
    default:
      return listOf([officeProbe()]);
  }
}

beforeEach(() => {
  isGivenProbesToPick = false;
  getListMock = getJestMockFunction();
  getListMock.mockImplementation(answer);

  jest
    .spyOn(ModelAPI, "getList")
    .mockImplementation(getListMock as unknown as typeof ModelAPI.getList);
});

afterEach(() => {
  jest.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

describe("ProbeUtil.getAllProbes - the permission snapshot decides where the project's probes are asked for", () => {
  test.each([
    Permission.CreateProjectMonitor,
    Permission.ReadProjectMonitor,
    Permission.EditMonitorProbe,
    Permission.CreateNetworkDevice,
    Permission.ProjectMember,
    Permission.ReadProjectProbe,
  ])(
    "a team holding only %s asks for the list, and gets the project's probes and the global ones",
    async (permission: Permission) => {
      holdInProject([permission]);

      const probes: Array<Probe> = await ProbeUtil.getAllProbes();

      expect(askedOfTheProject()).toEqual([Asked.ListOfProbes]);
      expect(
        probes.map((probe: Probe) => {
          return [probe.name, probe.isGlobalProbe];
        }),
      ).toEqual([
        ["Office probe", false],
        ["US East", true],
      ]);
    },
  );

  /*
   * No product's role is on the list of probes, or a team that blocks the
   * role would lose the probes of its monitors (#22213).
   */
  test.each([
    Permission.VMwareMember,
    Permission.NetworkMember,
    Permission.NetworkAdmin,
    Permission.StorageArrayMember,
    Permission.OpenStackMember,
    Permission.HostMember,
  ])(
    "a team holding only %s is given the probes it may pick, and the global ones",
    async (permission: Permission) => {
      isGivenProbesToPick = true;
      holdInProject([permission]);

      const probes: Array<Probe> = await ProbeUtil.getAllProbes();

      expect(askedOfTheProject()).toEqual([Asked.ProbesToPick]);
      expect(
        probes.map((probe: Probe) => {
          return [probe.name, probe.isGlobalProbe];
        }),
      ).toEqual([
        ["Office probe", false],
        ["US East", true],
      ]);
    },
  );

  test.each([
    Permission.BillingAdmin,
    Permission.ReadProjectLlm,
    Permission.NetworkViewer,
  ])(
    "a team holding only %s, which sets nothing up with a probe, gets the global probes",
    async (permission: Permission) => {
      holdInProject([permission]);

      expect(namesOf(await ProbeUtil.getAllProbes())).toEqual(["US East"]);
      expect(askedOfTheProject()).toEqual([Asked.ProbesToPick]);
    },
  );

  test.each([
    Permission.NetworkViewer,
    Permission.NetworkMember,
    Permission.VMwareViewer,
  ])(
    "a Project Member whose team blocks %s keeps the list of probes",
    async (blocked: Permission) => {
      holdInProject([Permission.ProjectMember], [blocked]);

      expect(namesOf(await ProbeUtil.getAllProbes())).toEqual([
        "Office probe",
        "US East",
      ]);
      expect(askedOfTheProject()).toEqual([Asked.ListOfProbes]);
    },
  );

  test("a refusal of a list the snapshot says the user may read is an error", async () => {
    const refusal: HTTPErrorResponse = refusedList();

    holdInProject([Permission.CreateProjectMonitor]);
    refuseTheList(refusal);

    await expect(ProbeUtil.getAllProbes()).rejects.toBe(refusal);
  });

  test("before the snapshot lands, whom the list is refused (422) is given the probes to pick", async () => {
    isGivenProbesToPick = true;
    refuseTheList(refusedList());

    expect(namesOf(await ProbeUtil.getAllProbes())).toEqual([
      "Office probe",
      "US East",
    ]);
    expect(askedOfTheProject()).toEqual([
      Asked.ListOfProbes,
      Asked.ProbesToPick,
    ]);
  });
});

describe("ProbeUtil.getProjectProbeDropdown - a form's probe picker", () => {
  test.each([
    Permission.ProjectMember,
    Permission.CreateNetworkSite,
    Permission.SettingsAdmin,
  ])(
    "a team holding only %s searches the list of probes, by name",
    (permission: Permission) => {
      holdInProject([permission]);

      expect(ProbeUtil.getProjectProbeDropdown()).toEqual({
        dropdownModal: {
          type: Probe,
          labelField: "name",
          valueField: "_id",
          sort: { name: SortOrder.Ascending },
        },
      });
      expect(getListMock).not.toHaveBeenCalled();
    },
  );

  test("a Network Member picks from the probes the server gives them", async () => {
    isGivenProbesToPick = true;
    holdInProject([Permission.NetworkMember]);

    const dropdown: ProjectProbeDropdown = ProbeUtil.getProjectProbeDropdown();

    // Read when the field is shown, not before.
    expect(dropdown.dropdownModal).toBeUndefined();
    expect(getListMock).not.toHaveBeenCalled();
    await expect(dropdown.fetchDropdownOptions!()).resolves.toEqual([
      { value: OFFICE_PROBE_ID, label: "Office probe", isUserContent: true },
    ]);
    expect(askedOfTheProject()).toEqual([Asked.ProbesToPick]);
  });

  test("the list is searched until the permissions are known", () => {
    expect(ProbeUtil.getProjectProbeDropdown().dropdownModal?.type).toBe(Probe);
  });
});
