import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A form that declares an incident or an incident episode says who takes
 * which role, and gives the roles once the record is there. By then an
 * on-call policy the record started may have paged somebody and given them
 * the role the form names for someone else. A role for one person takes no
 * second one (#20574): it is handed on to whom the form says.
 */

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      create: (...args: Array<unknown>) => {
        return createMock(...args);
      },
      updateById: (...args: Array<unknown>) => {
        return updateByIdMock(...args);
      },
    },
  };
});

import {
  giveIncidentEpisodeRoleOnDeclare,
  giveIncidentRoleOnDeclare,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/EventRoleAssignment";
import IncidentEpisodeRoleMember from "../../../Models/DatabaseModels/IncidentEpisodeRoleMember";
import IncidentMember from "../../../Models/DatabaseModels/IncidentMember";
import IncidentRole from "../../../Models/DatabaseModels/IncidentRole";
import ObjectID from "../../../Types/ObjectID";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const RECORD_ID: string = "20000000-0000-4000-8000-000000001042";
const ROLE_ID: string = "76000000-0000-4000-8000-000000000001";
const MAYA_ID: string = "80000000-0000-4000-8000-000000000001";
const SAM_ID: string = "80000000-0000-4000-8000-000000000002";
const ROW_ID: string = "91000000-0000-4000-8000-000000000001";

const REFUSAL: string =
  "Incident Commander takes one person, and is held by Sam Rivera on this incident.";

type RoleRow = IncidentMember | IncidentEpisodeRoleMember;

interface RoleSwitches {
  isPrimaryRole: boolean;
  canAssignMultipleUsers: boolean;
}

const FOR_ONE_PERSON: RoleSwitches = {
  isPrimaryRole: false,
  canAssignMultipleUsers: false,
};

const FOR_SEVERAL: RoleSwitches = {
  isPrimaryRole: false,
  canAssignMultipleUsers: true,
};

// Incident Commander is one person, whatever the role's switch says.
const PRIMARY: RoleSwitches = {
  isPrimaryRole: true,
  canAssignMultipleUsers: true,
};

describe.each([
  {
    record: "an incident",
    recordField: "incidentId",
    rowType: IncidentMember,
    giveRole: (): Promise<void> => {
      return giveIncidentRoleOnDeclare({
        incidentId: new ObjectID(RECORD_ID),
        userId: new ObjectID(MAYA_ID),
        roleId: new ObjectID(ROLE_ID),
      });
    },
  },
  {
    record: "an incident episode",
    recordField: "incidentEpisodeId",
    rowType: IncidentEpisodeRoleMember,
    giveRole: (): Promise<void> => {
      return giveIncidentEpisodeRoleOnDeclare({
        incidentEpisodeId: new ObjectID(RECORD_ID),
        userId: new ObjectID(MAYA_ID),
        roleId: new ObjectID(ROLE_ID),
      });
    },
  },
])(
  "a role given as $record is declared",
  (declared: {
    recordField: string;
    rowType: { new (): RoleRow };
    giveRole: () => Promise<void>;
  }) => {
    const isHeldBy: (userId: string, role: RoleSwitches) => void = (
      userId: string,
      role: RoleSwitches,
    ): void => {
      const row: RoleRow = new declared.rowType();
      row.id = new ObjectID(ROW_ID);
      row.userId = new ObjectID(userId);

      const heldRole: IncidentRole = new IncidentRole();
      heldRole.isPrimaryRole = role.isPrimaryRole;
      heldRole.canAssignMultipleUsers = role.canAssignMultipleUsers;

      createMock.mockImplementation(() => {
        return Promise.reject(new Error(REFUSAL));
      });
      getListMock.mockImplementation(() => {
        return Promise.resolve({ data: [row], count: 1, skip: 0, limit: 2 });
      });
      getItemMock.mockImplementation(() => {
        return Promise.resolve(heldRole);
      });
    };

    beforeEach(() => {
      jest
        .spyOn(ProjectUtil, "getCurrentProjectId")
        .mockReturnValue(new ObjectID(PROJECT_ID));
      createMock.mockImplementation(() => {
        return Promise.resolve(undefined);
      });
      updateByIdMock.mockImplementation(() => {
        return Promise.resolve(undefined);
      });
      getListMock.mockImplementation(() => {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 2 });
      });
      getItemMock.mockImplementation(() => {
        return Promise.resolve(null);
      });
    });

    afterEach(() => {
      getListMock.mockReset();
      getItemMock.mockReset();
      createMock.mockReset();
      updateByIdMock.mockReset();
      jest.restoreAllMocks();
    });

    test("is one row naming the record, the person and the role", async () => {
      await declared.giveRole();

      expect(createMock).toHaveBeenCalledTimes(1);
      const created: { model: RoleRow; modelType: unknown } = createMock.mock
        .calls[0]![0] as { model: RoleRow; modelType: unknown };
      expect(created.modelType).toBe(declared.rowType);
      expect(
        created.model.getColumnValue(declared.recordField)?.toString(),
      ).toBe(RECORD_ID);
      expect(created.model.userId?.toString()).toBe(MAYA_ID);
      expect(created.model.incidentRoleId?.toString()).toBe(ROLE_ID);
      expect(getListMock).not.toHaveBeenCalled();
      expect(updateByIdMock).not.toHaveBeenCalled();
    });

    test.each([
      { name: "a role for one person", role: FOR_ONE_PERSON },
      { name: "the primary role", role: PRIMARY },
    ])(
      "$name is handed on from whom a policy gave it",
      async ({ role }: { role: RoleSwitches }) => {
        isHeldBy(SAM_ID, role);

        await declared.giveRole();

        const read: { modelType: unknown; query: Record<string, unknown> } =
          getListMock.mock.calls[0]![0] as {
            modelType: unknown;
            query: Record<string, unknown>;
          };
        expect(read.modelType).toBe(declared.rowType);
        expect(read.query[declared.recordField]?.toString()).toBe(RECORD_ID);
        expect(read.query["incidentRoleId"]?.toString()).toBe(ROLE_ID);
        // The server tells who a role is for of the role itself only.
        expect(read).toMatchObject({ select: { _id: true, userId: true } });
        expect(read).not.toHaveProperty("select.incidentRole");
        expect(getItemMock).toHaveBeenCalledTimes(1);
        expect(getItemMock).toHaveBeenCalledWith({
          modelType: IncidentRole,
          id: new ObjectID(ROLE_ID),
          select: { isPrimaryRole: true, canAssignMultipleUsers: true },
        });
        expect(updateByIdMock).toHaveBeenCalledTimes(1);
        expect(updateByIdMock).toHaveBeenCalledWith({
          modelType: declared.rowType,
          id: new ObjectID(ROW_ID),
          data: { userId: new ObjectID(MAYA_ID) },
        });
      },
    );

    test("stays with whom the form says when a policy gave it to them", async () => {
      isHeldBy(MAYA_ID, PRIMARY);

      await declared.giveRole();

      expect(updateByIdMock).not.toHaveBeenCalled();
    });

    test("is taken from nobody when it is refused for another reason", async () => {
      isHeldBy(SAM_ID, FOR_SEVERAL);
      await expect(declared.giveRole()).rejects.toThrow(REFUSAL);

      getListMock.mockImplementation(() => {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 2 });
      });
      await expect(declared.giveRole()).rejects.toThrow(REFUSAL);

      expect(updateByIdMock).not.toHaveBeenCalled();
    });
  },
);
