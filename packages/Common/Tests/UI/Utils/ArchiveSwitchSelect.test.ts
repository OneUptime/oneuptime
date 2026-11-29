import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A RECORD'S ARCHIVE SWITCH, ASKED FOR ONLY BY A READER WHO MAY READ IT
 * (#11561). The switch is read by the rule every select follows
 * (PermissionGate.canReadColumn), from the permission snapshot the API's
 * answers leave in storage - the real one here, as a page reads it.
 */

let isMasterAdminForTest: boolean = false;

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return isMasterAdminForTest;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

import ArchiveSwitchSelect from "../../../UI/Utils/ArchiveSwitchSelect";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import PermissionUtil from "../../../UI/Utils/Permission";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Host from "../../../Models/DatabaseModels/Host";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Service from "../../../Models/DatabaseModels/Service";
import Team from "../../../Models/DatabaseModels/Team";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import Dictionary from "../../../Types/Dictionary";
import HeldPermissionsUtil from "../../../Types/HeldPermissions";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import { keepProjectPermissionsInTab } from "../../Helpers/TabProjectPermissions";
import { getJestSpyOn } from "../../Spy";

const PROJECT_ID: ObjectID = new ObjectID(
  "7c000000-0000-4000-8000-000000011561",
);

// What every signed-in member holds, whatever their teams say.
const GLOBAL_PERMISSIONS: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];

const row: (
  permission: Permission,
  options?: { isBlock?: boolean },
) => UserPermission = (
  permission: Permission,
  options?: { isBlock?: boolean },
): UserPermission => {
  return {
    _type: "UserPermission",
    permission: permission,
    labelIds: [],
    isBlockPermission: Boolean(options?.isBlock),
  };
};

// What the API's permission headers leave in storage for this project, in its tab.
const store: (rows: Array<UserPermission>) => void = (
  rows: Array<UserPermission>,
): void => {
  PermissionUtil.setGlobalPermissions({
    _type: "UserGlobalAccessPermission",
    globalPermissions: GLOBAL_PERMISSIONS,
    projectIds: [PROJECT_ID],
  });
  keepProjectPermissionsInTab({
    _type: "UserTenantAccessPermission",
    projectId: PROJECT_ID,
    permissions: rows,
  });
};

/*
 * A service's archive switch read only by the project's owners and admins:
 * a column narrower than its table, as one is declared
 * (@ColumnAccessControl), wherever the rule reads who may read it.
 */
const narrowServiceArchiveSwitch: () => void = (): void => {
  const columnsOf: () => Dictionary<ColumnAccessControl> =
    Service.prototype.getColumnAccessControlForAllColumns;

  getJestSpyOn(
    Service.prototype,
    "getColumnAccessControlForAllColumns",
  ).mockImplementation(function (
    this: Service,
  ): Dictionary<ColumnAccessControl> {
    const columns: Dictionary<ColumnAccessControl> = columnsOf.call(this);

    return {
      ...columns,
      isArchived: {
        ...(columns["isArchived"] as ColumnAccessControl),
        read: [Permission.ProjectOwner, Permission.ProjectAdmin],
      },
    };
  } as never);
};

beforeEach(() => {
  isMasterAdminForTest = false;
  localStorage.clear();
  sessionStorage.clear();
  PermissionGate.clearPermissionPropsCache();
});

afterEach(() => {
  jest.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

describe("ArchiveSwitchSelect.isReadable", () => {
  test("a member who reads the project's services reads their archive switch: it is asked for", () => {
    store([row(Permission.ProjectMember)]);

    expect(ArchiveSwitchSelect.isReadable(Service)).toBe(true);
    expect(ArchiveSwitchSelect.getSelect(Service)).toEqual({
      isArchived: true,
    });
  });

  test("so does a reader holding only the service read permission, and one holding Read All Operational Resources", () => {
    store([row(Permission.ReadService)]);
    expect(ArchiveSwitchSelect.isReadable(Service)).toBe(true);

    store([row(Permission.ReadAllOperationalResources)]);
    expect(ArchiveSwitchSelect.isReadable(Service)).toBe(true);
  });

  test("a reader who may not read the switch is never asked for it, though they read the services", () => {
    narrowServiceArchiveSwitch();
    store([row(Permission.ProjectMember)]);

    // The services, read: their names are the member's.
    expect(PermissionGate.canReadColumn(new Service(), "name")).toBe(true);
    // The switch: not.
    expect(ArchiveSwitchSelect.isReadable(Service)).toBe(false);
    expect(ArchiveSwitchSelect.getSelect(Service)).toEqual({});
  });

  test("the narrower switch is still asked of those it names", () => {
    narrowServiceArchiveSwitch();
    store([row(Permission.ProjectAdmin)]);

    expect(ArchiveSwitchSelect.getSelect(Service)).toEqual({
      isArchived: true,
    });
  });

  test("a team's block on the permission that reads it takes it away", () => {
    store([
      row(Permission.ProjectMember),
      row(Permission.ProjectMember, { isBlock: true }),
    ]);

    expect(ArchiveSwitchSelect.isReadable(Service)).toBe(false);
  });

  test("until the permission snapshot lands, the switch is not asked for: the records are named, unmarked", () => {
    expect(PermissionGate.hasPermissionSnapshot()).toBe(false);
    expect(ArchiveSwitchSelect.isReadable(Service)).toBe(false);
    expect(ArchiveSwitchSelect.getSelect(Service)).toEqual({});
  });

  test("a master admin reads every switch", () => {
    isMasterAdminForTest = true;

    expect(ArchiveSwitchSelect.getSelect(Service)).toEqual({
      isArchived: true,
    });
    expect(ArchiveSwitchSelect.getSelect(Host)).toEqual({ isArchived: true });
  });

  test("a table without a switch is never asked for one, whoever reads it", () => {
    isMasterAdminForTest = true;

    expect(new Team().hasColumn("isArchived")).toBe(false);
    expect(ArchiveSwitchSelect.isReadable(Team)).toBe(false);
    expect(ArchiveSwitchSelect.getSelect(Team)).toEqual({});
  });

  test("no table, or one that cannot be built to be asked, is read without it", () => {
    isMasterAdminForTest = true;

    expect(ArchiveSwitchSelect.isReadable(undefined)).toBe(false);
    expect(ArchiveSwitchSelect.isReadable(null)).toBe(false);

    class Broken extends BaseModel {
      public constructor() {
        super();
        throw new Error("Not to be built.");
      }
    }

    expect(ArchiveSwitchSelect.isReadable(Broken)).toBe(false);
    expect(ArchiveSwitchSelect.getSelect(Broken)).toEqual({});
  });

  test("a snapshot handed in is read instead of the stored one", () => {
    store([]);

    expect(
      ArchiveSwitchSelect.isReadable(Monitor, {
        held: HeldPermissionsUtil.fromPermissions([
          Permission.ReadProjectMonitor,
        ]),
      }),
    ).toBe(true);
    expect(
      ArchiveSwitchSelect.isReadable(Monitor, {
        held: HeldPermissionsUtil.fromPermissions([Permission.BillingAdmin]),
      }),
    ).toBe(false);
  });

  test("it asks the one rule every select follows, with the table's own model", () => {
    const canReadColumn: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      PermissionGate,
      "canReadColumn",
    ).mockReturnValue(true);

    expect(ArchiveSwitchSelect.isReadable(Host)).toBe(true);
    expect(canReadColumn).toHaveBeenCalledTimes(1);

    const [model, column] = canReadColumn.mock.calls[0] as [unknown, string];

    expect(model).toBeInstanceOf(Host);
    expect(column).toBe("isArchived");
  });
});
