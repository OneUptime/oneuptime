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
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A scheduled maintenance template walks the steps of Create Scheduled
 * Maintenance Event - Event, Resources Affected - with its own name in
 * front and its recurring schedule at the end (it walked eight steps). Drawn here through the real ModelForm and BasicForm, as the
 * templates table's Create dialog draws it, with only the network and the
 * signed-in user stubbed. And the template's page says what its subscriber
 * switches do in the same words as the form.
 */

jest.mock("../../../UI/Utils/Permission", () => {
  const actualPermission: Record<string, unknown> = jest.requireActual(
    "../../../Types/Permission",
  ) as Record<string, unknown>;
  const PermissionEnum: Record<string, string> = actualPermission[
    "default"
  ] as Record<string, string>;
  const granted: Array<string> = [
    PermissionEnum["ProjectOwner"]!,
    PermissionEnum["User"]!,
    PermissionEnum["Public"]!,
  ];

  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return granted;
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: granted };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();
const cardModelDetailRenderMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      count: async (): Promise<number> => {
        return 0;
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
      createOrUpdate: (...args: Array<unknown>) => {
        return createOrUpdateMock(...args);
      },
    },
  };
});

// The template's page: its cards record what they are handed.
jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: unknown): React.ReactElement => {
      cardModelDetailRenderMock(props);
      return <div data-testid="card-model-detail" />;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Owners/OwnersCard",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="owners-card" />;
      },
    };
  },
);

jest.mock("../../../UI/Components/ModelDelete/ModelDelete", () => {
  return {
    __esModule: true,
    default: (): React.ReactElement => {
      return <div data-testid="model-delete" />;
    },
  };
});

import ModelForm, { FormType } from "../../../UI/Components/Forms/ModelForm";
import ScheduledMaintenanceTemplate from "../../../Models/DatabaseModels/ScheduledMaintenanceTemplate";
import ScheduledMaintenanceTemplateView from "../../../../App/FeatureSet/Dashboard/src/Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceTemplateView";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import PositiveNumber from "../../../Types/PositiveNumber";
import {
  TEMPLATE_TIMEZONE_DESCRIPTION,
  getFormSteps,
  getTemplateFormFields,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/ScheduledMaintenanceEvents/Settings/ScheduledMaintenanceTemplates";
import OneUptimeDate from "../../../Types/Date";
import Timezone from "../../../Types/Timezone";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import { PublicNoteNothingSentReason } from "../../../Types/StatusPage/PublicNoteReach";
import MaintenanceStatusPagesCopy from "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/MaintenanceStatusPagesCopy";
import {
  MAINTENANCE_NOT_SHOWN_ON_PAGES_PICKED,
  MAINTENANCE_SUBSCRIBERS_NOT_NOTIFIED,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/ScheduledMaintenanceReach";
import { MAINTENANCE_NOTIFY_OPTIONS_REASON_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/ScheduledMaintenanceReachLines";
import {
  ScheduledMaintenanceReachAsk,
  answerScheduledMaintenanceReach,
  maintenanceNothingSent,
} from "./ScheduledMaintenanceReachAnswers";
import userEvent from "@testing-library/user-event";

const STATUS_PAGE_ID: string = "22222222-2222-4222-8222-222222222222";

function makeStatusPage(): StatusPage {
  const statusPage: StatusPage = new StatusPage();
  statusPage._id = STATUS_PAGE_ID;
  statusPage.name = "Acme Public Status";
  return statusPage;
}

// Picks the status page in the picker, as a person does.
async function pickStatusPage(): Promise<void> {
  const user: ReturnType<typeof userEvent.setup> = userEvent.setup();

  await user.click(
    screen.getByRole("combobox", {
      name: /Show event on these status pages/,
    }),
  );
  await user.click(
    await screen.findByRole("option", { name: /Acme Public Status/ }),
  );
}

const FORM_ID: string = "create-template-form";

function renderTemplateForm(): void {
  render(
    <MemoryRouter>
      <ModelForm<ScheduledMaintenanceTemplate>
        modelType={ScheduledMaintenanceTemplate}
        id={FORM_ID}
        name="Create Scheduled Maintenance Template"
        formType={FormType.Create}
        steps={getFormSteps({ isViewPage: false })}
        fields={getTemplateFormFields({ isViewPage: false })}
        submitButtonText="Create Template"
        onSuccess={(): void => {}}
      />
    </MemoryRouter>,
  );
}

function form(): HTMLElement {
  return document.getElementById(FORM_ID)!;
}

function stepTitles(): Array<string> {
  return within(screen.getByRole("navigation", { name: "Progress" }))
    .getAllByRole("listitem")
    .map((item: HTMLElement): string => {
      return (item.textContent || "").trim();
    });
}

function currentStepTitle(): string {
  return (
    screen
      .getByRole("navigation", { name: "Progress" })
      .querySelector("[aria-current='step']")?.textContent || ""
  ).trim();
}

function labelledControl(labelText: string): HTMLInputElement {
  const label: HTMLLabelElement | undefined = Array.from(
    form().querySelectorAll("label"),
  ).find((candidate: HTMLLabelElement): boolean => {
    return (candidate.textContent || "").trim().startsWith(labelText);
  });

  expect(`${labelText}: ${Boolean(label)}`).toBe(`${labelText}: true`);

  return form().querySelector(
    `[id="${label!.getAttribute("for")}"]`,
  ) as HTMLInputElement;
}

function labelText(labelStart: string): string {
  const label: HTMLLabelElement | undefined = Array.from(
    form().querySelectorAll("label"),
  ).find((candidate: HTMLLabelElement): boolean => {
    return (candidate.textContent || "").trim().startsWith(labelStart);
  });

  return (label?.textContent || "").trim();
}

async function fillTemplateInfo(): Promise<void> {
  // The fields arrive once the form has worked out what it may show.
  await waitFor(() => {
    expect(labelText("Template Name")).not.toBe("");
  });
  /*
   * And the form starts from its defaults in an effect after they are
   * drawn, which React runs in a task of its own: typing before it has run
   * would keep it from running at all (a person cannot type that fast).
   */
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });

  fireEvent.change(labelledControl("Template Name"), {
    target: { value: "Weekly database patching" },
  });
  fireEvent.change(labelledControl("Template Description"), {
    target: { value: "Used for the Sunday patch window." },
  });
  await act(async () => {});
}

// What a folded section holds: the body its header controls.
function sectionBody(header: HTMLElement): HTMLElement {
  return document.getElementById(header.getAttribute("aria-controls")!)!;
}

// The fields in an element, by the labels they are drawn with.
function fieldLabelsIn(element: HTMLElement): Array<string> {
  return Array.from(element.querySelectorAll("label"))
    .map((label: HTMLLabelElement): string => {
      return (label.textContent || "").replace("(Optional)", "").trim();
    })
    .filter((text: string, index: number, all: Array<string>): boolean => {
      return Boolean(text) && all.indexOf(text) === index;
    });
}

async function goToNextStep(expectedTitle: string): Promise<void> {
  fireEvent.click(screen.getByRole("button", { name: "Next" }));

  await waitFor(() => {
    expect(currentStepTitle()).toBe(expectedTitle);
  });
}

function createdTemplate(): ScheduledMaintenanceTemplate {
  expect(createOrUpdateMock).toHaveBeenCalledTimes(1);

  return (
    createOrUpdateMock.mock.calls[0]![0] as {
      model: ScheduledMaintenanceTemplate;
    }
  ).model;
}

// The form, filled to its Recurring step.
async function renderToRecurringStep(): Promise<void> {
  renderTemplateForm();
  await screen.findByRole("navigation", { name: "Progress" });
  await fillTemplateInfo();
  await goToNextStep("Maintenance Details");
  fireEvent.change(labelledControl("Title"), {
    target: { value: "Database maintenance" },
  });
  await act(async () => {});
  await goToNextStep("Resources Affected");
  await goToNextStep("Recurring");
}

// The time zone's picker, named by its field's label.
function timezonePicker(): HTMLElement {
  return screen.getByRole("combobox", { name: /Timezone/ });
}

// The interval's unit picker: the step's other picker, which no label names.
function intervalUnitPicker(): HTMLElement {
  const pickers: Array<HTMLElement> = within(form())
    .getAllByRole("combobox")
    .filter((picker: HTMLElement): boolean => {
      return !picker.getAttribute("aria-labelledby");
    });

  expect(pickers).toHaveLength(1);

  return pickers[0]!;
}

// Every `count` `unit`s, as a person types the number and picks the unit.
async function fillInterval(count: string, unit: string): Promise<void> {
  fireEvent.change(form().querySelector("input[type='number']")!, {
    target: { value: count },
  });
  await act(async () => {});

  const user: ReturnType<typeof userEvent.setup> = userEvent.setup();

  await user.click(intervalUnitPicker());
  await user.click(await screen.findByRole("option", { name: unit }));
  await act(async () => {});
}

beforeEach(() => {
  getListMock.mockReset();
  getItemMock.mockReset();
  getItemMock.mockResolvedValue(null);
  createOrUpdateMock.mockReset();
  cardModelDetailRenderMock.mockReset();
  PermissionGate.clearPermissionPropsCache();

  getListMock.mockImplementation(
    async (
      args: unknown,
    ): Promise<{
      data: Array<BaseModel>;
      count: number;
      skip: number;
      limit: number;
    }> => {
      // The project's one status page, for the picker.
      if (
        (args as { modelType?: DatabaseBaseModelType } | undefined)
          ?.modelType === StatusPage
      ) {
        return { data: [makeStatusPage()], count: 1, skip: 0, limit: 100 };
      }

      return { data: [], count: 0, skip: 0, limit: 100 };
    },
  );

  createOrUpdateMock.mockImplementation(
    async (data: unknown): Promise<{ data: Record<string, unknown> }> => {
      return {
        data: BaseModel.toJSON(
          (data as { model: ScheduledMaintenanceTemplate }).model,
          ScheduledMaintenanceTemplate,
        ),
      };
    },
  );
});

afterEach(() => {
  cleanup();
  // The reach answers stood in by a test.
  jest.restoreAllMocks();
});

describe("Create Scheduled Maintenance Template", () => {
  test("walks the event's steps, with the template in front and its schedule at the end", async () => {
    renderTemplateForm();

    await screen.findByRole("navigation", { name: "Progress" });

    expect(stepTitles()).toEqual([
      "Template Info",
      "Maintenance Details",
      "Resources Affected",
      "Recurring",
    ]);
  });

  test("asks for the template name, leaves template description optional, and asks for the event's title but not its description", async () => {
    renderTemplateForm();
    await screen.findByRole("navigation", { name: "Progress" });
    await waitFor(() => {
      expect(labelText("Template Name")).not.toBe("");
    });

    expect(labelText("Template Name")).not.toContain("(Optional)");
    expect(labelText("Template Description")).toContain("(Optional)");

    // Leaving Template Description empty still advances to Maintenance Details.
    await act(async () => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
    });
    fireEvent.change(labelledControl("Template Name"), {
      target: { value: "Weekly database patching" },
    });
    await act(async () => {});
    await goToNextStep("Maintenance Details");

    expect(labelText("Title")).not.toContain("(Optional)");
    expect(labelText("Description")).toContain("(Optional)");
  });

  test("offers all 16 other affected resource types matching ScheduledMaintenance Create", () => {
    const fields: Array<{
      field?: Record<string, unknown>;
      title?: string;
      getCustomElement?: (
        values: Record<string, unknown>,
        props: Record<string, unknown>,
      ) => React.ReactElement;
    }> = getTemplateFormFields({ isViewPage: false }) as unknown as Array<{
      field?: Record<string, unknown>;
      title?: string;
      getCustomElement?: (
        values: Record<string, unknown>,
        props: Record<string, unknown>,
      ) => React.ReactElement;
    }>;

    const otherResourcesField:
      | {
          getCustomElement?: (
            values: Record<string, unknown>,
            props: Record<string, unknown>,
          ) => React.ReactElement;
        }
      | undefined = fields.find((candidate: { title?: string }): boolean => {
      return candidate.title === "Other Affected Resources";
    });

    expect(otherResourcesField).toBeDefined();
    const pickerElement: React.ReactElement = otherResourcesField!
      .getCustomElement!({}, {});
    const resourceTypes: Array<string> = (
      pickerElement.props as { resourceTypes?: Array<string> }
    ).resourceTypes!;

    expect(resourceTypes).toEqual([
      "Host",
      "KubernetesCluster",
      "DockerHost",
      "PodmanHost",
      "ProxmoxCluster",
      "OpenStackCloud",
      "VMwareVCenter",
      "XcpNgPool",
      "CephCluster",
      "StorageArray",
      "DockerSwarmCluster",
      "IoTFleet",
      "DatabaseServer",
      "CloudResource",
      "NetworkSite",
      "Service",
    ]);

    const registeredKeys: Array<string> = fields.flatMap(
      (candidate: { field?: Record<string, unknown> }): Array<string> => {
        return Object.keys(candidate.field || {});
      },
    );

    for (const column of [
      "hosts",
      "kubernetesClusters",
      "dockerHosts",
      "podmanHosts",
      "proxmoxClusters",
      "openStackClouds",
      "vmwareVCenters",
      "xcpNgPools",
      "cephClusters",
      "storageArrays",
      "dockerSwarmClusters",
      "iotFleets",
      "databaseServers",
      "cloudResources",
      "networkSites",
      "services",
    ]) {
      expect(registeredKeys).toContain(column);
    }
  });

  test("every step after Event is optional: Next walks them without asking, and Create Template is on the last", async () => {
    renderTemplateForm();
    await screen.findByRole("navigation", { name: "Progress" });
    await fillTemplateInfo();
    await goToNextStep("Maintenance Details");

    fireEvent.change(labelledControl("Title"), {
      target: { value: "Database maintenance" },
    });
    await act(async () => {});

    // The action is on the last step only.
    expect(
      screen.queryByRole("button", { name: "Create Template" }),
    ).not.toBeInTheDocument();

    await goToNextStep("Resources Affected");
    expect(
      screen.queryByRole("button", { name: "Create Template" }),
    ).not.toBeInTheDocument();

    await goToNextStep("Recurring");
    expect(
      screen.queryByRole("button", { name: "Next" }),
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Create Template" }));

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const template: ScheduledMaintenanceTemplate = createdTemplate();

    expect(template.templateName).toBe("Weekly database patching");
    expect(template.title).toBe("Database maintenance");
    expect(template.shouldStatusPageSubscribersBeNotifiedOnEventCreated).toBe(
      true,
    );
    expect(
      template.shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing,
    ).toBe(true);
    expect(
      template.shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded,
    ).toBe(true);
    expect(Boolean(template.isRecurringEvent)).toBe(false);
  });

  test("Event folds owners and labels under Advanced; Resources Affected asks for the monitors apart and folds the subscriber switches to a line", async () => {
    const asks: Array<ScheduledMaintenanceReachAsk> =
      answerScheduledMaintenanceReach();

    renderTemplateForm();
    await screen.findByRole("navigation", { name: "Progress" });
    await fillTemplateInfo();
    await goToNextStep("Maintenance Details");
    fireEvent.change(labelledControl("Title"), {
      target: { value: "Database maintenance" },
    });
    await act(async () => {});

    const eventAdvanced: HTMLElement = screen.getByRole("button", {
      name: "More fields",
    });

    expect(eventAdvanced).toHaveAttribute("aria-expanded", "false");
    expect(fieldLabelsIn(sectionBody(eventAdvanced))).toEqual([
      "Owners",
      "Labels",
    ]);

    await goToNextStep("Resources Affected");

    const notifications: HTMLElement = screen.getByRole("button", {
      name: "Subscriber Notifications",
    });

    expect(notifications).toHaveAttribute("aria-expanded", "false");
    // No page picked: events made from it appear on none (#9920).
    expect(screen.getByTestId("collapsible-section-summary")).toHaveTextContent(
      `${MaintenanceStatusPagesCopy.templateNotShownWarning} ${MAINTENANCE_SUBSCRIBERS_NOT_NOTIFIED}`,
    );
    expect(asks).toEqual([]);

    // A page that shows maintenance events and notifies: every moment.
    await pickStatusPage();
    await waitFor(() => {
      expect(
        screen.getByTestId("collapsible-section-summary"),
      ).toHaveTextContent(
        "Subscribers of the event's status pages are notified when it is scheduled, when it starts and when it ends.",
      );
    });
    expect(asks[0]!.route).toBe("/scheduled-maintenance-template/reach");
    expect(asks[0]!.statusPageIds).toEqual([STATUS_PAGE_ID]);
    expect(asks[0]!.recordId).toBeNull();

    /*
     * The monitors, the status they change to - asked whether or not a
     * monitor is picked, since a template's status also applies to the
     * monitors picked when an event is scheduled from it - and the other
     * resources. Nothing is folded under More fields on this step any more.
     */
    expect(fieldLabelsIn(form()).slice(0, 4)).toEqual([
      "Monitors",
      "Change Monitor Status to",
      "Other Affected Resources",
      "Show event on these status pages",
    ]);
    expect(
      screen.queryByRole("button", { name: "More fields" }),
    ).not.toBeInTheDocument();

    fireEvent.click(notifications);
    fireEvent.click(
      screen.getByRole("checkbox", { name: "When the event is scheduled" }),
    );
    fireEvent.click(
      screen.getByRole("checkbox", { name: "When the event ends" }),
    );
    await act(async () => {});
    fireEvent.click(notifications);

    expect(screen.getByTestId("collapsible-section-summary")).toHaveTextContent(
      "Subscribers of the event's status pages are notified when it starts.",
    );
  });

  /*
   * #9920: a template's line says what its status pages will do for an
   * event made from it, and the note under its three boxes says why nobody
   * would be told.
   */
  test("the pages picked hide maintenance events: the line and the note under the boxes say so", async () => {
    answerScheduledMaintenanceReach(
      maintenanceNothingSent(PublicNoteNothingSentReason.NoStatusPages),
    );

    renderTemplateForm();
    await screen.findByRole("navigation", { name: "Progress" });
    await fillTemplateInfo();
    await goToNextStep("Maintenance Details");
    fireEvent.change(labelledControl("Title"), {
      target: { value: "Database maintenance" },
    });
    await act(async () => {});
    await goToNextStep("Resources Affected");
    await pickStatusPage();

    await waitFor(() => {
      expect(
        screen.getByTestId("collapsible-section-summary"),
      ).toHaveTextContent(
        `${MAINTENANCE_NOT_SHOWN_ON_PAGES_PICKED} ${MAINTENANCE_SUBSCRIBERS_NOT_NOTIFIED}`,
      );
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Subscriber Notifications" }),
    );

    expect(
      await screen.findByTestId(MAINTENANCE_NOTIFY_OPTIONS_REASON_TEST_ID),
    ).toHaveTextContent(MAINTENANCE_NOT_SHOWN_ON_PAGES_PICKED);
  });

  /*
   * As on the event's own Create form: the 'scheduled' notification goes
   * out when the event shows on its status pages, and the start and end
   * boxes say what they are in their names. The columns' own help ("this
   * event event is changed to ongoing?") repeated them, typo and all.
   */
  test("the subscriber boxes say what the event's own Create form says, and no column help", async () => {
    renderTemplateForm();
    await screen.findByRole("navigation", { name: "Progress" });
    await fillTemplateInfo();
    await goToNextStep("Maintenance Details");
    fireEvent.change(labelledControl("Title"), {
      target: { value: "Database maintenance" },
    });
    await act(async () => {});
    await goToNextStep("Resources Affected");

    fireEvent.click(
      screen.getByRole("button", { name: "Subscriber Notifications" }),
    );
    await act(async () => {});

    expect(
      screen.getByText("Sent when the event shows on its status pages."),
    ).toBeVisible();
    expect(form()).not.toHaveTextContent("Should subscribers be notified");
  });

  /*
   * Once Recurring Event is on, the schedule takes two steps: how often and
   * on which clock, then the first event's times - six fields on one step
   * would overload it (#10037).
   */
  test("a recurring template asks for its whole schedule before it is saved", async () => {
    await renderToRecurringStep();

    // Off, the schedule is not asked for, and Recurring is the last step.
    expect(
      form().querySelectorAll("input[type='datetime-local']"),
    ).toHaveLength(0);
    expect(stepTitles()).toEqual([
      "Template Info",
      "Maintenance Details",
      "Resources Affected",
      "Recurring",
    ]);

    fireEvent.click(screen.getByRole("switch", { name: "Recurring Event" }));
    await act(async () => {});

    expect(stepTitles()).toEqual([
      "Template Info",
      "Maintenance Details",
      "Resources Affected",
      "Recurring",
      "First Event",
    ]);

    for (const title of ["How often should this event recur?", "Timezone"]) {
      // Required now: no "(Optional)" beside it.
      expect(labelText(title)).toBe(title);
    }

    // The first event's times wait for the next step.
    expect(
      form().querySelectorAll("input[type='datetime-local']"),
    ).toHaveLength(0);

    /*
     * How often should this event recur? starts on every 1 week (#10082), so
     * Next advances straight to First Event without asking for a pick.
     */
    expect(
      (form().querySelector("input[type='number']") as HTMLInputElement).value,
    ).toBe("1");
    expect(
      intervalUnitPicker().closest(".ou-select__control"),
    ).toHaveTextContent("Week");

    await goToNextStep("First Event");

    for (const title of [
      "First Event Scheduled At",
      "First Event Starts At",
      "First Event Ends At",
    ]) {
      expect(labelText(title)).toBe(title);
    }

    fireEvent.click(screen.getByRole("button", { name: "Create Template" }));

    expect(
      await screen.findByText("First Event Scheduled At is required."),
    ).toBeInTheDocument();
    expect(createOrUpdateMock).not.toHaveBeenCalled();
  });

  /*
   * Turning Recurring Event on starts How often should this event recur? on
   * every 1 week (#10082) - both on Create and when turning an existing
   * non-recurring template recurring in Edit - while leaving non-recurring
   * templates without an interval and preserving an existing recurring
   * template's interval.
   */
  describe("its default recurring interval", () => {
    test("saves every 1 week without touching the interval picker on Create", async () => {
      await renderToRecurringStep();
      fireEvent.click(screen.getByRole("switch", { name: "Recurring Event" }));
      await act(async () => {});

      await goToNextStep("First Event");

      for (const [title, value] of [
        ["First Event Scheduled At", "2030-06-03T09:00"],
        ["First Event Starts At", "2030-06-08T02:00"],
        ["First Event Ends At", "2030-06-08T04:00"],
      ] as Array<[string, string]>) {
        fireEvent.change(labelledControl(title), {
          target: { value: value },
        });
        await act(async () => {});
      }

      fireEvent.click(screen.getByRole("button", { name: "Create Template" }));

      await waitFor(() => {
        expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
      });

      const template: ScheduledMaintenanceTemplate = createdTemplate();

      expect(template.isRecurringEvent).toBe(true);
      expect(template.recurringInterval?.toString()).toBe("1 Week");
    });

    test("leaves recurringInterval unset when Recurring Event stays off", async () => {
      await renderToRecurringStep();

      fireEvent.click(screen.getByRole("button", { name: "Create Template" }));

      await waitFor(() => {
        expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
      });

      const template: ScheduledMaintenanceTemplate = createdTemplate();

      expect(template.isRecurringEvent).toBe(false);
      expect(template.recurringInterval).toBeUndefined();
    });

    test("starts on every 1 week when turning Recurring Event on in Edit", async () => {
      const templateId: ObjectID = new ObjectID(
        "11111111-1111-4111-8111-111111111111",
      );
      const existing: ScheduledMaintenanceTemplate =
        new ScheduledMaintenanceTemplate();
      existing._id = templateId.toString();
      existing.templateName = "Monthly database patching";
      existing.title = "Database maintenance";
      existing.isRecurringEvent = false;

      getItemMock.mockResolvedValue(existing);

      render(
        <MemoryRouter>
          <ModelForm<ScheduledMaintenanceTemplate>
            modelType={ScheduledMaintenanceTemplate}
            id={FORM_ID}
            name="Edit Scheduled Maintenance Template"
            formType={FormType.Update}
            modelIdToEdit={templateId}
            steps={getFormSteps({
              isViewPage: true,
              excludeAffectedResources: true,
            })}
            fields={getTemplateFormFields({
              isViewPage: true,
              excludeAffectedResources: true,
              templateId: templateId,
            })}
            submitButtonText="Save Changes"
            onSuccess={(): void => {}}
          />
        </MemoryRouter>,
      );

      await waitFor(() => {
        expect(labelledControl("Template Name").value).toBe(
          "Monthly database patching",
        );
      });

      await goToNextStep("Maintenance Details");
      await goToNextStep("Status Pages");
      await goToNextStep("Recurring");

      fireEvent.click(screen.getByRole("switch", { name: "Recurring Event" }));
      await act(async () => {});

      expect(
        (form().querySelector("input[type='number']") as HTMLInputElement)
          .value,
      ).toBe("1");
      expect(
        intervalUnitPicker().closest(".ou-select__control"),
      ).toHaveTextContent("Week");

      await goToNextStep("First Event");
      expect(currentStepTitle()).toBe("First Event");
    });

    test("keeps an existing template's recurring interval when toggled off and back on in Edit", async () => {
      const templateId: ObjectID = new ObjectID(
        "11111111-1111-4111-8111-111111111112",
      );
      const everyThreeDays: Recurring = new Recurring();
      everyThreeDays.intervalType = EventInterval.Day;
      everyThreeDays.intervalCount = new PositiveNumber(3);

      const existing: ScheduledMaintenanceTemplate =
        new ScheduledMaintenanceTemplate();
      existing._id = templateId.toString();
      existing.templateName = "Every three days patching";
      existing.title = "Database maintenance";
      existing.isRecurringEvent = true;
      existing.recurringInterval = everyThreeDays;

      getItemMock.mockResolvedValue(existing);

      render(
        <MemoryRouter>
          <ModelForm<ScheduledMaintenanceTemplate>
            modelType={ScheduledMaintenanceTemplate}
            id={FORM_ID}
            name="Edit Scheduled Maintenance Template"
            formType={FormType.Update}
            modelIdToEdit={templateId}
            steps={getFormSteps({
              isViewPage: true,
              excludeAffectedResources: true,
            })}
            fields={getTemplateFormFields({
              isViewPage: true,
              excludeAffectedResources: true,
              templateId: templateId,
            })}
            submitButtonText="Save Changes"
            onSuccess={(): void => {}}
          />
        </MemoryRouter>,
      );

      await waitFor(() => {
        expect(labelledControl("Template Name").value).toBe(
          "Every three days patching",
        );
      });

      await goToNextStep("Maintenance Details");
      await goToNextStep("Status Pages");
      await goToNextStep("Recurring");

      expect(
        (form().querySelector("input[type='number']") as HTMLInputElement)
          .value,
      ).toBe("3");
      expect(
        intervalUnitPicker().closest(".ou-select__control"),
      ).toHaveTextContent("Day");

      // Toggle off and back on: the existing interval stays 3 Day.
      fireEvent.click(screen.getByRole("switch", { name: "Recurring Event" }));
      await act(async () => {});
      fireEvent.click(screen.getByRole("switch", { name: "Recurring Event" }));
      await act(async () => {});

      expect(
        (form().querySelector("input[type='number']") as HTMLInputElement)
          .value,
      ).toBe("3");
      expect(
        intervalUnitPicker().closest(".ou-select__control"),
      ).toHaveTextContent("Day");
    });

    test("keeps an existing template's time zone when turning Recurring Event on in Edit", async () => {
      const templateId: ObjectID = new ObjectID(
        "11111111-1111-4111-8111-111111111113",
      );
      const existing: ScheduledMaintenanceTemplate =
        new ScheduledMaintenanceTemplate();
      existing._id = templateId.toString();
      existing.templateName = "New York patching";
      existing.title = "Database maintenance";
      existing.isRecurringEvent = false;
      existing.timezone = Timezone.AmericaNew_York;

      getItemMock.mockResolvedValue(existing);

      render(
        <MemoryRouter>
          <ModelForm<ScheduledMaintenanceTemplate>
            modelType={ScheduledMaintenanceTemplate}
            id={FORM_ID}
            name="Edit Scheduled Maintenance Template"
            formType={FormType.Update}
            modelIdToEdit={templateId}
            steps={getFormSteps({
              isViewPage: true,
              excludeAffectedResources: true,
            })}
            fields={getTemplateFormFields({
              isViewPage: true,
              excludeAffectedResources: true,
              templateId: templateId,
            })}
            submitButtonText="Save Changes"
            onSuccess={(): void => {}}
          />
        </MemoryRouter>,
      );

      await waitFor(() => {
        expect(labelledControl("Template Name").value).toBe(
          "New York patching",
        );
      });

      await goToNextStep("Maintenance Details");
      await goToNextStep("Status Pages");
      await goToNextStep("Recurring");

      fireEvent.click(screen.getByRole("switch", { name: "Recurring Event" }));
      await act(async () => {});

      expect(timezonePicker().closest(".ou-select__control")).toHaveTextContent(
        "America/New_York",
      );
      await goToNextStep("First Event");
      expect(currentStepTitle()).toBe("First Event");
    });
  });

  /*
   * The clock the schedule is read on starts on the reader's own - the
   * clock the first event's times are typed on - so nobody has to touch it,
   * and a template is saved with the one picked (#10037).
   */
  describe("its time zone", () => {
    afterEach(() => {
      OneUptimeDate.setUserTimezone(null);
    });

    async function fillFirstEventAndCreate(): Promise<void> {
      await goToNextStep("First Event");

      for (const [title, value] of [
        ["First Event Scheduled At", "2030-06-03T09:00"],
        ["First Event Starts At", "2030-06-08T02:00"],
        ["First Event Ends At", "2030-06-08T04:00"],
      ] as Array<[string, string]>) {
        fireEvent.change(labelledControl(title), {
          target: { value: value },
        });
        await act(async () => {});
      }

      fireEvent.click(screen.getByRole("button", { name: "Create Template" }));

      await waitFor(() => {
        expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
      });
    }

    test("starts on the reader's own time zone, and the template is saved with it", async () => {
      OneUptimeDate.setUserTimezone(Timezone.EuropeBerlin);

      await renderToRecurringStep();
      fireEvent.click(screen.getByRole("switch", { name: "Recurring Event" }));
      await act(async () => {});

      expect(timezonePicker().closest(".ou-select__control")).toHaveTextContent(
        "Europe/Berlin",
      );
      expect(
        within(form()).getByText(TEMPLATE_TIMEZONE_DESCRIPTION),
      ).toBeInTheDocument();

      await fillInterval("1", "Week");
      await fillFirstEventAndCreate();

      const template: ScheduledMaintenanceTemplate = createdTemplate();

      expect(template.timezone).toBe(Timezone.EuropeBerlin);
      expect(template.isRecurringEvent).toBe(true);
      expect(template.recurringInterval?.toString()).toBe("1 Week");
      // Typed on Berlin's clock: 02:00 CEST.
      expect(new Date(template.firstEventStartsAt!).toISOString()).toBe(
        "2030-06-08T00:00:00.000Z",
      );
    });

    test("another time zone can be picked, and the template is saved with that one", async () => {
      OneUptimeDate.setUserTimezone(Timezone.EuropeBerlin);

      await renderToRecurringStep();
      fireEvent.click(screen.getByRole("switch", { name: "Recurring Event" }));
      await act(async () => {});

      const user: ReturnType<typeof userEvent.setup> = userEvent.setup();

      await user.click(timezonePicker());
      await user.type(timezonePicker(), "New_York");
      await user.click(
        await screen.findByRole("option", { name: /America\/New_York/ }),
      );

      await fillInterval("1", "Day");
      await fillFirstEventAndCreate();

      expect(createdTemplate().timezone).toBe(Timezone.AmericaNew_York);
    });

    test("the field offers each clock once, under its current name", () => {
      const field: { dropdownOptions?: Array<{ value: unknown }> } | undefined =
        getTemplateFormFields({ isViewPage: false }).find(
          (candidate: { title?: string | undefined }): boolean => {
            return candidate.title === "Timezone";
          },
        ) as { dropdownOptions?: Array<{ value: unknown }> } | undefined;

      const values: Array<unknown> = (field?.dropdownOptions || []).map(
        (option: { value: unknown }): unknown => {
          return option.value;
        },
      );

      expect(values).toContain(Timezone.UTC);
      expect(values).toContain(Timezone.AmericaVancouver);
      expect(values).toContain(Timezone.AsiaKolkata);
      // A legacy name is not a second entry for the same clock.
      expect(values).not.toContain(Timezone.AsiaCalcutta);
      expect(new Set(values).size).toBe(values.length);
    });
  });

  /*
   * "How often should this event recur?" named daily, weekly, monthly or
   * yearly while its picker also offered hours. Its description now names
   * every unit the picker offers, in the picker's order - read here from
   * the picker as it is drawn, so a unit added to EventInterval fails this
   * until the sentence names it too.
   */
  test("says what the interval picker takes, naming every unit it offers", async () => {
    renderTemplateForm();
    await screen.findByRole("navigation", { name: "Progress" });
    await fillTemplateInfo();
    await goToNextStep("Maintenance Details");
    fireEvent.change(labelledControl("Title"), {
      target: { value: "Database maintenance" },
    });
    await act(async () => {});
    await goToNextStep("Resources Affected");
    await goToNextStep("Recurring");

    fireEvent.click(screen.getByRole("switch", { name: "Recurring Event" }));
    await act(async () => {});

    const picker: HTMLElement = intervalUnitPicker();

    fireEvent.keyDown(picker, { key: "ArrowDown", code: "ArrowDown" });

    const offered: Array<string> = (await screen.findAllByRole("option")).map(
      (option: HTMLElement): string => {
        return (option.textContent || "").trim();
      },
    );

    // The picker offers EventInterval whole, in its order.
    expect(offered).toEqual(Object.values(EventInterval));

    const units: Array<string> = offered.map((unit: string): string => {
      return `${unit.toLowerCase()}s`;
    });
    const sentence: string = `A number and a unit: ${units.slice(0, -1).join(", ")} or ${units[units.length - 1]}.`;

    expect(within(form()).getByText(sentence)).toBeInTheDocument();

    // Under the field's own label.
    const label: HTMLLabelElement | undefined = Array.from(
      form().querySelectorAll("label"),
    ).find((candidate: HTMLLabelElement): boolean => {
      return (candidate.textContent || "")
        .trim()
        .startsWith("How often should this event recur?");
    });

    expect(label?.nextElementSibling?.textContent).toBe(sentence);
    expect(form().textContent).not.toContain(
      "You can choose from daily, weekly, monthly, or yearly.",
    );
  });

  test("the field's description is that one sentence on the view page's Edit too", () => {
    for (const isViewPage of [false, true]) {
      const field: { description?: unknown } | undefined =
        getTemplateFormFields({
          isViewPage: isViewPage,
          excludeAffectedResources: isViewPage,
        }).find((candidate: { title?: string | undefined }): boolean => {
          return candidate.title === "How often should this event recur?";
        });

      expect(field?.description).toBe(
        "A number and a unit: hours, days, weeks, months or years.",
      );
    }
  });
});

/*
 * The template's page says what its subscriber switches do in the line the
 * form's folded section shows, rather than three "Event Created: Do Not
 * Notify Subscribers" ticks; and its reminders under the form's own name.
 */
describe("the template's page", () => {
  interface DetailField {
    title?: string;
    field: Record<string, unknown>;
    getElement?: (item: ScheduledMaintenanceTemplate) => React.ReactElement;
    showIf?: (item: ScheduledMaintenanceTemplate) => boolean;
  }

  interface CardProps {
    name: string;
    modelDetailProps: { fields: Array<DetailField> };
  }

  async function detailFields(): Promise<Array<DetailField>> {
    render(
      <MemoryRouter>
        <ScheduledMaintenanceTemplateView
          pageRoute={new Route("/dashboard/project/templates/view")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    await act(async () => {});

    const card: CardProps | undefined = (
      cardModelDetailRenderMock.mock.calls as Array<Array<CardProps>>
    )
      .map((call: Array<CardProps>): CardProps => {
        return call[0]!;
      })
      .find((props: CardProps): boolean => {
        return props.name === "Scheduled Maintenance Template Details";
      });

    expect(card).toBeDefined();

    return card!.modelDetailProps.fields;
  }

  function fieldTitled(fields: Array<DetailField>, title: string): DetailField {
    const found: DetailField | undefined = fields.find(
      (field: DetailField): boolean => {
        return field.title === title;
      },
    );

    expect(`${title}: ${Boolean(found)}`).toBe(`${title}: true`);

    return found!;
  }

  function templateWith(
    settings: Partial<ScheduledMaintenanceTemplate>,
  ): ScheduledMaintenanceTemplate {
    const template: ScheduledMaintenanceTemplate =
      new ScheduledMaintenanceTemplate();

    Object.assign(template, settings);

    return template;
  }

  beforeEach(() => {
    jest
      .spyOn(Navigation, "getLastParamAsObjectID")
      .mockReturnValue(new ObjectID("66666666-6666-4666-8666-666666666666"));
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("says what the subscriber switches do in the form's words, for the template's status pages", async () => {
    const asks: Array<ScheduledMaintenanceReachAsk> =
      answerScheduledMaintenanceReach();
    const fields: Array<DetailField> = await detailFields();
    const notifications: DetailField = fieldTitled(
      fields,
      "Subscriber Notifications",
    );

    render(
      notifications.getElement!(
        templateWith({
          _id: "66666666-6666-4666-8666-666666666666",
          statusPages: [makeStatusPage()],
          shouldStatusPageSubscribersBeNotifiedOnEventCreated: false,
          shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing: true,
          shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded: true,
          sendSubscriberNotificationsOnBeforeTheEvent: [
            Recurring.fromJSON({
              _type: "Recurring",
              value: {
                intervalType: EventInterval.Day,
                intervalCount: { _type: "PositiveNumber", value: 1 },
              },
            }),
          ],
        }),
      ),
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("template-subscriber-notifications-summary"),
      ).toHaveTextContent(
        "Subscribers of the event's status pages are notified when it starts and when it ends. They get reminders before it starts.",
      );
    });
    // Asked as the template's own, which its editor may read.
    expect(asks[0]!.route).toBe("/scheduled-maintenance-template/reach");
    expect(asks[0]!.recordId).toBe("66666666-6666-4666-8666-666666666666");

    for (const retired of [
      "Notify Status Page Subscribers",
      "Send reminders to subscribers before the event",
    ]) {
      expect(
        fields.some((field: DetailField): boolean => {
          return field.title === retired;
        }),
      ).toBe(false);
    }
  });

  test("lists the reminders under the form's name for them", async () => {
    const fields: Array<DetailField> = await detailFields();
    const reminders: DetailField = fieldTitled(
      fields,
      "Reminders before the event",
    );

    const reminder: Recurring = new Recurring();
    reminder.intervalType = EventInterval.Day;
    reminder.intervalCount = new PositiveNumber(2);

    render(
      reminders.getElement!(
        templateWith({
          sendSubscriberNotificationsOnBeforeTheEvent: [reminder],
        }),
      ),
    );

    expect(
      screen.getByText("2 Days before the event begins", { exact: false }),
    ).toBeInTheDocument();
    expect(screen.queryByText("is begins", { exact: false })).toBeNull();
  });

  /*
   * As the templates list says it: a template turned off creates no more
   * events, so its page names no next one, whatever time it still holds.
   */
  test("shows when the next event is scheduled only while the template recurs", async () => {
    const fields: Array<DetailField> = await detailFields();
    const nextEvent: DetailField = fieldTitled(
      fields,
      "Next event will be automatically scheduled at",
    );
    const at: Date = new Date("2030-06-10T09:00:00.000Z");

    expect(nextEvent.field).toEqual({ scheduleNextEventAt: true });
    expect(
      nextEvent.showIf!(
        templateWith({ isRecurringEvent: true, scheduleNextEventAt: at }),
      ),
    ).toBe(true);
    expect(
      nextEvent.showIf!(
        templateWith({ isRecurringEvent: false, scheduleNextEventAt: at }),
      ),
    ).toBe(false);
    expect(nextEvent.showIf!(templateWith({ isRecurringEvent: true }))).toBe(
      false,
    );
    expect(nextEvent.showIf!(templateWith({ isRecurringEvent: false }))).toBe(
      false,
    );
  });

  // In place of a time that has passed: the event is still to be created (#18591).
  test("says of an event that should have been created that it has not been yet", async () => {
    const fields: Array<DetailField> = await detailFields();
    const nextEvent: DetailField = fieldTitled(
      fields,
      "Next event will be automatically scheduled at",
    );
    const lateEvent: DetailField = fieldTitled(fields, "Recurring Event");
    const dueAt: Date = OneUptimeDate.addRemoveMinutes(
      OneUptimeDate.getCurrentDate(),
      -60,
    );
    const late: ScheduledMaintenanceTemplate = templateWith({
      isRecurringEvent: true,
      scheduleNextEventAt: dueAt,
    });
    const onTime: ScheduledMaintenanceTemplate = templateWith({
      isRecurringEvent: true,
      scheduleNextEventAt: new Date("2030-06-10T09:00:00.000Z"),
    });
    const turnedOff: ScheduledMaintenanceTemplate = templateWith({
      isRecurringEvent: false,
      scheduleNextEventAt: dueAt,
    });

    expect(lateEvent.field).toEqual({ scheduleNextEventAt: true });
    expect([nextEvent.showIf!(late), lateEvent.showIf!(late)]).toEqual([
      false,
      true,
    ]);
    expect([nextEvent.showIf!(onTime), lateEvent.showIf!(onTime)]).toEqual([
      true,
      false,
    ]);
    expect([
      nextEvent.showIf!(turnedOff),
      lateEvent.showIf!(turnedOff),
    ]).toEqual([false, false]);

    render(lateEvent.getElement!(late));

    expect(screen.getByTestId("template-event-late").textContent).toBe(
      `An event should have been created at ${OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(dueAt)} but has not been yet. OneUptime tries again every minute.`,
    );
  });

  test("shows the time zone its schedule is read in while the template recurs, and only then, saying what it does", async () => {
    const fields: Array<DetailField> = await detailFields();
    const timezone: DetailField & { description?: unknown } = fieldTitled(
      fields,
      "Timezone",
    );

    expect(timezone.field).toEqual({ timezone: true });
    expect(timezone.description).toBe(TEMPLATE_TIMEZONE_DESCRIPTION);
    expect(timezone.showIf!(templateWith({ isRecurringEvent: true }))).toBe(
      true,
    );
    expect(timezone.showIf!(templateWith({ isRecurringEvent: false }))).toBe(
      false,
    );

    // Beside the switch, before the first event's times.
    const titles: Array<string | undefined> = fields.map(
      (field: DetailField): string | undefined => {
        return field.title;
      },
    );

    expect(titles.indexOf("Timezone")).toBe(
      titles.indexOf("Is Recurring Event") + 1,
    );
  });

  test("still shows the schedule's first event while the template recurs, and only then", async () => {
    const fields: Array<DetailField> = await detailFields();

    for (const title of [
      "First Event Scheduled At",
      "First Event Starts At",
      "First Event Ends At",
    ]) {
      const field: DetailField = fieldTitled(fields, title);

      expect(field.showIf!(templateWith({ isRecurringEvent: true }))).toBe(
        true,
      );
      expect(field.showIf!(templateWith({ isRecurringEvent: false }))).toBe(
        false,
      );
    }
  });
});
