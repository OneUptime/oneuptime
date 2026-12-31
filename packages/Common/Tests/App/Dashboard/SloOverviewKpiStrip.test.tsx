import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import React from "react";
import SloBudgetBar from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloBudgetBar";
import SloKpiStrip from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloKpiStrip";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import SloMultiMonitorMode from "../../../Types/ServiceLevelObjective/SloMultiMonitorMode";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import SloWindowType from "../../../Types/ServiceLevelObjective/SloWindowType";
import SliType from "../../../Types/ServiceLevelObjective/SliType";
import Timezone from "../../../Types/Timezone";

/*
 * The SLO overview's headline numbers, RENDERED.
 *
 * The maths behind each tile is unit-tested in SloProjection.test.ts; what
 * can still go wrong is the wiring into the DOM — a tile reading the wrong
 * column, a colour class on the wrong branch, an overspent budget drawing a
 * full bar, or a not-evaluated SLO showing a green 0%. So these render the
 * real strip and bar from plain SLO rows and assert what a reader sees.
 */

const NOW: Date = new Date("2026-09-15T12:00:00.000Z");

afterEach(() => {
  cleanup();
});

type BuildSloFunction = (
  overrides: Partial<ServiceLevelObjective>,
) => ServiceLevelObjective;

// 99.9% over a rolling 30 days: a full budget is 2592 seconds (43m 12s).
const buildSlo: BuildSloFunction = (
  overrides: Partial<ServiceLevelObjective>,
): ServiceLevelObjective => {
  const slo: ServiceLevelObjective = new ServiceLevelObjective();
  slo.targetPercentage = 99.9;
  slo.windowType = SloWindowType.Rolling;
  slo.windowDays = 30;
  slo.timezone = "UTC";
  slo.atRiskThresholdPercentage = 20;
  slo.multiMonitorMode = SloMultiMonitorMode.AnyDown;
  Object.assign(slo, overrides);
  return slo;
};

const SERVICE_HOURS: Partial<ServiceLevelObjective> = {
  serviceHours: WorkingHours.getDefaultHours({ timezone: "Europe/London" }),
  serviceHoursTimezone: Timezone.EuropeLondon,
};

type GetTileFunction = (id: string) => HTMLElement;

const getTile: GetTileFunction = (id: string): HTMLElement => {
  const tile: HTMLElement | null = document.getElementById(id);

  if (!tile) {
    throw new Error(`No KPI tile with id ${id}`);
  }

  return tile;
};

describe("SloBudgetBar", () => {
  test.each([undefined, null, NaN, Infinity, -Infinity])(
    "an unknown budget (%s) draws only an empty track",
    (remainingPercentage: number | undefined | null) => {
      render(
        <SloBudgetBar
          errorBudgetRemainingPercentage={remainingPercentage}
          atRiskThresholdPercentage={20}
        />,
      );

      const bar: HTMLElement = screen.getByRole("progressbar", {
        name: "Error budget remaining",
      });

      expect(bar).not.toHaveAttribute("aria-valuenow");
      expect(bar).toHaveAttribute(
        "aria-valuetext",
        "Error budget not evaluated yet",
      );
      expect(bar).toHaveClass("bg-gray-100");
      expect(screen.queryByTestId("slo-budget-bar-fill")).toBeNull();
      expect(screen.queryByTestId("slo-budget-bar-marker")).toBeNull();
    },
  );

  test("fills to the remaining budget and ticks the SLO's own at-risk threshold", () => {
    render(
      <SloBudgetBar
        errorBudgetRemainingPercentage={42.5}
        atRiskThresholdPercentage={25}
      />,
    );

    const fill: HTMLElement = screen.getByTestId("slo-budget-bar-fill");
    expect(fill).toHaveStyle({ width: "42.5%" });
    expect(fill).toHaveClass("bg-emerald-500");

    const marker: HTMLElement = screen.getByTestId("slo-budget-bar-marker");
    expect(marker).toHaveStyle({ left: "25%" });
    expect(marker).toHaveAttribute("title", "At risk at 25% or less");
    expect(marker).toHaveAttribute("aria-hidden", "true");

    const bar: HTMLElement = screen.getByRole("progressbar");
    expect(bar).toHaveAttribute("aria-valuenow", "43");
    expect(bar).toHaveAttribute(
      "aria-valuetext",
      "42.5% of the error budget remaining; at risk at 25% or less",
    );
  });

  test("turns amber at the threshold, using <= like the worker", () => {
    render(
      <SloBudgetBar
        errorBudgetRemainingPercentage={25}
        atRiskThresholdPercentage={25}
      />,
    );

    expect(screen.getByTestId("slo-budget-bar-fill")).toHaveClass(
      "bg-amber-500",
    );
  });

  test.each([-340, -99882.8, -0.00001])(
    "an exceeded budget (%s) draws no fill and describes the breach without a negative percentage",
    (remainingPercentage: number) => {
      render(
        <SloBudgetBar
          errorBudgetRemainingPercentage={remainingPercentage}
          atRiskThresholdPercentage={20}
        />,
      );

      const bar: HTMLElement = screen.getByRole("progressbar");

      expect(screen.queryByTestId("slo-budget-bar-fill")).toBeNull();
      expect(bar).toHaveClass("bg-red-100");
      expect(bar).toHaveAttribute("aria-valuenow", "0");
      expect(bar).toHaveAttribute(
        "aria-valuetext",
        "Error budget exceeded; no budget remaining; at risk at 20% or less",
      );
      // The threshold tick still shows where "at risk" would have been.
      expect(screen.getByTestId("slo-budget-bar-marker")).toHaveStyle({
        left: "20%",
      });
    },
  );

  test.each([0, -0])(
    "an exactly exhausted budget (%s) is distinct from an exceeded budget",
    (remainingPercentage: number) => {
      render(
        <SloBudgetBar
          errorBudgetRemainingPercentage={remainingPercentage}
          atRiskThresholdPercentage={20}
        />,
      );

      const bar: HTMLElement = screen.getByRole("progressbar");

      expect(bar).toHaveClass("bg-red-100");
      expect(bar).toHaveAttribute("aria-valuenow", "0");
      expect(bar).toHaveAttribute(
        "aria-valuetext",
        "No error budget remaining; at risk at 20% or less",
      );
      expect(screen.queryByTestId("slo-budget-bar-fill")).toBeNull();
      expect(screen.getByTestId("slo-budget-bar-marker")).toHaveStyle({
        left: "20%",
      });
    },
  );

  test("clamps the fill and the marker onto the track", () => {
    render(
      <SloBudgetBar
        errorBudgetRemainingPercentage={100.4}
        atRiskThresholdPercentage={150}
      />,
    );

    expect(screen.getByTestId("slo-budget-bar-fill")).toHaveStyle({
      width: "100%",
    });
    expect(screen.getByTestId("slo-budget-bar-marker")).toHaveStyle({
      left: "100%",
    });
    expect(screen.getByRole("progressbar")).toHaveAttribute(
      "aria-valuetext",
      "100% of the error budget remaining; at risk at 150% or less",
    );
  });
});

describe("SloKpiStrip", () => {
  test("is one labelled group of four tiles", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({})}
        lowestEnabledBurnRateThreshold={null}
        now={NOW}
      />,
    );

    const group: HTMLElement = screen.getByRole("group", {
      name: "Error budget",
    });

    for (const id of [
      "slo-kpi-sli",
      "slo-kpi-budget",
      "slo-kpi-burn-rate",
      "slo-kpi-runway",
    ]) {
      expect(group).toContainElement(getTile(id));
    }
  });

  test("asserts nothing before the first evaluation", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({})}
        lowestEnabledBurnRateThreshold={2}
        now={NOW}
      />,
    );

    const sli: HTMLElement = getTile("slo-kpi-sli");
    // The figure's quiet dash, read out as "Not set" (#8264).
    expect(within(sli).getByTestId("empty-figure")).toHaveClass(
      "text-gray-400",
    );
    expect(
      within(sli).getByText("Target 99.9% · not evaluated yet"),
    ).toBeInTheDocument();

    const budget: HTMLElement = getTile("slo-kpi-budget");
    expect(within(budget).getByTestId("empty-figure")).toHaveClass(
      "text-gray-400",
    );
    expect(within(budget).getByText("Not evaluated yet")).toBeInTheDocument();
    expect(within(budget).queryByTestId("slo-budget-bar-fill")).toBeNull();
    expect(within(budget).queryByTestId("slo-budget-bar-marker")).toBeNull();

    const burnRate: HTMLElement = getTile("slo-kpi-burn-rate");
    expect(within(burnRate).getByText("—")).toBeInTheDocument();
    expect(within(burnRate).getByText("Not evaluated yet")).toBeInTheDocument();
    expect(screen.queryByTestId("slo-kpi-burn-rate-badge")).toBeNull();

    const runway: HTMLElement = getTile("slo-kpi-runway");
    expect(within(runway).getByTestId("empty-figure")).toHaveClass(
      "text-gray-400",
    );
    expect(within(runway).getByText("Not evaluated yet")).toBeInTheDocument();
  });

  test("a healthy SLO reads green, with the gap to target and a sustainable runway", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({
          currentSliPercentage: 99.95,
          errorBudgetRemainingPercentage: 62.5,
          errorBudgetRemainingSeconds: 1620,
          errorBudgetTotalSeconds: 2592,
          currentBurnRate: 0.5,
          sloStatus: SloStatus.Healthy,
          lastEvaluatedAt: NOW,
        })}
        lowestEnabledBurnRateThreshold={2}
        now={NOW}
      />,
    );

    const sli: HTMLElement = getTile("slo-kpi-sli");
    expect(within(sli).getByText("99.95%")).toHaveClass("text-gray-900");
    expect(
      within(sli).getByText("0.05 pp above the 99.9% target"),
    ).toBeInTheDocument();

    const budget: HTMLElement = getTile("slo-kpi-budget");
    expect(within(budget).getByText("62.5%")).toHaveClass("text-emerald-700");
    // A mature window: no "window filling" note.
    expect(within(budget).getByText("27m left of 43m 12s")).toBeInTheDocument();
    expect(within(budget).getByTestId("slo-budget-bar-fill")).toHaveStyle({
      width: "62.5%",
    });

    const burnRate: HTMLElement = getTile("slo-kpi-burn-rate");
    expect(within(burnRate).getByText("0.5×")).toHaveClass("text-gray-900");
    expect(
      within(burnRate).getByText(
        "Over the last 1h · 1× spends the budget exactly over the window",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("slo-kpi-burn-rate-badge")).toBeNull();

    const runway: HTMLElement = getTile("slo-kpi-runway");
    expect(within(runway).getByText("Sustainable")).toHaveClass(
      "text-emerald-700",
    );
    expect(
      within(runway).getByText(
        "Outlasts the 30-day window, at the burn rate of the last 1h",
      ),
    ).toBeInTheDocument();
  });

  test("a burning SLO below target goes red, and flags the lowest enabled rule's threshold", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({
          currentSliPercentage: 99.812,
          errorBudgetRemainingPercentage: 15,
          errorBudgetRemainingSeconds: 389,
          errorBudgetTotalSeconds: 2592,
          currentBurnRate: 14.4,
          sloStatus: SloStatus.AtRisk,
          lastEvaluatedAt: NOW,
        })}
        lowestEnabledBurnRateThreshold={14.4}
        now={NOW}
      />,
    );

    const sli: HTMLElement = getTile("slo-kpi-sli");
    expect(within(sli).getByText("99.812%")).toHaveClass("text-red-700");
    expect(
      within(sli).getByText("0.088 pp below the 99.9% target"),
    ).toBeInTheDocument();

    const budget: HTMLElement = getTile("slo-kpi-budget");
    expect(within(budget).getByText("15%")).toHaveClass("text-amber-700");
    expect(within(budget).getByTestId("slo-budget-bar-fill")).toHaveClass(
      "bg-amber-500",
    );

    const burnRate: HTMLElement = getTile("slo-kpi-burn-rate");
    expect(within(burnRate).getByText("14.4×")).toHaveClass("text-red-700");
    const badge: HTMLElement = screen.getByTestId("slo-kpi-burn-rate-badge");
    expect(badge).toHaveTextContent("Rule threshold reached");
    expect(badge.getAttribute("title")).toContain("at or above 14.4×");

    // 389s / (14.4 x 0.001) = 27,013s: under a day, so red.
    const runway: HTMLElement = getTile("slo-kpi-runway");
    expect(within(runway).getByText("~7h 30m")).toHaveClass("text-red-700");
  });

  test("a burn above 1x that no rule catches yet is amber, without a badge", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({
          currentSliPercentage: 99.95,
          errorBudgetRemainingPercentage: 70,
          errorBudgetRemainingSeconds: 1814,
          errorBudgetTotalSeconds: 2592,
          currentBurnRate: 1.5,
          sloStatus: SloStatus.Healthy,
          lastEvaluatedAt: NOW,
        })}
        lowestEnabledBurnRateThreshold={6}
        now={NOW}
      />,
    );

    expect(within(getTile("slo-kpi-burn-rate")).getByText("1.5×")).toHaveClass(
      "text-amber-700",
    );
    expect(screen.queryByTestId("slo-kpi-burn-rate-badge")).toBeNull();
  });

  test("an SLO without enabled rules never shows the threshold badge", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({
          errorBudgetRemainingPercentage: 10,
          errorBudgetRemainingSeconds: 259,
          errorBudgetTotalSeconds: 2592,
          currentBurnRate: 50,
          currentSliPercentage: 99,
          lastEvaluatedAt: NOW,
        })}
        lowestEnabledBurnRateThreshold={null}
        now={NOW}
      />,
    );

    expect(screen.queryByTestId("slo-kpi-burn-rate-badge")).toBeNull();
  });

  test("an overspent budget says how far over, with an empty red bar", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({
          currentSliPercentage: 99.7,
          errorBudgetRemainingPercentage: -120,
          errorBudgetRemainingSeconds: -750,
          errorBudgetTotalSeconds: 2592,
          currentBurnRate: 3,
          sloStatus: SloStatus.BudgetExhausted,
          lastEvaluatedAt: NOW,
        })}
        lowestEnabledBurnRateThreshold={14.4}
        now={NOW}
      />,
    );

    const budget: HTMLElement = getTile("slo-kpi-budget");
    expect(within(budget).getByText("Budget exceeded")).toHaveClass(
      "text-red-700",
    );
    expect(
      within(budget).getByText("12m 30s over budget · 43m 12s allowed"),
    ).toBeInTheDocument();
    expect(within(budget).queryByTestId("slo-budget-bar-fill")).toBeNull();
    expect(within(budget).getByRole("progressbar")).toHaveClass("bg-red-100");

    const runway: HTMLElement = getTile("slo-kpi-runway");
    expect(within(runway).getByText("Overspent")).toHaveClass("text-red-700");
    expect(within(runway).getByText("12m 30s over budget")).toBeInTheDocument();
  });

  test("the reported huge negative percentage becomes a clear breach and a duration in a young window", () => {
    const slo: ServiceLevelObjective = buildSlo({
      currentSliPercentage: 0.0172,
      errorBudgetRemainingPercentage: -99882.8,
      errorBudgetRemainingSeconds: -346980,
      errorBudgetTotalSeconds: 346980 / 998.828,
      currentBurnRate: 1000,
      sloStatus: SloStatus.BudgetExhausted,
      lastEvaluatedAt: NOW,
    });

    render(
      <SloKpiStrip slo={slo} lowestEnabledBurnRateThreshold={14.4} now={NOW} />,
    );

    const budget: HTMLElement = getTile("slo-kpi-budget");
    expect(within(budget).getByText("Budget exceeded")).toHaveClass(
      "text-red-700",
    );
    expect(
      within(budget).getByText(
        "4d 23m over budget · 5m 47s allowed · window 13% full",
      ),
    ).toBeInTheDocument();
    expect(budget).not.toHaveTextContent("-99882.8%");
    expect(budget).not.toHaveTextContent("−4d");
    expect(within(budget).queryByTestId("slo-budget-bar-fill")).toBeNull();
    expect(within(budget).getByRole("progressbar")).toHaveAttribute(
      "aria-valuetext",
      "Error budget exceeded; no budget remaining; at risk at 20% or less",
    );
    expect(within(budget).getByTestId("slo-budget-bar-marker")).toHaveStyle({
      left: "20%",
    });

    // Presentation must not erase the signed values used by calculations.
    expect(slo.errorBudgetRemainingPercentage).toBe(-99882.8);
    expect(slo.errorBudgetRemainingSeconds).toBe(-346980);
    expect(slo.errorBudgetTotalSeconds).toBe(346980 / 998.828);
    expect(
      within(getTile("slo-kpi-runway")).getByText("Overspent"),
    ).toBeInTheDocument();
  });

  test("even a fractional overage remains a breach instead of rounding to zero", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({
          errorBudgetRemainingPercentage: -0.00001,
          errorBudgetRemainingSeconds: -0.25,
          errorBudgetTotalSeconds: 2592,
          lastEvaluatedAt: NOW,
        })}
        lowestEnabledBurnRateThreshold={null}
        now={NOW}
      />,
    );

    const budget: HTMLElement = getTile("slo-kpi-budget");
    expect(within(budget).getByText("Budget exceeded")).toHaveClass(
      "text-red-700",
    );
    expect(
      within(budget).getByText("under 1s over budget · 43m 12s allowed"),
    ).toBeInTheDocument();
    expect(within(budget).queryByText("0%")).toBeNull();
    expect(within(budget).queryByText("No budget left")).toBeNull();
    expect(within(budget).queryByTestId("slo-budget-bar-fill")).toBeNull();
  });

  test.each([0, -0])(
    "zero remaining (%s) says the budget is used up without claiming an overage",
    (remaining: number) => {
      render(
        <SloKpiStrip
          slo={buildSlo({
            errorBudgetRemainingPercentage: remaining,
            errorBudgetRemainingSeconds: remaining,
            errorBudgetTotalSeconds: 2592,
            lastEvaluatedAt: NOW,
          })}
          lowestEnabledBurnRateThreshold={null}
          now={NOW}
        />,
      );

      const budget: HTMLElement = getTile("slo-kpi-budget");
      expect(within(budget).getByText("No budget left")).toHaveClass(
        "text-red-700",
      );
      expect(
        within(budget).getByText("0s left of 43m 12s"),
      ).toBeInTheDocument();
      expect(within(budget).queryByText("Budget exceeded")).toBeNull();
      expect(within(budget).queryByTestId("slo-budget-bar-fill")).toBeNull();
      expect(within(budget).getByRole("progressbar")).toHaveAttribute(
        "aria-valuetext",
        "No error budget remaining; at risk at 20% or less",
      );
    },
  );

  test.each([undefined, null, NaN, Infinity, -Infinity])(
    "unknown remaining percentage (%s) is not mistaken for a healthy or exhausted budget",
    (remainingPercentage: number | undefined | null) => {
      const slo: ServiceLevelObjective = buildSlo({
        errorBudgetTotalSeconds: 648,
        sloStatus: SloStatus.Healthy,
        lastEvaluatedAt: NOW,
      });
      Object.assign(slo, {
        errorBudgetRemainingPercentage: remainingPercentage,
      });

      render(
        <SloKpiStrip
          slo={slo}
          lowestEnabledBurnRateThreshold={null}
          now={NOW}
        />,
      );

      const budget: HTMLElement = getTile("slo-kpi-budget");
      expect(within(budget).getByTestId("empty-figure")).toHaveClass(
        "text-gray-400",
      );
      expect(within(budget).getByText("Not evaluated yet")).toBeInTheDocument();
      expect(budget).not.toHaveTextContent(/NaN|Infinity|window .* full/);
      expect(within(budget).queryByText("Budget exceeded")).toBeNull();
      expect(within(budget).queryByText("No budget left")).toBeNull();
      expect(within(budget).queryByTestId("slo-budget-bar-fill")).toBeNull();
      expect(within(budget).queryByTestId("slo-budget-bar-marker")).toBeNull();
      expect(within(budget).getByRole("progressbar")).not.toHaveAttribute(
        "aria-valuenow",
      );
    },
  );

  test.each([
    { percentage: 0.00001, label: "<0.1%", color: "text-amber-700" },
    { percentage: 15.555, label: "15.6%", color: "text-amber-700" },
    { percentage: 20, label: "20%", color: "text-amber-700" },
    { percentage: 20.04, label: "20%", color: "text-emerald-700" },
    { percentage: 100.4, label: "100%", color: "text-emerald-700" },
  ])(
    "$percentage percent has a readable $label headline while preserving its actual health and bar fill",
    ({
      percentage,
      label,
      color,
    }: {
      percentage: number;
      label: string;
      color: string;
    }) => {
      const slo: ServiceLevelObjective = buildSlo({
        errorBudgetRemainingPercentage: percentage,
        errorBudgetRemainingSeconds: (percentage * 2592) / 100,
        errorBudgetTotalSeconds: 2592,
        lastEvaluatedAt: NOW,
      });

      render(
        <SloKpiStrip
          slo={slo}
          lowestEnabledBurnRateThreshold={null}
          now={NOW}
        />,
      );

      const budget: HTMLElement = getTile("slo-kpi-budget");
      expect(within(budget).getByText(label)).toHaveClass(color);
      expect(within(budget).getByTestId("slo-budget-bar-fill")).toHaveStyle({
        width: `${Math.min(percentage, 100)}%`,
      });
      expect(within(budget).getByRole("progressbar")).toHaveAttribute(
        "aria-valuetext",
        `${label} of the error budget remaining; at risk at 20% or less`,
      );
      expect(within(budget).queryByText("No budget left")).toBeNull();
      expect(slo.errorBudgetRemainingPercentage).toBe(percentage);
    },
  );

  test.each([
    {
      percentage: -10,
      headline: "Budget exceeded",
      description: "Allowed downtime has been exceeded",
    },
    {
      percentage: 0,
      headline: "No budget left",
      description: "All allowed downtime has been used",
    },
    {
      percentage: 50,
      headline: "50%",
      description: "Remaining share of the allowed downtime",
    },
  ])(
    "a known $headline state remains explained when the duration is missing",
    ({
      percentage,
      headline,
      description,
    }: {
      percentage: number;
      headline: string;
      description: string;
    }) => {
      const slo: ServiceLevelObjective = buildSlo({
        errorBudgetRemainingPercentage: percentage,
        errorBudgetTotalSeconds: 2592,
        lastEvaluatedAt: NOW,
      });

      render(
        <SloKpiStrip
          slo={slo}
          lowestEnabledBurnRateThreshold={null}
          now={NOW}
        />,
      );

      const budget: HTMLElement = getTile("slo-kpi-budget");
      expect(within(budget).getByText(headline)).toBeInTheDocument();
      expect(within(budget).getByText(description)).toBeInTheDocument();
      expect(within(budget).queryByText("Not evaluated yet")).toBeNull();
      expect(budget).not.toHaveTextContent(/NaN|Infinity/);
    },
  );

  test.each([undefined, NaN, 0])(
    "an exceeded budget with no usable total (%s) still explains the measured overage",
    (totalSeconds: number | undefined) => {
      render(
        <SloKpiStrip
          slo={buildSlo({
            errorBudgetRemainingPercentage: -10,
            errorBudgetRemainingSeconds: -750,
            // exactOptionalPropertyTypes: "no total" is an absent key, not an explicit undefined.
            ...(totalSeconds === undefined
              ? {}
              : { errorBudgetTotalSeconds: totalSeconds }),
            lastEvaluatedAt: NOW,
          })}
          lowestEnabledBurnRateThreshold={null}
          now={NOW}
        />,
      );

      const budget: HTMLElement = getTile("slo-kpi-budget");
      expect(within(budget).getByText("Budget exceeded")).toBeInTheDocument();
      expect(
        within(budget).getByText("12m 30s over budget"),
      ).toBeInTheDocument();
      expect(budget).not.toHaveTextContent(
        /allowed|NaN|Infinity|window .* full/,
      );
    },
  );

  test("a young rolling window says so under the budget that is still growing", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({
          currentSliPercentage: 99.96,
          errorBudgetRemainingPercentage: 61.7,
          errorBudgetRemainingSeconds: 400,
          errorBudgetTotalSeconds: 648,
          currentBurnRate: 0.2,
          sloStatus: SloStatus.Healthy,
          lastEvaluatedAt: NOW,
        })}
        lowestEnabledBurnRateThreshold={2}
        now={NOW}
      />,
    );

    expect(
      within(getTile("slo-kpi-budget")).getByText(
        "6m 40s left of 10m 48s · window 25% full",
      ),
    ).toBeInTheDocument();
  });

  test.each([
    {
      label: "calendar month",
      windowType: SloWindowType.CalendarMonth,
      multiMonitorMode: SloMultiMonitorMode.AnyDown,
    },
    {
      label: "averaged monitor downtime",
      windowType: SloWindowType.Rolling,
      multiMonitorMode: SloMultiMonitorMode.MonitorSecondsAverage,
    },
  ])(
    "an exceeded budget for $label does not add a misleading rolling-window fill estimate",
    ({
      windowType,
      multiMonitorMode,
    }: {
      label: string;
      windowType: SloWindowType;
      multiMonitorMode: SloMultiMonitorMode;
    }) => {
      render(
        <SloKpiStrip
          slo={buildSlo({
            windowType,
            multiMonitorMode,
            errorBudgetRemainingPercentage: -100,
            errorBudgetRemainingSeconds: -648,
            errorBudgetTotalSeconds: 648,
            lastEvaluatedAt: NOW,
          })}
          lowestEnabledBurnRateThreshold={null}
          now={NOW}
        />,
      );

      const budget: HTMLElement = getTile("slo-kpi-budget");
      expect(within(budget).getByText("Budget exceeded")).toBeInTheDocument();
      expect(
        within(budget).getByText("10m 48s over budget · 10m 48s allowed"),
      ).toBeInTheDocument();
      expect(budget).not.toHaveTextContent("window 25% full");
    },
  );

  /*
   * Service hours (#1599): Monday to Friday, 09:00 to 17:00 are 40 of the
   * 168 hours of a week, so 30 days hold about 7.1 days of them.
   */
  test("an SLO of service hours has a runway of them, and no window that looks half empty", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({
          ...SERVICE_HOURS,
          currentSliPercentage: 99.95,
          errorBudgetRemainingPercentage: 50,
          errorBudgetRemainingSeconds: 306,
          errorBudgetTotalSeconds: 612,
          currentBurnRate: 2,
          sloStatus: SloStatus.Healthy,
          lastEvaluatedAt: NOW,
        })}
        lowestEnabledBurnRateThreshold={6}
        now={NOW}
      />,
    );

    expect(
      within(getTile("slo-kpi-budget")).getByText("5m 6s left of 10m 12s"),
    ).toBeInTheDocument();

    // 306s / (2 x 0.001) = 153,000s of service hours.
    const runway: HTMLElement = getTile("slo-kpi-runway");
    expect(within(runway).getByText("~1d 18h")).toBeInTheDocument();
    expect(
      within(runway).getByText(
        "Of service hours until exhausted, at the burn rate of the last 1h",
      ),
    ).toBeInTheDocument();
  });

  test("a full budget of service hours, spent at less than 1x, outlasts the window", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({
          ...SERVICE_HOURS,
          currentSliPercentage: 100,
          errorBudgetRemainingPercentage: 100,
          errorBudgetRemainingSeconds: 612,
          errorBudgetTotalSeconds: 612,
          currentBurnRate: 0.9,
          sloStatus: SloStatus.Healthy,
          lastEvaluatedAt: NOW,
        })}
        lowestEnabledBurnRateThreshold={6}
        now={NOW}
      />,
    );

    expect(
      within(getTile("slo-kpi-runway")).getByText("Sustainable"),
    ).toBeInTheDocument();
  });

  test("Monitor Seconds Average SLOs show no runway rather than a wrong one", () => {
    render(
      <SloKpiStrip
        slo={buildSlo({
          multiMonitorMode: SloMultiMonitorMode.MonitorSecondsAverage,
          currentSliPercentage: 99.95,
          errorBudgetRemainingPercentage: 50,
          errorBudgetRemainingSeconds: 5000,
          errorBudgetTotalSeconds: 10000,
          currentBurnRate: 1,
          lastEvaluatedAt: NOW,
        })}
        lowestEnabledBurnRateThreshold={2}
        now={NOW}
      />,
    );

    const runway: HTMLElement = getTile("slo-kpi-runway");
    expect(within(runway).getByTestId("empty-figure")).toHaveClass(
      "text-gray-400",
    );
    expect(
      within(runway).getByText(
        "Not projected when downtime is averaged across monitors",
      ),
    ).toBeInTheDocument();
  });
});

/*
 * A request SLO's headline numbers: the error budget is a count of failed
 * (or slow) requests, never a duration; the window fills as OneUptime
 * counts the older requests of its services; and the runway is projected
 * from the share of the budget left over the time its counts cover.
 */
describe("SloKpiStrip - a request SLO", () => {
  const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
  const COUNTED_UNTIL: Date = new Date("2026-09-15T11:55:00.000Z");

  const buildRequestSlo: BuildSloFunction = (
    overrides: Partial<ServiceLevelObjective>,
  ): ServiceLevelObjective => {
    return buildSlo({
      sliType: SliType.RequestSuccess,
      // Counted over the whole 30-day window.
      firstAccumulatedBucketStartAt: new Date(
        COUNTED_UNTIL.getTime() - 30 * DAY_IN_MS,
      ),
      lastAccumulatedBucketEndAt: COUNTED_UNTIL,
      lastEvaluatedAt: NOW,
      ...overrides,
    });
  };

  test("says its budget in failed requests, and a slow burn outlasts the window", () => {
    render(
      <SloKpiStrip
        slo={buildRequestSlo({
          currentSliPercentage: 99.96,
          errorBudgetRemainingPercentage: 60,
          errorBudgetRemainingEvents: 600,
          errorBudgetTotalEvents: 1000,
          currentBurnRate: 0.5,
          sloStatus: SloStatus.Healthy,
        })}
        lowestEnabledBurnRateThreshold={2}
        now={NOW}
      />,
    );

    const budget: HTMLElement = getTile("slo-kpi-budget");
    expect(within(budget).getByText("60%")).toHaveClass("text-emerald-700");
    expect(
      within(budget).getByText("600 of 1,000 failed requests left"),
    ).toBeInTheDocument();
    // Never a duration: a request SLO has no budget in time.
    expect(within(budget).queryByText(/left of/)).toBeNull();

    const runway: HTMLElement = getTile("slo-kpi-runway");
    expect(within(runway).getByText("Sustainable")).toBeInTheDocument();
  });

  test("a Request Latency SLO counts slow requests", () => {
    render(
      <SloKpiStrip
        slo={buildRequestSlo({
          sliType: SliType.RequestLatency,
          latencyThresholdInMilliseconds: 300,
          errorBudgetRemainingPercentage: 99.9,
          errorBudgetRemainingEvents: 999,
          errorBudgetTotalEvents: 1000,
          currentBurnRate: 0,
        })}
        lowestEnabledBurnRateThreshold={2}
        now={NOW}
      />,
    );

    expect(
      within(getTile("slo-kpi-budget")).getByText(
        "999 of 1,000 slow requests left",
      ),
    ).toBeInTheDocument();
  });

  test("a fast burn's runway is projected from the share left over the counted time", () => {
    render(
      <SloKpiStrip
        slo={buildRequestSlo({
          errorBudgetRemainingPercentage: 15,
          errorBudgetRemainingEvents: 150,
          errorBudgetTotalEvents: 1000,
          currentBurnRate: 14.4,
          sloStatus: SloStatus.AtRisk,
        })}
        lowestEnabledBurnRateThreshold={14.4}
        now={NOW}
      />,
    );

    // 15% of 0.1% of 30 days = 388.8s; / (14.4 x 0.001) = 27,000s.
    expect(within(getTile("slo-kpi-runway")).getByText("~7h 30m")).toHaveClass(
      "text-red-700",
    );
  });

  test("one that counts the requests of its service hours has a runway of them", () => {
    render(
      <SloKpiStrip
        slo={buildRequestSlo({
          ...SERVICE_HOURS,
          errorBudgetRemainingPercentage: 15,
          errorBudgetRemainingEvents: 150,
          errorBudgetTotalEvents: 1000,
          currentBurnRate: 2.4,
          sloStatus: SloStatus.AtRisk,
        })}
        lowestEnabledBurnRateThreshold={14.4}
        now={NOW}
      />,
    );

    // 15% of 0.1% of 30 days x 40/168 = 92.57s; / (2.4 x 0.001) = 38,571s.
    expect(
      within(getTile("slo-kpi-runway")).getByText("~10h 42m"),
    ).toBeInTheDocument();
  });

  test("an overspent budget says by how many requests, on the budget and the runway", () => {
    render(
      <SloKpiStrip
        slo={buildRequestSlo({
          sliType: SliType.RequestLatency,
          latencyThresholdInMilliseconds: 300,
          currentSliPercentage: 99.85,
          errorBudgetRemainingPercentage: -50,
          errorBudgetRemainingEvents: -500,
          errorBudgetTotalEvents: 1000,
          currentBurnRate: 3,
          sloStatus: SloStatus.BudgetExhausted,
        })}
        lowestEnabledBurnRateThreshold={14.4}
        now={NOW}
      />,
    );

    const budget: HTMLElement = getTile("slo-kpi-budget");
    expect(within(budget).getByText("Budget exceeded")).toHaveClass(
      "text-red-700",
    );
    expect(
      within(budget).getByText("500 slow requests over budget"),
    ).toBeInTheDocument();

    const runway: HTMLElement = getTile("slo-kpi-runway");
    expect(within(runway).getByText("Overspent")).toHaveClass("text-red-700");
    expect(
      within(runway).getByText("500 slow requests over budget"),
    ).toBeInTheDocument();
    expect(within(runway).queryByText(/downtime|\d+m \d+s/)).toBeNull();
  });

  test("while its older requests are still being counted, the budget says how much of the window they cover", () => {
    render(
      <SloKpiStrip
        slo={buildRequestSlo({
          firstAccumulatedBucketStartAt: new Date(
            COUNTED_UNTIL.getTime() - 6 * DAY_IN_MS,
          ),
          errorBudgetRemainingPercentage: 60,
          errorBudgetRemainingEvents: 120,
          errorBudgetTotalEvents: 200,
          currentBurnRate: 0.5,
        })}
        lowestEnabledBurnRateThreshold={2}
        now={NOW}
      />,
    );

    expect(
      within(getTile("slo-kpi-budget")).getByText(
        "120 of 200 failed requests left · window 20% full",
      ),
    ).toBeInTheDocument();
  });

  test("asserts nothing before its first evaluation", () => {
    render(
      <SloKpiStrip
        slo={buildRequestSlo({
          lastEvaluatedAt: undefined as unknown as Date,
          firstAccumulatedBucketStartAt: undefined as unknown as Date,
          lastAccumulatedBucketEndAt: undefined as unknown as Date,
        })}
        lowestEnabledBurnRateThreshold={2}
        now={NOW}
      />,
    );

    expect(
      within(getTile("slo-kpi-budget")).getAllByText("Not evaluated yet")
        .length,
    ).toBeGreaterThan(0);
    expect(
      within(getTile("slo-kpi-budget")).queryByText(/failed requests/),
    ).toBeNull();
  });
});
