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
import { MemoryRouter } from "react-router-dom";
import CloudCostGroup from "../../../Models/DatabaseModels/CloudCostGroup";
import CloudCostView from "../../../Models/DatabaseModels/CloudCostView";
import Route from "../../../Types/API/Route";
import { CloudCostViewGrouping } from "../../../Types/Cloud/CloudCostAllocation";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import AnalyticsModelAPI from "../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import CloudCostGroupPage, {
  EDIT_RULES,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Cloud/CostGroup";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";

/*
 * WHO CHANGES A COST GROUP'S RULES, on the group's own page (#20682). The
 * rules of a group that OneUptime made are its own while it makes the groups
 * of the view, and can be changed once a person writes the view's groups.
 */

const VIEW: string = "10000000-0000-4000-8000-0000000000f1";
const GROUP: string = "10000000-0000-4000-8000-0000000000c1";

// The page of a group, made for a tag's value or not, in a view of this grouping.
async function editRulesButton(
  grouping: CloudCostViewGrouping,
  madeFor?: string,
): Promise<HTMLElement> {
  const view: CloudCostView = new CloudCostView();
  view._id = VIEW;
  view.grouping = grouping;

  const group: CloudCostGroup = new CloudCostGroup();
  group._id = GROUP;
  group.name = "payments";
  group.rules = [];
  group.cloudCostView = view;

  if (madeFor) {
    group.automaticKey = madeFor;
  }

  getJestSpyOn(ModelAPI, "getItem").mockImplementation(
    async (ask: { modelType: unknown }): Promise<CloudCostGroup | null> => {
      return ask.modelType === CloudCostGroup ? group : null;
    },
  );

  render(
    <MemoryRouter>
      <CloudCostGroupPage
        pageRoute={RouteMap[PageMap.CLOUD_COST_GROUP_VIEW] as Route}
        currentProject={null}
        hasPaymentMethod={false}
      />
    </MemoryRouter>,
  );

  return screen.findByRole("button", { name: EDIT_RULES });
}

beforeEach(() => {
  goTo(
    RouteUtil.populateRouteParams(
      RouteMap[PageMap.CLOUD_COST_GROUP_VIEW] as Route,
      {
        modelId: new ObjectID(VIEW),
        subModelId: new ObjectID(GROUP),
      },
    )
      .toString()
      .replace(":projectId", PROJECT_ID),
  );
  getJestSpyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 0,
  });
  getJestSpyOn(AnalyticsModelAPI, "aggregate").mockResolvedValue({ data: [] });
  // The group's spend stays on its way.
  getJestSpyOn(API, "post").mockReturnValue(new Promise((): void => {}));
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the rules of a cost group", () => {
  test("are OneUptime's while it makes the groups of the view", async () => {
    expect(
      await editRulesButton(CloudCostViewGrouping.TagValue, "payments"),
    ).toBeDisabled();
  });

  test("can be changed once a person writes the groups of the view", async () => {
    expect(
      await editRulesButton(CloudCostViewGrouping.Rules, "payments"),
    ).toBeEnabled();
  });

  test("can be changed in a group that a person made, in any view", async () => {
    expect(
      await editRulesButton(CloudCostViewGrouping.OwnerTeam),
    ).toBeEnabled();
  });
});
