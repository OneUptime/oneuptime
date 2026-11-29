import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Incident from "../../../Models/DatabaseModels/Incident";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "../../../Types/HeldPermissions";
import Permission, {
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import { JSONObject } from "../../../Types/JSON";
import FieldType from "../../../UI/Components/Types/FieldType";
import {
  ACCESS_REQUEST_COPIED_TITLE,
  COPY_ACCESS_REQUEST_TITLE,
  EMPTY_TABLE_COPY_ACCESS_REQUEST_TEST_ID,
  buildNoAccessState,
} from "../../../UI/Components/ModelTable/ModelTableEmptyState";
import { TableEmptyStateProps } from "../../../UI/Components/Table/TableEmptyState";
import BaseModelTable, {
  BaseTableCallbacks,
  ComponentProps as BaseModelTableProps,
} from "../../../UI/Components/ModelTable/BaseModelTable";
import Clipboard from "../../../UI/Utils/Clipboard";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import PermissionUtil from "../../../UI/Utils/Permission";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";
import User from "../../../UI/Utils/User";
import { getJestSpyOn } from "../../Spy";

describe("Permission denial guidance, blocking team names, and access requests", () => {
  beforeEach(() => {
    PermissionGate.clearPermissionPropsCache();
    window.history.replaceState(
      window.history.state,
      "",
      "/dashboard/proj-1/monitors",
    );
    TableFilterUrlState.resetClaimedKeys();
    window.localStorage.clear();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("names a single blocking team in PermissionGate refusals", () => {
    getJestSpyOn(User, "isMasterAdmin").mockReturnValue(false);

    const held: HeldPermissions = HeldPermissionsUtil.fromRows({
      rows: [
        {
          permission: Permission.IncidentAdmin,
          labelIds: [],
          isBlockPermission: false,
          _type: "UserPermission",
        },
        {
          permission: Permission.DeleteProjectIncident,
          labelIds: [],
          isBlockPermission: true,
          teamName: "Security Ops",
          _type: "UserPermission",
        },
      ],
    });

    const result: PermissionGateResult = PermissionGate.check(
      new Incident(),
      ModelAction.Delete,
      {
        held: held,
      },
    );

    expect(result.isAllowed).toBe(false);
    expect(result.disabledReason).toBe(
      "You do not have permission to delete this Incident. Team Security Ops blocks Delete Incident.",
    );
  });

  test("names multiple blocking teams when more than one team blocks the action", () => {
    getJestSpyOn(User, "isMasterAdmin").mockReturnValue(false);

    const held: HeldPermissions = HeldPermissionsUtil.fromRows({
      rows: [
        {
          permission: Permission.IncidentAdmin,
          labelIds: [],
          isBlockPermission: false,
          _type: "UserPermission",
        },
        {
          permission: Permission.DeleteProjectIncident,
          labelIds: [],
          isBlockPermission: true,
          teamName: "Security Ops",
          _type: "UserPermission",
        },
        {
          permission: Permission.DeleteProjectIncident,
          labelIds: [],
          isBlockPermission: true,
          teamName: "Compliance",
          _type: "UserPermission",
        },
      ],
    });

    const result: PermissionGateResult = PermissionGate.check(
      new Incident(),
      ModelAction.Delete,
      {
        held: held,
      },
    );

    expect(result.isAllowed).toBe(false);
    expect(result.disabledReason).toBe(
      "You do not have permission to delete this Incident. Teams Security Ops, Compliance block Delete Incident.",
    );
  });

  test("suggests the least-privileged built-in role alongside the granular permission", () => {
    const incident: Incident = new Incident();
    const createPermissions: Array<Permission> =
      incident.getCreatePermissions();

    expect(PermissionGate.getNearestBuiltInRole(createPermissions)).toEqual({
      permission: Permission.IncidentMember,
      title: "Incident Member",
    });

    expect(PermissionGate.getSuggestedRoleSentence(createPermissions)).toBe(
      "Ask a Project Admin for the Incident Member role (needs Create Incident).",
    );

    // Owner-only lists ask a Project Owner instead of a Project Admin.
    expect(
      PermissionGate.getSuggestedRoleSentence([Permission.ProjectOwner]),
    ).toBe("Ask a Project Owner for the Project Owner role.");
  });

  test("builds copy-ready access request messages for missing access and team blocks", () => {
    const incident: Incident = new Incident();

    const requestText: string = PermissionGate.buildAccessRequestText({
      pageTitle: "Incidents",
      pageUrl: "/dashboard/proj-1/incidents",
      permissions: incident.getCreatePermissions(),
      held: HeldPermissionsUtil.fromPermissions([Permission.Viewer]),
    });

    expect(requestText).toBe(
      "Hi, I need access to Incidents (/dashboard/proj-1/incidents). Could you grant me the Incident Member role (needs Create Incident)?",
    );

    const blockedRequestText: string = PermissionGate.buildAccessRequestText({
      pageTitle: "Incidents",
      pageUrl: "/dashboard/proj-1/incidents",
      permissions: incident.getReadPermissions(),
      held: HeldPermissionsUtil.fromRows({
        rows: [
          {
            permission: Permission.ReadProjectIncident,
            labelIds: [],
            isBlockPermission: true,
            teamName: "Contractors",
            _type: "UserPermission",
          },
        ],
      }),
    });

    expect(blockedRequestText).toBe(
      "Hi, my access to Incidents (/dashboard/proj-1/incidents) is blocked: Team Contractors blocks Read Incident.",
    );
  });

  test("buildNoAccessState renders suggested role note and copy access request action when supplied", () => {
    const onCopy: ReturnType<typeof jest.fn> = jest.fn();

    const idleProps: TableEmptyStateProps = buildNoAccessState({
      neededPermissions: "You need this permission: Read Monitor.",
      suggestedRoleSentence:
        "Ask a Project Admin for the Monitor Viewer role (needs Read Monitor).",
      onCopyAccessRequest: onCopy,
      accessRequestCopyStatus: "idle",
      translate: (value: string): string => {
        return value;
      },
    });

    expect(idleProps.note).toBe(
      "Ask a Project Admin for the Monitor Viewer role (needs Read Monitor).",
    );
    expect(idleProps.actions).toHaveLength(1);
    expect(idleProps.actions?.[0]?.title).toBe(COPY_ACCESS_REQUEST_TITLE);
    expect(idleProps.actions?.[0]?.dataTestId).toBe(
      EMPTY_TABLE_COPY_ACCESS_REQUEST_TEST_ID,
    );

    const copiedProps: TableEmptyStateProps = buildNoAccessState({
      neededPermissions: "You need this permission: Read Monitor.",
      onCopyAccessRequest: onCopy,
      accessRequestCopyStatus: "copied",
      translate: (value: string): string => {
        return value;
      },
    });

    expect(copiedProps.actions?.[0]?.title).toBe(ACCESS_REQUEST_COPIED_TITLE);
  });

  test("BaseModelTable no-access state suggests the nearest role, names blocking teams, and copies the access request", async () => {
    getJestSpyOn(User, "isMasterAdmin").mockReturnValue(false);
    getJestSpyOn(User, "getUserId").mockReturnValue(null);
    getJestSpyOn(PermissionUtil, "getAllPermissions").mockReturnValue([
      Permission.ReadProjectIncident,
    ]);
    getJestSpyOn(PermissionUtil, "getProjectPermissions").mockReturnValue({
      permissions: [
        {
          permission: Permission.ReadProjectIncident,
          labelIds: [],
          isBlockPermission: false,
          _type: "UserPermission",
        },
      ],
    } as unknown as UserTenantAccessPermission);
    getJestSpyOn(PermissionUtil, "getGlobalPermissions").mockReturnValue(null);

    const copySpy: jest.SpiedFunction<typeof Clipboard.copyToClipboard> =
      getJestSpyOn(Clipboard, "copyToClipboard").mockResolvedValue(true);

    const callbacks: BaseTableCallbacks<Monitor> = {
      deleteItem: async (): Promise<void> => {
        return undefined;
      },
      getModelFromJSON: (item: JSONObject): Monitor => {
        return item as unknown as Monitor;
      },
      getJSONFromModel: (item: Monitor): JSONObject => {
        return item as unknown as JSONObject;
      },
      addSlugToSelect: (select: unknown): unknown => {
        return select;
      },
      getList: async (data: {
        skip: number;
        limit: number;
      }): Promise<ListResult<Monitor>> => {
        return {
          data: [],
          count: 0,
          skip: data.skip,
          limit: data.limit,
        };
      },
      toJSONArray: (): Array<JSONObject> => {
        return [];
      },
      updateById: async (): Promise<void> => {
        return undefined;
      },
      showCreateEditModal: (): React.ReactElement => {
        return <div />;
      },
    } as unknown as BaseTableCallbacks<Monitor>;

    const tableProps: BaseModelTableProps<Monitor> = {
      modelType: Monitor,
      id: "monitors-guidance-table",
      name: "Monitors",
      singularName: "Monitor",
      pluralName: "Monitors",
      userPreferencesKey: "monitors-guidance-table",
      urlStateKey: "monitors-guidance-table",
      columns: [{ field: { name: true }, title: "Name", type: FieldType.Text }],
      filters: [],
      searchableFields: ["name"],
      cardProps: {
        title: "Monitors",
        description: "Monitors check your websites and APIs.",
      },
      isCreateable: true,
      isEditable: false,
      isDeleteable: false,
      isViewable: false,
      callbacks: callbacks,
    } as unknown as BaseModelTableProps<Monitor>;

    render(<BaseModelTable<Monitor> {...tableProps} />);

    await waitFor(() => {
      expect(
        screen.getByTestId("monitors-guidance-table-no-access"),
      ).toBeInTheDocument();
    });

    const block: HTMLElement = screen.getByTestId(
      "monitors-guidance-table-no-access",
    );

    expect(block).toHaveTextContent(
      "Ask a Project Admin for the Monitor Viewer role (needs Read Monitor).",
    );

    const copyButton: HTMLElement = screen.getByTestId(
      EMPTY_TABLE_COPY_ACCESS_REQUEST_TEST_ID,
    );

    fireEvent.click(copyButton);

    await waitFor(() => {
      expect(copySpy).toHaveBeenCalledWith(
        "Hi, I need access to Monitors (/dashboard/proj-1/monitors). Could you grant me the Monitor Viewer role (needs Read Monitor)?",
      );
      expect(copyButton).toHaveTextContent(ACCESS_REQUEST_COPIED_TITLE);
    });
  });
});
