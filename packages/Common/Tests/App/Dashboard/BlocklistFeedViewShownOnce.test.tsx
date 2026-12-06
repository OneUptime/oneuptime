import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import { rememberSecretForFeed } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/BlocklistFeeds/BlocklistFeedApi";
import { SECRET_SHOWN_ONCE_TITLE } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/BlocklistFeeds/BlocklistFeedsCopy";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import SecurityBlocklistFeedViewPage from "../../../../App/FeatureSet/Dashboard/src/Pages/SecurityEvents/BlocklistFeedView";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Project from "../../../Models/DatabaseModels/Project";
import SecurityBlocklistFeed from "../../../Models/DatabaseModels/SecurityBlocklistFeed";
import Route from "../../../Types/API/Route";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import {
  SecurityBlocklistFeedFamily,
  SecurityBlocklistFeedFirewall,
} from "../../../Types/SecurityBlocklist/SecurityBlocklistFeed";
import {
  SHOWN_ONCE_SECRET_VALUE_TEST_ID,
  SHOWN_ONCE_SNIPPETS_TEST_ID,
  SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID,
} from "../../../UI/Components/ShownOnceSecret/ShownOnceSecretModal";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";
import UserUtil from "../../../UI/Utils/User";

const PROJECT_ID: string = "1a000000-0000-4000-8000-000000000001";
const FEED_ID: string = "1a000000-0000-4000-8000-000000000002";
const USER_ID: string = "1a000000-0000-4000-8000-000000000003";
const FEED_SECRET: string = "blk_feed_secret_0123456789abcdef0123456789abcdef";

const currentProject: Project = new Project();
currentProject._id = PROJECT_ID;

const pageProps: PageComponentProps = {
  pageRoute: RouteMap[PageMap.SECURITY_BLOCKLIST_FEED_VIEW] as Route,
  hasPaymentMethod: true,
  currentProject: currentProject,
} as unknown as PageComponentProps;

describe("BlocklistFeedView shown-once secret dialog (#12123)", () => {
  beforeEach(() => {
    PermissionGate.clearPermissionPropsCache();
    TableFilterUrlState.resetClaimedKeys();
    window.localStorage.clear();
    window.history.replaceState(
      window.history.state,
      "",
      `/dashboard/${PROJECT_ID}/security-events/blocklist-feeds/${FEED_ID}`,
    );

    const ownerPermissions: Array<UserPermission> = [
      {
        permission: Permission.ProjectOwner,
        labelIds: [],
        isBlockPermission: false,
        scope: PermissionScope.All,
        _type: "UserPermission",
      },
    ];

    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.ProjectOwner]);
    jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue({
      projectId: new ObjectID(PROJECT_ID),
      permissions: ownerPermissions,
      _type: "UserTenantAccessPermission",
    });
    jest.spyOn(PermissionUtil, "getGlobalPermissions").mockReturnValue({
      projectIds: [new ObjectID(PROJECT_ID)],
      globalPermissions: [],
      _type: "UserGlobalAccessPermission",
    });
    jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(false);
    jest.spyOn(UserUtil, "getUserId").mockReturnValue(new ObjectID(USER_ID));
    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(new ObjectID(PROJECT_ID));
    jest.spyOn(ProjectUtil, "getCurrentProject").mockReturnValue(null);
    jest
      .spyOn(Navigation, "getLastParamAsObjectID")
      .mockReturnValue(new ObjectID(FEED_ID));
    jest
      .spyOn(Navigation, "getRoutePath")
      .mockReturnValue(
        `/dashboard/${PROJECT_ID}/security-events/blocklist-feeds/${FEED_ID}`,
      );
    jest.spyOn(Navigation, "navigate").mockImplementation((): void => {});

    const feed: SecurityBlocklistFeed = new SecurityBlocklistFeed();
    feed._id = FEED_ID;
    feed.name = "Palo Alto Edge";
    feed.firewall = SecurityBlocklistFeedFirewall.PaloAlto;
    feed.family = SecurityBlocklistFeedFamily.Both;
    feed.secretHint = FEED_SECRET.slice(-4);

    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(feed);
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 10,
    });
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("shows the feed secret once without API-key quick-copy snippets", async () => {
    rememberSecretForFeed(FEED_ID, FEED_SECRET);

    render(<SecurityBlocklistFeedViewPage {...pageProps} />);

    const dialog: HTMLElement = await waitFor(() => {
      return screen.getByRole("dialog", { name: SECRET_SHOWN_ONCE_TITLE });
    });

    expect(
      within(dialog).getByTestId(SHOWN_ONCE_SECRET_VALUE_TEST_ID),
    ).toHaveTextContent(FEED_SECRET);
    expect(
      within(dialog).queryByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID),
    ).toBeNull();
    expect(
      within(dialog).queryByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID),
    ).toBeNull();
    expect(dialog.textContent).not.toContain("ApiKey:");
    expect(dialog.textContent).not.toContain("ONEUPTIME_API_KEY");
  });
});
