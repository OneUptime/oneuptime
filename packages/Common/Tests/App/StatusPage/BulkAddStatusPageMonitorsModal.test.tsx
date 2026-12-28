import "@testing-library/jest-dom";
import { fireEvent, render, waitFor } from "@testing-library/react";
import React from "react";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

const MONITOR_ONE_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194161010";
const MONITOR_TWO_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194161011";
const LABEL_ONE_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194161020";
const LABEL_TWO_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194161021";

/*
 * The picker, reduced to its two ways of filling the selection. "Bulk-add by
 * label" is the one that matters here: the real control expands a label into
 * the monitors carrying it and then discards the label, so onLabelsBulkAdded
 * is the only thing that tells the modal a selection came from a label at all.
 */
jest.mock("Common/UI/Components/EntityDropdown/EntityDropdown", () => {
  return {
    __esModule: true,
    default: (props: {
      isMultiSelect?: boolean;
      error?: string;
      onChange?: (value: Array<string>) => void;
      onLabelsBulkAdded?: (labels: Array<{ id: string; name: string }>) => void;
    }) => {
      return (
        <div>
          <button
            type="button"
            onClick={() => {
              props.onChange?.([MONITOR_TWO_ID, MONITOR_ONE_ID]);
            }}
          >
            {props.isMultiSelect ? "Select two monitors" : "Select one monitor"}
          </button>
          <button
            type="button"
            onClick={() => {
              props.onChange?.([MONITOR_TWO_ID, MONITOR_ONE_ID]);
              props.onLabelsBulkAdded?.([
                { id: LABEL_ONE_ID, name: "WB Digital" },
              ]);
            }}
          >
            Bulk-add by label
          </button>
          <button
            type="button"
            onClick={() => {
              props.onChange?.([MONITOR_TWO_ID, MONITOR_ONE_ID]);
              props.onLabelsBulkAdded?.([
                { id: LABEL_TWO_ID, name: "WB Digital Service" },
              ]);
            }}
          >
            Bulk-add by a second label
          </button>
          {props.error ? <p>{props.error}</p> : null}
        </div>
      );
    },
  };
});

jest.mock("Common/UI/Components/Dropdown/Dropdown", () => {
  return {
    __esModule: true,
    DROPDOWN_MENU_Z_INDEX: 1,
    default: (props: {
      placeholder?: string;
      error?: string;
      options: Array<{ value: string }>;
      onChange?: (value: string) => void;
    }) => {
      return (
        <div>
          <button
            type="button"
            onClick={() => {
              props.onChange?.(props.options[0]!.value);
            }}
          >
            Choose {props.placeholder}
          </button>
          {props.error ? <p>{props.error}</p> : null}
        </div>
      );
    },
  };
});

jest.mock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: jest.fn(),
      create: jest.fn(),
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/BulkAddStatusPageMonitors",
  () => {
    return {
      __esModule: true,
      default: jest.fn(),
    };
  },
);

import bulkAddStatusPageMonitors, {
  BulkAddStatusPageMonitorsOptions,
  BulkAddStatusPageMonitorsResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/BulkAddStatusPageMonitors";
import BulkAddStatusPageMonitorsModal, {
  BULK_ADD_TOAST_TEST_ID,
  BulkAddStatusPageResult,
  BulkAddSummary,
  isAddedAsAsked,
  SummaryEntry,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/BulkAddStatusPageMonitorsModal";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import StatusPageMonitorRule from "../../../Models/DatabaseModels/StatusPageMonitorRule";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Toast, { ToastItem, ToastType } from "../../../UI/Utils/Toast";
import {
  getByTextOutsideFoldedHeaders,
  hasSetChip,
  listedNames,
  setChips,
} from "../../UI/Components/FoldedSection/FoldedSectionQueries";

const PROJECT_ID: ObjectID = new ObjectID(
  "0198c8ec-2a1d-7f0c-9e75-384194161001",
);
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "0198c8ec-2a1d-7f0c-9e75-384194161002",
);
const GROUP_ID: ObjectID = new ObjectID("0198c8ec-2a1d-7f0c-9e75-384194161003");

const mockBulkAdd: jest.MockedFunction<typeof bulkAddStatusPageMonitors> =
  bulkAddStatusPageMonitors as jest.MockedFunction<
    typeof bulkAddStatusPageMonitors
  >;

const mockGetList: jest.MockedFunction<any> =
  ModelAPI.getList as unknown as jest.MockedFunction<any>;

const mockCreate: jest.MockedFunction<any> =
  ModelAPI.create as unknown as jest.MockedFunction<any>;

type MakeMonitorFunction = (
  id: string,
  name: string,
  description: string,
) => Monitor;

const makeMonitor: MakeMonitorFunction = (
  id: string,
  name: string,
  description: string,
): Monitor => {
  const monitor: Monitor = new Monitor();
  monitor._id = id;
  monitor.name = name;
  monitor.description = description;
  return monitor;
};

type MakeResourceFunction = (monitorId: string) => StatusPageResource;

const makeResource: MakeResourceFunction = (
  monitorId: string,
): StatusPageResource => {
  const resource: StatusPageResource = new StatusPageResource();
  resource._id = `resource-for-${monitorId}`;
  resource.monitorId = new ObjectID(monitorId);
  return resource;
};

/*
 * The modal reads the monitors it was handed and, separately, the resources
 * the status page already has - so the list mock answers by model.
 */
type MockListsFunction = (
  existingResources?: Array<StatusPageResource>,
) => void;

const mockLists: MockListsFunction = (
  existingResources: Array<StatusPageResource> = [],
): void => {
  mockGetList.mockImplementation(async (data: any): Promise<any> => {
    if (data.modelType === StatusPageResource) {
      return { data: existingResources, count: existingResources.length };
    }

    return {
      data: [
        makeMonitor(MONITOR_ONE_ID, "Checkout API", "Takes payments"),
        makeMonitor(MONITOR_TWO_ID, "Billing Worker", "Sends invoices"),
      ],
      count: 2,
    };
  });
};

type RenderModalFunction = (
  overrides?: Partial<
    React.ComponentProps<typeof BulkAddStatusPageMonitorsModal>
  >,
) => ReturnType<typeof render>;

const renderModal: RenderModalFunction = (
  overrides: Partial<
    React.ComponentProps<typeof BulkAddStatusPageMonitorsModal>
  > = {},
): ReturnType<typeof render> => {
  return render(
    <BulkAddStatusPageMonitorsModal
      projectId={PROJECT_ID}
      statusPageId={STATUS_PAGE_ID}
      statusPageGroupId={GROUP_ID}
      onClose={jest.fn()}
      onComplete={jest.fn()}
      {...overrides}
    />,
  );
};

type SubmitFunction = (view: ReturnType<typeof render>) => Promise<void>;

/*
 * One page: the monitors, then the display options folded under Advanced at
 * their defaults. Add Monitors is the dialog's one button, there from the
 * start - there is no step to walk to first.
 */
const submit: SubmitFunction = async (
  view: ReturnType<typeof render>,
): Promise<void> => {
  await waitFor(() => {
    expect(view.getByTestId("modal-footer-submit-button")).toHaveTextContent(
      "Add Monitors",
    );
  });
  expect(view.queryByTestId("modal-footer-next-button")).toBeNull();
  fireEvent.click(view.getByTestId("modal-footer-submit-button"));
};

type AdvancedHeaderFunction = (
  view: ReturnType<typeof render>,
) => Promise<HTMLElement>;

const advancedHeader: AdvancedHeaderFunction = async (
  view: ReturnType<typeof render>,
): Promise<HTMLElement> => {
  return view.findByRole("button", { name: "More fields" });
};

const callOrder: Array<string> = [];

// What each toast the dialog showed says, and offers.
type AddedToastsFunction = () => Array<{
  title: string;
  description: unknown;
  action: string | undefined;
}>;

const addedToasts: AddedToastsFunction = (): Array<{
  title: string;
  description: unknown;
  action: string | undefined;
}> => {
  return Toast.getToasts().map((toast: ToastItem) => {
    return {
      title: toast.title,
      description: toast.description,
      action: toast.action?.title,
    };
  });
};

/** The StatusPageMonitorRule the modal asked ModelAPI to create, if any. */
type CreatedRuleFunction = () => StatusPageMonitorRule | null;

const createdRule: CreatedRuleFunction = (): StatusPageMonitorRule | null => {
  const call: any = mockCreate.mock.calls[0];

  return call ? (call[0].model as StatusPageMonitorRule) : null;
};

describe("BulkAddStatusPageMonitorsModal", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    Toast.dismissAll();

    mockLists();

    callOrder.length = 0;

    mockBulkAdd.mockImplementation(
      async (
        options: BulkAddStatusPageMonitorsOptions,
      ): Promise<BulkAddStatusPageMonitorsResult> => {
        callOrder.push("bulkAdd");
        return { succeeded: options.monitors, failed: [], skipped: [] };
      },
    );

    mockCreate.mockImplementation(async (request: any): Promise<any> => {
      callOrder.push("create");
      return request?.model;
    });
  });

  test("asks for the monitors only: no steps, no display name, the options folded", async () => {
    const view: ReturnType<typeof render> = renderModal();

    expect(view.getByText("Monitors")).toBeVisible();

    // One page: no step list, and nothing to walk to.
    expect(view.queryByRole("navigation", { name: "Progress" })).toBeNull();
    expect(view.queryByText("Monitor Details")).not.toBeInTheDocument();

    // Copied from each monitor, so never asked for.
    expect(view.queryByText("Display Name")).not.toBeInTheDocument();
    expect(view.queryByText("Description")).not.toBeInTheDocument();

    // The display options are folded under More fields, at their defaults.
    const header: HTMLElement = await advancedHeader(view);

    expect(header).toHaveAttribute("aria-expanded", "false");

    for (const title of [
      "Tooltip",
      "Show Current Resource Status",
      "Show Uptime %",
      "Show Status History Chart",
    ]) {
      // Named on the folded header; the field itself is hidden.
      expect(
        getByTextOutsideFoldedHeaders(view.baseElement, title),
      ).not.toBeVisible();
    }
    expect(listedNames(header)).toContain("Tooltip");
    // Nothing in it is set: its header says nothing.
    expect(setChips(view.baseElement)).toEqual([]);
  });

  test("has one button, Add Monitors, and no Next", async () => {
    const view: ReturnType<typeof render> = renderModal();

    await waitFor(() => {
      expect(view.getByTestId("modal-footer-submit-button")).toHaveTextContent(
        "Add Monitors",
      );
    });
    expect(view.queryByTestId("modal-footer-next-button")).toBeNull();
    expect(view.queryByRole("button", { name: "Next" })).toBeNull();
  });

  test("adds the selected monitors straight away, the Advanced options at their defaults", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(mockBulkAdd).toHaveBeenCalledTimes(1);
    });

    const options: BulkAddStatusPageMonitorsOptions =
      mockBulkAdd.mock.calls[0]![0];

    expect(
      options.monitors.map((monitor: Monitor) => {
        return monitor.name;
      }),
    ).toEqual(["Billing Worker", "Checkout API"]);
    expect(options.resourceOptions).toEqual({
      displayTooltip: undefined,
      showCurrentStatus: true,
      showUptimePercent: false,
      uptimePercentPrecision: undefined,
      showStatusHistoryChart: true,
    });
  });

  test("opens Advanced on a click, and what is changed there goes with every monitor", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));

    const header: HTMLElement = await advancedHeader(view);
    fireEvent.click(header);
    expect(header).toHaveAttribute("aria-expanded", "true");

    // Uptime is off by default; turning it on brings its precision in.
    expect(view.queryByText("Select Uptime Precision")).toBeNull();
    fireEvent.click(view.getByRole("switch", { name: /Show Uptime %/ }));
    expect(view.getByText("Select Uptime Precision")).toBeVisible();

    // And the status history chart, on by default, off.
    fireEvent.click(
      view.getByRole("switch", { name: /Show Status History Chart/ }),
    );

    // Folded again, the header says something in it is set.
    fireEvent.click(header);
    expect(hasSetChip(view.baseElement)).toBe(true);

    await submit(view);

    await waitFor(() => {
      expect(mockBulkAdd).toHaveBeenCalledTimes(1);
    });

    expect(mockBulkAdd.mock.calls[0]![0].resourceOptions).toEqual({
      displayTooltip: undefined,
      showCurrentStatus: true,
      showUptimePercent: true,
      // The precision's own default, though it was never touched.
      uptimePercentPrecision: "99.9% (One Decimal)",
      showStatusHistoryChart: false,
    });
  });

  test("requires at least one monitor before the bulk add runs", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(view.getByText("Monitors is required.")).toBeVisible();
    });

    expect(mockBulkAdd).not.toHaveBeenCalled();
  });

  test("adds the selected monitors with the shared resource options", async () => {
    const onComplete: (result: BulkAddStatusPageResult) => void = jest.fn(
      (_result: BulkAddStatusPageResult): void => {},
    );
    const view: ReturnType<typeof render> = renderModal({ onComplete });

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(mockBulkAdd).toHaveBeenCalledTimes(1);
    });

    const options: BulkAddStatusPageMonitorsOptions =
      mockBulkAdd.mock.calls[0]![0];
    expect(options.projectId).toBe(PROJECT_ID);
    expect(options.statusPageId).toBe(STATUS_PAGE_ID);
    expect(options.statusPageGroupId).toBe(GROUP_ID);

    // Monitors are added in the order they were picked, not the order they were fetched in.
    expect(
      options.monitors.map((monitor: Monitor) => {
        return monitor.name;
      }),
    ).toEqual(["Billing Worker", "Checkout API"]);

    expect(options.resourceOptions).toEqual({
      displayTooltip: undefined,
      showCurrentStatus: true,
      showUptimePercent: false,
      uptimePercentPrecision: undefined,
      showStatusHistoryChart: true,
    });

    await waitFor(() => {
      expect(onComplete).toHaveBeenCalledTimes(1);
    });

    // Added as asked: a toast says so, and no second dialog asks for Done.
    expect(addedToasts()).toEqual([
      { title: "2 monitors added", description: undefined, action: undefined },
    ]);
    expect(
      view.queryByText("Added 2 of 2 selected monitors."),
    ).not.toBeInTheDocument();
  });

  /*
   * #7466: a walk that added one monitor ended in a second dialog, "Monitors
   * Added", "Added 1 of 1 selected monitor.", with Done to click away, where
   * a toast would do.
   */
  test("closes once the monitors are added, and a toast says how many", async () => {
    const onClose: () => void = jest.fn((): void => {});
    const onComplete: (result: BulkAddStatusPageResult) => void = jest.fn(
      (_result: BulkAddStatusPageResult): void => {},
    );
    const view: ReturnType<typeof render> = renderModal({
      onClose,
      onComplete,
    });

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(onClose).toHaveBeenCalledTimes(1);
    });

    expect(onComplete).toHaveBeenCalledTimes(1);
    // No report to click away: the page that opened it closes it.
    expect(view.queryByText("Monitors Added")).not.toBeInTheDocument();
    expect(view.queryByRole("button", { name: "Done" })).toBeNull();
    expect(Toast.getToasts()).toHaveLength(1);
    expect(Toast.getToasts()[0]!.type).toBe(ToastType.Success);
    expect(Toast.getToasts()[0]!.dataTestId).toBe(BULK_ADD_TOAST_TEST_ID);
    expect(Toast.getToasts()[0]!.title).toBe("2 monitors added");
  });

  test("says one monitor in its one form", async () => {
    mockBulkAdd.mockImplementationOnce(
      async (
        options: BulkAddStatusPageMonitorsOptions,
      ): Promise<BulkAddStatusPageMonitorsResult> => {
        return { succeeded: [options.monitors[0]!], failed: [], skipped: [] };
      },
    );

    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(addedToasts()).toEqual([
        { title: "1 monitor added", description: undefined, action: undefined },
      ]);
    });
  });

  test("the toast offers what the page that opened it hands it, such as View Status Page", async () => {
    const onClick: () => void = jest.fn((): void => {});
    const view: ReturnType<typeof render> = renderModal({
      addedToastAction: { title: "View Status Page", onClick: onClick },
    });

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(Toast.getToasts()).toHaveLength(1);
    });

    expect(Toast.getToasts()[0]!.action?.title).toBe("View Status Page");
    Toast.getToasts()[0]!.action?.onClick();
    expect(onClick).toHaveBeenCalledTimes(1);
  });

  test("is titled and described by the page that opened it, where it says so", async () => {
    const view: ReturnType<typeof render> = renderModal({
      title: "Add Monitors",
      description:
        "Add the monitors visitors should see. Each one shows its live status and uptime.",
    });

    expect(
      await view.findByRole("heading", { name: "Add Monitors" }),
    ).toBeVisible();
    expect(
      view.getByText(
        "Add the monitors visitors should see. Each one shows its live status and uptime.",
      ),
    ).toBeVisible();
    expect(view.queryByText("Add Multiple Monitors")).not.toBeInTheDocument();
  });

  test("is Add Multiple Monitors where nothing names it otherwise", async () => {
    const view: ReturnType<typeof render> = renderModal();

    expect(
      await view.findByRole("heading", { name: "Add Multiple Monitors" }),
    ).toBeVisible();
  });

  test("an add that went as asked is one that added everything picked, and kept its labels", () => {
    const entry: SummaryEntry = { key: "a-0", name: "Checkout API" };
    const clean: BulkAddSummary = {
      succeeded: [entry],
      skipped: [],
      failed: [],
      monitorRule: null,
      monitorRuleError: null,
    };

    expect(isAddedAsAsked(clean)).toBe(true);
    // What it skipped is a report to read: what it added, what it skipped.
    expect(isAddedAsAsked({ ...clean, skipped: [entry] })).toBe(false);
    // Nothing added: why nothing happened is read in the dialog.
    expect(isAddedAsAsked({ ...clean, succeeded: [], skipped: [entry] })).toBe(
      false,
    );
    expect(isAddedAsAsked({ ...clean, failed: [entry] })).toBe(false);
    expect(
      isAddedAsAsked({ ...clean, monitorRuleError: new Error("Refused") }),
    ).toBe(false);
  });

  test("requires and submits a shared grid placement", async () => {
    const view: ReturnType<typeof render> = renderModal({
      gridPlacement: {
        rowLabel: "Environment",
        rowValues: ["Production", "Staging"],
        columnLabel: "Region",
        columnValues: ["US East", "EU West"],
      },
    });

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    fireEvent.click(view.getByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(view.getByText("Environment (Row) is required.")).toBeVisible();
    });
    expect(view.getByText("Region (Column) is required.")).toBeVisible();

    fireEvent.click(
      view.getByRole("button", { name: "Choose Select environment" }),
    );
    fireEvent.click(view.getByRole("button", { name: "Choose Select region" }));

    await submit(view);

    await waitFor(() => {
      expect(mockBulkAdd).toHaveBeenCalledTimes(1);
    });

    const options: BulkAddStatusPageMonitorsOptions =
      mockBulkAdd.mock.calls[0]![0];
    expect(options.rowAxisValue).toBe("Production");
    expect(options.columnAxisValue).toBe("US East");
  });

  /*
   * Issue #3420: picking monitors by label re-selects every monitor carrying
   * that label, the ones already on the page included. The modal has to tell
   * the add which monitors are already there, or each of them gets a second
   * resource and the public page lists it twice.
   */
  test("hands the status page's existing monitors to the bulk add", async () => {
    mockLists([makeResource(MONITOR_ONE_ID)]);

    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(mockBulkAdd).toHaveBeenCalledTimes(1);
    });

    const options: BulkAddStatusPageMonitorsOptions =
      mockBulkAdd.mock.calls[0]![0];
    expect(options.existingMonitorIds).toEqual([MONITOR_ONE_ID]);
  });

  test("reads the whole status page, not only the group being added to", async () => {
    mockLists([makeResource(MONITOR_ONE_ID)]);

    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(mockBulkAdd).toHaveBeenCalledTimes(1);
    });

    const resourceListCall: any = mockGetList.mock.calls.find((call: any) => {
      return call[0].modelType === StatusPageResource;
    });

    expect(resourceListCall).toBeDefined();
    expect(resourceListCall[0].query).toEqual({
      statusPageId: STATUS_PAGE_ID,
      projectId: PROJECT_ID,
    });
    expect(resourceListCall[0].query.statusPageGroupId).toBeUndefined();
    expect(resourceListCall[0].select).toMatchObject({ monitorId: true });
  });

  test("passes no existing monitors when the status page has none", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(mockBulkAdd).toHaveBeenCalledTimes(1);
    });

    expect(mockBulkAdd.mock.calls[0]![0].existingMonitorIds).toEqual([]);
  });

  test("ignores resources that point at a monitor group rather than a monitor", async () => {
    const monitorGroupResource: StatusPageResource = new StatusPageResource();
    monitorGroupResource._id = "resource-for-a-monitor-group";

    mockLists([monitorGroupResource, makeResource(MONITOR_TWO_ID)]);

    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(mockBulkAdd).toHaveBeenCalledTimes(1);
    });

    expect(mockBulkAdd.mock.calls[0]![0].existingMonitorIds).toEqual([
      MONITOR_TWO_ID,
    ]);
  });

  test("lists the monitors that were already on the page instead of failing them", async () => {
    mockBulkAdd.mockImplementationOnce(
      async (
        options: BulkAddStatusPageMonitorsOptions,
      ): Promise<BulkAddStatusPageMonitorsResult> => {
        return {
          succeeded: [options.monitors[0]!],
          failed: [],
          skipped: [options.monitors[1]!],
        };
      },
    );

    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(
        view.getByText(
          "Added 1 of 2 selected monitors. 1 monitor was already on this status page and was skipped.",
        ),
      ).toBeVisible();
    });

    /*
     * Skipped monitors are not an error, so the summary is the "Monitors
     * Added" one - a report of what it added and what it skipped, to read
     * before going on, so no toast.
     */
    expect(view.getByText("Monitors Added")).toBeVisible();
    expect(view.getByText("Added (1)")).toBeVisible();
    expect(view.getByText("Already Added (1)")).toBeVisible();
    expect(view.queryByText(/^Failed/)).not.toBeInTheDocument();
    expect(Toast.getToasts()).toHaveLength(0);
  });

  test("says nothing was added when every selected monitor is already on the page", async () => {
    mockBulkAdd.mockImplementationOnce(
      async (
        options: BulkAddStatusPageMonitorsOptions,
      ): Promise<BulkAddStatusPageMonitorsResult> => {
        return {
          succeeded: [],
          failed: [],
          skipped: options.monitors,
        };
      },
    );

    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(
        view.getByText(
          "Added 0 of 2 selected monitors. 2 monitors were already on this status page and were skipped.",
        ),
      ).toBeVisible();
    });

    expect(view.queryByText(/^Added \(/)).not.toBeInTheDocument();
    expect(view.getByText("Already Added (2)")).toBeVisible();
    expect(view.getByText("Billing Worker")).toBeVisible();
    expect(view.getByText("Checkout API")).toBeVisible();
  });

  test("counts skipped, added and failed monitors in one summary", async () => {
    mockBulkAdd.mockImplementationOnce(
      async (
        options: BulkAddStatusPageMonitorsOptions,
      ): Promise<BulkAddStatusPageMonitorsResult> => {
        return {
          succeeded: [options.monitors[0]!],
          failed: [
            {
              monitor: options.monitors[1]!,
              error: new Error("Permission denied"),
            },
          ],
          skipped: [makeMonitor(MONITOR_ONE_ID, "Legacy API", "Already there")],
        };
      },
    );

    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(
        view.getByText(
          "Added 1 of 3 selected monitors. 1 monitor was already on this status page and was skipped.",
        ),
      ).toBeVisible();
    });

    expect(view.getByText("Monitor Add Results")).toBeVisible();
    expect(view.getByText("Added (1)")).toBeVisible();
    expect(view.getByText("Already Added (1)")).toBeVisible();
    expect(view.getByText("Failed (1)")).toBeVisible();
  });

  test("surfaces a failure to read the status page's existing resources", async () => {
    mockGetList.mockImplementation(async (data: any): Promise<any> => {
      if (data.modelType === StatusPageResource) {
        throw new Error("Cannot read status page resources");
      }

      return {
        data: [makeMonitor(MONITOR_ONE_ID, "Checkout API", "Takes payments")],
        count: 1,
      };
    });

    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(view.getByText("Cannot read status page resources")).toBeVisible();
    });

    // Nothing is written when we cannot tell what is already there.
    expect(mockBulkAdd).not.toHaveBeenCalled();
  });

  test("shows a non-retryable completion summary for partial failures", async () => {
    mockBulkAdd.mockImplementationOnce(
      async (
        options: BulkAddStatusPageMonitorsOptions,
      ): Promise<BulkAddStatusPageMonitorsResult> => {
        return {
          succeeded: [options.monitors[0]!],
          failed: [
            {
              monitor: options.monitors[1]!,
              error: new Error("Permission denied"),
            },
          ],
          skipped: [],
        };
      },
    );
    const onClose: () => void = jest.fn((): void => {});
    const view: ReturnType<typeof render> = renderModal({ onClose });

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(view.getByText("Added 1 of 2 selected monitors.")).toBeVisible();
    });

    expect(view.getByText("Added (1)")).toBeVisible();
    expect(view.getByText("Failed (1)")).toBeVisible();
    expect(view.getByText("Billing Worker")).toBeVisible();
    expect(view.getByText(/Checkout API:/)).toBeVisible();
    expect(view.getByText("Permission denied")).toBeVisible();
    expect(view.queryByText("Select two monitors")).not.toBeInTheDocument();

    fireEvent.click(view.getByTestId("modal-footer-close-button"));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(mockBulkAdd).toHaveBeenCalledTimes(1);
  });
});

/*
 * #3418. Filling a group from a label used to be a one-time expansion: the
 * label became a list of monitors, each became a resource, and the label was
 * thrown away - so a monitor given that label the next day landed on no page,
 * and with ten status pages that meant re-populating groups by hand daily.
 *
 * A StatusPageMonitorRule is the durable form of the same intent; the server
 * re-runs it on every monitor create and relabel. These tests drive the real
 * modal and assert on what it actually posts.
 */
describe("BulkAddStatusPageMonitorsModal - keeping a label-filled group filled", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    Toast.dismissAll();
    callOrder.length = 0;

    mockLists();

    mockBulkAdd.mockImplementation(
      async (
        options: BulkAddStatusPageMonitorsOptions,
      ): Promise<BulkAddStatusPageMonitorsResult> => {
        callOrder.push("bulkAdd");
        return { succeeded: options.monitors, failed: [], skipped: [] };
      },
    );

    mockCreate.mockImplementation(async (request: any): Promise<any> => {
      callOrder.push("create");
      return request?.model;
    });
  });

  /*
   * The question only means something once a label has been used, so it is not
   * asked of somebody picking monitors one at a time.
   */
  test("does not ask about syncing until a label has been used", () => {
    const view: ReturnType<typeof render> = renderModal();

    expect(
      view.queryByText("Keep This Group In Sync With These Labels"),
    ).not.toBeInTheDocument();

    fireEvent.click(view.getByRole("button", { name: "Bulk-add by label" }));

    expect(
      view.getByText("Keep This Group In Sync With These Labels"),
    ).toBeVisible();
  });

  test("writes no rule for monitors picked one at a time", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Select two monitors" }));
    await submit(view);

    await waitFor(() => {
      expect(mockBulkAdd).toHaveBeenCalledTimes(1);
    });

    expect(mockCreate).not.toHaveBeenCalled();
  });

  /*
   * The headline. Before the fix nothing at all was written here, and the
   * label was gone the moment the dialog closed.
   */
  test("writes a rule for the label the group was filled from", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Bulk-add by label" }));
    await submit(view);

    await waitFor(() => {
      expect(mockCreate).toHaveBeenCalledTimes(1);
    });

    const rule: StatusPageMonitorRule | null = createdRule();

    expect(rule?.statusPageId?.toString()).toBe(STATUS_PAGE_ID.toString());
    expect(rule?.statusPageGroupId?.toString()).toBe(GROUP_ID.toString());
    expect(rule?.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(rule?.isEnabled).toBe(true);
    expect(
      (rule?.monitorLabels || []).map((label: Label) => {
        return label.id?.toString();
      }),
    ).toEqual([LABEL_ONE_ID]);
  });

  /*
   * name is a required, non-nullable column. A rule built without one is
   * rejected by the server, and the only symptom is the group quietly not
   * being kept in sync - the original bug, wearing a hat.
   */
  test("gives the rule every column the model requires", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Bulk-add by label" }));
    await submit(view);

    await waitFor(() => {
      expect(mockCreate).toHaveBeenCalledTimes(1);
    });

    const rule: StatusPageMonitorRule = createdRule()!;

    for (const column of rule.getRequiredColumns().columns) {
      expect({
        column: column,
        value: (rule as unknown as Record<string, unknown>)[column],
      }).toEqual({ column: column, value: expect.anything() });
    }

    expect(rule.name).toBe("Label: WB Digital");
  });

  /*
   * The server's backfill skips monitors already on the page, so writing the
   * rule second is the only thing stopping every monitor this add just created
   * getting a second resource - and a public page listing each one twice.
   */
  test("writes the rule only after the resources exist", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Bulk-add by label" }));
    await submit(view);

    await waitFor(() => {
      expect(mockCreate).toHaveBeenCalledTimes(1);
    });

    expect(callOrder).toEqual(["bulkAdd", "create"]);
  });

  test("carries every label when the picker was used twice", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Bulk-add by label" }));
    fireEvent.click(
      view.getByRole("button", { name: "Bulk-add by a second label" }),
    );
    await submit(view);

    await waitFor(() => {
      expect(mockCreate).toHaveBeenCalledTimes(1);
    });

    expect(
      (createdRule()?.monitorLabels || []).map((label: Label) => {
        return label.id?.toString();
      }),
    ).toEqual([LABEL_ONE_ID, LABEL_TWO_ID]);
  });

  test("names the labels it is keeping in sync with", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Bulk-add by label" }));
    fireEvent.click(
      view.getByRole("button", { name: "Bulk-add by a second label" }),
    );
    await submit(view);

    await waitFor(() => {
      expect(mockCreate).toHaveBeenCalledTimes(1);
    });

    expect(createdRule()?.name).toBe("Labels: WB Digital, WB Digital Service");
  });

  /*
   * Somebody who pruned the expanded list by hand is saying they want these
   * monitors and not the label. Turning it off has to mean exactly the old
   * behaviour.
   */
  test("writes no rule when the sync is turned off", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Bulk-add by label" }));

    const toggle: HTMLElement = view.getByRole("switch", {
      name: /Keep This Group In Sync With These Labels/,
    });

    expect(toggle.getAttribute("aria-checked")).toBe("true");
    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-checked")).toBe("false");

    await submit(view);

    await waitFor(() => {
      expect(mockBulkAdd).toHaveBeenCalledTimes(1);
    });

    expect(mockCreate).not.toHaveBeenCalled();
  });

  /*
   * A grid group places every resource in a row/column cell, and the public
   * page skips one that has neither. A rule has nowhere to record the cell, so
   * every monitor it added later would be on the page and rendered nowhere -
   * better not to offer the promise at all.
   */
  test("never offers the sync for a grid group", async () => {
    const view: ReturnType<typeof render> = renderModal({
      gridPlacement: {
        rowLabel: "Environment",
        rowValues: ["Production", "Staging"],
        columnLabel: "Region",
        columnValues: ["US East", "EU West"],
      },
    });

    fireEvent.click(view.getByRole("button", { name: "Bulk-add by label" }));

    expect(
      view.queryByText("Keep This Group In Sync With These Labels"),
    ).not.toBeInTheDocument();

    fireEvent.click(
      view.getByRole("button", { name: "Choose Select environment" }),
    );
    fireEvent.click(view.getByRole("button", { name: "Choose Select region" }));
    await submit(view);

    await waitFor(() => {
      expect(mockBulkAdd).toHaveBeenCalledTimes(1);
    });

    expect(mockCreate).not.toHaveBeenCalled();
  });

  test("tells the user the group is now kept in sync", async () => {
    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Bulk-add by label" }));
    await submit(view);

    // In the toast that says the monitors were added, under how many.
    await waitFor(() => {
      expect(addedToasts()).toEqual([
        {
          title: "2 monitors added",
          description:
            "This group now stays in sync with the labels you used. Monitors given one of those labels later are added here automatically.",
          action: undefined,
        },
      ]);
    });
  });

  /*
   * Creating a rule needs a permission adding a resource does not, so this
   * happens to real people. It must not read as a failed add - the resources
   * are there.
   */
  test("keeps the monitors it added when the rule is refused", async () => {
    mockCreate.mockRejectedValue(new Error("Permission denied"));

    const view: ReturnType<typeof render> = renderModal();

    fireEvent.click(view.getByRole("button", { name: "Bulk-add by label" }));
    await submit(view);

    expect(
      await view.findByText("Added 2 of 2 selected monitors."),
    ).toBeVisible();
    expect(
      view.getByText(/could not be kept in sync with the labels you used/),
    ).toBeVisible();
  });
});
