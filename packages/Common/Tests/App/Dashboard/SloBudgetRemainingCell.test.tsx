import "@testing-library/jest-dom";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test } from "@jest/globals";
import React from "react";
import SloBudgetRemainingCell from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloBudgetRemainingCell";
import {
  getSloTableColumns,
  SLO_TABLE_SELECT_MORE_FIELDS,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Slo/Slos";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import SliType from "../../../Types/ServiceLevelObjective/SliType";
import Timezone from "../../../Types/Timezone";
import Column from "../../../UI/Components/ModelTable/Column";

function makeSlo(overrides: {
  [K in keyof ServiceLevelObjective]?: ServiceLevelObjective[K] | undefined;
}): ServiceLevelObjective {
  return Object.assign(new ServiceLevelObjective(), {
    _id: "0193c0de-5555-4aaa-8bbb-000000000201",
    name: "Checkout API Availability",
    sliType: SliType.MonitorUptime,
    targetPercentage: 99.9,
    atRiskThresholdPercentage: 25,
    errorBudgetRemainingPercentage: 64.2,
    errorBudgetRemainingSeconds: 1620,
    errorBudgetTotalSeconds: 2592,
    ...overrides,
  });
}

afterEach(() => {
  cleanup();
});

describe("SloBudgetRemainingCell and inline SLO list budget bars (#11993)", () => {
  test("renders percentage, compact SloBudgetBar with per-SLO threshold tick, and remaining downtime subline", () => {
    render(
      <SloBudgetRemainingCell
        slo={makeSlo({
          errorBudgetRemainingPercentage: 64.2,
          atRiskThresholdPercentage: 25,
          errorBudgetRemainingSeconds: 1620,
          errorBudgetTotalSeconds: 2592,
        })}
      />,
    );

    expect(
      screen.getByTestId("slo-budget-remaining-percentage"),
    ).toHaveTextContent("64.2%");
    expect(screen.getByTestId("slo-budget-remaining-percentage")).toHaveClass(
      "text-emerald-700",
    );

    // Compact bar track and per-SLO at-risk threshold marker.
    const track: HTMLElement = screen.getByTestId("slo-budget-bar-track");
    expect(track).toHaveClass("h-1.5");

    const fill: HTMLElement = screen.getByTestId("slo-budget-bar-fill");
    expect(fill).toHaveClass("bg-emerald-500");
    expect(fill.style.width).toBe("64.2%");

    const marker: HTMLElement = screen.getByTestId("slo-budget-bar-marker");
    expect(marker).toHaveClass("h-3", "w-0.5");
    expect(marker.style.left).toBe("25%");

    // Muted remaining downtime subline.
    const subline: HTMLElement = screen.getByTestId(
      "slo-budget-remaining-subline",
    );
    expect(subline).toHaveTextContent("27m");
    expect(subline).toHaveTextContent("43m");
  });

  test("turns amber when within the per-SLO at-risk threshold and red when exhausted/overspent", () => {
    render(
      <SloBudgetRemainingCell
        slo={makeSlo({
          errorBudgetRemainingPercentage: 18,
          atRiskThresholdPercentage: 30,
          errorBudgetRemainingSeconds: 480,
          errorBudgetTotalSeconds: 2592,
        })}
      />,
    );

    expect(screen.getByTestId("slo-budget-remaining-percentage")).toHaveClass(
      "text-amber-700",
    );
    expect(screen.getByTestId("slo-budget-bar-fill")).toHaveClass(
      "bg-amber-500",
    );
    expect(screen.getByTestId("slo-budget-bar-marker").style.left).toBe("30%");

    cleanup();

    render(
      <SloBudgetRemainingCell
        slo={makeSlo({
          errorBudgetRemainingPercentage: -12,
          atRiskThresholdPercentage: 20,
          errorBudgetRemainingSeconds: -300,
          errorBudgetTotalSeconds: 2592,
        })}
      />,
    );

    expect(screen.getByTestId("slo-budget-remaining-percentage")).toHaveClass(
      "text-red-700",
    );
    expect(screen.getByTestId("slo-budget-bar-track")).toHaveClass(
      "bg-red-100",
    );
    expect(screen.queryByTestId("slo-budget-bar-fill")).not.toBeInTheDocument();
    expect(
      screen.getByTestId("slo-budget-remaining-subline"),
    ).toHaveTextContent("over");
  });

  test("renders remaining error-events subline for request-based SLOs", () => {
    render(
      <SloBudgetRemainingCell
        slo={makeSlo({
          sliType: SliType.RequestSuccess,
          errorBudgetRemainingPercentage: 80,
          atRiskThresholdPercentage: 20,
          errorBudgetRemainingEvents: 400,
          errorBudgetTotalEvents: 500,
          errorBudgetRemainingSeconds: undefined,
          errorBudgetTotalSeconds: undefined,
        })}
      />,
    );

    const subline: HTMLElement = screen.getByTestId(
      "slo-budget-remaining-subline",
    );
    expect(subline).toHaveTextContent("400");
    expect(subline).toHaveTextContent("500");
  });

  test("renders TableEmptyValue and no bar when errorBudgetRemainingPercentage is missing", () => {
    render(
      <SloBudgetRemainingCell
        slo={makeSlo({
          errorBudgetRemainingPercentage: undefined,
        })}
      />,
    );

    expect(screen.getByText("—")).toBeInTheDocument();
    expect(screen.queryByTestId("slo-budget-bar")).not.toBeInTheDocument();
  });

  test("Slos.tsx selects the error-budget fields with zero extra requests and wires SloBudgetRemainingCell into Budget Remaining", () => {
    expect(SLO_TABLE_SELECT_MORE_FIELDS).toMatchObject({
      errorBudgetRemainingSeconds: true,
      errorBudgetTotalSeconds: true,
      errorBudgetRemainingEvents: true,
      errorBudgetTotalEvents: true,
    });

    const columns: Array<Column<ServiceLevelObjective>> = getSloTableColumns();

    const budgetColumn: Column<ServiceLevelObjective> | undefined =
      columns.find((column: Column<ServiceLevelObjective>): boolean => {
        return column.title === "Budget Remaining";
      });

    expect(budgetColumn).toBeDefined();
    expect(budgetColumn!.getElement).toBeDefined();

    render(budgetColumn!.getElement!(makeSlo({})));
    expect(screen.getByTestId("slo-budget-bar")).toBeInTheDocument();
  });
});

// #1599: 99.9% of the opening hours is another promise than of every hour.
describe("the list's Current SLI, of an SLO measured during service hours", () => {
  function drawSli(slo: ServiceLevelObjective): void {
    const column: Column<ServiceLevelObjective> = getSloTableColumns().find(
      (candidate: Column<ServiceLevelObjective>): boolean => {
        return candidate.title === "Current SLI";
      },
    )!;

    render(column.getElement!(slo));
  }

  const HOURS: {
    [K in keyof ServiceLevelObjective]?: ServiceLevelObjective[K] | undefined;
  } = {
    currentSliPercentage: 99.95,
    serviceHours: WorkingHours.getDefaultHours({ timezone: "Europe/London" }),
    serviceHoursTimezone: Timezone.EuropeLondon,
  };

  test("says so under the number, with the hours under the pointer", () => {
    drawSli(makeSlo(HOURS));

    const note: HTMLElement = screen.getByTestId("service-hours-note");

    expect(screen.getByText("99.95%")).toBeInTheDocument();
    expect(note).toHaveTextContent("During service hours");
    expect(note.getAttribute("title")).toMatch(
      /^Measured during service hours: .*\(Europe\/London\)/,
    );
  });

  test("says nothing around the clock, nor beside a number there is none of", () => {
    drawSli(makeSlo({ currentSliPercentage: 99.95 }));
    drawSli(makeSlo({ ...HOURS, currentSliPercentage: undefined }));

    expect(screen.queryByTestId("service-hours-note")).toBeNull();
  });

  test("is read with the list, without a request of its own", () => {
    expect(SLO_TABLE_SELECT_MORE_FIELDS).toMatchObject({
      serviceHours: true,
      serviceHoursTimezone: true,
      serviceHoursHolidayCalendarId: true,
    });
  });
});
