import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID("65f00000000000000000cccc");
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardChartComponent",
  () => {
    const reactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;

    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return reactModule.createElement("div", {
          "data-testid": "chart-widget-stub",
        });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardValueComponent",
  () => {
    const reactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;

    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return reactModule.createElement("div", {
          "data-testid": "value-widget-stub",
        });
      },
    };
  },
);

import DashboardToolbar, {
  DASHBOARD_EDIT_BUTTON_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/DashboardToolbar";
import DashboardBaseComponentElement, {
  preloadDashboardWidgets,
  WIDGET_DRAG_BAR_TEST_ID,
  WIDGET_EDIT_BUTTON_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import { getWidgetTypeBadgeText } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/WidgetCatalog";
import NeedsAttention, {
  AttentionGroupKey,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/NeedsAttention";
import { HomeOverviewData } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import NavBar, {
  HOME_NAV_BAR_ITEM_ID,
} from "../../../UI/Components/Navbar/NavBar";
import NavBarItem from "../../../UI/Components/Navbar/NavBarItem";
import Alert from "../../../Models/DatabaseModels/Alert";
import Incident from "../../../Models/DatabaseModels/Incident";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import Route from "../../../Types/API/Route";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardMode from "../../../Types/Dashboard/DashboardMode";
import DefaultDashboardSize from "../../../Types/Dashboard/DashboardSize";
import DashboardViewConfig, {
  AutoRefreshInterval,
} from "../../../Types/Dashboard/DashboardViewConfig";
import IconProp from "../../../Types/Icon/IconProp";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";
import DashboardTextComponentUtil from "../../../Utils/Dashboard/Components/DashboardTextComponent";

const RANGE: RangeStartAndEndDateTime = { range: TimeRange.PAST_ONE_HOUR };
const noop: () => void = (): void => {};

function makeWidget(options: {
  id?: string;
  type: DashboardComponentType;
  args?: Record<string, unknown>;
  height?: number;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentId: new ObjectID(
      options.id || "11111111-1111-4111-8111-111111111111",
    ),
    componentType: options.type,
    topInDashboardUnits: 0,
    leftInDashboardUnits: 0,
    widthInDashboardUnits: 6,
    heightInDashboardUnits: options.height || 3,
    minWidthInDashboardUnits: 3,
    minHeightInDashboardUnits: 1,
    arguments: options.args || {},
  };
}

function makeViewConfig(
  components: Array<DashboardBaseComponent>,
): DashboardViewConfig {
  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    heightInDashboardUnits: DefaultDashboardSize.heightInDashboardUnits,
  };
}

afterEach(() => {
  cleanup();
});

describe("DashboardToolbar direct Edit button and contrast", () => {
  test("offers a direct Edit button in view mode for editors on populated dashboards and uses accessible description contrast", () => {
    const onEditClick: ReturnType<typeof jest.fn> = jest.fn();

    render(
      <DashboardToolbar
        dashboardMode={DashboardMode.View}
        dashboardName="Production overview"
        dashboardDescription="Requests, latency and errors across the fleet"
        dashboardViewConfig={makeViewConfig([
          DashboardTextComponentUtil.getDefaultComponent(),
        ])}
        isSaving={false}
        canEditDashboard={true}
        startAndEndDate={RANGE}
        onStartAndEndDateChange={noop}
        autoRefreshInterval={AutoRefreshInterval.OFF}
        onAutoRefreshIntervalChange={noop}
        onEditClick={onEditClick}
        onSaveClick={noop}
        onCancelEditClick={noop}
        onFullScreenClick={noop}
        onAddComponentClick={noop}
      />,
    );

    const editButton: HTMLElement = screen.getByTestId(
      DASHBOARD_EDIT_BUTTON_TEST_ID,
    );
    expect(editButton).toBeInTheDocument();
    fireEvent.click(editButton);
    expect(onEditClick).toHaveBeenCalledTimes(1);

    const descriptionParagraph: HTMLElement = screen
      .getByText("Requests, latency and errors across the fleet")
      .closest("p") as HTMLElement;
    expect(descriptionParagraph).toHaveClass("text-gray-500");
    expect(descriptionParagraph).not.toHaveClass("text-gray-400");
  });

  test("omits the direct Edit button for read-only viewers and empty boards", () => {
    const { rerender } = render(
      <DashboardToolbar
        dashboardMode={DashboardMode.View}
        dashboardName="Production overview"
        dashboardViewConfig={makeViewConfig([
          DashboardTextComponentUtil.getDefaultComponent(),
        ])}
        isSaving={false}
        canEditDashboard={false}
        startAndEndDate={RANGE}
        onStartAndEndDateChange={noop}
        autoRefreshInterval={AutoRefreshInterval.OFF}
        onAutoRefreshIntervalChange={noop}
        onEditClick={noop}
        onSaveClick={noop}
        onCancelEditClick={noop}
        onFullScreenClick={noop}
        onAddComponentClick={noop}
      />,
    );

    expect(
      screen.queryByTestId(DASHBOARD_EDIT_BUTTON_TEST_ID),
    ).not.toBeInTheDocument();

    rerender(
      <DashboardToolbar
        dashboardMode={DashboardMode.View}
        dashboardName="Empty board"
        dashboardViewConfig={makeViewConfig([])}
        isSaving={false}
        canEditDashboard={true}
        startAndEndDate={RANGE}
        onStartAndEndDateChange={noop}
        autoRefreshInterval={AutoRefreshInterval.OFF}
        onAutoRefreshIntervalChange={noop}
        onEditClick={noop}
        onSaveClick={noop}
        onCancelEditClick={noop}
        onFullScreenClick={noop}
        onAddComponentClick={noop}
      />,
    );

    expect(
      screen.queryByTestId(DASHBOARD_EDIT_BUTTON_TEST_ID),
    ).not.toBeInTheDocument();
  });
});

describe("DashboardBaseComponent section headers and tactile edit mode", () => {
  beforeAll(async () => {
    await preloadDashboardWidgets([
      DashboardComponentType.Text,
      DashboardComponentType.Value,
      DashboardComponentType.Chart,
    ]);
  });

  function renderCard(options: {
    widget: DashboardBaseComponent;
    isEditMode: boolean;
    heightInPx?: number;
  }): HTMLElement {
    const { container } = render(
      <DashboardBaseComponentElement
        componentId={options.widget.componentId}
        isEditMode={options.isEditMode}
        isSelected={false}
        key="card"
        onComponentUpdate={noop}
        totalCurrentDashboardWidthInPx={1200}
        dashboardCanvasTopInPx={0}
        dashboardCanvasLeftInPx={0}
        dashboardCanvasWidthInPx={1200}
        dashboardCanvasHeightInPx={800}
        dashboardComponentWidthInPx={400}
        dashboardComponentHeightInPx={options.heightInPx ?? 230}
        dashboardViewConfig={makeViewConfig([options.widget])}
        dashboardStartAndEndDate={RANGE}
        metricTypes={[]}
        onClick={noop}
        dndActiveMode={null}
        isAnyGestureActive={false}
        onMovePointerDown={noop}
        onResizePointerDown={noop}
        getWidgetTypeText={getWidgetTypeBadgeText}
      />,
    );

    return container.firstElementChild as HTMLElement;
  }

  test("renders plain text widgets as borderless left-aligned section headers in view mode", () => {
    const textWidget: DashboardBaseComponent = makeWidget({
      type: DashboardComponentType.Text,
      args: { text: "Error Analysis", isBold: true, isMarkdown: false },
      height: 1,
    });

    const card: HTMLElement = renderCard({
      widget: textWidget,
      isEditMode: false,
      heightInPx: 70,
    });

    expect(card).not.toHaveClass("rounded-xl", "border");
    expect(card.style.boxShadow).toBe("none");
    // The line the words stand on: they are in a span that cuts them short.
    expect(screen.getByText("Error Analysis").parentElement).toHaveClass(
      "justify-start",
      "border-b",
      "border-gray-200",
    );
  });

  test("keeps card framing for markdown text widgets in view mode", () => {
    const mdWidget: DashboardBaseComponent = makeWidget({
      type: DashboardComponentType.Text,
      args: { text: "# Runbook", isMarkdown: true },
      height: 3,
    });

    const card: HTMLElement = renderCard({
      widget: mdWidget,
      isEditMode: false,
      heightInPx: 230,
    });

    expect(card).toHaveClass("rounded-xl", "bg-white", "border");
  });

  test("shows an always-visible edit bar with title on 1-row Value tiles and widget type on taller charts", () => {
    const kpiWidget: DashboardBaseComponent = makeWidget({
      id: "22222222-2222-4222-8222-222222222222",
      type: DashboardComponentType.Value,
      args: { title: "Request Rate" },
      height: 1,
    });

    const kpiCard: HTMLElement = renderCard({
      widget: kpiWidget,
      isEditMode: true,
      heightInPx: 70,
    });

    expect(kpiCard).toHaveClass("border-dashed", "border-indigo-200");
    expect(screen.getByTestId(WIDGET_DRAG_BAR_TEST_ID)).toHaveTextContent(
      "Request Rate",
    );
    expect(screen.getByTestId(WIDGET_EDIT_BUTTON_TEST_ID)).toHaveClass(
      "opacity-75",
    );

    cleanup();

    const chartWidget: DashboardBaseComponent = makeWidget({
      id: "33333333-3333-4333-8333-333333333333",
      type: DashboardComponentType.Chart,
      args: { chartTitle: "Request Rate Over Time" },
      height: 3,
    });

    renderCard({
      widget: chartWidget,
      isEditMode: true,
      heightInPx: 230,
    });

    expect(screen.getByTestId(WIDGET_DRAG_BAR_TEST_ID)).toHaveTextContent(
      "Chart",
    );
  });
});

describe("NeedsAttention inline triage filters", () => {
  const NOW: Date = new Date("2026-10-13T12:00:00.000Z");

  function busyData(): HomeOverviewData {
    const inc: Incident = Object.assign(new Incident(), {
      _id: "65f0000000000000000b0001",
      title: "Checkout 503s",
      incidentNumber: 1,
      incidentNumberWithPrefix: "INC-1",
    });
    const alt: Alert = Object.assign(new Alert(), {
      _id: "65f0000000000000000b0002",
      title: "High CPU on db-1",
      alertNumber: 2,
      alertNumberWithPrefix: "ALT-2",
    });

    return {
      activeIncidents: { items: [inc], count: 1 },
      activeAlerts: { items: [alt], count: 1 },
      notOperationalMonitors: { items: [] as Array<Monitor>, count: 0 },
      ongoingMaintenance: {
        items: [] as Array<ScheduledMaintenance>,
        count: 0,
      },
      slosNeedingAttention: {
        items: [] as Array<ServiceLevelObjective>,
        count: 0,
      },
      totalMonitors: 5,
      totalSlos: 2,
    };
  }

  test("filters attention groups by category and resets cleanly to All", () => {
    render(
      <MemoryRouter>
        <NeedsAttention data={busyData()} isLoading={false} now={NOW} />
      </MemoryRouter>,
    );

    expect(screen.getByTestId("home-attention-filters")).toBeInTheDocument();
    expect(screen.getByTestId("home-attention-filter-all")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(
      screen.getByTestId(`home-attention-group-${AttentionGroupKey.Incidents}`),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId(`home-attention-group-${AttentionGroupKey.Alerts}`),
    ).toBeInTheDocument();

    fireEvent.click(
      screen.getByTestId(`home-attention-filter-${AttentionGroupKey.Alerts}`),
    );

    expect(
      screen.getByTestId(`home-attention-filter-${AttentionGroupKey.Alerts}`),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      screen.queryByTestId(
        `home-attention-group-${AttentionGroupKey.Incidents}`,
      ),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId(`home-attention-group-${AttentionGroupKey.Alerts}`),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("home-attention-filter-all"));
    expect(
      screen.getByTestId(`home-attention-group-${AttentionGroupKey.Incidents}`),
    ).toBeInTheDocument();
  });

  test("hides the filter bar when only one category is open", () => {
    const singleGroup: HomeOverviewData = {
      ...busyData(),
      activeAlerts: { items: [], count: 0 },
    };

    render(
      <MemoryRouter>
        <NeedsAttention data={singleGroup} isLoading={false} now={NOW} />
      </MemoryRouter>,
    );

    expect(
      screen.queryByTestId("home-attention-filters"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId(`home-attention-group-${AttentionGroupKey.Incidents}`),
    ).toBeInTheDocument();
  });
});

describe("NavBar product switcher and active NavBarItem styling", () => {
  test("uses a vertical divider instead of a slash and styles the Products button cleanly", () => {
    render(
      <MemoryRouter>
        <NavBar
          items={[
            {
              id: HOME_NAV_BAR_ITEM_ID,
              title: "Home",
              icon: IconProp.Home,
              route: new Route("/dashboard/home"),
              exact: true,
            },
          ]}
          moreMenuItems={[
            {
              title: "Monitors",
              description: "Monitor endpoints",
              route: new Route("/dashboard/monitors"),
              icon: IconProp.AltGlobe,
            },
          ]}
        />
      </MemoryRouter>,
    );

    const navChildren: HTMLElement = screen.getByTestId("nav-children");
    expect(navChildren.textContent).not.toContain("/");

    const productsButton: HTMLElement = screen.getByRole("button", {
      name: /Products/i,
    });
    expect(productsButton).toHaveClass(
      "border",
      "border-gray-200",
      "bg-gray-50",
    );
  });

  test("highlights an active NavBarItem with the indigo accent", () => {
    render(
      <MemoryRouter>
        <NavBarItem
          title="Home"
          icon={IconProp.Home}
          route={new Route("/dashboard/home")}
          isActive={true}
        />
      </MemoryRouter>,
    );

    const link: HTMLElement = screen.getByRole("link", { name: "Home" });
    expect(link).toHaveClass("bg-indigo-50", "text-indigo-700");
  });
});
