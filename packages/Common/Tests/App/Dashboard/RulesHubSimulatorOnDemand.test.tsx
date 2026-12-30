import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  configure,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { ComponentProps, FunctionComponent } from "react";
import CappedListServer, {
  CappedListCall,
  namesSortingFirst,
} from "./CappedListServer";
import AlertRulesHub from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertRulesHub";
import IncidentRulesHub from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentRulesHub";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import AlertLabelRule from "../../../Models/DatabaseModels/AlertLabelRule";
import AlertOwnerRule from "../../../Models/DatabaseModels/AlertOwnerRule";
import AlertPrivacyRule from "../../../Models/DatabaseModels/AlertPrivacyRule";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentLabelRule from "../../../Models/DatabaseModels/IncidentLabelRule";
import IncidentOnCallRule from "../../../Models/DatabaseModels/IncidentOnCallRule";
import IncidentOwnerRule from "../../../Models/DatabaseModels/IncidentOwnerRule";
import IncidentPrivacyRule from "../../../Models/DatabaseModels/IncidentPrivacyRule";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import Route from "../../../Types/API/Route";
import MultiSearch from "../../../Types/BaseDatabase/MultiSearch";
import Search from "../../../Types/BaseDatabase/Search";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * A RULES HUB READS ITS SIMULATOR'S DATA WHEN THE SIMULATOR IS USED (#12434).
 *
 * Incidents and Alerts > Settings > All Rules & Simulator read, on every
 * visit, every monitor of the project with its description and a join of
 * its labels, every label and every severity - for a dry-run picker nobody
 * might open. On a large project that was several MB and a heavy query a
 * visit, and a list stops at 10,000: a monitor after the first 10,000 by
 * name could not be picked, so the simulator was silently short.
 *
 * Now a hub reads its rules alone. Its simulator's severities are read the
 * first time its tab opens (a click, or a ?tab= link), through the
 * reference-data cache. Its Monitor and Labels pickers search the server
 * as they are opened, 50 at a time, and the one monitor picked is read by
 * its id with what the rules match on: its name, description and labels.
 *
 * The server is faked whole (CappedListServer): a project of 10,051
 * monitors and 10,051 labels, the ones simulated named to sort after the
 * first 10,050 of each.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

/*
 * A search sorts the whole project, more than 10,000 rows: on a loaded
 * machine that outlasts the default second of waiting.
 */
configure({ asyncUtilTimeout: 10000 });
jest.setTimeout(30000);

const PROJECT_ID: ObjectID = new ObjectID(
  "5e1ec700-0000-4000-8000-000000012434",
);
const CHECKOUT_MONITOR_ID: string = "c4ec0000-0000-4000-8000-000000012434";
const TIER_ZERO_LABEL_ID: string = "1abe1000-0000-4000-8000-000000012434";
const CRITICAL_ID: string = "5e5e0000-0000-4000-8000-000000012434";
const MINOR_ID: string = "5e5e0000-0000-4000-8000-000000012435";

// More than a list returns, all named to sort before the ones simulated.
const BEFORE_THE_SIMULATED: number = LIMIT_PER_PROJECT + 50;

// The most a picker's search reads at a time (EntityDropdown).
const SEARCH_PAGE_SIZE: number = 50;

type HubPage = FunctionComponent<ComponentProps<typeof IncidentRulesHub>>;

interface ItemRead {
  modelType: unknown;
  id: string;
  select: Record<string, unknown>;
}

let server: CappedListServer;
let monitorsById: Map<string, Monitor>;
let itemReads: Array<ItemRead>;
// When set as a read of one monitor starts, the read waits for it.
let monitorReadGate: Promise<void> | null;
let isMonitorReadFailing: boolean;

function makeLabel(id: string, name: string): Label {
  const label: Label = new Label();
  label._id = id;
  label.name = name;
  return label;
}

function makePolicy(name: string): OnCallDutyPolicy {
  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy._id = ObjectID.generate().toString();
  policy.name = name;
  return policy;
}

function installServer(): void {
  server = new CappedListServer();

  const monitors: Array<Monitor> = server.add(Monitor, [
    ...namesSortingFirst(BEFORE_THE_SIMULATED).map(
      (name: string): Record<string, unknown> => {
        return { _id: ObjectID.generate().toString(), name: name };
      },
    ),
    {
      _id: CHECKOUT_MONITOR_ID,
      name: "Checkout API",
      description: "Takes card payments",
      monitorType: MonitorType.API,
      labels: [makeLabel(TIER_ZERO_LABEL_ID, "tier-0")],
    },
  ]);

  monitorsById = new Map<string, Monitor>(
    monitors.map((monitor: Monitor): [string, Monitor] => {
      return [String(monitor._id), monitor];
    }),
  );

  server.add(Label, [
    ...namesSortingFirst(BEFORE_THE_SIMULATED, "LB").map(
      (name: string): Record<string, unknown> => {
        return { _id: ObjectID.generate().toString(), name: name };
      },
    ),
    { _id: TIER_ZERO_LABEL_ID, name: "tier-0" },
  ]);

  // Listed top first by their order, as the severity pages keep them.
  server.add(IncidentSeverity, [
    { _id: MINOR_ID, name: "Minor", order: 2 },
    { _id: CRITICAL_ID, name: "Critical", order: 1 },
    {
      _id: ObjectID.generate().toString(),
      name: "Retired",
      order: 3,
      isArchived: true,
    },
  ]);
  server.add(AlertSeverity, [
    { _id: MINOR_ID, name: "Low", order: 2 },
    { _id: CRITICAL_ID, name: "High", order: 1 },
  ]);

  /*
   * Three on-call rules: one pages for a monitor labelled tier-0, which
   * only a read of the picked monitor knows; one for a monitor named
   * Checkout, which its picker names; one for a sample labelled tier-0.
   */
  server.add(IncidentOnCallRule, [
    {
      _id: ObjectID.generate().toString(),
      name: "Page checkout on-call",
      isEnabled: true,
      monitorLabels: [makeLabel(TIER_ZERO_LABEL_ID, "tier-0")],
      onCallDutyPolicies: [makePolicy("Checkout on-call")],
    },
    {
      _id: ObjectID.generate().toString(),
      name: "Page payments on-call",
      isEnabled: true,
      monitorNamePattern: "Checkout*",
      onCallDutyPolicies: [makePolicy("Payments on-call")],
    },
    {
      _id: ObjectID.generate().toString(),
      name: "Page tier-0 on-call",
      isEnabled: true,
      incidentLabels: [makeLabel(TIER_ZERO_LABEL_ID, "tier-0")],
      onCallDutyPolicies: [makePolicy("Tier-0 on-call")],
    },
  ]);

  server.install();

  itemReads = [];
  monitorReadGate = null;
  isMonitorReadFailing = false;

  jest.spyOn(ModelAPI, "getItem").mockImplementation((async (options: {
    modelType: unknown;
    id: ObjectID;
    select: Record<string, unknown>;
  }): Promise<BaseModel | null> => {
    itemReads.push({
      modelType: options.modelType,
      id: options.id.toString(),
      select: options.select,
    });

    if (monitorReadGate) {
      await monitorReadGate;
    }

    if (isMonitorReadFailing) {
      throw new Error("The monitor could not be read.");
    }

    if (options.modelType !== Monitor) {
      return null;
    }

    return monitorsById.get(options.id.toString()) || null;
  }) as never);

  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
}

beforeEach(() => {
  window.history.replaceState({}, "", "/");
  ModelListCache.invalidateAll();
  installServer();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function renderHub(Page: HubPage): Promise<void> {
  await act(async () => {
    render(
      <Page
        pageRoute={new Route("/dashboard/project/settings/rules")}
        currentProject={null}
        hasPaymentMethod={true}
      />,
    );
  });

  await screen.findByRole("tab", { name: "Rule Simulator" });
}

async function openTab(name: string): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByRole("tab", { name: name }));
  });
}

function readsOf(modelType: { new (): BaseModel }): Array<CappedListCall> {
  return [...server.callsFor(modelType)];
}

// The text a search asked the server for, whichever way it asked.
function searchedText(call: CappedListCall): string | null {
  for (const condition of Object.values(call.query)) {
    if (condition instanceof Search || condition instanceof MultiSearch) {
      return String(condition.value);
    }
  }

  return null;
}

// What the simulated outcome says under one of its headings.
function outcome(heading: string): string {
  const results: HTMLElement = screen.getByTestId("rule-simulation-results");
  const term: HTMLElement = within(results).getByText(heading);

  return term.nextElementSibling?.textContent || "";
}

// What the simulated outcome says the sample pages.
function pagedPolicies(): string {
  return outcome("On-Call Policies");
}

async function searchPicker(testId: string, text: string): Promise<void> {
  const picker: HTMLElement = screen.getByTestId(testId);

  await act(async () => {
    fireEvent.focus(picker);
    fireEvent.change(picker, { target: { value: text } });
  });
}

async function pick(name: RegExp): Promise<void> {
  const option: HTMLElement = await screen.findByRole("option", {
    name: name,
  });

  await act(async () => {
    fireEvent.click(option);
  });
}

function runButton(): HTMLElement {
  return screen.getByRole("button", { name: "Run Simulation" });
}

async function runSimulation(): Promise<void> {
  await waitFor(() => {
    expect(runButton()).not.toBeDisabled();
  });

  await act(async () => {
    fireEvent.click(runButton());
  });

  await screen.findByTestId("rule-simulation-results");
}

const HUBS: Array<{
  kind: string;
  Page: HubPage;
  severityModel: { new (): BaseModel };
  ruleModel: { new (): BaseModel };
}> = [
  {
    kind: "incident",
    Page: IncidentRulesHub,
    severityModel: IncidentSeverity,
    ruleModel: IncidentPrivacyRule,
  },
  {
    kind: "alert",
    Page: AlertRulesHub,
    severityModel: AlertSeverity,
    ruleModel: AlertPrivacyRule,
  },
];

describe.each(HUBS)("the $kind rules hub", (hub: (typeof HUBS)[number]) => {
  test("opening it reads its rules, and nothing its simulator offers", async () => {
    await renderHub(hub.Page);

    // It read its rules.
    expect(readsOf(hub.ruleModel)).toHaveLength(1);

    // Not a monitor, a label or a severity: the simulator is not open.
    expect(readsOf(Monitor)).toHaveLength(0);
    expect(readsOf(Label)).toHaveLength(0);
    expect(readsOf(hub.severityModel)).toHaveLength(0);
    expect(itemReads).toHaveLength(0);
  });

  test("the simulator's first opening reads the severities once, and no monitor", async () => {
    await renderHub(hub.Page);
    await openTab("Rule Simulator");

    await waitFor(() => {
      expect(readsOf(hub.severityModel)).toHaveLength(1);
    });

    const read: CappedListCall = readsOf(hub.severityModel)[0]!;

    // The live severities, top first.
    expect(read.query["isArchived"]).toBe(false);
    expect({ ...read.sort }).toEqual({ order: SortOrder.Ascending });
    expect({ ...read.select }).toEqual({ _id: true, name: true });

    // Opened again: nothing read again.
    await openTab("Execution Order");
    await openTab("Rule Simulator");

    expect(readsOf(hub.severityModel)).toHaveLength(1);

    // Its pickers have not been opened: no monitor and no label is read.
    expect(readsOf(Monitor)).toHaveLength(0);
    expect(readsOf(Label)).toHaveLength(0);
    expect(itemReads).toHaveLength(0);
  });

  test("a hub opened again within the minute takes its severities from the cache", async () => {
    await renderHub(hub.Page);
    await openTab("Rule Simulator");

    await waitFor(() => {
      expect(readsOf(hub.severityModel)).toHaveLength(1);
    });

    cleanup();

    await renderHub(hub.Page);
    await openTab("Rule Simulator");

    expect(readsOf(hub.severityModel)).toHaveLength(1);
  });

  test("a link to the simulator's tab reads the severities as the hub opens, and still no monitor", async () => {
    window.history.replaceState({}, "", "/?tab=rule-simulator");

    await renderHub(hub.Page);

    await waitFor(() => {
      expect(readsOf(hub.severityModel)).toHaveLength(1);
    });

    expect(screen.getByTestId("rule-sim-monitor")).toBeInTheDocument();
    expect(readsOf(Monitor)).toHaveLength(0);
  });
});

describe("the simulator's severity picker", () => {
  test("offers the live severities, top first", async () => {
    await renderHub(IncidentRulesHub);
    await openTab("Rule Simulator");

    await waitFor(() => {
      expect(readsOf(IncidentSeverity)).toHaveLength(1);
    });

    const box: HTMLElement = document.getElementById(
      "rule-sim-severity",
    ) as HTMLElement;

    await act(async () => {
      fireEvent.keyDown(within(box).getByRole("combobox"), {
        key: "ArrowDown",
      });
    });

    expect(
      screen.getAllByRole("option").map((option: HTMLElement): string => {
        return option.textContent || "";
      }),
    ).toEqual(["Critical", "Minor"]);
  });
});

describe("the simulator, on a project of more than 10,000 monitors", () => {
  test("its monitor picker finds one past the first 10,000 by name, reading at most 50 at a time", async () => {
    await renderHub(IncidentRulesHub);
    await openTab("Rule Simulator");

    await searchPicker("rule-sim-monitor", "Checkout");

    await screen.findByRole("option", { name: /Checkout API/ });

    const reads: Array<CappedListCall> = readsOf(Monitor);

    // Never the project's whole list: a page of a search at a time.
    expect(reads.length).toBeGreaterThan(0);
    for (const read of reads) {
      expect(read.limit).toBeLessThanOrEqual(SEARCH_PAGE_SIZE);
    }

    expect(reads.map(searchedText)).toContain("Checkout");
  });

  test("the monitor picked is read alone, with its labels, and the rules on its labels and name match", async () => {
    await renderHub(IncidentRulesHub);
    await openTab("Rule Simulator");

    await searchPicker("rule-sim-monitor", "Checkout");
    await pick(/Checkout API/);

    // That one monitor, by its id, with what the rules match on.
    await waitFor(() => {
      expect(itemReads).toHaveLength(1);
    });
    expect(itemReads[0]!.modelType).toBe(Monitor);
    expect(itemReads[0]!.id).toBe(CHECKOUT_MONITOR_ID);
    expect({ ...itemReads[0]!.select }).toEqual({
      _id: true,
      name: true,
      description: true,
      monitorType: true,
      labels: { _id: true },
    });

    await runSimulation();

    // tier-0 is the monitor's label, read with it; its name says Checkout.
    expect(pagedPolicies()).toBe("Checkout on-call, Payments on-call");
  });

  test("a monitor that cannot be read is simulated by the name it was picked by", async () => {
    isMonitorReadFailing = true;

    await renderHub(IncidentRulesHub);
    await openTab("Rule Simulator");

    await searchPicker("rule-sim-monitor", "Checkout");
    await pick(/Checkout API/);

    await waitFor(() => {
      expect(itemReads).toHaveLength(1);
    });

    await runSimulation();

    // Its labels are unknown; its name is the one the picker showed.
    expect(pagedPolicies()).toBe("Payments on-call");
  });

  test("Run Simulation waits for the picked monitor's read, and a read that lands after Reset is dropped", async () => {
    let openGate: () => void = (): void => {};

    await renderHub(IncidentRulesHub);
    await openTab("Rule Simulator");

    // An empty sample first: nothing pages, and Reset is offered.
    await runSimulation();
    expect(pagedPolicies()).toBe("None");

    monitorReadGate = new Promise<void>((resolve: () => void) => {
      openGate = resolve;
    });

    await searchPicker("rule-sim-monitor", "Checkout");
    await pick(/Checkout API/);

    await waitFor(() => {
      expect(itemReads).toHaveLength(1);
    });

    // Its labels are still being read: the run waits for them.
    expect(runButton()).toBeDisabled();

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Reset" }));
    });

    // The read lands after the reset, and is dropped.
    await act(async () => {
      openGate();
    });

    expect(screen.getByTestId("rule-sim-monitor")).toHaveValue("");

    await runSimulation();
    expect(pagedPolicies()).toBe("None");
  });

  test("its labels picker finds a label past the first 10,000, and a rule on the sample's labels matches", async () => {
    await renderHub(IncidentRulesHub);
    await openTab("Rule Simulator");

    await searchPicker("rule-sim-labels", "tier");
    await pick(/tier-0/);

    const reads: Array<CappedListCall> = readsOf(Label);

    expect(reads.length).toBeGreaterThan(0);
    for (const read of reads) {
      expect(read.limit).toBeLessThanOrEqual(SEARCH_PAGE_SIZE);
      // An archived label is never offered.
      expect(read.query["isArchived"]).toBe(false);
    }

    expect(reads.map(searchedText)).toContain("tier");

    await runSimulation();

    expect(pagedPolicies()).toBe("Tier-0 on-call");
  });

  /*
   * Label rules can be for one type of monitor (#13775), as alert grouping
   * rules could already: the hub reads that setting, and the picked
   * monitor's type, so a rule for another type is not said to match.
   */
  test.each([
    { kind: "incident", Page: IncidentRulesHub, ruleModel: IncidentLabelRule },
    { kind: "alert", Page: AlertRulesHub, ruleModel: AlertLabelRule },
  ])(
    "a label rule for one type of monitor labels the $kind of a monitor of that type alone",
    async ({
      Page,
      ruleModel,
    }: {
      Page: HubPage;
      ruleModel: { new (): BaseModel };
    }) => {
      server.add(ruleModel, [
        {
          _id: ObjectID.generate().toString(),
          name: "Certificates",
          isEnabled: true,
          monitorType: MonitorType.SSLCertificate,
          labelsToAdd: [makeLabel(ObjectID.generate().toString(), "tls")],
        },
        {
          _id: ObjectID.generate().toString(),
          name: "APIs",
          isEnabled: true,
          monitorType: MonitorType.API,
          labelsToAdd: [makeLabel(ObjectID.generate().toString(), "http")],
        },
      ]);

      await renderHub(Page);

      expect(readsOf(ruleModel)[0]!.select["monitorType"]).toBe(true);

      await openTab("Rule Simulator");
      await searchPicker("rule-sim-monitor", "Checkout");
      await pick(/Checkout API/);
      await runSimulation();

      expect(outcome("Labels Added")).toBe("http");
    },
  );

  // And so can owner and privacy rules (#22162).
  test.each([
    {
      rule: "incident owner",
      Page: IncidentRulesHub,
      model: IncidentOwnerRule,
    },
    {
      rule: "incident privacy",
      Page: IncidentRulesHub,
      model: IncidentPrivacyRule,
    },
    { rule: "alert owner", Page: AlertRulesHub, model: AlertOwnerRule },
    { rule: "alert privacy", Page: AlertRulesHub, model: AlertPrivacyRule },
  ])(
    "an $rule rule for one type of monitor matches a monitor of that type alone",
    async ({
      Page,
      model,
    }: {
      Page: HubPage;
      model: { new (): BaseModel };
    }) => {
      const certificatesId: string = ObjectID.generate().toString();
      const apisId: string = ObjectID.generate().toString();

      server.add(model, [
        {
          _id: certificatesId,
          name: "Certificates",
          isEnabled: true,
          monitorType: MonitorType.SSLCertificate,
        },
        {
          _id: apisId,
          name: "APIs",
          isEnabled: true,
          monitorType: MonitorType.API,
        },
      ]);

      await renderHub(Page);
      await openTab("Rule Simulator");
      await searchPicker("rule-sim-monitor", "Checkout");
      await pick(/Checkout API/);
      await runSimulation();

      expect(
        within(screen.getByTestId(`sim-rule-${certificatesId}`)).getByText(
          "Not matched",
        ),
      ).toBeInTheDocument();
      expect(
        within(screen.getByTestId(`sim-rule-${apisId}`)).getByText("Matched"),
      ).toBeInTheDocument();
    },
  );

  test("an alert grouping rule for another type of monitor groups nothing", async () => {
    const certificatesId: string = ObjectID.generate().toString();
    const everythingElseId: string = ObjectID.generate().toString();

    server.add(AlertGroupingRule, [
      {
        _id: certificatesId,
        name: "Certificates",
        isEnabled: true,
        priority: 1,
        monitorType: MonitorType.SSLCertificate,
      },
      {
        _id: everythingElseId,
        name: "Everything else",
        isEnabled: true,
        priority: 2,
      },
    ]);

    await renderHub(AlertRulesHub);
    await openTab("Rule Simulator");
    await searchPicker("rule-sim-monitor", "Checkout");
    await pick(/Checkout API/);
    await runSimulation();

    expect(
      within(screen.getByTestId(`sim-rule-${certificatesId}`)).getByText(
        "Not matched",
      ),
    ).toBeInTheDocument();
    expect(
      within(screen.getByTestId(`sim-rule-${everythingElseId}`)).getByText(
        "Matched",
      ),
    ).toBeInTheDocument();
  });
});
