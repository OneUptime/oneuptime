import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import UsageHistory from "../../../../App/FeatureSet/Dashboard/src/Pages/Settings/UsageHistory";
import TelemetryUsageBilling from "../../../Models/DatabaseModels/TelemetryUsageBilling";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import Decimal from "../../../Types/Decimal";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * What a day's usage cost is read by fewer people than the usage itself.
 * Where the permission that reads it is limited to some labels, the server
 * leaves the cost out of every other service's rows, and such a row says so
 * instead of taking the page down.
 */

interface UsageColumn {
  title: string;
  getElement: (item: TelemetryUsageBilling) => ReactElement;
}

let usageColumns: Array<UsageColumn> = [];

jest.mock("../../../UI/Config", () => {
  return {
    ...(jest.requireActual("../../../UI/Config") as Record<string, unknown>),
    BILLING_ENABLED: true,
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: { columns: Array<UsageColumn> }) => {
      if (
        props.columns.some((column: UsageColumn) => {
          return column.title === "Total Cost";
        })
      ) {
        usageColumns = props.columns;
      }

      return <div data-testid="model-table" />;
    },
  };
});

const drawCost: (row: TelemetryUsageBilling) => void = (
  row: TelemetryUsageBilling,
): void => {
  const cost: UsageColumn = usageColumns.find((column: UsageColumn) => {
    return column.title === "Total Cost";
  })!;

  render(<div data-testid="cost">{cost.getElement(row)}</div>);
};

beforeEach(async () => {
  usageColumns = [];
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID("671eece5-2301-4b44-b5e2-6b615cb88837"));
  jest
    .spyOn(ModelAPI, "getList")
    .mockResolvedValue({ data: [], count: 0, skip: 0, limit: 10 } as never);
  jest.spyOn(ModelAPI, "getItem").mockResolvedValue(null as never);
  jest.spyOn(ModelAPI, "count").mockResolvedValue(0 as never);

  for (const method of ["get", "post"] as const) {
    jest
      .spyOn(API, method)
      .mockResolvedValue(new HTTPResponse<JSONObject>(200, {}, {}) as never);
  }

  await act(async () => {
    render(
      <MemoryRouter>
        <UsageHistory
          pageRoute={new Route("/dashboard")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the cost of a day's usage", () => {
  test("is shown where it is read", () => {
    const row: TelemetryUsageBilling = new TelemetryUsageBilling();
    row.totalCostInUSD = new Decimal(1.5);
    drawCost(row);

    expect(screen.getByTestId("cost")).toHaveTextContent("1.5 USD");
  });

  test("is not set where the server left it out", () => {
    drawCost(new TelemetryUsageBilling());

    expect(screen.getByTestId("cost")).toHaveTextContent("Not set");
  });
});
