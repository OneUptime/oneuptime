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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

const getListMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      create: (...args: Array<any>) => {
        return createMock(...args);
      },
    },
  };
});

import { OwnersChange } from "../../../../App/FeatureSet/Dashboard/src/Components/Owners/AddOwners";
import { ADD_OWNERS_TEXT_BUTTON_CLASS_NAME } from "../../../../App/FeatureSet/Dashboard/src/Components/Owners/AddOwnersPopup";
import { ResourceOwnerEntry } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/OwnerEntry";
import SloOverviewHero, {
  ComponentProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloOverviewHero";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Label from "../../../Models/DatabaseModels/Label";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import ServiceLevelObjectiveOwnerUser from "../../../Models/DatabaseModels/ServiceLevelObjectiveOwnerUser";
import Team from "../../../Models/DatabaseModels/Team";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Route from "../../../Types/API/Route";
import { Green } from "../../../Types/BrandColors";
import { PillTone } from "../../../UI/Components/Pill/PillTone";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import OneUptimeDate from "../../../Types/Date";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import Permission from "../../../Types/Permission";
import PermissionUtil from "../../../UI/Utils/Permission";
import SloMultiMonitorMode from "../../../Types/ServiceLevelObjective/SloMultiMonitorMode";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import SloWindowType from "../../../Types/ServiceLevelObjective/SloWindowType";
import SliType from "../../../Types/ServiceLevelObjective/SliType";
import Timezone from "../../../Types/Timezone";

/*
 * The SLO overview hero, RENDERED: the verdict, the facts every number below
 * depends on, and ownership. The facts form a labelled definition list,
 * and the window-filling badge appears only for a young rolling window.
 */

const SLO_ID: ObjectID = new ObjectID("5f8b7c1e2d3a4b5c6d7e8f90");
const LAST_EVALUATED_AT: Date = new Date("2026-09-15T11:58:00.000Z");
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const JANE_ID: string = "b0000000-0000-4000-8000-000000000001";

// The project's people, as the Add owners list searches them.
function serveProject(): void {
  getListMock.mockImplementation(async (request: any): Promise<any> => {
    if (request.modelType === TeamMember) {
      const jane: User = new User();
      jane._id = JANE_ID;
      jane.name = new Name("Jane Doe");
      jane.email = new Email("jane@example.com");
      const member: TeamMember = new TeamMember();
      member.user = jane;
      return { data: [member], count: 1, skip: 0, limit: 25 };
    }

    return { data: [], count: 0, skip: 0, limit: 0 };
  });
}

// A reader who may add owners (a project owner).
function mayAddOwners(): void {
  jest
    .spyOn(PermissionUtil, "getAllPermissions")
    .mockReturnValue([Permission.ProjectOwner]);
  jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue(null);
}

beforeEach(() => {
  jest.clearAllMocks();
  jest
    .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
    .mockReturnValue(false);
  window.history.replaceState({}, "", `/dashboard/${PROJECT_ID}/slos`);
  serveProject();
  createMock.mockResolvedValue({});
  (
    Element.prototype as unknown as { scrollIntoView: () => void }
  ).scrollIntoView = (): void => {};
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

/*
 * Partial<T> under exactOptionalPropertyTypes forbids an explicit undefined,
 * and an explicit undefined is exactly what a column the worker has not
 * written yet looks like on a real row.
 */
type SloOverrides = {
  [K in keyof ServiceLevelObjective]?: ServiceLevelObjective[K] | undefined;
};

type BuildSloFunction = (overrides: SloOverrides) => ServiceLevelObjective;

const buildSlo: BuildSloFunction = (
  overrides: SloOverrides,
): ServiceLevelObjective => {
  const slo: ServiceLevelObjective = new ServiceLevelObjective();
  slo.name = "Checkout availability";
  slo.description = "Customers can pay for their basket.";
  slo.isEnabled = true;
  slo.isArchived = false;
  slo.targetPercentage = 99.9;
  slo.windowType = SloWindowType.Rolling;
  slo.windowDays = 30;
  slo.timezone = "UTC";
  slo.multiMonitorMode = SloMultiMonitorMode.AnyDown;
  slo.sloStatus = SloStatus.Healthy;
  slo.lastEvaluatedAt = LAST_EVALUATED_AT;
  slo.errorBudgetTotalSeconds = 2592;
  Object.assign(slo, overrides);
  return slo;
};

const SERVICE_HOURS: SloOverrides = {
  serviceHours: WorkingHours.getDefaultHours({ timezone: "Europe/London" }),
  serviceHoursTimezone: Timezone.EuropeLondon,
};

type RenderHeroFunction = (overrides: Partial<ComponentProps>) => void;

const renderHero: RenderHeroFunction = (
  overrides: Partial<ComponentProps>,
): void => {
  const props: ComponentProps = {
    sloId: SLO_ID,
    slo: buildSlo({}),
    monitorCount: 3,
    owners: [],
    isLoadingOwners: false,
    isRefreshing: false,
    refreshError: "",
    onRefresh: () => {},
    ...overrides,
  };

  render(
    <MemoryRouter>
      <SloOverviewHero {...props} />
    </MemoryRouter>,
  );
};

type FactValuesFunction = () => Array<string>;

const getFactValues: FactValuesFunction = (): Array<string> => {
  return within(screen.getByLabelText("SLO at a glance"))
    .getAllByRole("definition")
    .map((item: HTMLElement) => {
      return item.textContent || "";
    });
};

/*
 * The pill the verdict is drawn in, whose data-tone says what it means: a
 * test reads that tone, never the classes the Pill paints it with, which
 * broke these tests when status badges became Pills (#9255).
 */
function statusPillOf(text: string): HTMLElement {
  const pill: HTMLElement | null = screen
    .getByText(text, { exact: true })
    .closest("[data-testid=pill]");

  expect(pill).not.toBeNull();

  return pill as HTMLElement;
}

describe("SloOverviewHero", () => {
  test("a healthy SLO leads with its verdict and the facts behind the numbers", () => {
    renderHero({});

    expect(screen.getByTestId("slo-overview-headline")).toHaveTextContent(
      "Within error budget",
    );
    expect(screen.getByText("Healthy")).toBeInTheDocument();
    expect(
      screen.getByText("Customers can pay for their basket."),
    ).toBeInTheDocument();
    const facts: HTMLElement = screen.getByLabelText("SLO at a glance");
    expect(facts.tagName).toBe("DL");
    expect(
      within(facts)
        .getAllByRole("term")
        .map((term: HTMLElement) => {
          return term.textContent;
        }),
    ).toEqual(["Target", "Compliance window", "Monitors", "Owners"]);
    // A reader whose permissions are not known yet is offered nothing to add.
    expect(getFactValues()).toEqual([
      "99.9%",
      "Rolling 30\u00A0days",
      "3 monitors",
      "No owners",
    ]);
  });

  test.each([
    {
      status: SloStatus.Healthy,
      headline: "Within error budget",
      tone: PillTone.Success,
    },
    {
      status: SloStatus.AtRisk,
      headline: "Error budget running low",
      tone: PillTone.Warning,
    },
    {
      status: SloStatus.BudgetExhausted,
      headline: "Error budget exhausted",
      tone: PillTone.Danger,
    },
    {
      status: SloStatus.Misconfigured,
      headline: "Cannot be evaluated",
      tone: PillTone.Neutral,
    },
    {
      status: SloStatus.Paused,
      headline: "Measurement paused",
      // Someone paused it: a choice, grey, never a fault.
      tone: PillTone.Paused,
    },
  ])(
    "renders $status with a matching headline and soft status badge",
    ({
      status,
      headline,
      tone,
    }: {
      status: SloStatus;
      headline: string;
      tone: PillTone;
    }) => {
      renderHero({ slo: buildSlo({ sloStatus: status }) });

      expect(screen.getByRole("heading", { level: 2 })).toHaveTextContent(
        headline,
      );
      expect(statusPillOf(status)).toHaveAttribute("data-tone", tone);
      expect(screen.queryByRole("img")).toBeNull();
    },
  );

  /*
   * #1599: which hours of the window count is said once, under the window,
   * for every number below it.
   */
  test("an SLO of service hours says which, under its window", () => {
    renderHero({
      slo: buildSlo({
        ...SERVICE_HOURS,
        // A quarter of the seconds of 30 days, and yet all of its hours.
        errorBudgetTotalSeconds: 617,
      }),
    });

    const note: HTMLElement = within(
      screen.getByLabelText("SLO at a glance"),
    ).getByTestId("service-hours-note");

    expect(note.tagName).toBe("DD");
    expect(note.textContent?.replace(/\u2060/g, "")).toBe(
      "Measured during service hours: Mon–Fri 09:00–17:00 (Europe/London)",
    );
    expect(screen.queryByTestId("slo-overview-chip-window-fill")).toBeNull();
  });

  test("an SLO that is measured around the clock says nothing of hours", () => {
    renderHero({ slo: buildSlo({ serviceHours: null! }) });

    expect(screen.queryByTestId("service-hours-note")).toBeNull();
  });

  test("an SLO that was only measured while closed waits for its service hours", () => {
    const waiting: SloOverrides = {
      sloStatus: SloStatus.Waiting,
      errorBudgetTotalSeconds: undefined,
    };

    renderHero({ slo: buildSlo({ ...waiting, ...SERVICE_HOURS }) });

    expect(screen.getByTestId("slo-overview-headline")).toHaveTextContent(
      "Waiting for service hours",
    );

    cleanup();
    renderHero({ slo: buildSlo(waiting) });

    expect(screen.getByTestId("slo-overview-headline")).toHaveTextContent(
      "Waiting for the first check",
    );
  });

  test("says when it was last evaluated, with the exact time on hover", () => {
    renderHero({});

    const lastEvaluated: HTMLElement = screen.getByTestId(
      "slo-overview-last-evaluated",
    );

    expect(lastEvaluated.textContent).toMatch(/^Evaluated .+/);
    expect(lastEvaluated).not.toHaveTextContent("Runs every");
    expect(screen.getByText("Runs every 5 minutes")).toBeInTheDocument();

    const time: HTMLElement = lastEvaluated.querySelector("time")!;
    expect(time).toHaveAttribute("dateTime", LAST_EVALUATED_AT.toISOString());
    expect(time.getAttribute("title")).toBeTruthy();
  });

  test("a brand-new SLO makes no reliability claim and says what it is waiting for", () => {
    renderHero({
      slo: buildSlo({
        sloStatus: undefined,
        lastEvaluatedAt: undefined,
        errorBudgetTotalSeconds: undefined,
      }),
      monitorCount: 0,
    });

    expect(screen.getByTestId("slo-overview-headline")).toHaveTextContent(
      "Waiting for monitors",
    );
    expect(screen.queryByText("Unknown")).toBeNull();
    expect(screen.getByTestId("slo-overview-last-evaluated")).toHaveTextContent(
      "Not evaluated yet",
    );
    expect(screen.getByText("Runs every 5 minutes")).toBeInTheDocument();
    expect(screen.getAllByText("Not evaluated yet")).toHaveLength(2);

    const monitorsChip: HTMLElement = screen.getByTestId(
      "slo-overview-chip-monitors",
    );
    expect(monitorsChip).toHaveTextContent("No monitors");
    expect(within(monitorsChip).getByText("No monitors")).toHaveClass(
      "text-yellow-700",
    );
  });

  test("a young rolling window shows its filling badge alongside its compliance window", () => {
    renderHero({ slo: buildSlo({ errorBudgetTotalSeconds: 648 }) });

    const chip: HTMLElement = screen.getByTestId(
      "slo-overview-chip-window-fill",
    );

    expect(chip).toHaveTextContent("Window 25% full");
    expect(chip.getAttribute("title")).toContain(
      "younger than its compliance window",
    );
    const window: HTMLElement = screen.getByTestId("slo-overview-chip-window");
    expect(window).toContainElement(chip);
    expect(within(window).getByRole("term")).toHaveTextContent(
      "Compliance window",
    );
    expect(within(window).getByRole("definition")).toHaveTextContent(
      "Rolling 30 days",
    );
  });

  test("a mature window, a calendar month and an averaged SLO get no window chip", () => {
    renderHero({ slo: buildSlo({ errorBudgetTotalSeconds: 2592 }) });
    expect(screen.queryByTestId("slo-overview-chip-window-fill")).toBeNull();
    cleanup();

    renderHero({
      slo: buildSlo({
        windowType: SloWindowType.CalendarMonth,
        timezone: "Europe/Berlin",
        errorBudgetTotalSeconds: 100,
      }),
    });
    expect(screen.queryByTestId("slo-overview-chip-window-fill")).toBeNull();
    expect(getFactValues()).toContain("Calendar month (Europe/Berlin)");
    cleanup();

    renderHero({
      slo: buildSlo({
        multiMonitorMode: SloMultiMonitorMode.MonitorSecondsAverage,
        errorBudgetTotalSeconds: 100,
      }),
    });
    expect(screen.queryByTestId("slo-overview-chip-window-fill")).toBeNull();
  });

  test.each([
    { isEnabled: false, isArchived: false, status: "Disabled" },
    { isEnabled: true, isArchived: true, status: "Archived" },
    { isEnabled: false, isArchived: true, status: "Archived" },
  ])(
    "$status overrides stale health when enabled=$isEnabled and archived=$isArchived",
    ({
      isEnabled,
      isArchived,
      status,
    }: {
      isEnabled: boolean;
      isArchived: boolean;
      status: string;
    }) => {
      renderHero({ slo: buildSlo({ isEnabled, isArchived }) });

      expect(screen.getByTestId("slo-overview-headline")).toHaveTextContent(
        `${status} — not being measured`,
      );
      // Switched off on purpose: grey with a hollow dot, never a fault.
      expect(statusPillOf(status)).toHaveAttribute(
        "data-tone",
        PillTone.Paused,
      );
      expect(screen.queryByText("Healthy", { exact: true })).toBeNull();
      expect(screen.queryByText("Within error budget")).toBeNull();
      if (isArchived) {
        expect(screen.queryByText("Disabled", { exact: true })).toBeNull();
      }
    },
  );

  test.each([undefined, ""])(
    "an empty description (%s) adds no placeholder copy",
    (description: string | undefined) => {
      renderHero({ slo: buildSlo({ description }) });

      expect(screen.queryByText(/No description/)).toBeNull();
      expect(
        screen.getByTestId("slo-overview-headline").nextElementSibling,
      ).toBeNull();
    },
  );

  test.each([
    ["Customers can pay for their basket.", "ltr"],
    ["يستطيع العملاء دفع ثمن سلتهم.", "rtl"],
  ])(
    "a description is drawn the way it was written (%s reads %s)",
    (description: string, direction: string) => {
      renderHero({ slo: buildSlo({ description }) });

      const paragraph: HTMLElement = screen.getByTestId(
        "slo-overview-description",
      );

      /*
       * Someone wrote it, in their language: in an isolate of its own, an
       * English description on an Arabic page keeps its full stop at its
       * end, and an Arabic one on an English page at its start.
       */
      expect(paragraph.tagName).toBe("P");
      expect(paragraph.children).toHaveLength(1);
      const isolate: Element = paragraph.children[0]!;
      expect(isolate.tagName).toBe("BDI");
      expect(isolate).toHaveAttribute("dir", direction);
      expect(isolate.textContent).toBe(description);
      expect(paragraph.textContent).toBe(description);
    },
  );

  test("a missing target is explicit instead of showing an incomplete percentage", () => {
    renderHero({ slo: buildSlo({ targetPercentage: undefined }) });

    expect(
      within(screen.getByTestId("slo-overview-chip-target")).getByRole(
        "definition",
      ),
    ).toHaveTextContent("Not set");
  });

  test.each([
    { count: 0, label: "No monitors" },
    { count: 1, label: "1 monitor" },
    { count: 3, label: "3 monitors" },
  ])(
    "the $label summary links to this SLO's Monitors page",
    ({ count, label }: { count: number; label: string }) => {
      renderHero({ monitorCount: count });

      const monitorsHref: string = RouteUtil.populateRouteParams(
        RouteMap[PageMap.SLO_VIEW_MONITORS] as Route,
        { modelId: SLO_ID },
      ).toString();

      expect(screen.getByRole("link", { name: label })).toHaveAttribute(
        "href",
        monitorsHref,
      );
    },
  );

  describe("owners", () => {
    test("no owners: Add owners opens the Add owners list right there, not the Owners page", async () => {
      mayAddOwners();
      renderHero({ owners: [] });

      const add: HTMLElement = screen.getByRole("button", {
        name: "Add owners",
      });

      expect(add).toHaveAttribute("data-testid", "slo-overview-add-owners");
      expect(add).toHaveAttribute("aria-haspopup", "dialog");
      expect(screen.queryByRole("link", { name: "Add owners" })).toBeNull();
      /*
       * "No owners", then the shared "+ Add owners" - the monitor
       * overview's words and control, so the two heroes read alike (UI
       * review).
       */
      const owners: HTMLElement = screen.getByTestId("slo-overview-owners");
      expect(within(owners).getByText("No owners")).toBeVisible();
      expect(
        within(owners).getByText("No owners").compareDocumentPosition(add) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      for (const className of ADD_OWNERS_TEXT_BUTTON_CLASS_NAME.split(" ")) {
        expect(add).toHaveClass(className);
      }
      expect(add.querySelector("svg")).not.toBeNull();

      fireEvent.click(add);

      const list: HTMLElement = await screen.findByRole("dialog", {
        name: "Add owners",
      });

      expect(await within(list).findByText("Jane Doe")).toBeVisible();
      expect(add).toHaveAttribute("aria-expanded", "true");
    });

    test("a pick makes them an owner of the SLO, and the page is told to read its owners again", async () => {
      mayAddOwners();
      const changes: Array<OwnersChange> = [];

      renderHero({
        owners: [],
        onOwnersChanged: (change: OwnersChange): void => {
          changes.push(change);
        },
      });

      fireEvent.click(screen.getByRole("button", { name: "Add owners" }));

      const list: HTMLElement = await screen.findByRole("dialog", {
        name: "Add owners",
      });

      fireEvent.click(await within(list).findByText("Jane Doe"));

      await waitFor(() => {
        expect(createMock).toHaveBeenCalledTimes(1);
      });

      const request: any = createMock.mock.calls[0]![0];

      expect(request.modelType).toBe(ServiceLevelObjectiveOwnerUser);
      expect(String(request.model.serviceLevelObjectiveId)).toBe(
        SLO_ID.toString(),
      );
      expect(String(request.model.userId)).toBe(JANE_ID);
      await waitFor(() => {
        expect(changes).toEqual([{ wasAdded: true }]);
      });
      expect(await within(list).findByText("Added Jane Doe.")).toBeVisible();
    });

    test("a reader who may not add owners reads No owners, and nothing offers to add", () => {
      jest
        .spyOn(PermissionUtil, "getAllPermissions")
        .mockReturnValue([Permission.Viewer]);
      jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue(null);

      renderHero({ owners: [] });

      expect(
        within(screen.getByTestId("slo-overview-owners")).getByText(
          "No owners",
        ),
      ).toBeVisible();
      expect(screen.queryByRole("button", { name: "Add owners" })).toBeNull();
      expect(screen.queryByRole("link", { name: "Add owners" })).toBeNull();
    });

    test("while loading it shows a placeholder, not an invitation", () => {
      mayAddOwners();
      renderHero({ owners: undefined, isLoadingOwners: true });

      expect(screen.queryByRole("button", { name: "Add owners" })).toBeNull();
      expect(screen.queryByText("Unavailable")).toBeNull();
    });

    test("a failed lookup says unavailable rather than inviting duplicate owners", () => {
      mayAddOwners();
      renderHero({ owners: undefined, isLoadingOwners: false });

      expect(screen.getByText("Unavailable")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Add owners" })).toBeNull();
    });

    test("owners render as the avatar stack, then the place to add more", () => {
      mayAddOwners();
      const team: Team = new Team();
      team._id = "5f8b7c1e2d3a4b5c6d7e8f91";
      team.name = "Payments";

      const owners: Array<ResourceOwnerEntry> = [{ kind: "team", team: team }];

      renderHero({ owners: owners });

      const place: HTMLElement = screen.getByRole("button", {
        name: "Add owners",
      });

      expect(place).toHaveAttribute(
        "data-testid",
        "slo-overview-add-more-owners",
      );
      expect(place).toHaveClass("h-6", "w-6", "rounded-full", "border-dashed");
      expect(screen.queryByText("Unavailable")).toBeNull();
      expect(screen.queryByText("No owners.")).toBeNull();
    });

    test("owners without the permission to add: the avatars alone", () => {
      const team: Team = new Team();
      team._id = "5f8b7c1e2d3a4b5c6d7e8f91";
      team.name = "Payments";

      renderHero({ owners: [{ kind: "team", team: team }] });

      expect(screen.queryByRole("button", { name: "Add owners" })).toBeNull();
    });
  });

  test("leaves labels to the page header, which already shows them", () => {
    const label: Label = new Label();
    label._id = "5f8b7c1e2d3a4b5c6d7e8f92";
    label.name = "payments";
    label.color = Green;

    renderHero({ slo: buildSlo({ labels: [label] }) });
    expect(screen.queryByText("payments")).toBeNull();
    expect(screen.queryByText("No labels")).toBeNull();
  });

  test("owners are labelled within the summary facts", () => {
    mayAddOwners();
    renderHero({ owners: [] });

    const owners: HTMLElement = screen.getByTestId("slo-overview-owners");
    expect(screen.getByLabelText("SLO at a glance")).toContainElement(owners);
    expect(owners).toHaveTextContent("Owners");
    expect(
      within(owners).getByRole("button", { name: "Add owners" }),
    ).toBeInTheDocument();
  });

  test("refresh calls back, and a failed refresh keeps the numbers and says so", () => {
    const onRefresh: MockFunction = getJestMockFunction();

    renderHero({ onRefresh: onRefresh, refreshError: "Network error." });

    fireEvent.click(screen.getByTestId("slo-overview-refresh"));
    expect(onRefresh).toHaveBeenCalledTimes(1);

    expect(screen.getByRole("alert")).toHaveTextContent(
      "Could not refresh — showing the last numbers that loaded. Network error.",
    );
    expect(getFactValues()).toContain("99.9%");
  });

  test("an in-progress refresh disables duplicate requests and keeps the summary visible", () => {
    const onRefresh: MockFunction = getJestMockFunction();

    renderHero({ onRefresh, isRefreshing: true });

    const refreshButton: HTMLElement = screen.getByRole("button", {
      name: "Refresh",
    });
    expect(refreshButton).toBeDisabled();
    expect(refreshButton).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(refreshButton);
    expect(onRefresh).not.toHaveBeenCalled();
    expect(screen.getByTestId("slo-overview-headline")).toHaveTextContent(
      "Within error budget",
    );
    expect(getFactValues()).toContain("99.9%");
  });
});

/*
 * A request SLO (Request Success, Request Latency) measures the requests
 * its services serve, not monitors: the hero counts its services and links
 * them to Settings, where they are chosen; a latency SLO's target says how
 * fast is fast enough; and its window fill is how far back its requests
 * are counted, not how old it is.
 */
describe("SloOverviewHero - a request SLO", () => {
  const COUNTING_ENDS_AT: Date = new Date("2026-09-15T11:55:00.000Z");
  const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

  const buildRequestSlo: BuildSloFunction = (
    overrides: SloOverrides,
  ): ServiceLevelObjective => {
    return buildSlo({
      sliType: SliType.RequestLatency,
      latencyThresholdInMilliseconds: 300,
      // Counted for the whole 30-day window.
      firstAccumulatedBucketStartAt: new Date(
        COUNTING_ENDS_AT.getTime() - 30 * DAY_IN_MS,
      ),
      lastAccumulatedBucketEndAt: COUNTING_ENDS_AT,
      // A request SLO has no budget in seconds.
      errorBudgetTotalSeconds: undefined,
      ...overrides,
    });
  };

  const settingsHref: () => string = (): string => {
    return RouteUtil.populateRouteParams(
      RouteMap[PageMap.SLO_VIEW_SETTINGS] as Route,
      { modelId: SLO_ID },
    ).toString();
  };

  test("counts its services in place of monitors, and says how fast is fast enough", () => {
    renderHero({ slo: buildRequestSlo({}), serviceCount: 2 });

    const facts: HTMLElement = screen.getByLabelText("SLO at a glance");

    expect(
      within(facts)
        .getAllByRole("term")
        .map((term: HTMLElement) => {
          return term.textContent;
        }),
    ).toEqual(["Target", "Compliance window", "Services", "Owners"]);
    expect(getFactValues()).toEqual([
      "99.9%",
      "Within 300\u00A0ms",
      "Rolling 30\u00A0days",
      "2 services",
      "No owners",
    ]);
    expect(screen.queryByTestId("slo-overview-chip-monitors")).toBeNull();
    expect(
      screen.getByTestId("slo-overview-chip-latency-threshold"),
    ).toHaveTextContent("Within 300 ms");
  });

  test.each([
    { count: 1, label: "1 service" },
    { count: 3, label: "3 services" },
  ])(
    "the $label summary links to Settings, where its services are chosen",
    ({ count, label }: { count: number; label: string }) => {
      renderHero({ slo: buildRequestSlo({}), serviceCount: count });

      expect(screen.getByRole("link", { name: label })).toHaveAttribute(
        "href",
        settingsHref(),
      );
    },
  );

  test("no services is said in amber, and leads to Settings too", () => {
    renderHero({ slo: buildRequestSlo({}), serviceCount: 0 });

    const link: HTMLElement = screen.getByRole("link", {
      name: "No services",
    });

    expect(link).toHaveAttribute("href", settingsHref());
    expect(within(link).getByText("No services")).toHaveClass(
      "text-yellow-700",
    );
  });

  test("a Request Success SLO has no threshold line under its target", () => {
    renderHero({
      slo: buildRequestSlo({
        sliType: SliType.RequestSuccess,
        latencyThresholdInMilliseconds: undefined,
      }),
      serviceCount: 1,
    });

    expect(
      screen.queryByTestId("slo-overview-chip-latency-threshold"),
    ).toBeNull();
    expect(getFactValues()).toEqual([
      "99.9%",
      "Rolling 30\u00A0days",
      "1 service",
      "No owners",
    ]);
  });

  test("while its older requests are still being counted, the window says how much it covers", () => {
    renderHero({
      slo: buildRequestSlo({
        // Counted for 6 of the window's 30 days so far.
        firstAccumulatedBucketStartAt: new Date(
          COUNTING_ENDS_AT.getTime() - 6 * DAY_IN_MS,
        ),
      }),
      serviceCount: 2,
    });

    const chip: HTMLElement = screen.getByTestId(
      "slo-overview-chip-window-fill",
    );

    expect(chip).toHaveTextContent("Window 20% full");
    expect(chip.getAttribute("title")).toContain(
      "still counting the older requests",
    );
    expect(chip.getAttribute("title")).not.toContain("younger than");
  });

  test("a window its counts fully cover, or one not counted yet, gets no chip", () => {
    renderHero({ slo: buildRequestSlo({}), serviceCount: 2 });
    expect(screen.queryByTestId("slo-overview-chip-window-fill")).toBeNull();
    cleanup();

    renderHero({
      slo: buildRequestSlo({
        firstAccumulatedBucketStartAt: undefined,
        lastAccumulatedBucketEndAt: undefined,
      }),
      serviceCount: 2,
    });
    expect(screen.queryByTestId("slo-overview-chip-window-fill")).toBeNull();
  });

  test("a request SLO with services is never told it is waiting for monitors", () => {
    renderHero({
      slo: buildRequestSlo({ lastEvaluatedAt: undefined }),
      monitorCount: 0,
      serviceCount: 2,
    });

    expect(screen.getByTestId("slo-overview-headline")).not.toHaveTextContent(
      /monitor/i,
    );
  });

  // Only some of the services' requests count (#8444): the summary says so.
  test("says under its services which requests count, with the whole filter on hover", () => {
    renderHero({
      slo: buildRequestSlo({
        requestFilter: "  @http.route:/checkout* -@http.route:/health  ",
      }),
      serviceCount: 2,
    });

    const line: HTMLElement = screen.getByTestId(
      "slo-overview-chip-request-filter",
    );

    expect(line).toHaveTextContent(
      "Matching @http.route:/checkout* -@http.route:/health",
    );
    expect(line).toHaveAttribute(
      "title",
      "@http.route:/checkout* -@http.route:/health",
    );
    expect(screen.getByTestId("slo-overview-chip-services")).toContainElement(
      line,
    );
  });

  test("a request SLO with no filter, and a monitor uptime SLO, have no such line", () => {
    renderHero({
      slo: buildRequestSlo({ requestFilter: "  " }),
      serviceCount: 2,
    });
    expect(screen.queryByTestId("slo-overview-chip-request-filter")).toBeNull();
    cleanup();

    renderHero({
      slo: buildSlo({ requestFilter: "@http.route:/checkout*" }),
      monitorCount: 2,
    });
    expect(screen.queryByTestId("slo-overview-chip-request-filter")).toBeNull();
  });

  /*
   * A Metric SLO (#8445) is counted from its services as a request SLO is,
   * so it shows their chip, and under it the metric it counts - never a
   * request filter, which reads spans.
   */
  test("a Metric SLO shows its services, and under them the metric it counts", () => {
    renderHero({
      slo: buildRequestSlo({
        sliType: SliType.Metric,
        latencyThresholdInMilliseconds: undefined,
        requestFilter: "@http.route:/checkout*",
        metricQueryConfig: {
          metricName: "http.server.request.duration",
          kind: "Histogram",
          goodAtOrUnder: 0.3,
        },
      }),
      serviceCount: 2,
    });

    const line: HTMLElement = screen.getByTestId("slo-overview-chip-metric");

    expect(line).toHaveTextContent("From http.server.request.duration");
    expect(line).toHaveAttribute("title", "http.server.request.duration");
    expect(screen.getByTestId("slo-overview-chip-services")).toContainElement(
      line,
    );
    expect(screen.queryByTestId("slo-overview-chip-request-filter")).toBeNull();
    expect(screen.queryByTestId("slo-overview-chip-monitors")).toBeNull();
  });

  test("a Metric SLO with no metric yet, and a request SLO, have no metric line", () => {
    renderHero({
      slo: buildRequestSlo({ sliType: SliType.Metric }),
      serviceCount: 2,
    });
    expect(screen.queryByTestId("slo-overview-chip-metric")).toBeNull();
    cleanup();

    renderHero({ slo: buildRequestSlo({}), serviceCount: 2 });
    expect(screen.queryByTestId("slo-overview-chip-metric")).toBeNull();
  });
});
