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
import { MemoryRouter } from "react-router-dom";
import DatabaseMonitorStepForm from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/DatabaseMonitor/DatabaseMonitorStepForm";
import InsertMonitorSecretPicker from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/InsertMonitorSecretPicker";
import MonitorSecret from "../../../Models/DatabaseModels/MonitorSecret";
import MonitorSecretType from "../../../Types/Monitor/MonitorSecretType";
import { MonitorStepDatabaseMonitorUtil } from "../../../Types/Monitor/MonitorStepDatabaseMonitor";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

const PROJECT_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);

const makeSecret: (data: {
  id: string;
  name: string;
  secretType?: MonitorSecretType;
}) => MonitorSecret = (data: {
  id: string;
  name: string;
  secretType?: MonitorSecretType;
}): MonitorSecret => {
  const secret: MonitorSecret = new MonitorSecret(new ObjectID(data.id));
  secret.name = data.name;
  secret.secretType = data.secretType || MonitorSecretType.Text;
  return secret;
};

describe("InsertMonitorSecretPicker", () => {
  let getListSpy: ReturnType<typeof getJestSpyOn>;

  beforeEach(() => {
    getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
      PROJECT_ID,
    );
    getJestSpyOn(PermissionUtil, "getAllPermissions").mockReturnValue([
      Permission.ProjectOwner,
    ]);
    getListSpy = getJestSpyOn(ModelAPI, "getList").mockResolvedValue({
      data: [
        makeSecret({
          id: "11111111-1111-4111-8111-111111111111",
          name: "ApiKey",
          secretType: MonitorSecretType.Text,
        }),
        makeSecret({
          id: "22222222-2222-4222-8222-222222222222",
          name: "Login2FA",
          secretType: MonitorSecretType.TOTP,
        }),
      ],
      count: 2,
      skip: 0,
      limit: 100,
    });
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("inserts {{monitorSecrets.<name>}} in template mode when a secret is selected", async () => {
    const onInsert: MockFunction = getJestMockFunction();

    render(
      <MemoryRouter>
        <InsertMonitorSecretPicker
          mode="template"
          onInsert={(snippet: string): void => {
            onInsert(snippet);
          }}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("insert-monitor-secret-picker"),
      ).toBeInTheDocument();
    });

    const picker: HTMLElement = screen.getByTestId(
      "insert-monitor-secret-picker",
    );
    const input: HTMLElement = picker.querySelector("input") as HTMLElement;

    await act(async () => {
      fireEvent.keyDown(input, { key: "ArrowDown" });
    });

    await waitFor(() => {
      expect(screen.getByText("ApiKey")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByText("ApiKey"));

    expect(onInsert).toHaveBeenCalledWith("{{monitorSecrets.ApiKey}}");
  });

  test("inserts await oneuptime.getTotpCode(...) for TOTP secrets in javascript mode", async () => {
    const onInsert: MockFunction = getJestMockFunction();

    render(
      <MemoryRouter>
        <InsertMonitorSecretPicker
          mode="javascript"
          onInsert={(snippet: string): void => {
            onInsert(snippet);
          }}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("insert-monitor-secret-picker"),
      ).toBeInTheDocument();
    });

    const picker: HTMLElement = screen.getByTestId(
      "insert-monitor-secret-picker",
    );
    const input: HTMLElement = picker.querySelector("input") as HTMLElement;

    await act(async () => {
      fireEvent.keyDown(input, { key: "ArrowDown" });
    });

    await waitFor(() => {
      expect(screen.getByText("Login2FA (TOTP)")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByText("Login2FA (TOTP)"));

    expect(onInsert).toHaveBeenCalledWith(
      'await oneuptime.getTotpCode("Login2FA")',
    );
  });

  test("offers a Create a monitor secret link when no project secrets exist", async () => {
    getListSpy.mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 100,
    });

    render(
      <MemoryRouter>
        <InsertMonitorSecretPicker mode="template" onInsert={() => {}} />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("insert-monitor-secret-empty"),
      ).toBeInTheDocument();
    });
    expect(screen.getByText("Create a monitor secret")).toBeInTheDocument();
  });

  test("renders nothing when the caller lacks ReadMonitorSecret permission", () => {
    getJestSpyOn(PermissionUtil, "getAllPermissions").mockReturnValue([
      Permission.Viewer,
    ]);

    render(
      <MemoryRouter>
        <InsertMonitorSecretPicker mode="template" onInsert={() => {}} />
      </MemoryRouter>,
    );

    expect(
      screen.queryByTestId("insert-monitor-secret-picker"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("insert-monitor-secret-empty"),
    ).not.toBeInTheDocument();
  });
});

describe("DatabaseMonitorStepForm inline Test Connection", () => {
  beforeEach(() => {
    getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
      PROJECT_ID,
    );
    getJestSpyOn(PermissionUtil, "getAllPermissions").mockReturnValue([
      Permission.ProjectOwner,
    ]);
    getJestSpyOn(ModelAPI, "getList").mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 100,
    });
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("renders the inline Test Connection action and helper guidance beside the grants", () => {
    const onTestConnection: MockFunction = getJestMockFunction();

    render(
      <MemoryRouter>
        <DatabaseMonitorStepForm
          monitorStepDatabaseMonitor={MonitorStepDatabaseMonitorUtil.getDefault()}
          onChange={() => {}}
          testConnectionElement={
            <button
              type="button"
              data-testid="database-monitor-test-connection-button"
              onClick={() => {
                onTestConnection();
              }}
            >
              Test Connection
            </button>
          }
        />
      </MemoryRouter>,
    );

    const testButton: HTMLElement = screen.getByTestId(
      "database-monitor-test-connection-button",
    );

    expect(testButton).toBeInTheDocument();
    expect(
      screen.getByText(
        "Verify connectivity and check which metric groups your monitoring login can read before saving.",
      ),
    ).toBeInTheDocument();

    fireEvent.click(testButton);
    expect(onTestConnection).toHaveBeenCalledTimes(1);
  });
});
