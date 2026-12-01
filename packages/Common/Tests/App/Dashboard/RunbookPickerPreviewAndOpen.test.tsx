import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import React from "react";
import { I18nextProvider } from "react-i18next";
import RunbookPicker from "../../../../App/FeatureSet/Dashboard/src/Components/Runbook/RunbookPicker";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import Runbook from "../../../Models/DatabaseModels/Runbook";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import RunbookStepType from "../../../Types/Runbook/RunbookStepType";
import API from "../../../UI/Utils/API/API";
import ModelAPI, { ListResult } from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import Toast, { ToastItem } from "../../../UI/Utils/Toast";

let instance: i18n;

const RUNBOOK_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const EXECUTION_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const INCIDENT_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);

beforeAll(async () => {
  instance = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: {} } },
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  Toast.dismissAll();
  goTo(`/dashboard/${PROJECT_ID}/incidents/${INCIDENT_ID.toString()}`);
});

afterEach(() => {
  Toast.dismissAll();
  cleanup();
  jest.restoreAllMocks();
});

const makeRunbook: (steps: JSONArray) => Runbook = (
  steps: JSONArray,
): Runbook => {
  const rb: Runbook = new Runbook();
  rb._id = RUNBOOK_ID;
  rb.name = "Restart checkout deployment";
  rb.description = "Restarts checkout pods and verifies health.";
  rb.steps = steps;
  return rb;
};

describe("RunbookPicker step preview and live execution navigation", () => {
  test("previews ordered steps and runner warning before executing, and lets the user go Back without running", async () => {
    const runbook: Runbook = makeRunbook([
      {
        id: "step-2",
        order: 2,
        type: RunbookStepType.Kubernetes,
        title: "Roll out checkout deployment",
        requireApprovalBeforeRunning: true,
        config: { agentId: "agent-1", script: "kubectl rollout restart ..." },
      },
      {
        id: "step-1",
        order: 1,
        type: RunbookStepType.Manual,
        title: "Check error rate on dashboard",
        description: "Verify errors exceed baseline.",
        config: {},
      },
    ]);

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [runbook],
      count: 1,
      skip: 0,
      limit: 50,
    } as ListResult<Runbook>);

    const postSpy: SpyInstance<
      (...args: Parameters<typeof API.post>) => ReturnType<typeof API.post>
    > = jest.spyOn(API, "post");

    render(
      <I18nextProvider i18n={instance}>
        <RunbookPicker
          isOpen={true}
          onClose={() => {}}
          incidentId={INCIDENT_ID}
        />
      </I18nextProvider>,
    );

    await screen.findByTestId("runbook-picker-name");

    fireEvent.click(screen.getByRole("button", { name: "Run" }));

    // Clicking Run opens the preview without firing the POST yet.
    expect(postSpy).not.toHaveBeenCalled();
    expect(
      await screen.findByTestId("runbook-picker-preview"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("runbook-picker-runner-warning"),
    ).toBeInTheDocument();

    const stepItems: Array<HTMLElement> = screen.getAllByTestId(
      "runbook-picker-preview-step",
    );
    expect(stepItems).toHaveLength(2);
    // Sorted by step.order: step-1 (Manual) first, then step-2 (kubectl, Needs approval).
    expect(stepItems[0]).toHaveTextContent("Check error rate on dashboard");
    expect(stepItems[0]).toHaveTextContent("Manual");
    expect(stepItems[1]).toHaveTextContent("Roll out checkout deployment");
    expect(stepItems[1]).toHaveTextContent("kubectl");
    expect(stepItems[1]).toHaveTextContent("Needs approval");

    // Going Back returns to the list without starting anything.
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(
      await screen.findByTestId("runbook-picker-name"),
    ).toBeInTheDocument();
    expect(postSpy).not.toHaveBeenCalled();
  });

  test("omits runner warning for manual/HTTP-only runbooks, confirms execution, shows toast, and navigates to the live execution", async () => {
    const runbook: Runbook = makeRunbook([
      {
        id: "step-1",
        order: 1,
        type: RunbookStepType.Manual,
        title: "Verify status page",
        config: {},
      },
    ]);

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [runbook],
      count: 1,
      skip: 0,
      limit: 50,
    } as ListResult<Runbook>);

    jest
      .spyOn(API, "post")
      .mockResolvedValue(
        new HTTPResponse<JSONObject>(
          200,
          { runbookExecutionId: EXECUTION_ID, status: "Scheduled" },
          {},
        ),
      );

    const navigateSpy: SpyInstance<typeof Navigation.navigate> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {});
    const onClose: Mock<() => void> = jest.fn<() => void>();
    const onStarted: Mock<() => void> = jest.fn<() => void>();

    render(
      <I18nextProvider i18n={instance}>
        <RunbookPicker
          isOpen={true}
          onClose={onClose}
          onStarted={onStarted}
          incidentId={INCIDENT_ID}
        />
      </I18nextProvider>,
    );

    await screen.findByTestId("runbook-picker-name");
    fireEvent.click(screen.getByRole("button", { name: "Run" }));

    expect(
      await screen.findByTestId("runbook-picker-preview"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("runbook-picker-runner-warning")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Run Runbook" }));

    await waitFor(() => {
      expect(onStarted).toHaveBeenCalledTimes(1);
    });

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(
      Toast.getToasts().map((toast: ToastItem): string => {
        return toast.title;
      }),
    ).toContain("Runbook started");
    expect(navigateSpy).toHaveBeenCalledTimes(1);
    expect(navigateSpy.mock.calls[0]![0].toString()).toBe(
      `/dashboard/${PROJECT_ID}/runbooks/${RUNBOOK_ID}/executions/${EXECUTION_ID}`,
    );
  });
});
