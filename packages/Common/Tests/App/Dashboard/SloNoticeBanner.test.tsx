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
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import SloNoticeBanner from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloNoticeBanner";
import SloEvaluationSwitchCopy, {
  TURN_SLO_EVALUATION_ON_BUTTON_TEST_ID,
  TURN_SLO_EVALUATION_ON_ERROR_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloEvaluationSwitchCopy";
import Metric from "../../../Models/AnalyticsModels/Metric";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import IconProp from "../../../Types/Icon/IconProp";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import SliType from "../../../Types/ServiceLevelObjective/SliType";
import SloMultiMonitorMode from "../../../Types/ServiceLevelObjective/SloMultiMonitorMode";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import SloWindowType from "../../../Types/ServiceLevelObjective/SloWindowType";
import Icon from "../../../UI/Components/Icon/Icon";
import { announceModelSwitchSaved } from "../../../UI/Components/ModelSwitch/ModelSwitchEvents";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import AnalyticsModelAPI from "../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import MonitorType from "../../../Types/Monitor/MonitorType";
import { SLO_MONITOR_FIRST_CHECK_SELECT } from "../../../Utils/Slo/SloMonitorsFirstCheck";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import { goTo, PROJECT_ID } from "./SideMenuHarness";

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

/*
 * The notice banner sits at the top of every SLO page and fetches its own
 * SLO. These render it against the SLO shapes that matter and assert what a
 * user actually sees: which states get a banner, how loud it is, where its
 * link goes — and that "window not yet full", which describes a number
 * rather than a problem, no longer takes over the top of the page.
 */

const SLO_ID: ObjectID = new ObjectID("33333333-0000-4000-8000-000000000001");
const OVERVIEW_PATH: string = `/dashboard/${PROJECT_ID}/slos/${SLO_ID.toString()}`;
const SETTINGS_PATH: string = `${OVERVIEW_PATH}/settings`;
const MONITORS_PATH: string = `${OVERVIEW_PATH}/monitors`;
const BANNER_TEST_ID: string = "slo-notice-banner";
const SECONDS_PER_DAY: number = 24 * 60 * 60;
const WAITING_TITLE: string = "Waiting for SLO evaluation";
const WAITING_BODY: string =
  "Monitors are attached. OneUptime evaluates this SLO every few minutes. Results will appear once monitor status data is available and the next evaluation completes.";

const FIRST_CHECK_TITLE: string = "Waiting for the first check";
const FIRST_CHECK_BODY: string =
  "Nothing has checked this SLO's monitors yet. It is measured from their first check.";

type SloFields = Record<string, unknown>;

// A monitor as the banner reads it: whether something has checked it yet.
function makeCheckedMonitor(
  id: string,
  fields: {
    firstMeasuredAt: Date | null;
    disableActiveMonitoring?: boolean;
  },
): Monitor {
  const monitor: Monitor = makeMonitor(id);
  monitor.monitorType = MonitorType.Website;
  monitor.isArchived = false;
  monitor.disableActiveMonitoring = fields.disableActiveMonitoring ?? false;
  (monitor as unknown as { firstMeasuredAt: Date | null }).firstMeasuredAt =
    fields.firstMeasuredAt;
  return monitor;
}

function makeMonitor(id: string): Monitor {
  const monitor: Monitor = new Monitor();
  monitor._id = id;
  return monitor;
}

const MEASURING: SloFields = {
  isArchived: false,
  isEnabled: true,
  sloStatus: SloStatus.Healthy,
  sliType: SliType.MonitorUptime,
  targetPercentage: 99.9,
  windowType: SloWindowType.Rolling,
  windowDays: 30,
  multiMonitorMode: SloMultiMonitorMode.AnyDown,
  errorBudgetTotalSeconds: 0.001 * 30 * SECONDS_PER_DAY,
  lastEvaluatedAt: new Date(),
  monitors: [makeMonitor("44444444-0000-4000-8000-000000000001")],
};

function makeSlo(fields: SloFields): ServiceLevelObjective {
  const slo: ServiceLevelObjective = new ServiceLevelObjective();
  const writable: Record<string, unknown> = slo as unknown as Record<
    string,
    unknown
  >;

  for (const key of Object.keys(fields)) {
    writable[key] = fields[key];
  }

  return slo;
}

function serveSlo(fields: SloFields): ReturnType<typeof jest.spyOn> {
  return jest
    .spyOn(ModelAPI, "getItem")
    .mockResolvedValue(makeSlo({ ...MEASURING, ...fields }));
}

async function findBanner(): Promise<HTMLElement> {
  return await screen.findByTestId(BANNER_TEST_ID);
}

// The viewer may switch the SLO's evaluation (or not, and why).
function allowEvaluationSwitch(
  result: PermissionGateResult = { isAllowed: true },
): void {
  jest
    .spyOn(PermissionGate, "checkColumnUpdate")
    .mockImplementation((): PermissionGateResult => {
      return result;
    });
}

function iconMarkup(icon: IconProp): string {
  const { container, unmount } = render(<Icon icon={icon} />);
  const markup: string = container.querySelector("svg")?.innerHTML || "";
  unmount();
  return markup;
}

async function expectNoBanner(
  getItem: ReturnType<typeof jest.spyOn>,
): Promise<void> {
  await waitFor(() => {
    expect(getItem).toHaveBeenCalledTimes(1);
  });

  // Let the resolved fetch commit before asserting that nothing rendered.
  await act(async () => {
    await Promise.resolve();
  });

  expect(screen.queryByTestId(BANNER_TEST_ID)).toBeNull();
}

beforeEach(() => {
  goTo(OVERVIEW_PATH);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("SloNoticeBanner", () => {
  test("asks for everything its notices depend on, including the archive flag", async () => {
    const getItem: ReturnType<typeof jest.spyOn> = serveSlo({});

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await waitFor(() => {
      expect(getItem).toHaveBeenCalledTimes(1);
    });

    expect(getItem).toHaveBeenCalledWith(
      expect.objectContaining({
        modelType: ServiceLevelObjective,
        id: SLO_ID,
        select: expect.objectContaining({
          isArchived: true,
          isEnabled: true,
          sloStatus: true,
          sliType: true,
          targetPercentage: true,
          lastEvaluatedAt: true,
          monitors: { _id: true, ...SLO_MONITOR_FIRST_CHECK_SELECT },
          serviceHours: true,
          serviceHoursTimezone: true,
        }),
      }),
    );
  });

  test("says nothing about an SLO that is measuring normally", async () => {
    const getItem: ReturnType<typeof jest.spyOn> = serveSlo({});

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await expectNoBanner(getItem);
  });

  /*
   * The full blue "Window not yet full" box read like an outage. A young
   * rolling SLO is healthy; the overview shows its window fill beside the
   * budget instead of a page-wide banner.
   */
  test("no longer raises a banner for a rolling window that is not yet full", async () => {
    const getItem: ReturnType<typeof jest.spyOn> = serveSlo({
      errorBudgetTotalSeconds: 0.001 * 7 * SECONDS_PER_DAY,
    });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await expectNoBanner(getItem);
    expect(screen.queryByText("Window not yet full")).toBeNull();
  });

  test("renders nothing when the SLO cannot be read", async () => {
    const getItem: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "getItem")
      .mockRejectedValue(new Error("network down"));

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await expectNoBanner(getItem);
  });

  test("tells the user an archived SLO is archived and links to Settings", async () => {
    serveSlo({ isArchived: true, isEnabled: false });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    const banner: HTMLElement = await findBanner();

    expect(banner).toHaveAttribute("role", "status");
    expect(screen.getByText("This SLO is archived")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Open Settings" })).toHaveAttribute(
      "href",
      SETTINGS_PATH,
    );
    expect(screen.queryByText("This SLO is disabled")).toBeNull();
  });

  test("does not link to Settings from the Settings page itself", async () => {
    goTo(SETTINGS_PATH);
    serveSlo({ isArchived: true });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    expect(screen.getByText("This SLO is archived")).toBeInTheDocument();
    expect(screen.queryByRole("link")).toBeNull();
  });

  test("explains a disabled SLO calmly, with the button that turns evaluation back on instead of a trip to Settings", async () => {
    allowEvaluationSwitch();
    serveSlo({ isEnabled: false });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    const banner: HTMLElement = await findBanner();

    expect(banner).toHaveAttribute("role", "status");
    expect(screen.getByText("This SLO is disabled")).toBeInTheDocument();
    expect(
      screen.getByRole("button", {
        name: SloEvaluationSwitchCopy.turnOnButton,
      }),
    ).toBe(screen.getByTestId(TURN_SLO_EVALUATION_ON_BUTTON_TEST_ID));
    expect(screen.queryByRole("link", { name: "Open Settings" })).toBeNull();
    expect(screen.queryByText(/in Settings/)).toBeNull();
  });

  test("warns about a misconfigured SLO with no monitors and links to the Monitors page", async () => {
    serveSlo({ sloStatus: SloStatus.Misconfigured, monitors: [] });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    const banner: HTMLElement = await findBanner();

    expect(banner).toHaveAttribute("role", "alert");
    expect(banner).toHaveClass("bg-amber-50", "border-amber-200");
    expect(screen.getByText("No monitors attached")).toBeInTheDocument();
    expect(
      screen.getByRole("link", { name: "Attach monitors" }),
    ).toHaveAttribute("href", MONITORS_PATH);
  });

  test("shows information when 16 monitors are attached but the stored evaluation status is still misconfigured", async () => {
    const infoIcon: string = iconMarkup(IconProp.Info);
    const warningIcon: string = iconMarkup(IconProp.Alert);
    serveSlo({
      sloStatus: SloStatus.Misconfigured,
      lastEvaluatedAt: new Date("2026-09-21T10:00:00Z"),
      monitors: Array.from({ length: 16 }, (_: unknown, index: number) => {
        return makeMonitor(
          `44444444-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
        );
      }),
    });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    const banner: HTMLElement = await findBanner();
    const icon: SVGElement | null = banner.querySelector("svg");

    expect(banner).toHaveAttribute("role", "status");
    expect(banner).toHaveClass("bg-white", "border-gray-200");
    expect(banner).not.toHaveClass("bg-amber-50", "border-amber-200");
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByText(WAITING_TITLE)).toHaveClass("text-gray-900");
    expect(screen.getByText(WAITING_BODY)).toBeInTheDocument();
    expect(icon).toHaveClass("text-blue-600");
    expect(icon?.innerHTML).toBe(infoIcon);
    expect(icon?.innerHTML).not.toBe(warningIcon);
    expect(screen.getByRole("link", { name: "View monitors" })).toHaveAttribute(
      "href",
      MONITORS_PATH,
    );
    expect(screen.queryByText("This SLO cannot be evaluated")).toBeNull();
    expect(screen.queryByText("Review monitors")).toBeNull();
  });

  test.each([null, undefined])(
    "explains pending monitor data without a previous evaluation timestamp (%s)",
    async (lastEvaluatedAt: null | undefined) => {
      serveSlo({
        sloStatus: SloStatus.Misconfigured,
        lastEvaluatedAt: lastEvaluatedAt,
      });

      render(<SloNoticeBanner sloId={SLO_ID} />);

      const banner: HTMLElement = await findBanner();

      expect(banner).toHaveAttribute("role", "status");
      expect(screen.getByText(WAITING_TITLE)).toBeInTheDocument();
      expect(screen.getByText(WAITING_BODY)).toBeInTheDocument();
      expect(screen.queryByText("Not evaluated yet")).toBeNull();
      expect(screen.queryByText("This SLO cannot be evaluated")).toBeNull();
    },
  );

  test.each([null, undefined])(
    "uses the same informational state when the SLI type uses its default (%s)",
    async (sliType: null | undefined) => {
      serveSlo({ sloStatus: SloStatus.Misconfigured, sliType: sliType });

      render(<SloNoticeBanner sloId={SLO_ID} />);

      const banner: HTMLElement = await findBanner();

      expect(banner).toHaveAttribute("role", "status");
      expect(screen.getByText(WAITING_TITLE)).toBeInTheDocument();
      expect(
        screen.getByRole("link", { name: "View monitors" }),
      ).toHaveAttribute("href", MONITORS_PATH);
    },
  );

  test("keeps the evaluation information on the Monitors page without linking back to that page", async () => {
    goTo(MONITORS_PATH);
    serveSlo({ sloStatus: SloStatus.Misconfigured });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    const banner: HTMLElement = await findBanner();

    expect(banner).toHaveAttribute("role", "status");
    expect(screen.getByText(WAITING_TITLE)).toBeInTheDocument();
    expect(screen.getByText(WAITING_BODY)).toBeInTheDocument();
    expect(screen.queryByRole("link")).toBeNull();
  });

  /*
   * #9089: an SLO whose monitors nothing has checked yet is set up right; it
   * waits for their first check, and says so instead of "check that the
   * monitors are being checked".
   */
  test("says a Misconfigured SLO whose monitors nothing has checked yet waits for their first check", async () => {
    serveSlo({
      sloStatus: SloStatus.Misconfigured,
      monitors: [
        makeCheckedMonitor("44444444-0000-4000-8000-000000000001", {
          firstMeasuredAt: null,
        }),
        makeCheckedMonitor("44444444-0000-4000-8000-000000000002", {
          firstMeasuredAt: null,
        }),
      ],
    });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    const banner: HTMLElement = await findBanner();

    expect(banner).toHaveAttribute("role", "status");
    expect(banner).not.toHaveClass("bg-amber-50", "border-amber-200");
    expect(screen.getByText(FIRST_CHECK_TITLE)).toBeInTheDocument();
    expect(screen.getByText(FIRST_CHECK_BODY)).toBeInTheDocument();
    expect(screen.queryByText(WAITING_TITLE)).toBeNull();
    expect(screen.queryByText(/Misconfigured/)).toBeNull();
    expect(screen.getByRole("link", { name: "View monitors" })).toHaveAttribute(
      "href",
      MONITORS_PATH,
    );
  });

  // #1599: made in the evening, measured from the morning on.
  test("says a Waiting SLO whose monitors are checked waits for its service hours", async () => {
    serveSlo({
      sloStatus: SloStatus.Waiting,
      serviceHours: WorkingHours.getDefaultHours({ timezone: "Europe/London" }),
      serviceHoursTimezone: "Europe/London",
      monitors: [
        makeCheckedMonitor("44444444-0000-4000-8000-000000000001", {
          firstMeasuredAt: new Date("2026-09-01T00:00:00Z"),
        }),
      ],
    });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    const banner: HTMLElement = await findBanner();

    expect(banner).toHaveAttribute("role", "status");
    expect(screen.getByText("Waiting for service hours")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Nothing has been measured during this SLO's service hours yet. It is measured from the next ones.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(FIRST_CHECK_TITLE)).toBeNull();
    expect(screen.getByRole("link", { name: "Open Settings" })).toHaveAttribute(
      "href",
      SETTINGS_PATH,
    );
  });

  test("leaves a paused monitor out: its first check is not what the SLO waits for", async () => {
    serveSlo({
      sloStatus: SloStatus.Misconfigured,
      monitors: [
        makeCheckedMonitor("44444444-0000-4000-8000-000000000001", {
          firstMeasuredAt: new Date("2026-09-01T00:00:00Z"),
          disableActiveMonitoring: true,
        }),
        makeCheckedMonitor("44444444-0000-4000-8000-000000000002", {
          firstMeasuredAt: null,
        }),
      ],
    });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    expect(screen.getByText(FIRST_CHECK_TITLE)).toBeInTheDocument();
  });

  test("keeps Waiting for SLO evaluation once any monitor not paused has been checked", async () => {
    serveSlo({
      sloStatus: SloStatus.Misconfigured,
      monitors: [
        makeCheckedMonitor("44444444-0000-4000-8000-000000000001", {
          firstMeasuredAt: new Date("2026-09-01T00:00:00Z"),
        }),
        makeCheckedMonitor("44444444-0000-4000-8000-000000000002", {
          firstMeasuredAt: null,
        }),
      ],
    });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    expect(screen.getByText(WAITING_TITLE)).toBeInTheDocument();
    expect(screen.queryByText(FIRST_CHECK_TITLE)).toBeNull();
  });

  test("says nothing about a first check once the SLO is measuring", async () => {
    const getItem: ReturnType<typeof jest.spyOn> = serveSlo({
      monitors: [
        makeCheckedMonitor("44444444-0000-4000-8000-000000000001", {
          firstMeasuredAt: null,
        }),
      ],
    });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await expectNoBanner(getItem);
  });

  test("still warns when attached monitors cannot make an unsupported SLI type evaluable", async () => {
    serveSlo({
      sloStatus: SloStatus.Misconfigured,
      sliType: "Availability" as SliType,
    });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    const banner: HTMLElement = await findBanner();

    expect(banner).toHaveAttribute("role", "alert");
    expect(banner).toHaveClass("bg-amber-50", "border-amber-200");
    expect(
      screen.getByText("This SLO cannot be evaluated"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        /monitor uptime, request success, request latency or a metric/,
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(WAITING_TITLE)).toBeNull();
    // What it measures is chosen in Settings now, so the banner leads there.
    expect(screen.getByRole("link")).toHaveTextContent("Open Settings");
  });

  test("a request SLO with no services is told to choose them in Settings, not to attach monitors", async () => {
    serveSlo({
      sloStatus: SloStatus.Misconfigured,
      sliType: SliType.RequestSuccess,
      services: [],
    });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    expect(screen.getByText("No services chosen")).toBeInTheDocument();
    expect(screen.getByRole("link")).toHaveTextContent("Choose services");
    expect(screen.queryByText("No monitors attached")).toBeNull();
  });

  test("a request SLO with services waits for requests", async () => {
    serveSlo({
      sloStatus: SloStatus.Misconfigured,
      sliType: SliType.RequestSuccess,
      services: [{ _id: "6d000000-0000-4000-8000-000000000001" }],
    });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    expect(screen.getByText("Waiting for requests")).toBeInTheDocument();
  });

  test.each([0, 100, null])(
    "still warns about an invalid target (%s) even with monitors attached",
    async (targetPercentage: number | null) => {
      serveSlo({
        sloStatus: SloStatus.Misconfigured,
        targetPercentage: targetPercentage,
      });

      render(<SloNoticeBanner sloId={SLO_ID} />);

      const banner: HTMLElement = await findBanner();

      expect(banner).toHaveAttribute("role", "alert");
      expect(banner).toHaveClass("bg-amber-50", "border-amber-200");
      expect(
        screen.getByText("The target is out of range"),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("link", { name: "Edit objective" }),
      ).toHaveAttribute("href", SETTINGS_PATH);
      expect(screen.queryByText(WAITING_TITLE)).toBeNull();
    },
  );

  test("asks a brand-new SLO for monitors before its first evaluation", async () => {
    serveSlo({ sloStatus: null, lastEvaluatedAt: null, monitors: [] });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    expect(screen.getByText("No monitors attached")).toBeInTheDocument();
  });

  test("explains a paused SLO and links to its monitors", async () => {
    serveSlo({ sloStatus: SloStatus.Paused });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    const banner: HTMLElement = await findBanner();

    expect(banner).toHaveAttribute("role", "status");
    expect(screen.getByText("Measurement is paused")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "View monitors" })).toHaveAttribute(
      "href",
      MONITORS_PATH,
    );
  });

  test("does not link to the Monitors page from the Monitors page", async () => {
    goTo(MONITORS_PATH);
    serveSlo({ sloStatus: SloStatus.Paused });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    expect(screen.queryByRole("link")).toBeNull();
  });

  test("says an SLO with monitors is simply waiting for its first evaluation, with no link", async () => {
    serveSlo({ sloStatus: null, lastEvaluatedAt: null });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    expect(screen.getByText("Not evaluated yet")).toBeInTheDocument();
    expect(screen.queryByRole("link")).toBeNull();
  });

  test("re-reads the SLO when its refresh toggle changes, so a fixed problem disappears", async () => {
    const getItem: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValueOnce(makeSlo({ ...MEASURING, isEnabled: false }))
      .mockResolvedValueOnce(makeSlo(MEASURING));

    const { rerender } = render(
      <SloNoticeBanner sloId={SLO_ID} refreshToggle="0" />,
    );

    await findBanner();
    expect(screen.getByText("This SLO is disabled")).toBeInTheDocument();

    rerender(<SloNoticeBanner sloId={SLO_ID} refreshToggle="1" />);

    await waitFor(() => {
      expect(screen.queryByTestId(BANNER_TEST_ID)).toBeNull();
    });
    expect(getItem).toHaveBeenCalledTimes(2);
  });

  test("changes from a missing-monitor warning to evaluation information after attaching monitors, then disappears after a healthy evaluation", async () => {
    const getItem: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValueOnce(
        makeSlo({
          ...MEASURING,
          sloStatus: SloStatus.Misconfigured,
          monitors: [],
        }),
      )
      .mockResolvedValueOnce(
        makeSlo({ ...MEASURING, sloStatus: SloStatus.Misconfigured }),
      )
      .mockResolvedValueOnce(makeSlo(MEASURING));

    const { rerender } = render(
      <SloNoticeBanner sloId={SLO_ID} refreshToggle="0" />,
    );

    expect(await findBanner()).toHaveAttribute("role", "alert");
    expect(screen.getByText("No monitors attached")).toBeInTheDocument();

    rerender(<SloNoticeBanner sloId={SLO_ID} refreshToggle="1" />);

    expect(await screen.findByText(WAITING_TITLE)).toBeInTheDocument();
    expect(screen.getByTestId(BANNER_TEST_ID)).toHaveAttribute(
      "role",
      "status",
    );
    expect(screen.queryByText("No monitors attached")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByRole("link", { name: "View monitors" })).toHaveAttribute(
      "href",
      MONITORS_PATH,
    );

    rerender(<SloNoticeBanner sloId={SLO_ID} refreshToggle="2" />);

    await waitFor(() => {
      expect(screen.queryByTestId(BANNER_TEST_ID)).toBeNull();
    });
    expect(getItem).toHaveBeenCalledTimes(3);
  });
});

/*
 * "Turn evaluation on": a disabled SLO is turned back on from the banner on
 * any of its pages, writing what the Evaluation card's switch on Settings
 * writes, gated like it, and the banner and the switch follow each other.
 */
describe("SloNoticeBanner turns evaluation back on in place", () => {
  function pressTurnOn(): void {
    fireEvent.click(screen.getByTestId(TURN_SLO_EVALUATION_ON_BUTTON_TEST_ID));
  }

  test("pressing it saves isEnabled on the SLO, and the banner reads again and goes", async () => {
    allowEvaluationSwitch();
    const getItem: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValueOnce(makeSlo({ ...MEASURING, isEnabled: false }))
      .mockResolvedValueOnce(makeSlo(MEASURING));
    const update: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "updateById")
      .mockResolvedValue(new HTTPResponse<JSONObject>(200, {}, {}));

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();
    pressTurnOn();

    await waitFor(() => {
      expect(update).toHaveBeenCalledWith({
        modelType: ServiceLevelObjective,
        id: SLO_ID,
        data: { isEnabled: true },
      });
    });

    await waitFor(() => {
      expect(screen.queryByTestId(BANNER_TEST_ID)).toBeNull();
    });
    expect(getItem).toHaveBeenCalledTimes(2);
  });

  test("it is offered on the Settings page too, where the switch is", async () => {
    goTo(SETTINGS_PATH);
    allowEvaluationSwitch();
    serveSlo({ isEnabled: false });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    expect(
      screen.getByTestId(TURN_SLO_EVALUATION_ON_BUTTON_TEST_ID),
    ).toBeInTheDocument();
  });

  test("someone who may not switch evaluation sees it locked, with why, and a press saves nothing", async () => {
    allowEvaluationSwitch({
      isAllowed: false,
      disabledReason:
        "You need one of these permissions to update this SLO: Edit Service Level Objective.",
    });
    serveSlo({ isEnabled: false });
    const update: ReturnType<typeof jest.spyOn> = jest.spyOn(
      ModelAPI,
      "updateById",
    );

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    const button: HTMLElement = screen.getByTestId(
      TURN_SLO_EVALUATION_ON_BUTTON_TEST_ID,
    );
    expect(button).toBeDisabled();

    pressTurnOn();
    await act(async () => {
      await Promise.resolve();
    });

    expect(update).not.toHaveBeenCalled();
  });

  test("before the permissions arrive there is no button, and no accusation", async () => {
    allowEvaluationSwitch({ isAllowed: false });
    serveSlo({ isEnabled: false });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    expect(
      screen.queryByTestId(TURN_SLO_EVALUATION_ON_BUTTON_TEST_ID),
    ).toBeNull();
    expect(screen.getByText("This SLO is disabled")).toBeInTheDocument();
  });

  test("a refused save says why in the banner, and the banner stays", async () => {
    allowEvaluationSwitch();
    serveSlo({ isEnabled: false });
    jest
      .spyOn(ModelAPI, "updateById")
      .mockRejectedValue(new Error("The SLO could not be saved."));

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();
    pressTurnOn();

    expect(
      await screen.findByTestId(TURN_SLO_EVALUATION_ON_ERROR_TEST_ID),
    ).toHaveTextContent("The SLO could not be saved.");
    expect(screen.getByRole("alert")).toHaveTextContent(
      "The SLO could not be saved.",
    );
    expect(screen.getByText("This SLO is disabled")).toBeInTheDocument();
  });

  test("evaluation switched on elsewhere on the screen reads the SLO again", async () => {
    allowEvaluationSwitch();
    const getItem: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValueOnce(makeSlo({ ...MEASURING, isEnabled: false }))
      .mockResolvedValueOnce(makeSlo(MEASURING));

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    await act(async () => {
      announceModelSwitchSaved({
        modelType: ServiceLevelObjective,
        modelId: SLO_ID,
        column: "isEnabled",
        value: true,
      });
    });

    await waitFor(() => {
      expect(screen.queryByTestId(BANNER_TEST_ID)).toBeNull();
    });
    expect(getItem).toHaveBeenCalledTimes(2);
  });

  test("evaluation switched off elsewhere raises the banner without a reload", async () => {
    allowEvaluationSwitch();
    const getItem: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValueOnce(makeSlo(MEASURING))
      .mockResolvedValueOnce(makeSlo({ ...MEASURING, isEnabled: false }));

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await waitFor(() => {
      expect(getItem).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByTestId(BANNER_TEST_ID)).toBeNull();

    await act(async () => {
      announceModelSwitchSaved({
        modelType: ServiceLevelObjective,
        modelId: SLO_ID,
        column: "isEnabled",
        value: false,
      });
    });

    expect(await screen.findByText("This SLO is disabled")).toBeInTheDocument();
  });

  test("another SLO's or another column's save reads nothing", async () => {
    allowEvaluationSwitch();
    const getItem: ReturnType<typeof jest.spyOn> = serveSlo({
      isEnabled: false,
    });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    await act(async () => {
      announceModelSwitchSaved({
        modelType: ServiceLevelObjective,
        modelId: new ObjectID("33333333-0000-4000-8000-0000000000ff"),
        column: "isEnabled",
        value: true,
      });
      announceModelSwitchSaved({
        modelType: ServiceLevelObjective,
        modelId: SLO_ID,
        column: "isArchived",
        value: false,
      });
    });

    expect(getItem).toHaveBeenCalledTimes(1);
  });

  test("an archived SLO that is also disabled offers the way out of the archive, not the switch", async () => {
    allowEvaluationSwitch();
    serveSlo({ isArchived: true, isEnabled: false });

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await findBanner();

    expect(
      screen.queryByTestId(TURN_SLO_EVALUATION_ON_BUTTON_TEST_ID),
    ).toBeNull();
    expect(screen.getByRole("link", { name: "Open Settings" })).toHaveAttribute(
      "href",
      SETTINGS_PATH,
    );
  });
});

/*
 * #10027: a Metric SLO counts a counter's or a histogram's events, and every
 * cloud metric is written as a gauge: one on a gauge says so, instead of
 * waiting for its metric for ever.
 */
describe("SloNoticeBanner of a Metric SLO", () => {
  const SERVICE: JSONObject = { _id: "6d000000-0000-4000-8000-000000000001" };

  // Its metric's newest point, of this kind.
  function serveNewestPoint(
    pointType: string | null,
  ): ReturnType<typeof jest.spyOn> {
    const point: Metric = new Metric();

    if (pointType) {
      (point as unknown as Record<string, unknown>)["metricPointType"] =
        pointType;
    }

    return jest.spyOn(AnalyticsModelAPI, "getList").mockResolvedValue({
      data: pointType ? [point] : [],
      count: pointType ? 1 : 0,
      skip: 0,
      limit: 1,
    } as never);
  }

  function serveMetricSlo(metricName: string): void {
    serveSlo({
      sloStatus: SloStatus.Misconfigured,
      sliType: SliType.Metric,
      services: [SERVICE],
      monitors: [],
      metricQueryConfig: {
        metricName,
        kind: "Counter",
        goodFilter: "@http.response.status_code:<500",
      },
    });
  }

  test("on a gauge, says plainly that a gauge cannot be counted, and opens Settings", async () => {
    serveMetricSlo("azure_percentage_cpu_average");
    const newestPoint: ReturnType<typeof jest.spyOn> =
      serveNewestPoint("Gauge");

    render(<SloNoticeBanner sloId={SLO_ID} />);

    expect(
      await screen.findByText("Its metric is a gauge, which cannot be counted"),
    ).toBeInTheDocument();

    const banner: HTMLElement = await findBanner();

    expect(banner).toHaveAttribute("role", "alert");
    expect(banner).toHaveTextContent(
      "To measure one, create a metric monitor on it and choose monitor uptime as what this SLO measures",
    );
    expect(screen.getByRole("link", { name: "Open Settings" })).toHaveAttribute(
      "href",
      SETTINGS_PATH,
    );
    expect(screen.queryByText("Waiting for its metric")).toBeNull();

    // The kind of its newest point, read once: one row, nothing else of it.
    expect(newestPoint).toHaveBeenCalledTimes(1);
    expect(newestPoint.mock.calls[0]![0]).toMatchObject({
      select: { metricPointType: true },
      limit: 1,
    });
  });

  test("on a counter, or a metric not seen yet, it still waits for its metric", async () => {
    for (const [metricName, pointType] of [
      ["http_requests_total", "Sum"],
      ["checkout_requests_total", null],
    ] as Array<[string, string | null]>) {
      serveMetricSlo(metricName);
      const newestPoint: ReturnType<typeof jest.spyOn> =
        serveNewestPoint(pointType);

      const { unmount } = render(<SloNoticeBanner sloId={SLO_ID} />);

      expect(
        await screen.findByText("Waiting for its metric"),
      ).toBeInTheDocument();
      // Let the kind be read, and its read commit: it changes nothing.
      await waitFor(() => {
        expect(newestPoint).toHaveBeenCalledTimes(1);
      });
      await act(async () => {
        await Promise.resolve();
      });
      expect(
        screen.queryByText("Its metric is a gauge, which cannot be counted"),
      ).toBeNull();

      unmount();
      jest.restoreAllMocks();
    }
  });

  test("a monitor uptime SLO reads no metric's kind", async () => {
    const getItem: ReturnType<typeof jest.spyOn> = serveSlo({});
    const newestPoint: ReturnType<typeof jest.spyOn> =
      serveNewestPoint("Gauge");

    render(<SloNoticeBanner sloId={SLO_ID} />);

    await expectNoBanner(getItem);

    expect(newestPoint).not.toHaveBeenCalled();
  });
});
