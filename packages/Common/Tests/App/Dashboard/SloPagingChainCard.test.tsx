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
import React from "react";
import { MemoryRouter } from "react-router-dom";
import SloPagingChainCard, {
  SLO_PAGING_CHAIN_BREAK_TEST_ID,
  SLO_PAGING_CHAIN_POLICIES_TEST_ID,
  SloPagingChainSummary,
  summarizeSloPagingChain,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloPagingChainCard";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import ServiceLevelObjectiveBurnRateRule from "../../../Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import ObjectID from "../../../Types/ObjectID";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const SLO_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");

function makePolicy(id: string, name: string): OnCallDutyPolicy {
  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy._id = id;
  policy.name = name;
  return policy;
}

function makeRule(data: {
  name: string;
  isEnabled?: boolean;
  shouldCreateAlert?: boolean;
  shouldCreateIncident?: boolean;
  onCallDutyPolicies?: Array<OnCallDutyPolicy>;
  incidentOnCallDutyPolicies?: Array<OnCallDutyPolicy>;
}): ServiceLevelObjectiveBurnRateRule {
  const rule: ServiceLevelObjectiveBurnRateRule =
    new ServiceLevelObjectiveBurnRateRule();
  rule._id = ObjectID.generate().toString();
  rule.name = data.name;
  rule.isEnabled = data.isEnabled ?? true;
  rule.shouldCreateAlert = data.shouldCreateAlert ?? true;
  rule.shouldCreateIncident = data.shouldCreateIncident ?? false;

  if (data.onCallDutyPolicies) {
    rule.onCallDutyPolicies = data.onCallDutyPolicies;
  }

  if (data.incidentOnCallDutyPolicies) {
    rule.incidentOnCallDutyPolicies = data.incidentOnCallDutyPolicies;
  }

  return rule;
}

beforeEach(() => {
  window.history.pushState(
    {},
    "",
    `/dashboard/${PROJECT_ID}/slos/${SLO_ID.toString()}`,
  );
});

afterEach(() => {
  cleanup();
});

describe("summarizeSloPagingChain", () => {
  test("deduplicates on-call policies across enabled alert and incident burn rate rules and ignores disabled rules", () => {
    const primary: OnCallDutyPolicy = makePolicy("p-1", "Primary SRE");
    const secondary: OnCallDutyPolicy = makePolicy(
      "p-2",
      "Checkout Escalation",
    );
    const ignored: OnCallDutyPolicy = makePolicy("p-3", "Disabled Policy");

    const summary: SloPagingChainSummary = summarizeSloPagingChain([
      makeRule({
        name: "Fast burn",
        shouldCreateAlert: true,
        onCallDutyPolicies: [primary],
      }),
      makeRule({
        name: "Slow burn",
        shouldCreateAlert: true,
        shouldCreateIncident: true,
        onCallDutyPolicies: [primary],
        incidentOnCallDutyPolicies: [primary, secondary],
      }),
      makeRule({
        name: "Disabled rule",
        isEnabled: false,
        shouldCreateAlert: true,
        onCallDutyPolicies: [ignored],
      }),
    ]);

    expect(summary).toEqual({
      enabledRuleCount: 2,
      alertingRuleCount: 2,
      opensAlert: true,
      declaresIncident: true,
      onCallPolicyNames: ["Primary SRE", "Checkout Escalation"],
    });
  });
});

describe("SloPagingChainCard", () => {
  test("shows what opens and every paged on-call policy when the chain is wired", () => {
    const primary: OnCallDutyPolicy = makePolicy("p-1", "Primary SRE");
    const escalation: OnCallDutyPolicy = makePolicy("p-2", "Payments On-Call");

    render(
      <MemoryRouter>
        <SloPagingChainCard
          sloId={SLO_ID}
          rules={[
            makeRule({
              name: "Fast burn",
              shouldCreateAlert: true,
              shouldCreateIncident: true,
              onCallDutyPolicies: [primary],
              incidentOnCallDutyPolicies: [escalation],
            }),
          ]}
          error=""
        />
      </MemoryRouter>,
    );

    expect(
      screen.getByRole("heading", { name: "When this burns fast" }),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "Enabled burn rate rules raise alerts and declare incidents.",
      ),
    ).toBeInTheDocument();

    const policies: HTMLElement = screen.getByTestId(
      SLO_PAGING_CHAIN_POLICIES_TEST_ID,
    );

    expect(within(policies).getByText("Primary SRE")).toBeInTheDocument();
    expect(within(policies).getByText("Payments On-Call")).toBeInTheDocument();
    expect(screen.queryByTestId(SLO_PAGING_CHAIN_BREAK_TEST_ID)).toBeNull();
  });

  test("flags a chain break when burn rate rules open alerts with no on-call policy attached", () => {
    render(
      <MemoryRouter>
        <SloPagingChainCard
          sloId={SLO_ID}
          rules={[
            makeRule({
              name: "Fast burn",
              shouldCreateAlert: true,
              onCallDutyPolicies: [],
            }),
          ]}
          error=""
        />
      </MemoryRouter>,
    );

    const breakWarning: HTMLElement = screen.getByTestId(
      SLO_PAGING_CHAIN_BREAK_TEST_ID,
    );

    expect(
      within(breakWarning).getByText(
        "No on-call policy is attached to your burn rate rules — alerts will open without paging anyone.",
      ),
    ).toBeInTheDocument();
    expect(
      within(breakWarning).getByRole("link", {
        name: "Attach an on-call policy",
      }),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/slos/${SLO_ID.toString()}/burn-rate-rules`,
    );
  });

  test("flags a chain break when no burn rate rules are enabled", () => {
    render(
      <MemoryRouter>
        <SloPagingChainCard
          sloId={SLO_ID}
          rules={[makeRule({ name: "Fast burn", isEnabled: false })]}
          error=""
        />
      </MemoryRouter>,
    );

    const breakWarning: HTMLElement = screen.getByTestId(
      SLO_PAGING_CHAIN_BREAK_TEST_ID,
    );

    expect(
      within(breakWarning).getByText(
        "No burn rate rules are enabled, so burning through the error budget will not alert or page anyone.",
      ),
    ).toBeInTheDocument();
    expect(
      within(breakWarning).getByRole("link", {
        name: "Configure burn rate rules",
      }),
    ).toBeInTheDocument();
  });

  test("shows an error instead of a false break when burn rate rules failed to load", () => {
    render(
      <MemoryRouter>
        <SloPagingChainCard
          sloId={SLO_ID}
          rules={[]}
          error="Could not load burn rate rules."
        />
      </MemoryRouter>,
    );

    expect(
      screen.getByText("Could not load burn rate rules."),
    ).toBeInTheDocument();
    expect(screen.queryByTestId(SLO_PAGING_CHAIN_BREAK_TEST_ID)).toBeNull();
  });
});
