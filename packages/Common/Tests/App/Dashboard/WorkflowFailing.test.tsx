/** @timezone UTC */

import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * That a workflow is failing (#14848), where people look at workflows: a red
 * pill beside Enabled in the list and on its own page, and there since when,
 * with the way to its runs. The two pages are the real ones; the table and
 * the card they fill are stubbed to keep what they were handed.
 */

const mockHanded: Record<string, Record<string, unknown>> = {};

const mockKeepsProps: (name: string) => {
  __esModule: boolean;
  default: (props: Record<string, unknown>) => null;
} = (name: string) => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): null => {
      mockHanded[name] = props;
      return null;
    },
  };
};

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return mockKeepsProps("table");
});

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return mockKeepsProps("card");
});

import WorkflowStatePills, {
  isWorkflowFailing,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Workflow/WorkflowStatePills";
import WorkflowPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Workflow/View/Index";
import WorkflowsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Workflow/Workflows";
import Workflow from "../../../Models/DatabaseModels/Workflow";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";

const WORKFLOW_ID: string = "5ec2e7a1-9b3c-4d2e-8f10-7a6b5c4d3e31";
const FAILING_SINCE: Date = new Date("2026-12-29T03:00:12.000Z");

const workflow: (data: Partial<Workflow>) => Workflow = (
  data: Partial<Workflow>,
): Workflow => {
  return Object.assign(new Workflow(), { _id: WORKFLOW_ID, ...data });
};

const FAILING: Workflow = workflow({
  isEnabled: true,
  failingSince: FAILING_SINCE,
});

interface Part {
  title: string;
  field: Record<string, unknown>;
  getElement?: (item: Workflow) => ReactElement;
  showIf?: (item: Workflow) => boolean;
  sideLink?: { text: string; url: Route };
}

// What the reader sees of a workflow, pill by pill.
const pillsOf: (element: ReactElement) => Array<string | null> = (
  element: ReactElement,
): Array<string | null> => {
  const { container } = render(element);
  const pills: Array<string | null> = Array.from(
    container.querySelectorAll(
      '[data-testid="pill"], [data-testid="workflow-failing"]',
    ),
  ).map((pill: Element): string | null => {
    return pill.textContent;
  });
  cleanup();
  return pills;
};

beforeEach(() => {
  // The project has workflows, which the list asks to know how to begin.
  jest.spyOn(ModelAPI, "count").mockResolvedValue(3);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the pills of a workflow (#14848)", () => {
  test("one that fails says so in red, beside Enabled", () => {
    render(<WorkflowStatePills workflow={FAILING} />);

    expect(screen.getByText("Enabled")).toBeInTheDocument();
    expect(
      within(screen.getByTestId("workflow-failing")).getByText("Failing"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("workflow-failing")).toHaveAttribute(
      "data-tone",
      "danger",
    );
  });

  test("one that works, or is turned off, says nothing of it", () => {
    const works: Workflow = workflow({ isEnabled: true });
    // It runs no more, so how it did last is no news.
    const isOff: Workflow = workflow({
      isEnabled: false,
      failingSince: FAILING_SINCE,
    });

    expect(pillsOf(<WorkflowStatePills workflow={works} />)).toEqual([
      "Enabled",
    ]);
    expect(pillsOf(<WorkflowStatePills workflow={isOff} />)).toEqual([
      "Disabled",
    ]);
    expect(
      [FAILING, works, isOff].map((one: Workflow): boolean => {
        return isWorkflowFailing(one);
      }),
    ).toEqual([true, false, false]);
  });
});

describe("the pages of workflows", () => {
  test("the list reads it with each row, and draws it in Enabled", () => {
    render(
      <MemoryRouter>
        <WorkflowsPage
          pageRoute={new Route("/")}
          currentProject={null}
          hasPaymentMethod={false}
        />
      </MemoryRouter>,
    );

    const props: Record<string, unknown> = mockHanded["table"]!;
    expect(props["selectMoreFields"]).toMatchObject({
      isEnabled: true,
      failingSince: true,
    });

    const enabled: Part = (props["columns"] as Array<Part>).find(
      (column: Part): boolean => {
        return column.title === "Enabled";
      },
    )!;
    expect(pillsOf(enabled.getElement!(FAILING))).toEqual([
      "Enabled",
      "Failing",
    ]);
  });

  test("its own page says since when, with a link to its runs, and only while it fails", () => {
    jest
      .spyOn(Navigation, "getLastParamAsObjectID")
      .mockReturnValue(new ObjectID(WORKFLOW_ID));

    render(
      <MemoryRouter>
        <WorkflowPage
          pageRoute={new Route("/")}
          currentProject={null}
          hasPaymentMethod={false}
        />
      </MemoryRouter>,
    );

    const fields: Array<Part> = (
      mockHanded["card"]!["modelDetailProps"] as { fields: Array<Part> }
    ).fields;
    const titled: (title: string) => Part = (title: string): Part => {
      return fields.find((field: Part): boolean => {
        return field.title === title;
      })!;
    };

    expect(pillsOf(titled("Enabled").getElement!(FAILING))).toEqual([
      "Enabled",
      "Failing",
    ]);

    const since: Part = titled("Failing Since");
    expect(since.field).toEqual({ failingSince: true });
    expect(since.showIf!(FAILING)).toBe(true);
    expect(since.showIf!(workflow({ isEnabled: true }))).toBe(false);
    expect(since.sideLink!.text).toBe("View Runs");
    expect(since.sideLink!.url.toString()).toMatch(
      new RegExp(`/workflows/${WORKFLOW_ID}/logs$`),
    );
  });
});
