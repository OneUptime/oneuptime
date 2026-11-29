import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import * as React from "react";

/*
 * A VIDEO CALL CONNECTION, READ BY EVERY READER (#11615).
 *
 * Everyone who starts a call for an incident or an alert may see a
 * connection by its name and provider; how it is set up - the account it
 * signed in as, its configuration - only the people who look after the
 * project's settings. The server refuses a whole read that selects one
 * column its reader may not read, so a Project Member's notification rules
 * had no connections to start a call with, and someone who may connect a
 * provider but not read its account was never told it was connected.
 *
 * Each reader's permission snapshot is the set the server builds for a
 * member of the project (UserPermissionUtil: their role, Project User and
 * the rows every project's set starts with), kept as the API's answers keep
 * it; the gate is the real one. Each select a read sends is then held to
 * the server's own checks (TablePermission, SelectPermission) as that
 * reader.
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

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
        i18n: { language: "en", resolvedLanguage: "en" },
      };
    },
  };
});

import VideoCallConnectNotice from "../../../../App/FeatureSet/Dashboard/src/Components/VideoCall/VideoCallConnectNotice";
import {
  readConnectedVideoCallConnection,
  readRuleVideoCallConnections,
  readsVideoCallConnectedAccount,
  readsVideoCallConnectionConfig,
} from "../../../../App/FeatureSet/Dashboard/src/Components/VideoCall/VideoCallConnectionReads";
import VideoCallConnection from "../../../Models/DatabaseModels/VideoCallConnection";
import DatabaseRequestType from "../../../Server/Types/BaseDatabase/DatabaseRequestType";
import Select from "../../../Server/Types/Database/Select";
import ColumnRefusalMessage from "../../../Server/Types/Database/Permissions/ColumnRefusalMessage";
import SelectPermission from "../../../Server/Types/Database/Permissions/SelectPermission";
import TablePermission from "../../../Server/Types/Database/Permissions/TablePermission";
import UserPermissionUtil from "../../../Server/Utils/UserPermission/UserPermission";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import VideoCallProvider from "../../../Types/VideoCall/VideoCallProvider";
import {
  CONNECT_CONNECTED_QUERY_PARAM,
  CONNECT_PROVIDER_QUERY_PARAM,
} from "../../../Types/Workspace/ConnectCallback";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import { keepProjectPermissionsInTab } from "../../Helpers/TabProjectPermissions";
import { getJestSpyOn } from "../../Spy";

const PROJECT_ID: ObjectID = new ObjectID(
  "7c000000-0000-4000-8000-000000011615",
);
const USER_ID: ObjectID = new ObjectID("7c000000-0000-4000-8000-0000000a1615");
const CONNECTION_ID: string = "7c000000-0000-4000-8000-0000000c1615";

// What a person signed in holds, whatever their teams say.
const GLOBAL_PERMISSIONS: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];

// Who may read how a connection is set up: the people who look after the settings.
const SETTINGS_READERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.SettingsViewer,
  Permission.ReadVideoCallConnection,
];

// The selects the two reads sent every reader before #11615.
const OLD_RULE_CONNECTIONS_SELECT: JSONObject = {
  _id: true,
  name: true,
  provider: true,
  config: true,
};
const OLD_CONNECT_NOTICE_SELECT: JSONObject = {
  name: true,
  provider: true,
  connectedAccount: true,
};

// A member's set in the project, as the server builds it (AccessTokenService).
const memberRows: (role: Permission) => Array<UserPermission> = (
  role: Permission,
): Array<UserPermission> => {
  const defaults: UserTenantAccessPermission =
    UserPermissionUtil.getDefaultUserTenantAccessPermission(PROJECT_ID);

  return UserPermissionUtil.withProjectUserPermission({
    ...defaults,
    permissions: [
      ...defaults.permissions,
      {
        _type: "UserPermission",
        permission: role,
        labelIds: [],
        isBlockPermission: false,
      },
    ],
  }).permissions;
};

// What the API's permission headers leave for this project, in its tab.
const keepMemberSnapshot: (role: Permission) => void = (
  role: Permission,
): void => {
  PermissionUtil.setGlobalPermissions({
    _type: "UserGlobalAccessPermission",
    globalPermissions: GLOBAL_PERMISSIONS,
    projectIds: [PROJECT_ID],
  });
  keepProjectPermissionsInTab({
    _type: "UserTenantAccessPermission",
    projectId: PROJECT_ID,
    permissions: memberRows(role),
  });
};

// The member's request, as the server reads it.
const propsOf: (role: Permission) => DatabaseCommonInteractionProps = (
  role: Permission,
): DatabaseCommonInteractionProps => {
  return {
    userId: USER_ID,
    tenantId: PROJECT_ID,
    userGlobalAccessPermission: {
      _type: "UserGlobalAccessPermission",
      globalPermissions: [...GLOBAL_PERMISSIONS],
      projectIds: [PROJECT_ID],
    },
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: memberRows(role),
      },
    },
  };
};

// The server's own answer to a read of connections with `select`, as `role`: nothing, or why not.
const serverRefusal: (role: Permission, select: JSONObject) => string | null = (
  role: Permission,
  select: JSONObject,
): string | null => {
  try {
    TablePermission.checkTableLevelPermissions(
      VideoCallConnection,
      propsOf(role),
      DatabaseRequestType.Read,
    );
    SelectPermission.checkSelectPermission(
      VideoCallConnection,
      select as Select<VideoCallConnection>,
      propsOf(role),
    );

    return null;
  } catch (error) {
    return (error as Error).message;
  }
};

// Every reader a connection's table lets in.
const TABLE_READERS: Array<Permission> =
  new VideoCallConnection().getReadPermissions() || [];

const refusalOf: (column: string) => string = (column: string): string => {
  return ColumnRefusalMessage.getSelectRefusal({
    column: column,
    permissions:
      new VideoCallConnection().getColumnAccessControlFor(column)?.read || [],
  });
};

let sentSelects: Array<JSONObject> = [];

const answerReads: () => void = (): void => {
  sentSelects = [];

  getJestSpyOn(ModelAPI, "getList").mockImplementation((async (data: {
    select: JSONObject;
  }): Promise<ListResult<VideoCallConnection>> => {
    sentSelects.push(data.select);

    const connection: VideoCallConnection = new VideoCallConnection();
    connection._id = CONNECTION_ID;
    connection.name = "Standing bridge";
    connection.provider = VideoCallProvider.CustomLink;

    if (data.select["config"]) {
      connection.config = { joinUrl: "https://example.zoom.us/j/81234567890" };
    }

    return { data: [connection], count: 1, skip: 0, limit: 1 };
  }) as never);

  getJestSpyOn(ModelAPI, "getItem").mockImplementation((async (data: {
    select: JSONObject;
  }): Promise<VideoCallConnection> => {
    sentSelects.push(data.select);

    const connection: VideoCallConnection = new VideoCallConnection();
    connection._id = CONNECTION_ID;
    connection.name = "Zoom for incidents";
    connection.provider = VideoCallProvider.Zoom;

    if (data.select["connectedAccount"]) {
      connection.connectedAccount = "incidents@example.com";
    }

    return connection;
  }) as never);
};

beforeEach(() => {
  isMasterAdminForTest = false;
  localStorage.clear();
  sessionStorage.clear();
  answerReads();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the reads ask each reader only for what they may read", () => {
  test("the old selects were refused whole to every reader who may see a connection only by name, in the server's words", () => {
    for (const reader of TABLE_READERS) {
      const mayReadSetup: boolean = SETTINGS_READERS.includes(reader);

      expect({
        reader,
        rules: serverRefusal(reader, OLD_RULE_CONNECTIONS_SELECT),
        notice: serverRefusal(reader, OLD_CONNECT_NOTICE_SELECT),
      }).toEqual({
        reader,
        rules: mayReadSetup ? null : refusalOf("config"),
        notice: mayReadSetup ? null : refusalOf("connectedAccount"),
      });
    }
  });

  test("a rule's connections are read of every reader of the table, by name: how each is set up only of who may read it", async () => {
    for (const reader of TABLE_READERS) {
      keepMemberSnapshot(reader);
      sentSelects = [];

      const connections: Array<VideoCallConnection> =
        await readRuleVideoCallConnections(PROJECT_ID);
      const mayReadSetup: boolean = SETTINGS_READERS.includes(reader);

      expect({ reader, select: sentSelects[0] }).toEqual({
        reader,
        select: {
          _id: true,
          name: true,
          provider: true,
          ...(mayReadSetup ? { config: true } : {}),
        },
      });
      // What the server answers that reader: the read, never a refusal.
      expect({
        reader,
        refused: serverRefusal(reader, sentSelects[0]!),
      }).toEqual({ reader, refused: null });
      expect(
        connections.map((item: VideoCallConnection) => {
          return item.name;
        }),
      ).toEqual(["Standing bridge"]);
      expect(readsVideoCallConnectionConfig()).toBe(mayReadSetup);
    }
  });

  test("the connection a sign-in made is read of every reader of the table: its account only of who may read it", async () => {
    for (const reader of TABLE_READERS) {
      keepMemberSnapshot(reader);
      sentSelects = [];

      const connection: VideoCallConnection | null =
        await readConnectedVideoCallConnection(new ObjectID(CONNECTION_ID));
      const mayReadSetup: boolean = SETTINGS_READERS.includes(reader);

      expect({ reader, select: sentSelects[0] }).toEqual({
        reader,
        select: {
          name: true,
          provider: true,
          ...(mayReadSetup ? { connectedAccount: true } : {}),
        },
      });
      expect({
        reader,
        refused: serverRefusal(reader, sentSelects[0]!),
      }).toEqual({ reader, refused: null });
      expect(connection?.name).toBe("Zoom for incidents");
      expect(readsVideoCallConnectedAccount()).toBe(mayReadSetup);
    }
  });

  test("before the permission snapshot lands, neither is asked for: the connections are named all the same", async () => {
    expect(readsVideoCallConnectionConfig()).toBe(false);
    expect(readsVideoCallConnectedAccount()).toBe(false);

    await readRuleVideoCallConnections(PROJECT_ID);
    await readConnectedVideoCallConnection(new ObjectID(CONNECTION_ID));

    expect(sentSelects).toEqual([
      { _id: true, name: true, provider: true },
      { name: true, provider: true },
    ]);
  });

  test("a master admin is asked for both", async () => {
    isMasterAdminForTest = true;

    await readRuleVideoCallConnections(PROJECT_ID);
    await readConnectedVideoCallConnection(new ObjectID(CONNECTION_ID));

    expect(sentSelects).toEqual([
      { _id: true, name: true, provider: true, config: true },
      { name: true, provider: true, connectedAccount: true },
    ]);
  });

  test("a block on reading connections takes how they are set up away too: the rule's connections are read by name", async () => {
    PermissionUtil.setGlobalPermissions({
      _type: "UserGlobalAccessPermission",
      globalPermissions: GLOBAL_PERMISSIONS,
      projectIds: [PROJECT_ID],
    });
    keepProjectPermissionsInTab({
      _type: "UserTenantAccessPermission",
      projectId: PROJECT_ID,
      permissions: [
        ...memberRows(Permission.ProjectMember),
        ...memberRows(Permission.SettingsViewer),
        {
          _type: "UserPermission",
          permission: Permission.SettingsViewer,
          labelIds: [],
          isBlockPermission: true,
        },
      ],
    });

    await readRuleVideoCallConnections(PROJECT_ID);

    expect(sentSelects).toEqual([{ _id: true, name: true, provider: true }]);
  });
});

describe("the Video Calls page's notice, back from connecting Zoom", () => {
  const renderNotice: () => void = (): void => {
    getJestSpyOn(Navigation, "getQueryStringByName").mockImplementation(((
      name: string,
    ): string | null => {
      if (name === CONNECT_CONNECTED_QUERY_PARAM) {
        return CONNECTION_ID;
      }

      if (name === CONNECT_PROVIDER_QUERY_PARAM) {
        return "zoom";
      }

      return null;
    }) as never);
    getJestSpyOn(Navigation, "setQueryString").mockImplementation(
      (() => {}) as never,
    );

    render(
      <VideoCallConnectNotice
        onStartTest={() => {}}
        onConnect={() => {}}
        canConnect={true}
      />,
    );
  };

  test("someone who may connect a provider but not read its account is told it is connected, without the account", async () => {
    keepMemberSnapshot(Permission.ProjectMember);

    renderNotice();

    expect(await screen.findByText("Zoom is connected")).toBeVisible();
    expect(
      screen.getByText(
        /Start a test meeting, then pick Zoom for incidents in a Slack or Microsoft Teams notification rule\./,
      ),
    ).toBeVisible();
    expect(screen.queryByText(/Every meeting is created as/)).toBeNull();
    expect(sentSelects).toEqual([{ name: true, provider: true }]);
  });

  test("someone who looks after the settings is told the account every meeting is created as", async () => {
    keepMemberSnapshot(Permission.SettingsViewer);

    renderNotice();

    expect(await screen.findByText("Zoom is connected")).toBeVisible();
    expect(
      screen.getByText(/Every meeting is created as incidents@example\.com\./),
    ).toBeVisible();
    expect(sentSelects).toEqual([
      { name: true, provider: true, connectedAccount: true },
    ]);
  });
});
