import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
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
import RunbookVariableChips from "../../../../App/FeatureSet/Dashboard/src/Components/Runbook/Steps/RunbookVariableChips";
import Steps from "../../../../App/FeatureSet/Dashboard/src/Pages/Runbook/View/Steps";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Runbook from "../../../Models/DatabaseModels/Runbook";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import Permission from "../../../Types/Permission";
import { RunbookStep } from "../../../Types/Runbook/RunbookStep";
import RunbookStepType from "../../../Types/Runbook/RunbookStepType";
import { RunbookVariableScope } from "../../../Types/Runbook/RunbookVariableReference";
import {
  RunbookVariableChoice,
  RunbookVariableChoices,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Runbook/Steps/RunbookVariableChoices";
import Toast, { ToastOptions } from "../../../UI/Utils/Toast";
import API from "../../../UI/Utils/API/API";
import Clipboard from "../../../UI/Utils/Clipboard";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import { goTo, PROJECT_ID } from "./SideMenuHarness";

const RUNBOOK_ID: string = "77777777-0000-4000-8000-0000000000f2";
const EXECUTION_ID: string = "99999999-0000-4000-8000-0000000000f2";

function makeInitialSteps(): Array<RunbookStep> {
  return [
    {
      id: "step-bash",
      order: 0,
      type: RunbookStepType.Bash,
      title: "Check nginx",
      config: {
        script: "echo custom-user-script",
        agentId: "",
      },
    },
    {
      id: "step-manual",
      order: 1,
      type: RunbookStepType.Manual,
      title: "Confirm recovery",
      description: "Verify traffic is healthy.",
      config: {},
    },
  ];
}

let mockSteps: Array<RunbookStep> = makeInitialSteps();
let savedSteps: Array<RunbookStep> | null = null;
let lastToast: { title: string; options?: ToastOptions | undefined } | null =
  null;
type ApiPost = (
  ...args: Parameters<typeof API.post>
) => ReturnType<typeof API.post>;

let toastInfoSpy: SpyInstance<typeof Toast.info>;
let apiPostSpy: SpyInstance<ApiPost>;
let navigateSpy: SpyInstance<typeof Navigation.navigate>;

function openStep(title: string): void {
  const header: HTMLElement | undefined = screen
    .getAllByTestId("runbook-step-header")
    .find((el: HTMLElement): boolean => {
      return Boolean(el.textContent?.includes(title));
    });

  if (!header) {
    throw new Error(`Could not find step header for "${title}"`);
  }

  const toggle: HTMLElement | undefined = within(header)
    .getAllByRole("button")
    .find((btn: HTMLElement): boolean => {
      return btn.hasAttribute("aria-expanded");
    });

  if (!toggle) {
    throw new Error(`Could not find toggle button for "${title}"`);
  }

  fireEvent.click(toggle);
}

async function renderStepsPage(): Promise<void> {
  goTo(`/dashboard/${PROJECT_ID}/runbooks/${RUNBOOK_ID}/steps`);

  await act(async (): Promise<void> => {
    render(
      <MemoryRouter>
        <Steps
          pageRoute={RouteMap[PageMap.RUNBOOK_VIEW_STEPS] as Route}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );
  });

  await screen.findAllByTestId("runbook-step-header");
}

beforeEach(() => {
  mockSteps = makeInitialSteps();
  savedSteps = null;
  lastToast = null;

  jest
    .spyOn(PermissionUtil, "getAllPermissions")
    .mockReturnValue([
      Permission.ProjectOwner,
      Permission.EditRunbook,
      Permission.CreateRunbookExecution,
    ]);

  jest.spyOn(ModelAPI, "getItem").mockImplementation((async () => {
    const runbook: Runbook = new Runbook();
    runbook._id = RUNBOOK_ID;
    runbook.isEnabled = true;
    runbook.steps = mockSteps as unknown as JSONArray;
    return runbook;
  }) as unknown as typeof ModelAPI.getItem);

  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 100,
  } as never);

  jest.spyOn(ModelAPI, "updateById").mockImplementation((async (args: {
    data: JSONObject;
  }) => {
    savedSteps = (args.data["steps"] as unknown as Array<RunbookStep>) || [];
    return {} as never;
  }) as unknown as typeof ModelAPI.updateById);

  apiPostSpy = jest.spyOn(API, "post").mockImplementation((async (args: {
    url: { toString(): string };
  }) => {
    const urlStr: string = args.url.toString();
    if (urlStr.includes("/ai-chat/providers")) {
      return new HTTPResponse(200, { providers: [] }, {}) as never;
    }
    if (urlStr.includes(`/runbook/run/${RUNBOOK_ID}`)) {
      return new HTTPResponse(200, { _id: EXECUTION_ID }, {}) as never;
    }
    return new HTTPResponse(200, {}, {}) as never;
  }) as unknown as typeof API.post);

  navigateSpy = jest.spyOn(Navigation, "navigate").mockImplementation(() => {});

  toastInfoSpy = jest
    .spyOn(Toast, "info")
    .mockImplementation((title: string, options?: ToastOptions) => {
      lastToast = { title, options };
      return "toast-1";
    });

  jest.spyOn(Toast, "success").mockReturnValue("toast-ok");
  jest.spyOn(Toast, "error").mockReturnValue("toast-err");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Steps editor safety, velocity and Save & Run", () => {
  test("example-chip click over custom edits triggers Undo toast that restores previous script", async () => {
    await renderStepsPage();
    openStep("Check nginx");

    const scriptBox: HTMLTextAreaElement = document.getElementById(
      "runbook-step-0-bash-script",
    ) as HTMLTextAreaElement;
    expect(scriptBox).not.toBeNull();
    expect(scriptBox.value).toBe("echo custom-user-script");

    // Click an example chip — replaces script and fires Undo toast.
    const exampleButton: HTMLElement = screen.getByRole("button", {
      name: /Hello world/,
    });
    fireEvent.click(exampleButton);

    expect(scriptBox.value).toContain("Runbook step running on");
    expect(toastInfoSpy).toHaveBeenCalledTimes(1);
    expect(lastToast?.title).toBe("Replaced with example");
    expect(lastToast?.options?.action?.title).toBe("Undo");

    // Clicking Undo restores the custom user script verbatim.
    act(() => {
      lastToast?.options?.action?.onClick();
    });
    expect(scriptBox.value).toBe("echo custom-user-script");

    // Clicking an example on an empty script does NOT spam Undo toast.
    toastInfoSpy.mockClear();
    lastToast = null;
    fireEvent.change(scriptBox, { target: { value: "" } });
    fireEvent.click(exampleButton);
    expect(toastInfoSpy).not.toHaveBeenCalled();
  });

  test("deleting a step shows Undo toast and restores step at original position", async () => {
    await renderStepsPage();

    expect(screen.getAllByTestId("runbook-step-header")).toHaveLength(2);

    const deleteFirst: HTMLElement = screen.getByRole("button", {
      name: "Delete Check nginx",
    });
    fireEvent.click(deleteFirst);

    expect(screen.getAllByTestId("runbook-step-header")).toHaveLength(1);
    expect(lastToast?.title).toBe("Removed Check nginx");
    expect(lastToast?.options?.action?.title).toBe("Undo");

    act(() => {
      lastToast?.options?.action?.onClick();
    });

    const restoredHeaders: Array<HTMLElement> = screen.getAllByTestId(
      "runbook-step-header",
    );
    expect(restoredHeaders).toHaveLength(2);
    expect(restoredHeaders[0]).toHaveTextContent("Check nginx");
    expect(restoredHeaders[1]).toHaveTextContent("Confirm recovery");
  });

  test("supports Duplicate, Move Up / Move Down boundaries, Expand/Collapse All, and Cmd+S", async () => {
    await renderStepsPage();

    // First step's Move Up is disabled; last step's Move Down is disabled.
    const moveUp0: HTMLButtonElement = screen.getByTestId(
      "runbook-step-0-move-up",
    ) as HTMLButtonElement;
    const moveDown0: HTMLButtonElement = screen.getByTestId(
      "runbook-step-0-move-down",
    ) as HTMLButtonElement;
    const moveDown1: HTMLButtonElement = screen.getByTestId(
      "runbook-step-1-move-down",
    ) as HTMLButtonElement;

    expect(moveUp0).toBeDisabled();
    expect(moveDown0).not.toBeDisabled();
    expect(moveDown1).toBeDisabled();

    // Move first step down.
    fireEvent.click(moveDown0);
    let headers: Array<HTMLElement> = screen.getAllByTestId(
      "runbook-step-header",
    );
    expect(headers[0]).toHaveTextContent("Confirm recovery");
    expect(headers[1]).toHaveTextContent("Check nginx");

    // Duplicate the first step ("Confirm recovery").
    fireEvent.click(screen.getByTestId("runbook-step-0-duplicate"));
    headers = screen.getAllByTestId("runbook-step-header");
    expect(headers).toHaveLength(3);
    expect(headers[1]).toHaveTextContent("Confirm recovery (Copy)");

    // Expand All / Collapse All toggle.
    const toggleAll: HTMLElement = screen.getByTestId(
      "runbook-steps-toggle-all",
    );
    expect(toggleAll).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(toggleAll);
    expect(toggleAll).toHaveAttribute("aria-expanded", "true");
    expect(
      document.getElementById("runbook-step-2-bash-script"),
    ).toBeInTheDocument();

    fireEvent.click(toggleAll);
    expect(toggleAll).toHaveAttribute("aria-expanded", "false");

    // Cmd+S saves dirty steps without clicking Save Steps.
    fireEvent.keyDown(window, { key: "s", metaKey: true });
    await waitFor(() => {
      expect(savedSteps).not.toBeNull();
    });
    expect(savedSteps).toHaveLength(3);
    expect(savedSteps?.[1]?.title).toBe("Confirm recovery (Copy)");
  });

  test("Save & Run modal accepts key-value and JSON test inputs, saves steps first, posts /run/:id, and navigates", async () => {
    await renderStepsPage();

    // Make steps dirty by duplicating step 0.
    fireEvent.click(screen.getByTestId("runbook-step-0-duplicate"));

    // Open Save & Run modal.
    fireEvent.click(screen.getByTestId("runbook-steps-save-and-run"));
    expect(
      await screen.findByTestId("runbook-run-with-inputs-modal"),
    ).toBeInTheDocument();

    // Enter a Key-Value input.
    fireEvent.change(screen.getByTestId("runbook-input-key-0"), {
      target: { value: "host" },
    });
    fireEvent.change(screen.getByTestId("runbook-input-value-0"), {
      target: { value: "web-1" },
    });

    // Switch to JSON mode and verify KV migrated cleanly.
    fireEvent.click(screen.getByTestId("runbook-run-inputs-mode-json"));
    const jsonWrapper: HTMLElement = screen.getByTestId(
      "runbook-run-inputs-json",
    );
    const jsonEditor: HTMLTextAreaElement = within(jsonWrapper).getByRole(
      "textbox",
    ) as HTMLTextAreaElement;
    expect(jsonEditor.value).toContain('"host": "web-1"');

    const dialog: HTMLElement = screen.getByRole("dialog");

    // Invalid JSON shows inline FieldError and blocks submission.
    fireEvent.change(jsonEditor, { target: { value: "{ invalid" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save & Run" }));
    expect(
      await screen.findByTestId("runbook-run-inputs-validation-error"),
    ).toBeInTheDocument();
    expect(savedSteps).toBeNull();

    // Fix JSON with a second key and submit.
    fireEvent.change(jsonEditor, {
      target: { value: '{"host":"web-1","region":"us-east"}' },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save & Run" }));

    await waitFor(() => {
      expect(savedSteps).not.toBeNull();
    });

    await waitFor(() => {
      expect(apiPostSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          data: { inputs: { host: "web-1", region: "us-east" } },
        }),
      );
    });

    expect(navigateSpy).toHaveBeenCalled();
  });
});

describe("RunbookVariableChips expand, filter and click-to-insert", () => {
  const manyVariables: Array<RunbookVariableChoice> = Array.from(
    { length: 16 },
    (_: unknown, idx: number): RunbookVariableChoice => {
      return {
        name: `VAR_${idx + 1}`,
        scope: RunbookVariableScope.Global,
        isSecret: false,
        reference: `{{global.variables.VAR_${idx + 1}}}`,
        runnerIds: [],
        isAvailableToGlobalRunners: true,
      };
    },
  );

  const choices: RunbookVariableChoices = {
    variables: manyVariables,
    isReadable: true,
  };

  test("expands +N more with filter box and inserts reference when onInsert is provided", () => {
    const inserted: Array<string> = [];

    render(
      <RunbookVariableChips
        choices={choices}
        dataTestId="test-vars"
        onInsert={(reference: string) => {
          inserted.push(reference);
        }}
      />,
    );

    expect(screen.getByText("Variables — click to insert")).toBeInTheDocument();

    // Initially capped at 12 visible chips, with "+4 more" toggle button.
    const toggleMore: HTMLElement = screen.getByTestId("test-vars-toggle-more");
    expect(toggleMore).toHaveAttribute("aria-expanded", "false");
    expect(toggleMore).toHaveTextContent("+4 more");

    // Expand -> shows all 16 and reveals filter box.
    fireEvent.click(toggleMore);
    const showLess: HTMLElement = screen.getByTestId("test-vars-toggle-more");
    expect(showLess).toHaveAttribute("aria-expanded", "true");
    expect(showLess).toHaveTextContent("Show less");
    expect(
      screen.getByTitle("{{global.variables.VAR_16}}"),
    ).toBeInTheDocument();

    // Filter down to VAR_16.
    const filterInput: HTMLElement = screen.getByTestId("test-vars-filter");
    fireEvent.change(filterInput, { target: { value: "VAR_16" } });
    expect(
      screen.getByTitle("{{global.variables.VAR_16}}"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTitle("{{global.variables.VAR_1}}"),
    ).not.toBeInTheDocument();

    // Clicking the chip invokes onInsert and shows Inserted! feedback.
    fireEvent.click(screen.getByTitle("{{global.variables.VAR_16}}"));
    expect(inserted).toEqual(["{{global.variables.VAR_16}}"]);
    expect(screen.getByTitle("{{global.variables.VAR_16}}")).toHaveTextContent(
      "Inserted!",
    );
  });

  test("falls back to Clipboard.copyToClipboard when onInsert is omitted", async () => {
    const copySpy: SpyInstance<typeof Clipboard.copyToClipboard> = jest
      .spyOn(Clipboard, "copyToClipboard")
      .mockResolvedValue(true);

    render(
      <RunbookVariableChips choices={choices} dataTestId="test-vars-copy" />,
    );

    expect(screen.getByText("Variables — click to copy")).toBeInTheDocument();
    fireEvent.click(screen.getByTitle("{{global.variables.VAR_1}}"));

    await waitFor(() => {
      expect(copySpy).toHaveBeenCalledWith("{{global.variables.VAR_1}}");
    });
  });
});
