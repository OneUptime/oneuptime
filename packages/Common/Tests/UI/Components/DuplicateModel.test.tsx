import DuplicateModel from "../../../UI/Components/DuplicateModel/DuplicateModel";
import {
  DuplicatePart,
  DuplicatePlan,
  getCopyNameField,
} from "../../../UI/Components/DuplicateModel/DuplicatePlan";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import getJestMockFunction, { MockFunction } from "../../MockType";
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
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Workflow from "../../../Models/DatabaseModels/Workflow";
import WorkflowVariable from "../../../Models/DatabaseModels/WorkflowVariable";
import Route from "../../../Types/API/Route";
import Search from "../../../Types/BaseDatabase/Search";
import TableAccessControl from "../../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../../Types/Database/CrudApiEndpoint";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import TableMetaData from "../../../Types/Database/TableMetadata";
import IconProp from "../../../Types/Icon/IconProp";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import LeaveGuard from "../../../UI/Utils/LeaveGuard";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import React from "react";

/*
 * Duplicate: a copy, named and opened.
 *
 * "Duplicate could prefill '<name> 2' the way dashboard templates now do" -
 * the 14.0.14 follow-ups. Pressing Duplicate <X> looks up the name the copy
 * starts with (the original's, numbered past the project's names) and opens
 * the dialog with it filled in; Duplicate in the dialog makes the copy and
 * opens it. A refused copy keeps the dialog open with the reason and what
 * was typed. Nothing is looked up before Duplicate is pressed.
 *
 * What the copy is made of is its plan's to say: DuplicateRecord.test has the
 * engine that makes it.
 */

/*
 * The button is gated on the viewer's permissions, so the tests say who is
 * looking: a project owner, who may create every model used here.
 */
jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return ["ProjectOwner"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: ["ProjectOwner"] };
      },
    },
  };
});

const mockNavigate: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      navigate: (...args: Array<unknown>): unknown => {
        return mockNavigate(...args);
      },
      getFirstParam: (): undefined => {
        return undefined;
      },
    },
  };
});

const mockGetItem: MockFunction = getJestMockFunction();
const mockGetList: MockFunction = getJestMockFunction();
const mockCreate: MockFunction = getJestMockFunction();
const mockDelete: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return mockGetItem(...args);
      },
      getList: (...args: Array<unknown>): unknown => {
        return mockGetList(...args);
      },
      create: (...args: Array<unknown>): unknown => {
        return mockCreate(...args);
      },
      deleteItem: (...args: Array<unknown>): unknown => {
        return mockDelete(...args);
      },
    },
  };
});

/*
 * A model with no name column: its dialog asks for something else, so
 * nothing is looked up or filled in.
 */
@TableAccessControl({
  create: [Permission.ProjectOwner],
  read: [Permission.ProjectOwner],
  update: [Permission.ProjectOwner],
  delete: [Permission.ProjectOwner],
})
@TableMetaData({
  tableName: "Foo",
  singularName: "Foo",
  pluralName: "Foos",
  icon: IconProp.Wrench,
  tableDescription: "A test model",
})
@CrudApiEndpoint(new Route("/testModel"))
class TestModel extends BaseModel {
  public changeThis?: string = "original";
}

@TableAccessControl({
  create: [],
  read: [Permission.ProjectOwner],
  update: [],
  delete: [],
})
@TableMetaData({
  tableName: "Bar",
  singularName: "Bar",
  pluralName: "Bars",
  icon: IconProp.Wrench,
  tableDescription: "Another test model",
})
@CrudApiEndpoint(new Route("/otherTestModel"))
class UnmakeableModel extends BaseModel {}

const WORKFLOW_ID: ObjectID = new ObjectID(
  "0198c8ec-2a1d-7f0c-9e75-384194161002",
);
const COPY_ID: ObjectID = new ObjectID("0198c8ec-2a1d-7f0c-9e75-38419416ffff");
const LIST_ROUTE: Route = new Route("/dashboard/project-1/workflows");

const WORKFLOW_PLAN: DuplicatePlan<Workflow> = {
  modelType: Workflow,
  description: "The copy starts off. Its owners stay with the original.",
  fields: [getCopyNameField<Workflow>("New Workflow Name")],
  leftOut: ["isEnabled"],
  parts: [],
};

const VARIABLES: DuplicatePart = {
  modelType: WorkflowVariable,
  recordColumn: "workflowId",
};

const FOO_PLAN: DuplicatePlan<TestModel> = {
  modelType: TestModel,
  description: "The copy starts turned off.",
  fields: [
    {
      field: {
        changeThis: true,
      },
      title: "Change This",
      required: false,
      placeholder: "You can change this",
    },
  ],
  leftOut: [],
  parts: [],
};

function workflowNamed(name: string): Workflow {
  const workflow: Workflow = new Workflow();
  workflow.name = name;
  return workflow;
}

function listOf<T extends BaseModel>(
  items: Array<T>,
): { data: Array<T>; count: number; skip: number; limit: number } {
  return {
    data: items,
    count: items.length,
    skip: 0,
    limit: LIMIT_PER_PROJECT,
  };
}

interface GetItemArgs {
  select: JSONObject;
  id: ObjectID;
}

interface GetListArgs {
  modelType: { new (): BaseModel };
}

interface CreateArgs {
  modelType: { new (): BaseModel };
  model: BaseModel;
}

// Whether a read is the one of the name alone, for the name the copy starts with.
function isNameLookup(args: unknown): boolean {
  return Object.keys((args as GetItemArgs).select).join() === "name";
}

/*
 * The API as Duplicate meets it: the original is called `originalName` and
 * its description is "Runs at night"; the project's names that contain the
 * looked-up text are `projectNames`; its variables are called
 * `variableNames`; a create answers with the copy, whose id is COPY_ID.
 */
function serveWorkflow(data: {
  originalName: string;
  projectNames: Array<string>;
  variableNames?: Array<string>;
}): void {
  mockGetItem.mockImplementation(async (args: unknown): Promise<Workflow> => {
    const original: Workflow = workflowNamed(data.originalName);

    if (!isNameLookup(args)) {
      original.id = WORKFLOW_ID;
      original.description = "Runs at night";
    }

    return original;
  });

  mockGetList.mockImplementation(async (args: unknown): Promise<unknown> => {
    if ((args as GetListArgs).modelType === WorkflowVariable) {
      return listOf(
        (data.variableNames || []).map((name: string): WorkflowVariable => {
          const variable: WorkflowVariable = new WorkflowVariable();
          variable.id = ObjectID.generate();
          variable.workflowId = WORKFLOW_ID;
          variable.name = name;
          return variable;
        }),
      );
    }

    return listOf(data.projectNames.map(workflowNamed));
  });

  mockCreate.mockImplementation(async (args: unknown): Promise<unknown> => {
    const copy: Workflow = new Workflow();
    copy.id = COPY_ID;

    const sentName: string | undefined = (
      (args as CreateArgs).model as Workflow
    ).name;

    if (sentName) {
      copy.name = sentName;
    }

    return { data: copy };
  });
}

interface UnansweredCreate {
  answer: () => Promise<void>;
  refuse: (reason: string) => Promise<void>;
}

// The next create, answered or refused when the test says so.
function holdCreate(): UnansweredCreate {
  let resolveCreate: (value: unknown) => void = () => {};
  let rejectCreate: (error: Error) => void = () => {};

  mockCreate.mockImplementationOnce((): Promise<unknown> => {
    return new Promise<unknown>(
      (resolve: (value: unknown) => void, reject: (error: Error) => void) => {
        resolveCreate = resolve;
        rejectCreate = reject;
      },
    );
  });

  return {
    answer: async (): Promise<void> => {
      const copy: Workflow = new Workflow();
      copy.id = COPY_ID;

      await act(async () => {
        resolveCreate({ data: copy });
      });
    },
    refuse: async (reason: string): Promise<void> => {
      await act(async () => {
        rejectCreate(new Error(reason));
      });
    },
  };
}

// The card of a workflow, its plan with what a test changes in it.
function renderWorkflowDuplicate(
  changes: Partial<DuplicatePlan<Workflow>> = {},
  navigateToOnSuccess: Route | null = LIST_ROUTE,
): void {
  render(
    <DuplicateModel<Workflow>
      plan={{ ...WORKFLOW_PLAN, ...changes }}
      modelId={WORKFLOW_ID}
      navigateToOnSuccess={navigateToOnSuccess || undefined}
    />,
  );
}

function renderFooDuplicate(): void {
  render(
    <DuplicateModel<TestModel>
      plan={FOO_PLAN}
      modelId={new ObjectID("foo")}
      navigateToOnSuccess={LIST_ROUTE}
    />,
  );
}

// The card's Duplicate <X> button.
function duplicateButton(): HTMLElement {
  return screen.getByTestId("card-button");
}

async function pressDuplicate(): Promise<void> {
  await act(async () => {
    fireEvent.click(duplicateButton());
  });
}

function dialog(): HTMLElement {
  return screen.getByRole("dialog");
}

async function openDialog(): Promise<HTMLElement> {
  await pressDuplicate();
  const opened: HTMLElement = await screen.findByRole("dialog");
  // Let the form take in what it starts with before anything is typed.
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });
  return opened;
}

function nameInput(title: string = "New Workflow Name"): HTMLInputElement {
  return within(dialog()).getByRole("textbox", {
    name: title,
  }) as HTMLInputElement;
}

async function pressDuplicateInDialog(): Promise<void> {
  await act(async () => {
    fireEvent.click(within(dialog()).getByTestId("modal-footer-submit-button"));
  });
}

function sentModel<T extends BaseModel>(call: number = 0): T {
  return (mockCreate.mock.calls[call]![0] as CreateArgs).model as T;
}

describe("DuplicateModel", () => {
  beforeEach(() => {
    mockGetItem.mockReset();
    mockGetList.mockReset();
    mockCreate.mockReset();
    mockDelete.mockReset();
    mockNavigate.mockReset();
    PermissionGate.clearPermissionPropsCache();
  });

  afterEach(() => {
    cleanup();
  });

  describe("the card", () => {
    test("says what the copy has and what stays with the original, over its button", () => {
      renderFooDuplicate();

      expect(screen.getByTestId("card-details-heading")?.textContent).toBe(
        "Duplicate Foo",
      );
      expect(screen.getByTestId("card-description")?.textContent).toBe(
        "The copy starts turned off.",
      );
      expect(screen.getByTestId("card-button")?.textContent).toBe(
        "Duplicate Foo",
      );
    });

    test("looks nothing up until Duplicate is pressed: a page someone only reads makes no request", () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });

      renderWorkflowDuplicate();

      expect(screen.getByTestId("card-button")).toHaveTextContent(
        "Duplicate Workflow",
      );
      expect(mockGetItem).not.toHaveBeenCalled();
      expect(mockGetList).not.toHaveBeenCalled();
      expect(mockCreate).not.toHaveBeenCalled();
    });

    test("says too what stays because this person may not copy it", () => {
      renderWorkflowDuplicate({
        parts: [
          {
            modelType: TestModel,
            recordColumn: "workflowId",
            staysWhenNotAllowed: "Its foos stay there too.",
          },
          {
            // Nobody but OneUptime makes one.
            modelType: UnmakeableModel,
            recordColumn: "workflowId",
            staysWhenNotAllowed: "Its bars stay there too.",
          },
        ],
      });

      expect(screen.getByTestId("card-description")?.textContent).toBe(
        "The copy starts off. Its owners stay with the original. Its bars stay there too.",
      );
    });
  });

  describe("the name the copy starts with", () => {
    test("is the original's name, numbered past the project's names", async () => {
      serveWorkflow({
        originalName: "Nightly Sync",
        projectNames: ["Nightly Sync", "Nightly Sync 2", "Nightly Sync Old"],
      });

      renderWorkflowDuplicate();
      await openDialog();

      expect(nameInput()).toHaveValue("Nightly Sync 3");
    });

    test("a copy of the first copy is the next number, not '<name> 2 2'", async () => {
      serveWorkflow({
        originalName: "Nightly Sync 2",
        projectNames: ["Nightly Sync", "Nightly Sync 2"],
      });

      renderWorkflowDuplicate();
      await openDialog();

      expect(nameInput()).toHaveValue("Nightly Sync 3");
    });

    test("is looked up by reading the original's name, then the project's names that contain it", async () => {
      serveWorkflow({
        originalName: "Nightly Sync 2",
        projectNames: ["Nightly Sync", "Nightly Sync 2"],
      });

      renderWorkflowDuplicate();
      await openDialog();

      expect(mockGetItem).toHaveBeenCalledTimes(1);
      const read: GetItemArgs = mockGetItem.mock.calls[0]![0] as GetItemArgs;
      expect(read.id).toBe(WORKFLOW_ID);
      expect(read.select).toEqual({ name: true });

      expect(mockGetList).toHaveBeenCalledTimes(1);
      const lookup: {
        query: JSONObject;
        select: JSONObject;
        limit: number;
        skip: number;
      } = mockGetList.mock.calls[0]![0] as {
        query: JSONObject;
        select: JSONObject;
        limit: number;
        skip: number;
      };

      // The series' first name: every name that could clash contains it.
      expect(lookup.query["name"]).toBeInstanceOf(Search);
      expect((lookup.query["name"] as unknown as Search<string>).value).toBe(
        "Nightly Sync",
      );
      // Archived records too, as the server's unique check counts them.
      expect(Object.keys(lookup.query)).toEqual(["name"]);
      expect(lookup.select).toEqual({ name: true });
      expect(lookup.limit).toBe(LIMIT_PER_PROJECT);
      expect(lookup.skip).toBe(0);

      // Nothing is saved by opening the dialog.
      expect(mockCreate).not.toHaveBeenCalled();
    });

    test("is still '<name> 2' when the project's names cannot be looked up", async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });
      mockGetList.mockImplementation(async (): Promise<never> => {
        throw new Error("Network error");
      });

      renderWorkflowDuplicate();
      await openDialog();

      expect(nameInput()).toHaveValue("Nightly Sync 2");
    });

    test("is left empty when the original's name cannot be read: the dialog asks for one, as it always did", async () => {
      mockGetItem.mockImplementation(async (): Promise<never> => {
        throw new Error("Network error");
      });

      renderWorkflowDuplicate();
      await openDialog();

      expect(nameInput()).toHaveValue("");
      expect(mockGetList).not.toHaveBeenCalled();
    });

    test("the button is busy while the name is looked up, and a second press looks nothing up twice", async () => {
      let answerName: (workflow: Workflow) => void = () => {};

      mockGetItem.mockImplementationOnce((): Promise<Workflow> => {
        return new Promise<Workflow>(
          (resolve: (workflow: Workflow) => void) => {
            answerName = resolve;
          },
        );
      });
      mockGetList.mockImplementation(async (): Promise<unknown> => {
        return listOf([workflowNamed("Nightly Sync")]);
      });

      renderWorkflowDuplicate();

      await act(async () => {
        fireEvent.click(duplicateButton());
        fireEvent.click(duplicateButton());
      });

      expect(mockGetItem).toHaveBeenCalledTimes(1);
      expect(screen.getByTestId("card-button")).toBeDisabled();
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

      await act(async () => {
        answerName(workflowNamed("Nightly Sync"));
      });

      await screen.findByRole("dialog");
      expect(screen.getAllByRole("dialog")).toHaveLength(1);
      expect(nameInput()).toHaveValue("Nightly Sync 2");
      expect(screen.getByTestId("card-button")).not.toBeDisabled();
    });

    test("is looked up afresh every time the dialog opens", async () => {
      serveWorkflow({
        originalName: "Nightly Sync",
        projectNames: ["Nightly Sync"],
      });

      renderWorkflowDuplicate();
      await openDialog();
      expect(nameInput()).toHaveValue("Nightly Sync 2");

      await act(async () => {
        fireEvent.click(
          within(dialog()).getByTestId("modal-footer-close-button"),
        );
      });
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

      // Someone made "Nightly Sync 2" meanwhile.
      mockGetList.mockImplementation(async (): Promise<unknown> => {
        return listOf([
          workflowNamed("Nightly Sync"),
          workflowNamed("Nightly Sync 2"),
        ]);
      });

      await openDialog();

      expect(mockGetList).toHaveBeenCalledTimes(2);
      expect(nameInput()).toHaveValue("Nightly Sync 3");
    });

    test("is not looked up when the dialog asks for no name", async () => {
      renderFooDuplicate();

      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Duplicate Foo" }));
      });

      await screen.findByRole("dialog");
      expect(mockGetItem).not.toHaveBeenCalled();
      expect(mockGetList).not.toHaveBeenCalled();
    });

    test("leaves the dialog's other fields to their own defaults", async () => {
      const MONITOR_ID: ObjectID = new ObjectID(
        "11111111-1111-4111-8111-111111111111",
      );

      mockGetItem.mockImplementation(
        async (args: unknown): Promise<Monitor> => {
          const monitor: Monitor = new Monitor();
          monitor.name = "API Monitor";

          if (!isNameLookup(args)) {
            monitor.id = MONITOR_ID;
            monitor.description = "Checks the API";
          }

          return monitor;
        },
      );
      mockGetList.mockImplementation(async (): Promise<unknown> => {
        const monitor: Monitor = new Monitor();
        monitor.name = "API Monitor";
        return listOf([monitor]);
      });
      mockCreate.mockImplementation(async (): Promise<unknown> => {
        const copy: Monitor = new Monitor();
        copy.id = COPY_ID;
        return { data: copy };
      });

      render(
        <DuplicateModel<Monitor>
          plan={{
            modelType: Monitor,
            description: "Owners stay with the original.",
            fields: [
              getCopyNameField<Monitor>("New Monitor Name"),
              {
                field: {
                  disableActiveMonitoring: true,
                },
                title: "Start with monitoring off",
                fieldType: FormFieldSchemaType.Toggle,
                defaultValue: true,
                required: false,
              },
            ],
            leftOut: [],
            parts: [],
          }}
          modelId={MONITOR_ID}
          navigateToOnSuccess={new Route("/dashboard/project-1/monitors")}
        />,
      );

      await act(async () => {
        fireEvent.click(
          screen.getByRole("button", { name: "Duplicate Monitor" }),
        );
      });
      await screen.findByRole("dialog");
      await act(async () => {
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 0);
        });
      });

      expect(nameInput("New Monitor Name")).toHaveValue("API Monitor 2");
      expect(within(dialog()).getByRole("switch")).toHaveAttribute(
        "aria-checked",
        "true",
      );

      await pressDuplicateInDialog();

      await waitFor(() => {
        expect(mockCreate).toHaveBeenCalledTimes(1);
      });
      const sent: Monitor = sentModel<Monitor>();
      expect(sent.name).toBe("API Monitor 2");
      expect(sent.disableActiveMonitoring).toBe(true);
      expect(sent.description).toBe("Checks the API");
    });
  });

  describe("Duplicate in the dialog", () => {
    test("saves the copy under the name in the dialog and opens it", async () => {
      serveWorkflow({
        originalName: "Nightly Sync",
        projectNames: ["Nightly Sync"],
      });

      renderWorkflowDuplicate();
      await openDialog();
      await pressDuplicateInDialog();

      await waitFor(() => {
        expect(mockNavigate).toHaveBeenCalledTimes(1);
      });

      expect(mockCreate).toHaveBeenCalledTimes(1);
      const sent: Workflow = sentModel<Workflow>();
      expect(sent.name).toBe("Nightly Sync 2");
      /*
       * The original is read with every setting its plan does not leave out -
       * its labels with their archive switch, so an archived one stays
       * behind.
       */
      const { select } = mockGetItem.mock.calls[1]![0] as GetItemArgs;

      expect(select).toMatchObject({
        description: true,
        graph: true,
        labels: { _id: true, isArchived: true },
      });
      expect(select).not.toHaveProperty("isEnabled");
      expect(sent.description).toBe("Runs at night");

      // The copy opens: its own page under the list's route.
      expect(mockNavigate).toHaveBeenCalledWith(
        new Route(`/dashboard/project-1/workflows/${COPY_ID.toString()}`),
        { forceNavigate: true },
      );
      await waitFor(() => {
        expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      });
    });

    test("never sends the original's id: the copy is a new record", async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });

      renderWorkflowDuplicate();
      await openDialog();
      await pressDuplicateInDialog();

      await waitFor(() => {
        expect(mockCreate).toHaveBeenCalledTimes(1);
      });

      const sent: Workflow = sentModel<Workflow>();
      expect(sent._id).toBeUndefined();
      expect(sent.id).toBeFalsy();
    });

    /*
     * Nobody can pick an archived label for anything new
     * (Common/Utils/ArchivableValues), and the server refuses a create that
     * names one: a copy of something that has one leaves it behind instead
     * of failing over it. The original keeps it.
     */
    test("an archived label stays with the original: the copy takes the others", async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });

      const live: Label = new Label();
      live._id = "0198c8ec-2a1d-7f0c-9e75-3841941610a1";
      live.isArchived = false;

      const archived: Label = new Label();
      archived._id = "0198c8ec-2a1d-7f0c-9e75-3841941610a2";
      archived.isArchived = true;

      mockGetItem.mockImplementation(
        async (args: unknown): Promise<Workflow> => {
          const original: Workflow = workflowNamed("Nightly Sync");

          if (isNameLookup(args)) {
            return original;
          }

          original.id = WORKFLOW_ID;
          original.description = "Runs at night";
          original.labels = [live, archived];
          return original;
        },
      );

      renderWorkflowDuplicate();
      await openDialog();
      await pressDuplicateInDialog();

      await waitFor(() => {
        expect(mockCreate).toHaveBeenCalledTimes(1);
      });

      const sentLabels: Array<Label> = sentModel<Workflow>().labels || [];

      expect(
        sentLabels.map((label: Label): string => {
          return label._id?.toString() || "";
        }),
      ).toEqual(["0198c8ec-2a1d-7f0c-9e75-3841941610a1"]);
      // Sent as the plain select read it: the id alone.
      expect(sentLabels[0]!.isArchived).toBeUndefined();
      expect(sentLabels[0]).toBeInstanceOf(Label);
    });

    test("saves a name typed over the one filled in", async () => {
      serveWorkflow({
        originalName: "Nightly Sync",
        projectNames: ["Nightly Sync"],
      });

      renderWorkflowDuplicate();
      await openDialog();

      await act(async () => {
        fireEvent.change(nameInput(), { target: { value: "Weekly Sync" } });
      });
      await pressDuplicateInDialog();

      await waitFor(() => {
        expect(mockCreate).toHaveBeenCalledTimes(1);
      });
      expect(sentModel<Workflow>().name).toBe("Weekly Sync");
    });

    test("still asks for a name: an emptied field is refused before anything is sent", async () => {
      serveWorkflow({
        originalName: "Nightly Sync",
        projectNames: ["Nightly Sync"],
      });

      renderWorkflowDuplicate();
      await openDialog();

      await act(async () => {
        fireEvent.change(nameInput(), { target: { value: "" } });
      });
      await pressDuplicateInDialog();

      expect(
        await within(dialog()).findByText("New Workflow Name is required."),
      ).toBeInTheDocument();
      expect(mockCreate).not.toHaveBeenCalled();
    });

    test("opens the copy once its parts are added, and they are the copy's", async () => {
      serveWorkflow({
        originalName: "Nightly Sync",
        projectNames: [],
        variableNames: ["REGION", "RETRIES"],
      });

      renderWorkflowDuplicate({ parts: [VARIABLES] });
      await openDialog();

      const createsWhenOpened: Array<number> = [];
      mockNavigate.mockImplementation(() => {
        createsWhenOpened.push(mockCreate.mock.calls.length);
      });
      await pressDuplicateInDialog();

      await waitFor(() => {
        expect(createsWhenOpened).toEqual([3]);
      });
      expect(sentModel<WorkflowVariable>(1).name).toBe("REGION");
      expect(sentModel<WorkflowVariable>(2).name).toBe("RETRIES");
      expect(sentModel<WorkflowVariable>(2).workflowId?.toString()).toBe(
        COPY_ID.toString(),
      );
    });

    test("opens nothing when the card is given nowhere to go", async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });

      renderWorkflowDuplicate({}, null);
      await openDialog();
      await pressDuplicateInDialog();

      await waitFor(() => {
        expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      });
      expect(mockCreate).toHaveBeenCalledTimes(1);
      expect(mockNavigate).not.toHaveBeenCalled();
    });
  });

  describe("a refused copy", () => {
    test("keeps the dialog open with the server's reason and the name as typed", async () => {
      serveWorkflow({
        originalName: "Nightly Sync",
        projectNames: ["Nightly Sync"],
      });
      mockCreate.mockImplementationOnce(async (): Promise<never> => {
        throw new Error("Workflow with the same name already exists.");
      });

      renderWorkflowDuplicate();
      await openDialog();

      await act(async () => {
        fireEvent.change(nameInput(), { target: { value: "Weekly Sync" } });
      });
      await pressDuplicateInDialog();

      expect(
        await within(dialog()).findByText(
          "Workflow with the same name already exists.",
        ),
      ).toBeInTheDocument();
      expect(nameInput()).toHaveValue("Weekly Sync");
      expect(mockNavigate).not.toHaveBeenCalled();
      expect(screen.queryByText("Duplicate Error")).not.toBeInTheDocument();
    });

    test("can be named again and duplicated from the same dialog", async () => {
      serveWorkflow({
        originalName: "Nightly Sync",
        projectNames: ["Nightly Sync"],
      });
      mockCreate.mockImplementationOnce(async (): Promise<never> => {
        throw new Error("Workflow with the same name already exists.");
      });

      renderWorkflowDuplicate();
      await openDialog();
      await pressDuplicateInDialog();

      await within(dialog()).findByText(
        "Workflow with the same name already exists.",
      );

      await act(async () => {
        fireEvent.change(nameInput(), {
          target: { value: "Nightly Sync (EU)" },
        });
      });
      await pressDuplicateInDialog();

      await waitFor(() => {
        expect(mockNavigate).toHaveBeenCalledTimes(1);
      });
      expect(mockCreate).toHaveBeenCalledTimes(2);
      expect(sentModel<Workflow>(0).name).toBe("Nightly Sync 2");
      expect(sentModel<Workflow>(1).name).toBe("Nightly Sync (EU)");
    });

    test("an original that cannot be found is reported in the dialog", async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });
      mockGetItem.mockImplementation(
        async (args: unknown): Promise<Workflow | null> => {
          return isNameLookup(args) ? workflowNamed("Nightly Sync") : null;
        },
      );

      renderWorkflowDuplicate();
      await openDialog();
      await pressDuplicateInDialog();

      expect(
        await within(dialog()).findByText(
          "Workflow not found. It may have been deleted.",
        ),
      ).toBeInTheDocument();
      expect(mockCreate).not.toHaveBeenCalled();
      expect(mockNavigate).not.toHaveBeenCalled();
    });

    test.each([
      ["nothing", undefined],
      ["a copy without an id", { data: new Workflow() }],
    ])(
      "a create that answers %s is reported in the dialog",
      async (_answer: string, answer: unknown) => {
        serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });
        mockCreate.mockImplementation(async (): Promise<unknown> => {
          return answer;
        });

        renderWorkflowDuplicate();
        await openDialog();
        await pressDuplicateInDialog();

        expect(
          await within(dialog()).findByText("Could not create Workflow."),
        ).toBeInTheDocument();
        expect(mockNavigate).not.toHaveBeenCalled();
      },
    );
  });

  /*
   * Closing the dialog, the page or the tab would stop nothing: whoever left
   * would not hear that a copy was refused, or is not finished.
   */
  describe("while the copy is made", () => {
    const REFUSAL: string = "Workflow with the same name already exists.";
    let create: UnansweredCreate;

    beforeEach(async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });
      create = holdCreate();

      renderWorkflowDuplicate();
      await openDialog();
      await act(async () => {
        fireEvent.change(nameInput(), { target: { value: "Weekly Sync" } });
      });
    });

    // A step to another page of the app, as a link of the menu takes it.
    function goToIncidents(): MockFunction {
      const step: MockFunction = getJestMockFunction();

      LeaveGuard.whenLeaving("/dashboard/project-1/incidents", (): void => {
        step();
      });

      return step;
    }

    test("the dialog stays as it was filled in, and cannot be closed until the copy is there", async () => {
      await pressDuplicateInDialog();

      const ways: Array<HTMLElement> = [
        within(dialog()).getByTestId("modal-footer-close-button"),
        within(dialog()).getByTestId("close-button"),
      ];

      for (const way of ways) {
        expect(way).toBeDisabled();
      }

      fireEvent.keyDown(document, { key: "Escape" });
      expect(nameInput()).toHaveValue("Weekly Sync");

      await create.refuse(REFUSAL);

      expect(within(dialog()).getByText(REFUSAL)).toBeInTheDocument();

      for (const way of ways) {
        expect(way).not.toBeDisabled();
      }
    });

    test("a step to another page waits, and is taken in place of the one to the copy", async () => {
      await pressDuplicateInDialog();
      const step: MockFunction = goToIncidents();
      expect(step).not.toHaveBeenCalled();

      await create.answer();

      expect(step).toHaveBeenCalledTimes(1);
      expect(mockNavigate).not.toHaveBeenCalled();
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    test("that step is dropped when there is no copy, so that the reason is read", async () => {
      await pressDuplicateInDialog();
      const step: MockFunction = goToIncidents();

      await create.refuse(REFUSAL);

      expect(step).not.toHaveBeenCalled();
      expect(within(dialog()).getByText(REFUSAL)).toBeInTheDocument();

      // Nothing holds the page any more.
      expect(goToIncidents()).toHaveBeenCalledTimes(1);
    });

    test("the browser asks before the tab is closed, and only then", async () => {
      const asksBeforeClosing: () => boolean = (): boolean => {
        return !window.dispatchEvent(
          new Event("beforeunload", { cancelable: true }),
        );
      };

      expect(asksBeforeClosing()).toBe(false);

      await pressDuplicateInDialog();
      expect(asksBeforeClosing()).toBe(true);

      await create.answer();

      expect(mockNavigate).toHaveBeenCalledTimes(1);
      expect(asksBeforeClosing()).toBe(false);
    });
  });

  describe("a copy that could not be finished", () => {
    // The copy is made; what follows is refused.
    function refuseVariables(): void {
      serveWorkflow({
        originalName: "Nightly Sync",
        projectNames: [],
        variableNames: ["REGION"],
      });
      const makeCopy: (args: unknown) => Promise<unknown> =
        mockCreate.getMockImplementation() as (
          args: unknown,
        ) => Promise<unknown>;

      mockCreate.mockImplementation(async (args: unknown): Promise<unknown> => {
        if ((args as CreateArgs).modelType === WorkflowVariable) {
          throw new Error("The database is read-only.");
        }

        return makeCopy(args);
      });
    }

    test("is deleted again, and the dialog says so and what could not be added", async () => {
      refuseVariables();

      renderWorkflowDuplicate({ parts: [VARIABLES] });
      await openDialog();
      await act(async () => {
        fireEvent.change(nameInput(), { target: { value: "Weekly Sync" } });
      });
      await pressDuplicateInDialog();

      expect(
        await within(dialog()).findByText(
          "The copy was deleted again, as its workflow variables could not be added. The database is read-only.",
        ),
      ).toBeInTheDocument();
      expect(mockDelete).toHaveBeenCalledTimes(1);
      expect(
        (mockDelete.mock.calls[0]![0] as { id: ObjectID }).id.toString(),
      ).toBe(COPY_ID.toString());

      // Nothing was made, so Duplicate can be pressed again.
      expect(nameInput()).toHaveValue("Weekly Sync");
      expect(mockNavigate).not.toHaveBeenCalled();
      expect(screen.queryByText("Duplicate Error")).not.toBeInTheDocument();
    });

    test("is named when it cannot be deleted, and is never made a second time from the dialog", async () => {
      refuseVariables();
      mockDelete.mockImplementation(async (): Promise<never> => {
        throw new Error("The database is read-only.");
      });

      renderWorkflowDuplicate({ parts: [VARIABLES] });
      await openDialog();
      await pressDuplicateInDialog();

      expect(await screen.findByText("Duplicate Error")).toBeInTheDocument();
      expect(screen.getByTestId("confirm-modal-description")).toHaveTextContent(
        "Nightly Sync 2 is not finished: its workflow variables could not be added. Delete it, or add what is missing. The database is read-only.",
      );
      expect(
        screen.queryByRole("textbox", { name: "New Workflow Name" }),
      ).not.toBeInTheDocument();
      expect(mockNavigate).not.toHaveBeenCalled();

      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Close" }));
      });

      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
  });

  describe("the dialog", () => {
    test("says what the copy has and what stays, with Duplicate and Cancel", async () => {
      renderFooDuplicate();

      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Duplicate Foo" }));
      });

      const confirmDialog: HTMLElement = await screen.findByRole("dialog");
      expect(
        within(confirmDialog).getByTestId("modal-title")?.textContent,
      ).toBe("Duplicate Foo");
      // As the card says it: from a list, the dialog is all there is to read.
      expect(
        within(confirmDialog).getByTestId("modal-description")?.textContent,
      ).toBe("The copy starts turned off.");
      expect(
        within(confirmDialog).getByTestId("modal-description")?.textContent,
      ).not.toMatch(/are you sure/i);
      expect(
        within(confirmDialog).getByTestId("modal-footer-submit-button")
          ?.textContent,
      ).toBe("Duplicate Foo");
      expect(
        within(confirmDialog).getByTestId("modal-footer-close-button")
          ?.textContent,
      ).toBe("Cancel");
    });

    test("Cancel closes it without saving anything", async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });

      renderWorkflowDuplicate();
      await openDialog();

      await act(async () => {
        fireEvent.click(
          within(dialog()).getByRole("button", { name: "Cancel" }),
        );
      });

      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      expect(mockCreate).not.toHaveBeenCalled();
      expect(mockNavigate).not.toHaveBeenCalled();
    });

    test("a reason shown once is gone when the dialog is opened again", async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });
      mockCreate.mockImplementationOnce(async (): Promise<never> => {
        throw new Error("Workflow with the same name already exists.");
      });

      renderWorkflowDuplicate();
      await openDialog();
      await pressDuplicateInDialog();
      await within(dialog()).findByText(
        "Workflow with the same name already exists.",
      );

      await act(async () => {
        fireEvent.click(
          within(dialog()).getByTestId("modal-footer-close-button"),
        );
      });

      await openDialog();

      expect(
        within(dialog()).queryByText(
          "Workflow with the same name already exists.",
        ),
      ).not.toBeInTheDocument();
      // And the name is the one looked up afresh, not the one typed before.
      expect(nameInput()).toHaveValue("Nightly Sync 2");
    });
  });

  describe("a copy its plan changes before it is saved", () => {
    test("prepareCopy adjusts the copy last, after the original's values and the dialog's", async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });

      const prepared: Array<Workflow> = [];

      renderWorkflowDuplicate({
        prepareCopy: (copy: Workflow): void => {
          prepared.push(copy);
          // Sees what the dialog asked, and has the last word.
          copy.description = `${copy.name} (copy)`;
          copy.isEnabled = false;
        },
      });

      await openDialog();
      await pressDuplicateInDialog();

      await waitFor(() => {
        expect(mockCreate).toHaveBeenCalledTimes(1);
      });

      expect(prepared).toHaveLength(1);

      const sent: Workflow = sentModel<Workflow>();

      expect(sent.name).toBe("Nightly Sync 2");
      expect(sent.description).toBe("Nightly Sync 2 (copy)");
      expect(sent.isEnabled).toBe(false);
      // Still a new record.
      expect(sent._id).toBeUndefined();
    });

    test("a prepareCopy that reads first is waited for: the copy is saved as it leaves it", async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });

      let release: () => void = (): void => {};
      const gate: Promise<void> = new Promise<void>((resolve: () => void) => {
        release = resolve;
      });

      renderWorkflowDuplicate({
        prepareCopy: async (copy: Workflow): Promise<void> => {
          await gate;
          copy.description = "Prepared after a read";
        },
      });

      await openDialog();
      await pressDuplicateInDialog();

      // Nothing is saved while it still reads.
      expect(mockCreate).not.toHaveBeenCalled();

      await act(async () => {
        release();
      });

      await waitFor(() => {
        expect(mockCreate).toHaveBeenCalledTimes(1);
      });

      expect(sentModel<Workflow>().description).toBe("Prepared after a read");
    });

    test("a prepareCopy that fails saves nothing", async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });

      renderWorkflowDuplicate({
        prepareCopy: async (): Promise<void> => {
          throw new Error("Could not read what the copy needs.");
        },
      });

      await openDialog();
      await pressDuplicateInDialog();

      await waitFor(() => {
        expect(
          screen.getByText("Could not read what the copy needs."),
        ).toBeInTheDocument();
      });
      expect(mockCreate).not.toHaveBeenCalled();
    });

    test("without prepareCopy the copy is saved as it was read", async () => {
      serveWorkflow({ originalName: "Nightly Sync", projectNames: [] });

      renderWorkflowDuplicate();
      await openDialog();
      await pressDuplicateInDialog();

      await waitFor(() => {
        expect(mockCreate).toHaveBeenCalledTimes(1);
      });

      expect(sentModel<Workflow>().description).toBe("Runs at night");
    });
  });
});
