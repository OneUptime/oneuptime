import "@testing-library/jest-dom";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import StatusPageGroup from "../../../Models/DatabaseModels/StatusPageGroup";
import ObjectID from "../../../Types/ObjectID";
import StatusPageGroupStatusAggregation from "../../../Types/StatusPage/StatusPageGroupStatusAggregation";
import { StatusPageResourceSelectionType } from "../../../Utils/StatusPage/ResourceExplorer";
import {
  STATUS_PAGE_GROUP_STATUS_AGGREGATION_OPTIONS,
  isThresholdStatusAggregation,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageGroupFormSections";
import StatusPageResourcePanel from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageResourcePanel";

jest.mock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: jest.fn().mockResolvedValue({
        data: [],
        count: 0,
      } as never),
    },
  };
});

jest.mock("Common/UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined) => {
          return value;
        },
        translateValue: (value: unknown) => {
          return value;
        },
      };
    },
  };
});

jest.mock("Common/UI/Utils/UseTranslator", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateText: (text: string) => {
          return text;
        },
        translateTemplate: (
          template: string,
          values: Record<string, string | number> = {},
        ) => {
          return Object.keys(values).reduce(
            (acc: string, key: string): string => {
              return acc.split(`{{${key}}}`).join(String(values[key]));
            },
            template,
          );
        },
        translatePlural: (
          forms: { one: string; other: string },
          count: number,
          values: Record<string, string | number> = {},
        ) => {
          const base: string = count === 1 ? forms.one : forms.other;
          return Object.keys(values).reduce(
            (acc: string, key: string): string => {
              return acc.split(`{{${key}}}`).join(String(values[key]));
            },
            base,
          );
        },
        formatNumber: (value: number) => {
          return String(value);
        },
      };
    },
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "51000000-0000-4000-8000-000000000001",
);
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "51000000-0000-4000-8000-000000000002",
);
const GROUP_ID: string = "51000000-0000-4000-8000-000000000003";

function renderPanelForGroup(group: StatusPageGroup): void {
  render(
    <StatusPageResourcePanel
      statusPageId={STATUS_PAGE_ID}
      projectId={PROJECT_ID}
      selection={{
        type: StatusPageResourceSelectionType.Group,
        statusPageGroupId: group._id!,
      }}
      statusPageGroup={group}
      breadcrumbSteps={[]}
      subGroups={[]}
      onBreadcrumbClick={() => {}}
      onSelectGroup={() => {}}
      hasGroups={true}
      isMonitorGroupsFeatureEnabled={false}
      canCreate={true}
      canEdit={true}
      canDelete={true}
      canCreateGroup={true}
      canEditGroup={true}
      canDeleteGroup={true}
      onCreateGroup={() => {}}
      onEditGroup={() => {}}
      onAddSubGroup={() => {}}
      onDeleteGroup={() => {}}
      canMoveGroupUp={false}
      canMoveGroupDown={false}
      onMoveGroupUp={() => {}}
      onMoveGroupDown={() => {}}
      onShowGroupId={() => {}}
      isAddingMonitorGroup={false}
      onIsAddingMonitorGroupChange={() => {}}
      onResourceCountLoaded={() => {}}
    />,
  );
}

function makeGroup(data: {
  statusAggregation?: StatusPageGroupStatusAggregation | undefined;
  offlineThresholdPercent?: number | undefined;
}): StatusPageGroup {
  const group: StatusPageGroup = new StatusPageGroup();
  group._id = GROUP_ID;
  group.name = "API Cluster";
  group.isExpandedByDefault = true;
  group.showUptimePercent = false;
  if (data.statusAggregation !== undefined) {
    group.statusAggregation = data.statusAggregation;
  }
  if (data.offlineThresholdPercent !== undefined) {
    group.offlineThresholdPercent = data.offlineThresholdPercent;
  }
  return group;
}

describe("Dashboard StatusPageGroup aggregation UI", () => {
  beforeEach(() => {
    jest.clearAllMocks();
  });

  afterEach(() => {
    cleanup();
  });

  describe("StatusPageGroupFormSections", () => {
    test("lists all four aggregation options in order, starting with Worst status", () => {
      expect(
        STATUS_PAGE_GROUP_STATUS_AGGREGATION_OPTIONS.map(
          (opt: { value: StatusPageGroupStatusAggregation }) => {
            return opt.value;
          },
        ),
      ).toEqual([
        StatusPageGroupStatusAggregation.WorstStatus,
        StatusPageGroupStatusAggregation.PartialOutage,
        StatusPageGroupStatusAggregation.Threshold,
        StatusPageGroupStatusAggregation.BestStatus,
      ]);
    });

    test("isThresholdStatusAggregation recognizes enum values and option objects", () => {
      expect(
        isThresholdStatusAggregation(
          StatusPageGroupStatusAggregation.Threshold,
        ),
      ).toBe(true);
      expect(
        isThresholdStatusAggregation({
          label: "Offline threshold",
          value: StatusPageGroupStatusAggregation.Threshold,
        }),
      ).toBe(true);
      expect(
        isThresholdStatusAggregation(
          StatusPageGroupStatusAggregation.PartialOutage,
        ),
      ).toBe(false);
      expect(isThresholdStatusAggregation(undefined)).toBe(false);
    });
  });

  describe("StatusPageResourcePanel aggregation chip", () => {
    test("omits the chip when statusAggregation is omitted or Worst Status (default)", () => {
      renderPanelForGroup(makeGroup({}));
      expect(
        screen.queryByTestId("status-page-resource-panel-status-aggregation"),
      ).not.toBeInTheDocument();

      cleanup();

      renderPanelForGroup(
        makeGroup({
          statusAggregation: StatusPageGroupStatusAggregation.WorstStatus,
        }),
      );
      expect(
        screen.queryByTestId("status-page-resource-panel-status-aggregation"),
      ).not.toBeInTheDocument();
    });

    test("renders a Partial outage chip for PartialOutage groups", () => {
      renderPanelForGroup(
        makeGroup({
          statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
        }),
      );

      const chip: HTMLElement = screen.getByTestId(
        "status-page-resource-panel-status-aggregation",
      );
      expect(chip).toHaveTextContent("Partial outage");
    });

    test("renders an Offline at X% chip for Threshold groups", () => {
      renderPanelForGroup(
        makeGroup({
          statusAggregation: StatusPageGroupStatusAggregation.Threshold,
          offlineThresholdPercent: 75,
        }),
      );

      const chip: HTMLElement = screen.getByTestId(
        "status-page-resource-panel-status-aggregation",
      );
      expect(chip).toHaveTextContent("Offline at 75%");
    });

    test("renders a Best status chip for BestStatus groups", () => {
      renderPanelForGroup(
        makeGroup({
          statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
        }),
      );

      const chip: HTMLElement = screen.getByTestId(
        "status-page-resource-panel-status-aggregation",
      );
      expect(chip).toHaveTextContent("Best status");
    });
  });
});
