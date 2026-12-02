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
import React from "react";
import { MemoryRouter } from "react-router-dom";
import Alert from "../../../Models/DatabaseModels/Alert";
import Incident from "../../../Models/DatabaseModels/Incident";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DefaultDashboardSize from "../../../Types/Dashboard/DashboardSize";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";
import DashboardBaseComponentElement, {
  preloadDashboardWidgets,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import ExploreProducts from "../../../../App/FeatureSet/Dashboard/src/Components/Home/ExploreProducts";
import {
  HomeCounts,
  HomeOverviewData,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import NeedsAttention, {
  AttentionGroupKey,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/NeedsAttention";
import OverviewStats from "../../../../App/FeatureSet/Dashboard/src/Components/Home/OverviewStats";
import ProjectHealthCard from "../../../../App/FeatureSet/Dashboard/src/Components/Home/ProjectHealthCard";

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID("65f00000000000000000dddd");
      },
    },
  };
});

const NOW: Date = new Date("2026-10-13T12:00:00.000Z");
const RANGE: RangeStartAndEndDateTime = { range: TimeRange.PAST_ONE_HOUR };
const noop: () => void = (): void => {};

function busyOverview(): HomeOverviewData {
  const incident: Incident = Object.assign(new Incident(), {
    _id: "65f0000000000000000c0001",
    title: "API error spike",
    incidentNumber: 12,
    incidentNumberWithPrefix: "INC-12",
  });
  const alert: Alert = Object.assign(new Alert(), {
    _id: "65f0000000000000000c0002",
    title: "Disk latency warning",
    alertNumber: 4,
    alertNumberWithPrefix: "ALT-4",
  });

  return {
    activeIncidents: { items: [incident], count: 1 },
    activeAlerts: { items: [alert], count: 1 },
    notOperationalMonitors: { items: [] as Array<Monitor>, count: 0 },
    ongoingMaintenance: {
      items: [] as Array<ScheduledMaintenance>,
      count: 0,
    },
    slosNeedingAttention: {
      items: [] as Array<ServiceLevelObjective>,
      count: 0,
    },
    totalMonitors: 8,
    totalSlos: 2,
  };
}

function makeTextWidget(): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentId: new ObjectID("44444444-4444-4444-8444-444444444444"),
    componentType: DashboardComponentType.Text,
    topInDashboardUnits: 0,
    leftInDashboardUnits: 0,
    widthInDashboardUnits: 6,
    heightInDashboardUnits: 2,
    minWidthInDashboardUnits: 3,
    minHeightInDashboardUnits: 1,
    arguments: { text: "# Notes", isMarkdown: true },
  };
}

afterEach(() => {
  cleanup();
});

describe("Dashboard Home motion polish", () => {
  test("ProjectHealthCard uses calm ou-status-ring instead of animate-ping and eases tone changes", () => {
    const counts: HomeCounts = {
      activeIncidents: 2,
      activeAlerts: 0,
      notOperationalMonitors: 1,
      ongoingMaintenance: 0,
      slosNeedingAttention: 0,
      totalMonitors: 10,
      totalSlos: 2,
    };

    const { container } = render(
      <MemoryRouter>
        <ProjectHealthCard
          counts={counts}
          isLoading={false}
          isRefreshing={false}
          error={""}
          loadedAt={NOW}
          now={NOW}
          onRefresh={noop}
        />
      </MemoryRouter>,
    );

    const card: HTMLElement = screen.getByTestId("home-project-health");
    expect(card.firstElementChild).toHaveClass(
      "transition-colors",
      "duration-300",
      "ease-out",
      "motion-reduce:transition-none",
    );

    const ring: Element | null = container.querySelector(".ou-status-ring");
    expect(ring).not.toBeNull();
    expect(container.querySelector('[class*="animate-ping"]')).toBeNull();
  });

  test("OverviewStats chevrons glide smoothly in both LTR and RTL with reduced-motion safety", () => {
    const counts: HomeCounts = {
      activeIncidents: 0,
      activeAlerts: 0,
      notOperationalMonitors: 0,
      ongoingMaintenance: 0,
      slosNeedingAttention: 0,
      totalMonitors: 4,
      totalSlos: 1,
    };

    const { container } = render(
      <MemoryRouter>
        <OverviewStats counts={counts} isLoading={false} />
      </MemoryRouter>,
    );

    const chevrons: Array<Element> = Array.from(
      container.querySelectorAll("svg"),
    ).filter((svg: Element): boolean => {
      return (svg.getAttribute("class") || "").includes(
        "group-hover:translate-x-0.5",
      );
    });

    expect(chevrons.length).toBeGreaterThanOrEqual(4);
    for (const chevron of chevrons) {
      const classes: string = chevron.getAttribute("class") || "";
      expect(classes).toContain("[&:dir(rtl)]:group-hover:-translate-x-0.5");
      expect(classes).toContain("motion-reduce:transition-none");
    }
  });

  test("NeedsAttention animates filtered sections on filter switch and gives rows RTL-aware chevron glide", () => {
    const { container } = render(
      <MemoryRouter>
        <NeedsAttention data={busyOverview()} isLoading={false} now={NOW} />
      </MemoryRouter>,
    );

    expect(
      screen.getByTestId(`home-attention-group-${AttentionGroupKey.Incidents}`),
    ).not.toHaveClass("ou-animate-panel-in");

    fireEvent.click(
      screen.getByTestId(`home-attention-filter-${AttentionGroupKey.Alerts}`),
    );

    expect(
      screen.getByTestId(`home-attention-group-${AttentionGroupKey.Alerts}`),
    ).toHaveClass("ou-animate-panel-in");

    const rowChevrons: Array<Element> = Array.from(
      container.querySelectorAll("li svg"),
    ).filter((svg: Element): boolean => {
      return (svg.getAttribute("class") || "").includes(
        "group-hover:translate-x-0.5",
      );
    });
    expect(rowChevrons.length).toBeGreaterThanOrEqual(1);
    expect(rowChevrons[0]!.getAttribute("class") || "").toContain(
      "[&:dir(rtl)]:group-hover:-translate-x-0.5",
    );
  });

  test("ExploreProducts animates panel switches cleanly without animating initial render", () => {
    render(
      <MemoryRouter>
        <ExploreProducts projectId="65f00000000000000000dddd" />
      </MemoryRouter>,
    );

    expect(screen.getByTestId("home-explore-panel")).not.toHaveClass(
      "ou-animate-panel-in",
    );

    const tabs: Array<HTMLElement> = screen.getAllByTestId("home-explore-tab");
    expect(tabs.length).toBeGreaterThanOrEqual(2);
    fireEvent.click(tabs[1]!);

    expect(screen.getByTestId("home-explore-panel")).toHaveClass(
      "ou-animate-panel-in",
    );
  });
});

describe("Custom dashboard widget motion", () => {
  beforeAll(async () => {
    await preloadDashboardWidgets([DashboardComponentType.Text]);
  });

  test("resting widget leaves no inline scale(1) transform and uses subtle lift only while moving", () => {
    const widget: DashboardBaseComponent = makeTextWidget();
    const config: DashboardViewConfig = {
      _type: ObjectType.DashboardViewConfig,
      components: [widget],
      heightInDashboardUnits: DefaultDashboardSize.heightInDashboardUnits,
    };

    const { container, rerender } = render(
      <DashboardBaseComponentElement
        key={widget.componentId.toString()}
        componentId={widget.componentId}
        isEditMode={true}
        isSelected={false}
        onComponentUpdate={noop}
        totalCurrentDashboardWidthInPx={1200}
        dashboardCanvasTopInPx={0}
        dashboardCanvasLeftInPx={0}
        dashboardCanvasWidthInPx={1200}
        dashboardCanvasHeightInPx={800}
        dashboardComponentWidthInPx={400}
        dashboardComponentHeightInPx={200}
        dashboardViewConfig={config}
        dashboardStartAndEndDate={RANGE}
        metricTypes={[]}
        onClick={noop}
        dndActiveMode={null}
        isAnyGestureActive={false}
        onMovePointerDown={noop}
        onResizePointerDown={noop}
      />,
    );

    const restingCard: HTMLElement = container.firstElementChild as HTMLElement;
    expect(restingCard).toHaveClass("ou-dashboard-widget");
    expect(restingCard.style.transform).toBe("");

    rerender(
      <DashboardBaseComponentElement
        key={widget.componentId.toString()}
        componentId={widget.componentId}
        isEditMode={true}
        isSelected={true}
        onComponentUpdate={noop}
        totalCurrentDashboardWidthInPx={1200}
        dashboardCanvasTopInPx={0}
        dashboardCanvasLeftInPx={0}
        dashboardCanvasWidthInPx={1200}
        dashboardCanvasHeightInPx={800}
        dashboardComponentWidthInPx={400}
        dashboardComponentHeightInPx={200}
        dashboardViewConfig={config}
        dashboardStartAndEndDate={RANGE}
        metricTypes={[]}
        onClick={noop}
        dndActiveMode="move"
        isAnyGestureActive={true}
        onMovePointerDown={noop}
        onResizePointerDown={noop}
      />,
    );

    const movingCard: HTMLElement = container.firstElementChild as HTMLElement;
    expect(movingCard).toHaveClass("ou-dashboard-widget-active");
    expect(movingCard.style.transform).toBe("scale(1.015)");
  });
});
