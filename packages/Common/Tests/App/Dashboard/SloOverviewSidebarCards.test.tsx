import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import SloBurnRateRulesSummaryCard from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloBurnRateRulesSummaryCard";
import SloOverviewGettingStartedCard from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloOverviewGettingStartedCard";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import ServiceLevelObjectiveBurnRateRule from "../../../Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";

/*
 * The SLO overview's burn rate rules card and its getting-started card,
 * RENDERED: the rules against the current burn, and the calls to action a
 * brand-new SLO needs — each link pointing at the SLO page that actually
 * does the thing.
 */

const SLO_ID: ObjectID = new ObjectID("5f8b7c1e2d3a4b5c6d7e8f90");

afterEach(() => {
  cleanup();
});

type HrefFunction = (pageKey: PageMap) => string;

const hrefFor: HrefFunction = (pageKey: PageMap): string => {
  return RouteUtil.populateRouteParams(RouteMap[pageKey] as Route, {
    modelId: SLO_ID,
  }).toString();
};

type RenderInRouterFunction = (element: React.ReactElement) => void;

const renderInRouter: RenderInRouterFunction = (
  element: React.ReactElement,
): void => {
  render(<MemoryRouter>{element}</MemoryRouter>);
};

describe("SloBurnRateRulesSummaryCard", () => {
  type BuildRuleFunction = (
    overrides: Partial<ServiceLevelObjectiveBurnRateRule>,
  ) => ServiceLevelObjectiveBurnRateRule;

  let ruleCounter: number = 0;

  const buildRule: BuildRuleFunction = (
    overrides: Partial<ServiceLevelObjectiveBurnRateRule>,
  ): ServiceLevelObjectiveBurnRateRule => {
    ruleCounter += 1;
    const rule: ServiceLevelObjectiveBurnRateRule =
      new ServiceLevelObjectiveBurnRateRule();
    rule._id = `5f8b7c1e2d3a4b5c6d7e${(9000 + ruleCounter).toString()}`;
    rule.isEnabled = true;
    rule.shouldCreateAlert = false;
    rule.shouldCreateIncident = false;
    Object.assign(rule, overrides);
    return rule;
  };

  const rules: Array<ServiceLevelObjectiveBurnRateRule> = [
    buildRule({
      name: "Slow burn",
      burnRateThreshold: 6,
      longWindowInMinutes: 360,
      shortWindowInMinutes: 30,
      shouldCreateAlert: true,
    }),
    buildRule({
      name: "Fast burn",
      burnRateThreshold: 14.4,
      longWindowInMinutes: 60,
      shortWindowInMinutes: 5,
      shouldCreateAlert: true,
      shouldCreateIncident: true,
    }),
    buildRule({
      name: "Quiet",
      burnRateThreshold: 3,
      longWindowInMinutes: 240,
      shortWindowInMinutes: 20,
    }),
    buildRule({
      name: "Switched off",
      burnRateThreshold: 1,
      isEnabled: false,
    }),
  ];

  test("lists enabled rules fastest first, hiding and counting disabled ones", () => {
    renderInRouter(
      <SloBurnRateRulesSummaryCard
        sloId={SLO_ID}
        rules={rules}
        currentBurnRate={6}
        error=""
      />,
    );

    const rows: Array<HTMLElement> = screen.getAllByTestId("slo-burn-rule-row");

    expect(
      rows.map((row: HTMLElement) => {
        return row.querySelector("p")!.textContent;
      }),
    ).toEqual(["Fast burn", "Slow burn", "Quiet"]);
    expect(screen.queryByText("Switched off")).toBeNull();
    expect(
      screen.getByText(/1 disabled rule is not shown\./),
    ).toBeInTheDocument();
  });

  test("describes each rule's threshold, windows and outputs", () => {
    renderInRouter(
      <SloBurnRateRulesSummaryCard
        sloId={SLO_ID}
        rules={rules}
        currentBurnRate={6}
        error=""
      />,
    );

    const [fast, slow, quiet]: Array<HTMLElement> =
      screen.getAllByTestId("slo-burn-rule-row");

    expect(
      within(fast!).getByText("At 14.4× or faster over 1h and 5m"),
    ).toBeInTheDocument();
    expect(within(fast!).getByText("Declares incident")).toBeInTheDocument();
    expect(within(fast!).getByText("Raises alert")).toBeInTheDocument();

    expect(
      within(slow!).getByText("At 6× or faster over 6h and 30m"),
    ).toBeInTheDocument();
    expect(within(quiet!).getByText("Raises nothing")).toBeInTheDocument();
  });

  test("compares the current burn with each threshold, flagging those reached", () => {
    renderInRouter(
      <SloBurnRateRulesSummaryCard
        sloId={SLO_ID}
        rules={rules}
        currentBurnRate={6}
        error=""
      />,
    );

    const [fast, slow, quiet]: Array<HTMLElement> =
      screen.getAllByTestId("slo-burn-rule-row");

    // 6 / 14.4 = 42%; the burn is at or above the other two thresholds.
    expect(within(fast!).getByRole("progressbar")).toHaveAttribute(
      "aria-valuenow",
      "42",
    );
    expect(within(fast!).queryByText("At threshold")).toBeNull();
    expect(within(slow!).getByRole("progressbar")).toHaveAttribute(
      "aria-valuenow",
      "100",
    );
    expect(within(slow!).getByText("At threshold")).toBeInTheDocument();
    expect(within(quiet!).getByText("At threshold")).toBeInTheDocument();
    expect(within(fast!).getByText("6× now")).toBeInTheDocument();
  });

  /*
   * The last hour says nothing about a rule that looks back days: the
   * default slow-leak rule fires at 1x over 3 days, and any hour that burned
   * at all would fill its bar and read "At threshold".
   */
  test("does not compare the last hour with a rule that looks back more than 6 hours, and says so", () => {
    const slowLeak: ServiceLevelObjectiveBurnRateRule = buildRule({
      name: "Slow leak",
      burnRateThreshold: 1,
      longWindowInMinutes: 4320,
      shortWindowInMinutes: 360,
      shouldCreateAlert: true,
    });

    renderInRouter(
      <SloBurnRateRulesSummaryCard
        sloId={SLO_ID}
        rules={[rules[0]!, rules[1]!, slowLeak]}
        currentBurnRate={6}
        error=""
      />,
    );

    const [fast, slow, leak]: Array<HTMLElement> =
      screen.getAllByTestId("slo-burn-rule-row");

    expect(
      within(leak!).getByText("At 1× or faster over 3d and 6h"),
    ).toBeInTheDocument();
    expect(within(leak!).queryByRole("progressbar")).toBeNull();
    expect(within(leak!).queryByText("At threshold")).toBeNull();
    expect(within(leak!).queryByText("6× now")).toBeNull();
    expect(within(leak!).getByText("Raises alert")).toBeInTheDocument();

    // The page tiers are still compared.
    expect(within(fast!).getByRole("progressbar")).toBeInTheDocument();
    expect(within(slow!).getByText("At threshold")).toBeInTheDocument();

    expect(
      screen.getByText(
        /Rules that look back more than 6h are not compared with it\./,
      ),
    ).toBeInTheDocument();
  });

  test("says nothing about uncompared rules when every rule is compared", () => {
    renderInRouter(
      <SloBurnRateRulesSummaryCard
        sloId={SLO_ID}
        rules={rules}
        currentBurnRate={6}
        error=""
      />,
    );

    expect(screen.queryByText(/are not compared with it/)).toBeNull();
  });

  test("a rule of exactly 6 hours is still compared", () => {
    renderInRouter(
      <SloBurnRateRulesSummaryCard
        sloId={SLO_ID}
        rules={[
          buildRule({
            name: "Six hours",
            burnRateThreshold: 2,
            longWindowInMinutes: 360,
            shortWindowInMinutes: 30,
          }),
        ]}
        currentBurnRate={2}
        error=""
      />,
    );

    expect(screen.getByRole("progressbar")).toBeInTheDocument();
    expect(screen.getByText("At threshold")).toBeInTheDocument();
  });

  test("an unevaluated burn shows a dash and flags nothing", () => {
    renderInRouter(
      <SloBurnRateRulesSummaryCard
        sloId={SLO_ID}
        rules={rules}
        currentBurnRate={null}
        error=""
      />,
    );

    expect(screen.queryByText("At threshold")).toBeNull();
    expect(screen.getAllByText("—")).toHaveLength(3);
  });

  test("links to the rules page", () => {
    renderInRouter(
      <SloBurnRateRulesSummaryCard
        sloId={SLO_ID}
        rules={rules}
        currentBurnRate={1}
        error=""
      />,
    );

    expect(screen.getByRole("link", { name: "Manage" })).toHaveAttribute(
      "href",
      hrefFor(PageMap.SLO_VIEW_BURN_RATE_RULES),
    );
  });

  test("with only disabled rules it warns that nothing alerts", () => {
    renderInRouter(
      <SloBurnRateRulesSummaryCard
        sloId={SLO_ID}
        rules={[rules[3]!]}
        currentBurnRate={1}
        error=""
      />,
    );

    const empty: HTMLElement = screen.getByTestId("slo-burn-rules-empty");
    expect(empty).toHaveTextContent("No enabled burn rate rules");
    expect(empty).toHaveTextContent(
      "This SLO has 1 disabled rule, so nothing alerts when it burns its error budget too fast.",
    );
    expect(
      within(empty).getByRole("link", { name: "Review rules" }),
    ).toHaveAttribute("href", hrefFor(PageMap.SLO_VIEW_BURN_RATE_RULES));
  });

  test("with no rules at all it invites adding one", () => {
    renderInRouter(
      <SloBurnRateRulesSummaryCard
        sloId={SLO_ID}
        rules={[]}
        currentBurnRate={1}
        error=""
      />,
    );

    expect(screen.getByRole("link", { name: "Add a rule" })).toHaveAttribute(
      "href",
      hrefFor(PageMap.SLO_VIEW_BURN_RATE_RULES),
    );
  });

  test("a failed rule lookup says so instead of claiming there are none", () => {
    renderInRouter(
      <SloBurnRateRulesSummaryCard
        sloId={SLO_ID}
        rules={[]}
        currentBurnRate={1}
        error="Could not load rules."
      />,
    );

    expect(screen.getByText("Could not load rules.")).toBeInTheDocument();
    expect(screen.queryByTestId("slo-burn-rules-empty")).toBeNull();
  });
});

describe("SloOverviewGettingStartedCard", () => {
  test("offers both ways to attach monitors, each linking to its page", () => {
    renderInRouter(
      <SloOverviewGettingStartedCard
        sloId={SLO_ID}
        enabledBurnRateRuleCount={2}
      />,
    );

    expect(
      screen.getByRole("heading", { name: "Choose what this SLO measures" }),
    ).toBeInTheDocument();

    const ruleOption: HTMLElement = screen.getByTestId(
      "slo-getting-started-option-rule",
    );
    expect(
      within(ruleOption).getByRole("link", { name: "Create a monitor rule" }),
    ).toHaveAttribute("href", hrefFor(PageMap.SLO_VIEW_MONITOR_RULES));

    const manualOption: HTMLElement = screen.getByTestId(
      "slo-getting-started-option-manual",
    );
    expect(
      within(manualOption).getByRole("link", { name: "Add monitors" }),
    ).toHaveAttribute("href", hrefFor(PageMap.SLO_VIEW_MONITORS));

    expect(
      screen.getByRole("link", { name: "Review burn rate rules" }),
    ).toHaveAttribute("href", hrefFor(PageMap.SLO_VIEW_BURN_RATE_RULES));
  });

  test("says how many burn rate rules are ready, or that none is", () => {
    renderInRouter(
      <SloOverviewGettingStartedCard
        sloId={SLO_ID}
        enabledBurnRateRuleCount={2}
      />,
    );
    expect(
      screen.getByText(/^2 burn rate rules are ready to alert/),
    ).toBeInTheDocument();
    cleanup();

    renderInRouter(
      <SloOverviewGettingStartedCard
        sloId={SLO_ID}
        enabledBurnRateRuleCount={1}
      />,
    );
    expect(
      screen.getByText(/^1 burn rate rule is ready to alert/),
    ).toBeInTheDocument();
    cleanup();

    renderInRouter(
      <SloOverviewGettingStartedCard
        sloId={SLO_ID}
        enabledBurnRateRuleCount={0}
      />,
    );
    expect(
      screen.getByText(
        "No burn rate rule is enabled yet, so nothing will alert when the budget burns too fast.",
      ),
    ).toBeInTheDocument();
  });

  test("tells a new SLO when its numbers will arrive", () => {
    renderInRouter(
      <SloOverviewGettingStartedCard
        sloId={SLO_ID}
        enabledBurnRateRuleCount={0}
      />,
    );

    expect(
      screen.getByText(/OneUptime evaluates SLOs every 5 minutes\./),
    ).toBeInTheDocument();
  });
});
