/*
 * The dashboard this fixture draws, inside OneUptime (AppFixture.js) and as a
 * public dashboard (PublicFixture.js): a Network Map widget. With
 * ?board=small a narrow one beside one drawn as a list, and with
 * ?board=smallest one as small as it can be made beside the same.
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

const { minWidthInDashboardUnits, minHeightInDashboardUnits } =
  DashboardNetworkMapComponentUtil.getDefaultComponent();

const SMALL_SIZES = {
  small: { width: 4, height: 4 },
  smallest: {
    width: minWidthInDashboardUnits,
    height: minHeightInDashboardUnits,
  },
};

// board: what ?board= says.
export const boardConfig = (board) => {
  const smallSize = SMALL_SIZES[board];

  return {
    _type: "DashboardViewConfig",
    heightInDashboardUnits: 12,
    components: smallSize
      ? [
          widget({
            id: MAP_WIDGET_ID,
            left: 0,
            ...smallSize,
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
