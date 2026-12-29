/*
 * The dashboard this fixture draws, inside OneUptime (AppFixture.js) and as a
 * public dashboard (PublicFixture.js): a Network Map widget, or with
 * ?board=small one at its smallest size beside one drawn as a list.
 */
import ObjectID from "Common/Types/ObjectID";
import DashboardNetworkMapComponentUtil from "Common/Utils/Dashboard/Components/DashboardNetworkMapComponent";

export const DASHBOARD_ID = "db000000-0000-4000-8000-0000000022a3";
export const DASHBOARD_NAME = "Operations wall";

const MAP_WIDGET_ID = "c0000000-0000-4000-8000-0000000022a3";
const LIST_WIDGET_ID = "c0000000-0000-4000-8000-0000000022a4";

const widget = (data) => {
  const component = DashboardNetworkMapComponentUtil.getDefaultComponent();
  component.componentId = new ObjectID(data.id);
  component.topInDashboardUnits = 0;
  component.leftInDashboardUnits = data.left;
  component.widthInDashboardUnits = data.width;
  component.heightInDashboardUnits = data.height;
  component.arguments = { ...component.arguments, ...data.arguments };
  return component;
};

export const boardConfig = (isSmall) => {
  return {
    _type: "DashboardViewConfig",
    heightInDashboardUnits: 12,
    components: isSmall
      ? [
          widget({
            id: MAP_WIDGET_ID,
            left: 0,
            width: 4,
            height: 4,
            arguments: { title: "Stores" },
          }),
          widget({
            id: LIST_WIDGET_ID,
            left: 4,
            width: 8,
            height: 4,
            arguments: { title: "Stores by name", viewMode: "list" },
          }),
        ]
      : [
          widget({
            id: MAP_WIDGET_ID,
            left: 0,
            width: 8,
            height: 6,
            arguments: { title: "Stores" },
          }),
        ],
  };
};
