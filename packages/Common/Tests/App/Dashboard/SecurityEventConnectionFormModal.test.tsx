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
import userEvent from "@testing-library/user-event";
import { UserEvent } from "@testing-library/user-event/dist/types/setup/setup";
import { Mock } from "jest-mock";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import { INLINE_TEST_SETTINGS_CHANGED_MESSAGE } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/ConnectionTestModal";
import SecurityEventConnectionFormModal, {
  CONNECTION_TEST_CHOOSE_PROVIDER_MESSAGE,
  configFieldName,
  connectionTestDisabledReason,
  connectionTestNeedsSecretsMessage,
  fieldTypeFor,
  getConnectionStepFields,
  readSecurityEventConnectionForm,
  removeSecretFieldName,
  secretFieldName,
  secretFieldTypeFor,
  securityEventConnectionTestBody,
  securityEventConnectionUpdatePayload,
  readCaseSeverityChoice,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventConnectionFormModal";
import SecurityEventConnection from "../../../Models/DatabaseModels/SecurityEventConnection";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HashedString from "../../../Types/HashedString";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { SecurityConnectorTestReport } from "../../../Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import {
  ConnectorField,
  SecurityEventConnectorDefinition,
  getSecurityEventConnectorDefinition,
} from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import { GOOGLE_SECOPS_SUPPORTED_REGIONS } from "../../../Types/SecurityEvent/GoogleSecOpsRegion";
import { ComponentProps as CodeEditorProps } from "../../../UI/Components/CodeEditor/CodeEditor";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";

// The modal's onClose and onSaved props, recorded by jest.fn().
type CallbackMock = Mock<() => void>;

/*
 * The form is generated from the connector catalog, so the things worth
 * pinning are the seams: which fields a provider choice reveals, what the
 * submit sends for create and edit (secrets omitted when blank), and the
 * body "Test these settings" posts before anything is saved. The real
 * BasicFormModal, BasicForm and CardSelect are exercised; only transport,
 * the project id and Monaco's browser-only editor are replaced.
 */

/*
 * A JSON field renders Monaco, which cannot run in jsdom. The stand-in is a
 * textarea wired to the same props, so the form's own label, value,
 * placeholder and JSON syntax validation are still the real ones.
 */
jest.mock("../../../UI/Components/CodeEditor/CodeEditor", () => {
  return {
    __esModule: true,
    default: (props: CodeEditorProps): ReactElement => {
      return (
        <>
          <textarea
            aria-labelledby={props.ariaLabelledby}
            placeholder={props.placeholder}
            value={props.value ?? props.initialValue ?? ""}
            onChange={(event: React.ChangeEvent<HTMLTextAreaElement>): void => {
              props.onChange?.(event.target.value);
            }}
            onBlur={props.onBlur}
          />
          {props.error && <span role="alert">{props.error}</span>}
        </>
      );
    },
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CONNECTION_ID: string = "22222222-2222-4222-8222-222222222222";
const OKTA_ORG_URL: string = "https://acme.okta.com";
const OKTA_TOKEN: string = "00abcDEFghiJKLmnoPQRstuVWXyz-synthetic";
const AWS_TEMPORARY_KEY_ID: string = "ASIASYNTHETIC0000001";
const AWS_LONG_LIVED_KEY_ID: string = "AKIASYNTHETIC0000002";
const AWS_SECRET: string = "aws-secret-access-key-synthetic";

const GOOGLE: string = SecurityEventConnectorProvider.GoogleSecOps;
const GOOGLE_REGION: string = "europe";
const GOOGLE_INSTANCE: string =
  "projects/acme/locations/europe/instances/chronicle";
/*
 * Google's published endpoint prefixes, pinned independently of the shared
 * constant so a truncated or broadened list in that source of truth fails.
 */
const EXPECTED_GOOGLE_REGIONS: Array<string> = [
  "us",
  "eu",
  "europe",
  "africa-south1",
  "asia-east1",
  "asia-northeast1",
  "asia-northeast3",
  "asia-south1",
  "asia-southeast1",
  "asia-southeast2",
  "australia-southeast1",
  "europe-central2",
  "europe-west12",
  "europe-west2",
  "europe-west3",
  "europe-west6",
  "europe-west9",
  "me-central1",
  "me-central2",
  "me-west1",
  "northamerica-northeast2",
  "southamerica-east1",
];
/*
 * A pasted key as Google downloads it: pretty-printed across lines, a
 * private key whose \n escapes are two literal characters, and the trailing
 * newline a copy from a file usually carries. Every byte must reach the
 * secrets blob.
 */
const GOOGLE_KEY: string = `${JSON.stringify(
  {
    type: "service_account",
    client_email: "secops-reader@acme.example",
    private_key:
      "-----BEGIN PRIVATE KEY-----\\nsynthetic-key-material\\n-----END PRIVATE KEY-----\\n",
  },
  null,
  2,
)}\n`;
const GOOGLE_NEEDS_KEY_MESSAGE: string =
  "Paste the Service account JSON to test these settings before saving. A saved connection can be tested from its row's Test connection action.";

function report(): SecurityConnectorTestReport {
  return {
    provider: "okta",
    status: "pass",
    startedAt: "2026-09-10T12:00:00.000Z",
    completedAt: "2026-09-10T12:00:01.000Z",
    durationMs: 1000,
    summary: "Okta is reachable.",
    checks: [
      {
        key: "authentication",
        name: "Authenticate with Okta",
        status: "pass",
        durationMs: 300,
        message: "The API token was accepted.",
      },
    ],
  };
}

function oktaConnection(): SecurityEventConnection {
  const connection: SecurityEventConnection = new SecurityEventConnection();
  connection._id = CONNECTION_ID;
  connection.projectId = PROJECT_ID;
  connection.name = "Acme Okta";
  connection.provider = SecurityEventConnectorProvider.OktaSystemLog;
  connection.config = { orgUrl: OKTA_ORG_URL, filter: 'eventType sw "user"' };
  connection.isEnabled = true;
  connection.pollIntervalInMinutes = 10;
  connection.alertingOnly = true;
  return connection;
}

/*
 * Created with temporary STS credentials, so a session token is stored.
 * The optional-secret-cannot-be-cleared scenario starts here.
 */
function awsConnection(): SecurityEventConnection {
  const connection: SecurityEventConnection = new SecurityEventConnection();
  connection._id = CONNECTION_ID;
  connection.projectId = PROJECT_ID;
  connection.name = "Org Security Hub";
  connection.provider = SecurityEventConnectorProvider.AwsSecurityHub;
  connection.config = {
    region: "us-east-1",
    accessKeyId: AWS_TEMPORARY_KEY_ID,
  };
  connection.isEnabled = true;
  connection.pollIntervalInMinutes = 5;
  connection.alertingOnly = true;
  return connection;
}

function splunkConnection(): SecurityEventConnection {
  const connection: SecurityEventConnection = new SecurityEventConnection();
  connection._id = CONNECTION_ID;
  connection.projectId = PROJECT_ID;
  connection.name = "Splunk ES";
  connection.provider = SecurityEventConnectorProvider.SplunkEnterpriseSecurity;
  connection.config = {
    url: "https://splunk.example.com:8089",
    searchString: "index=notable",
  };
  connection.isEnabled = true;
  connection.pollIntervalInMinutes = 5;
  connection.alertingOnly = true;
  return connection;
}

// A connection carried over from the retired SecOps page with Detections on.
function googleConnection(
  alertingOnly: boolean = false,
): SecurityEventConnection {
  const connection: SecurityEventConnection = new SecurityEventConnection();
  connection._id = CONNECTION_ID;
  connection.projectId = PROJECT_ID;
  connection.name = "Customer SecOps";
  connection.provider = SecurityEventConnectorProvider.GoogleSecOps;
  connection.config = {
    region: GOOGLE_REGION,
    instanceResourceName: GOOGLE_INSTANCE,
  };
  connection.isEnabled = true;
  connection.pollIntervalInMinutes = 5;
  connection.alertingOnly = alertingOnly;
  return connection;
}

function removeToggles(): Array<HTMLElement> {
  return screen.queryAllByRole("switch", { name: /^Remove the stored/ });
}

function dialog(): HTMLElement {
  return screen.getByRole("dialog");
}

function progress(): HTMLElement {
  return within(dialog()).getByRole("navigation", { name: "Progress" });
}

function activeStep(): string {
  return progress().querySelector('[aria-current="step"]')?.textContent || "";
}

function footerButton(name: string): HTMLElement {
  return within(dialog()).getByRole("button", { name });
}

async function next(): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(footerButton("Next"));
  });
}

// The last step's More fields: a description and the poll interval.
function pollingMoreFields(): HTMLElement {
  return within(dialog()).getByRole("button", { name: /^More fields/ });
}

async function openPollingMoreFields(): Promise<void> {
  if (pollingMoreFields().getAttribute("aria-expanded") === "true") {
    return;
  }

  await act(async (): Promise<void> => {
    fireEvent.click(pollingMoreFields());
  });
}

async function goToStep(title: string): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(within(progress()).getByText(title));
  });
  await waitFor((): void => {
    expect(activeStep()).toBe(title);
  });
}

function fill(label: RegExp, value: string): void {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
}

async function chooseProvider(title: string): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(screen.getByRole("radio", { name: new RegExp(title) }));
  });
  await waitFor((): void => {
    expect(
      screen.getByRole("radio", { name: new RegExp(title) }),
    ).toHaveAttribute("aria-checked", "true");
  });
}

async function renderModal(
  props: {
    connection?: SecurityEventConnection;
    credentialsOnly?: boolean;
    initialProvider?: SecurityEventConnectorProvider;
  } = {},
): Promise<{ onClose: CallbackMock; onSaved: CallbackMock }> {
  const onClose: CallbackMock = jest.fn<() => void>();
  const onSaved: CallbackMock = jest.fn<() => void>();
  await act(async (): Promise<void> => {
    render(
      <MemoryRouter>
        <SecurityEventConnectionFormModal
          connection={props.connection}
          credentialsOnly={props.credentialsOnly}
          initialProvider={props.initialProvider}
          onClose={onClose}
          onSaved={onSaved}
        />
      </MemoryRouter>,
    );
  });
  await waitFor((): void => {
    expect(dialog()).toBeVisible();
  });
  return { onClose, onSaved };
}

function regionCombobox(): HTMLElement {
  return screen.getByRole("combobox", { name: /^Region/ });
}

function serviceAccountEditor(): HTMLElement {
  return screen.getByRole("textbox", { name: /^Service account JSON/ });
}

function alertsCheckbox(): HTMLElement {
  return screen.getByRole("checkbox", { name: "Alerts" });
}

function detectionsCheckbox(): HTMLElement {
  return screen.getByRole("checkbox", { name: "Detections" });
}

function testButton(): HTMLElement {
  return screen.getByRole("button", { name: "Test these settings" });
}

function lastPostBody(): JSONObject {
  const calls: Array<Array<unknown>> = jest.mocked(API.post).mock.calls;
  return (calls[calls.length - 1]?.[0] as unknown as JSONObject)[
    "data"
  ] as JSONObject;
}

function mockTransport(): void {
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest
    .spyOn(ModelAPI, "getCommonHeaders")
    .mockReturnValue({ "project-id": PROJECT_ID.toString() });
  jest
    .spyOn(ModelAPI, "create")
    .mockResolvedValue(new HTTPResponse(200, {}, {}));
  jest
    .spyOn(ModelAPI, "updateById")
    .mockResolvedValue(new HTTPResponse(200, {}, {}));
  jest
    .spyOn(API, "post")
    .mockResolvedValue(
      new HTTPResponse(200, report() as unknown as JSONObject, {}),
    );
  /*
   * What the server says of its AWS identity: as most do, that connections
   * may not use it. SecurityEventConnectionFormAwsSignIn.test.tsx has the
   * servers that say otherwise.
   */
  jest.spyOn(API, "get").mockResolvedValue(
    new HTTPResponse(
      200,
      {
        isServerIdentityAllowed: false,
        externalId: "oneuptime-0123456789abcdef0123456789abcdef",
      },
      {},
    ),
  );
}

describe("SecurityEventConnectionFormModal (create)", () => {
  beforeEach((): void => {
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("starts on the Provider step with every catalog provider grouped by category", async (): Promise<void> => {
    await renderModal();

    expect(activeStep()).toBe("Provider");
    expect(
      within(progress())
        .getAllByRole("listitem")
        .map((item: HTMLElement): string => {
          return item.textContent || "";
        }),
    ).toEqual(["Provider", "Connection", "Credentials", "Polling"]);
    expect(footerButton("Next")).toBeVisible();
    expect(
      within(dialog()).queryByRole("button", { name: "Create connection" }),
    ).not.toBeInTheDocument();

    const group: HTMLElement = screen.getByRole("radiogroup");
    for (const title of [
      "Microsoft Sentinel",
      "Microsoft Defender XDR",
      "CrowdStrike Falcon",
      "Splunk Enterprise Security",
      "Elastic Security",
      "AWS Security Hub",
      "Okta System Log",
      "Google SecOps",
    ]) {
      expect(
        within(group).getByRole("radio", { name: new RegExp(title) }),
      ).toBeVisible();
    }
    for (const category of [
      "SIEM",
      "EDR / XDR",
      "Cloud security",
      "Identity",
    ]) {
      expect(group).toHaveTextContent(category);
    }
    expect(ModelAPI.create).not.toHaveBeenCalled();
  });

  test("a provider must be chosen before moving on", async (): Promise<void> => {
    await renderModal();
    await next();

    expect(activeStep()).toBe("Provider");
    expect(await screen.findByText("Provider is required.")).toBeVisible();
  });

  test("switching providers swaps the connection fields and their setup guide", async (): Promise<void> => {
    await renderModal();

    await chooseProvider("Microsoft Sentinel");
    await next();
    expect(activeStep()).toBe("Connection");
    expect(screen.getByLabelText(/^Directory \(tenant\) ID/)).toBeVisible();
    expect(screen.getByLabelText(/^Workspace name/)).toBeVisible();
    expect(screen.getByText("Microsoft Sentinel settings")).toBeVisible();
    expect(
      screen.getByRole("link", { name: /Microsoft Sentinel setup guide/ }),
    ).toHaveAttribute(
      "href",
      expect.stringMatching(/\/integrations\/microsoft-sentinel$/),
    );
    expect(
      screen.queryByLabelText(/^Okta organization URL/),
    ).not.toBeInTheDocument();

    await goToStep("Provider");
    await chooseProvider("Okta System Log");
    await next();

    expect(activeStep()).toBe("Connection");
    expect(screen.getByLabelText(/^Okta organization URL/)).toBeVisible();
    expect(screen.getByLabelText(/^Event filter/)).toBeVisible();
    expect(
      screen.queryByLabelText(/^Directory \(tenant\) ID/),
    ).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/^Workspace name/)).not.toBeInTheDocument();
    expect(
      screen.getByRole("link", { name: /Okta System Log setup guide/ }),
    ).toHaveAttribute("href", expect.stringMatching(/\/integrations\/okta$/));
  });

  test("required connection and credential fields block the next step by title", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("Okta System Log");
    await next();
    await next();

    expect(activeStep()).toBe("Connection");
    expect(
      await screen.findByText("Okta organization URL is required."),
    ).toBeVisible();
    // Optional fields never block.
    expect(
      screen.queryByText("Event filter is required."),
    ).not.toBeInTheDocument();

    fill(/^Okta organization URL/, OKTA_ORG_URL);
    await next();
    expect(activeStep()).toBe("Credentials");
    await next();
    expect(activeStep()).toBe("Credentials");
    expect(await screen.findByText("API token is required.")).toBeVisible();
    expect(ModelAPI.create).not.toHaveBeenCalled();
    expect(API.post).not.toHaveBeenCalled();
  });

  test("Test these settings waits for a required credential on create and says which one", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("Okta System Log");
    await next();
    fill(/^Okta organization URL/, OKTA_ORG_URL);
    await next();
    expect(activeStep()).toBe("Credentials");

    expect(testButton()).toBeDisabled();
    expect(
      screen.getByText(
        "Enter the API token to test these settings before saving. A saved connection can be tested from its row's Test connection action.",
      ),
    ).toBeVisible();
    fireEvent.click(testButton());
    expect(API.post).not.toHaveBeenCalled();

    // Whitespace is not a credential.
    await act(async (): Promise<void> => {
      fireEvent.change(screen.getByLabelText(/^API token/), {
        target: { value: "   " },
      });
    });
    expect(testButton()).toBeDisabled();

    await act(async (): Promise<void> => {
      fireEvent.change(screen.getByLabelText(/^API token/), {
        target: { value: OKTA_TOKEN },
      });
    });
    expect(testButton()).toBeEnabled();
    expect(
      screen.queryByText(/to test these settings before saving/),
    ).not.toBeInTheDocument();
  });

  test("Test these settings posts the unsaved provider, config and secrets without saving", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("Okta System Log");
    await next();
    fill(/^Okta organization URL/, OKTA_ORG_URL);
    await next();
    expect(activeStep()).toBe("Credentials");

    const tokenInput: HTMLElement = screen.getByLabelText(/^API token/);
    expect(tokenInput).toHaveAttribute("type", "password");
    fireEvent.change(tokenInput, { target: { value: OKTA_TOKEN } });

    await act(async (): Promise<void> => {
      fireEvent.click(testButton());
    });

    expect(await screen.findByText("All checks passed")).toBeVisible();
    expect(API.post).toHaveBeenCalledTimes(1);
    const call: JSONObject = jest.mocked(API.post).mock
      .calls[0]?.[0] as unknown as JSONObject;
    expect(call["data"]).toEqual({
      provider: "okta",
      config: { orgUrl: OKTA_ORG_URL },
      secrets: { apiToken: OKTA_TOKEN },
      alertingOnly: true,
    });
    expect(call["headers"]).toEqual({ "project-id": PROJECT_ID.toString() });
    expect(new globalThis.URL(String(call["url"])).pathname).toMatch(
      /\/security-event-connection\/test$/,
    );
    expect(ModelAPI.create).not.toHaveBeenCalled();
    expect(ModelAPI.updateById).not.toHaveBeenCalled();
  });

  test("editing a tested credential hides the earlier report until it is tested again", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("Okta System Log");
    await next();
    fill(/^Okta organization URL/, OKTA_ORG_URL);
    await next();
    fireEvent.change(screen.getByLabelText(/^API token/), {
      target: { value: OKTA_TOKEN },
    });

    await act(async (): Promise<void> => {
      fireEvent.click(testButton());
    });
    expect(await screen.findByText("All checks passed")).toBeVisible();

    /*
     * stale-report-after-failed-rerun: a green report for token A must not
     * stay next to token B.
     */
    await act(async (): Promise<void> => {
      fireEvent.change(screen.getByLabelText(/^API token/), {
        target: { value: `${OKTA_TOKEN}-replaced` },
      });
    });
    expect(screen.queryByText("All checks passed")).not.toBeInTheDocument();
    expect(
      screen.getByText(INLINE_TEST_SETTINGS_CHANGED_MESSAGE),
    ).toBeVisible();

    await act(async (): Promise<void> => {
      fireEvent.click(testButton());
    });
    expect(await screen.findByText("All checks passed")).toBeVisible();
    expect(API.post).toHaveBeenCalledTimes(2);
    const call: JSONObject = jest.mocked(API.post).mock
      .calls[1]?.[0] as unknown as JSONObject;
    expect(call["data"]).toEqual({
      provider: "okta",
      config: { orgUrl: OKTA_ORG_URL },
      secrets: { apiToken: `${OKTA_TOKEN}-replaced` },
      alertingOnly: true,
    });
  });

  test("the create form never offers to remove a stored credential", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("AWS Security Hub");
    await next();
    fill(/^Region/, "us-east-1");
    fill(/^Access key ID/, AWS_LONG_LIVED_KEY_ID);
    await next();

    expect(activeStep()).toBe("Credentials");
    expect(screen.getByLabelText(/^Session token/)).toBeVisible();
    expect(removeToggles()).toHaveLength(0);
  });

  test("a rejected test shows the server's message inline and the form stays editable", async (): Promise<void> => {
    jest
      .mocked(API.post)
      .mockResolvedValue(
        new HTTPErrorResponse(
          400,
          { message: "Configuration: orgUrl must be an https URL." },
          {},
        ),
      );
    await renderModal();
    await chooseProvider("Okta System Log");
    await next();
    fill(/^Okta organization URL/, OKTA_ORG_URL);
    await next();
    fireEvent.change(screen.getByLabelText(/^API token/), {
      target: { value: OKTA_TOKEN },
    });

    await act(async (): Promise<void> => {
      fireEvent.click(testButton());
    });

    expect(
      await screen.findByText("Configuration: orgUrl must be an https URL."),
    ).toBeVisible();
    expect(screen.getByLabelText(/^API token/)).toHaveValue(OKTA_TOKEN);
    expect(testButton()).toBeEnabled();
  });

  test("creates the model with the provider's config, a secrets JSON string and the polling defaults", async (): Promise<void> => {
    const { onSaved }: { onSaved: CallbackMock } = await renderModal();
    await chooseProvider("Microsoft Sentinel");
    await next();
    fill(/^Directory \(tenant\) ID/, "tenant-guid");
    fill(/^Application \(client\) ID/, "client-guid");
    fill(/^Subscription ID/, "sub-guid");
    fill(/^Resource group/, "rg-security");
    fill(/^Workspace name/, "sentinel-ws");
    await next();
    expect(activeStep()).toBe("Credentials");
    fireEvent.change(screen.getByLabelText(/^Client secret/), {
      target: { value: "entra-secret-synthetic" },
    });
    await next();
    expect(activeStep()).toBe("Polling");

    /*
     * A new connection is polled, every 5 minutes unless said otherwise: a
     * description, the interval and Enabled wait under More fields at the
     * end of the step, named there and at their defaults.
     */
    expect(pollingMoreFields()).toHaveAttribute("aria-expanded", "false");
    expect(
      within(dialog())
        .getAllByTestId("folded-section-item")
        .map((item: HTMLElement): string => {
          return `${item.textContent}:${item.getAttribute("data-item-set")}`;
        }),
    ).toEqual([
      "Description:false",
      "Poll Interval (Minutes):false",
      "Enabled:false",
    ]);
    expect(
      Boolean(
        screen
          .getByRole("combobox", { name: /^Open Cases From/ })
          .compareDocumentPosition(pollingMoreFields()) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ),
    ).toBe(true);
    await openPollingMoreFields();
    expect(
      screen.getByRole("spinbutton", { name: /^Poll Interval/ }),
    ).toHaveValue(5);
    expect(screen.getByRole("switch", { name: /^Enabled/ })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    // Sentinel has no alerting-only distinction, so neither control shows.
    expect(
      screen.queryByRole("switch", { name: /^Alerts only/ }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("group", { name: "Data to import" }),
    ).not.toBeInTheDocument();

    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Create connection"));
    });
    expect(await screen.findByText("Name is required.")).toBeVisible();
    expect(ModelAPI.create).not.toHaveBeenCalled();

    fill(/^Name/, "Production Sentinel");
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Create connection"));
    });

    await waitFor((): void => {
      expect(ModelAPI.create).toHaveBeenCalledTimes(1);
    });
    const created: { model: SecurityEventConnection } = jest.mocked(
      ModelAPI.create,
    ).mock.calls[0]?.[0] as { model: SecurityEventConnection };
    expect(created.model.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(created.model.name).toBe("Production Sentinel");
    expect(created.model.provider).toBe("microsoft-sentinel");
    expect(created.model.config).toEqual({
      tenantId: "tenant-guid",
      clientId: "client-guid",
      subscriptionId: "sub-guid",
      resourceGroup: "rg-security",
      workspaceName: "sentinel-ws",
      cloud: "public",
    });
    expect(JSON.parse(created.model.secrets || "{}")).toEqual({
      clientSecret: "entra-secret-synthetic",
    });
    expect(created.model.isEnabled).toBe(true);
    expect(created.model.pollIntervalInMinutes).toBe(5);
    expect(created.model.alertingOnly).toBe(true);
    expect(onSaved).toHaveBeenCalledTimes(1);
  });

  test("a failed save reports the server message and does not close", async (): Promise<void> => {
    jest
      .mocked(ModelAPI.create)
      .mockRejectedValue(
        new HTTPErrorResponse(
          400,
          { message: "Credentials: apiToken is required for Okta System Log." },
          {},
        ),
      );
    const { onSaved }: { onSaved: CallbackMock } = await renderModal();
    await chooseProvider("Okta System Log");
    await next();
    fill(/^Okta organization URL/, OKTA_ORG_URL);
    await next();
    fireEvent.change(screen.getByLabelText(/^API token/), {
      target: { value: OKTA_TOKEN },
    });
    await next();
    fill(/^Name/, "Acme Okta");
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Create connection"));
    });

    /*
     * BasicFormModal hands the error to Modal, which draws it once, as the
     * alert at the top of the dialog's body.
     */
    expect(
      (
        await screen.findAllByText(
          "Credentials: apiToken is required for Okta System Log.",
        )
      )[0],
    ).toBeVisible();
    expect(onSaved).not.toHaveBeenCalled();
    expect(dialog()).toBeVisible();
  });
});

/*
 * A provider tile in the Connections empty state opens the create form with
 * that provider already chosen. The Provider step is kept (so the choice
 * shows, and can be changed); it just starts answered.
 */
describe("SecurityEventConnectionFormModal (initial provider)", () => {
  beforeEach((): void => {
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.restoreAllMocks();
  });

  function checkedProviders(): Array<string> {
    return within(screen.getByRole("radiogroup"))
      .getAllByRole("radio")
      .filter((radio: HTMLElement): boolean => {
        return radio.getAttribute("aria-checked") === "true";
      })
      .map((radio: HTMLElement): string => {
        return radio.textContent || "";
      });
  }

  test("starts on the Provider step with that provider already selected, and only that one", async (): Promise<void> => {
    await renderModal({
      initialProvider: SecurityEventConnectorProvider.CrowdStrikeFalcon,
    });

    expect(
      screen.getByRole("dialog", { name: "Add connection" }),
    ).toBeVisible();
    expect(activeStep()).toBe("Provider");
    expect(
      within(progress())
        .getAllByRole("listitem")
        .map((item: HTMLElement): string => {
          return item.textContent || "";
        }),
    ).toEqual(["Provider", "Connection", "Credentials", "Polling"]);
    expect(checkedProviders()).toHaveLength(1);
    expect(checkedProviders()[0]).toContain("CrowdStrike Falcon");
    expect(
      screen.getByRole("radio", { name: /CrowdStrike Falcon/ }),
    ).toHaveAttribute("aria-checked", "true");
    expect(screen.queryByText("Provider is required.")).not.toBeInTheDocument();
  });

  test("Next goes straight to that provider's connection fields and setup guide", async (): Promise<void> => {
    await renderModal({
      initialProvider: SecurityEventConnectorProvider.CrowdStrikeFalcon,
    });
    await next();

    expect(activeStep()).toBe("Connection");
    expect(screen.getByText("CrowdStrike Falcon settings")).toBeVisible();
    expect(screen.getByLabelText(/^Client ID/)).toBeVisible();
    expect(
      screen.getByRole("link", { name: /CrowdStrike Falcon setup guide/ }),
    ).toHaveAttribute(
      "href",
      expect.stringMatching(/\/integrations\/crowdstrike-falcon$/),
    );
    expect(
      screen.queryByLabelText(/^Okta organization URL/),
    ).not.toBeInTheDocument();
  });

  test("the preselected provider can still be changed", async (): Promise<void> => {
    await renderModal({
      initialProvider: SecurityEventConnectorProvider.MicrosoftSentinel,
    });
    expect(checkedProviders()[0]).toContain("Microsoft Sentinel");

    await chooseProvider("Okta System Log");
    expect(checkedProviders()).toHaveLength(1);
    expect(checkedProviders()[0]).toContain("Okta System Log");

    await next();
    expect(activeStep()).toBe("Connection");
    expect(screen.getByLabelText(/^Okta organization URL/)).toBeVisible();
    expect(
      screen.queryByLabelText(/^Directory \(tenant\) ID/),
    ).not.toBeInTheDocument();
  });

  test("creates the connection for the preselected provider without touching the Provider step", async (): Promise<void> => {
    const { onSaved }: { onSaved: CallbackMock } = await renderModal({
      initialProvider: SecurityEventConnectorProvider.OktaSystemLog,
    });
    await next();
    fill(/^Okta organization URL/, OKTA_ORG_URL);
    await next();
    fireEvent.change(screen.getByLabelText(/^API token/), {
      target: { value: OKTA_TOKEN },
    });
    await next();
    expect(activeStep()).toBe("Polling");
    fill(/^Name/, "Okta from the empty state");

    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Create connection"));
    });

    await waitFor((): void => {
      expect(ModelAPI.create).toHaveBeenCalledTimes(1);
    });
    const created: { model: SecurityEventConnection } = jest.mocked(
      ModelAPI.create,
    ).mock.calls[0]?.[0] as { model: SecurityEventConnection };
    expect(created.model.provider).toBe("okta");
    expect(created.model.name).toBe("Okta from the empty state");
    expect(created.model.config).toEqual({ orgUrl: OKTA_ORG_URL });
    expect(JSON.parse(created.model.secrets || "{}")).toEqual({
      apiToken: OKTA_TOKEN,
    });
    expect(onSaved).toHaveBeenCalledTimes(1);
  });

  test("Test these settings sends the preselected provider", async (): Promise<void> => {
    await renderModal({
      initialProvider: SecurityEventConnectorProvider.OktaSystemLog,
    });
    await next();
    fill(/^Okta organization URL/, OKTA_ORG_URL);
    await next();
    fireEvent.change(screen.getByLabelText(/^API token/), {
      target: { value: OKTA_TOKEN },
    });

    await act(async (): Promise<void> => {
      fireEvent.click(testButton());
    });

    expect(await screen.findByText("All checks passed")).toBeVisible();
    expect(lastPostBody()["provider"]).toBe("okta");
  });

  test("a value that is not a catalog provider selects nothing", async (): Promise<void> => {
    await renderModal({
      initialProvider:
        "not-a-provider" as unknown as SecurityEventConnectorProvider,
    });

    expect(activeStep()).toBe("Provider");
    expect(checkedProviders()).toEqual([]);
    await next();
    expect(activeStep()).toBe("Provider");
    expect(await screen.findByText("Provider is required.")).toBeVisible();
  });

  test("editing ignores it: the saved connection's provider stays locked", async (): Promise<void> => {
    await renderModal({
      connection: oktaConnection(),
      initialProvider: SecurityEventConnectorProvider.MicrosoftSentinel,
    });

    expect(
      screen.getByRole("dialog", { name: "Edit connection: Acme Okta" }),
    ).toBeVisible();
    expect(screen.queryByRole("radiogroup")).not.toBeInTheDocument();
    expect(screen.getByLabelText(/^Okta organization URL/)).toHaveValue(
      OKTA_ORG_URL,
    );
    expect(
      screen.queryByLabelText(/^Directory \(tenant\) ID/),
    ).not.toBeInTheDocument();
  });
});

describe("SecurityEventConnectionFormModal (edit and credentials)", () => {
  beforeEach((): void => {
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("editing locks the provider, prefills config and treats blank secrets as unchanged", async (): Promise<void> => {
    const { onSaved }: { onSaved: CallbackMock } = await renderModal({
      connection: oktaConnection(),
    });

    expect(
      screen.getByRole("dialog", { name: "Edit connection: Acme Okta" }),
    ).toBeVisible();
    expect(
      within(progress())
        .getAllByRole("listitem")
        .map((item: HTMLElement): string => {
          return item.textContent || "";
        }),
    ).toEqual(["Connection", "Credentials", "Polling"]);
    expect(screen.queryByRole("radiogroup")).not.toBeInTheDocument();
    expect(screen.getByLabelText(/^Okta organization URL/)).toHaveValue(
      OKTA_ORG_URL,
    );
    expect(screen.getByLabelText(/^Event filter/)).toHaveValue(
      'eventType sw "user"',
    );

    await next();
    expect(activeStep()).toBe("Credentials");
    const token: HTMLElement = screen.getByLabelText(/^API token/);
    expect(token).toHaveAttribute("placeholder", "Unchanged");
    expect(token).toHaveValue("");
    expect(
      screen.getByText(/Leave blank to keep the stored value\./),
    ).toBeVisible();
    // A saved connection tests with its stored token, so nothing is missing.
    expect(testButton()).toBeEnabled();

    // Blank credentials do not block the step on edit.
    await next();
    expect(activeStep()).toBe("Polling");
    expect(screen.getByLabelText(/^Name/)).toHaveValue("Acme Okta");
    // An interval other than the default says so while folded; Enabled, on, does not.
    expect(
      within(dialog())
        .getAllByTestId("folded-section-item")
        .map((item: HTMLElement): string => {
          return `${item.textContent}:${item.getAttribute("data-item-set")}`;
        }),
    ).toEqual([
      "Description:false",
      "Poll Interval (Minutes): 10:true",
      "Enabled:false",
    ]);
    await openPollingMoreFields();
    expect(
      screen.getByRole("spinbutton", { name: /^Poll Interval/ }),
    ).toHaveValue(10);
    fireEvent.change(
      screen.getByRole("spinbutton", { name: /^Poll Interval/ }),
      {
        target: { value: "15" },
      },
    );

    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Save changes"));
    });

    await waitFor((): void => {
      expect(ModelAPI.updateById).toHaveBeenCalledTimes(1);
    });
    const update: { id: ObjectID; data: JSONObject } = jest.mocked(
      ModelAPI.updateById,
    ).mock.calls[0]?.[0] as { id: ObjectID; data: JSONObject };
    expect(update.id.toString()).toBe(CONNECTION_ID);
    expect(update.data).toEqual({
      name: "Acme Okta",
      description: "",
      config: { orgUrl: OKTA_ORG_URL, filter: 'eventType sw "user"' },
      isEnabled: true,
      pollIntervalInMinutes: 15,
      alertingOnly: true,
      caseMinimumSeverity: "",
    });
    expect(update.data).not.toHaveProperty("secrets");
    expect(ModelAPI.create).not.toHaveBeenCalled();
    expect(onSaved).toHaveBeenCalledTimes(1);
  });

  test("Test these settings on edit sends the connection id with the unsaved edits and the scope", async (): Promise<void> => {
    await renderModal({ connection: oktaConnection() });
    fill(/^Event filter/, 'eventType sw "security"');
    await next();

    await act(async (): Promise<void> => {
      fireEvent.click(testButton());
    });

    expect(await screen.findByText("All checks passed")).toBeVisible();
    const call: JSONObject = jest.mocked(API.post).mock
      .calls[0]?.[0] as unknown as JSONObject;
    expect(call["data"]).toEqual({
      connectionId: CONNECTION_ID,
      config: { orgUrl: OKTA_ORG_URL, filter: 'eventType sw "security"' },
      secrets: {},
      alertingOnly: true,
    });
  });

  test("Update credentials shows only the credential step and sends just the new secrets", async (): Promise<void> => {
    const { onSaved }: { onSaved: CallbackMock } = await renderModal({
      connection: oktaConnection(),
      credentialsOnly: true,
    });

    expect(
      screen.getByRole("dialog", { name: "Update credentials: Acme Okta" }),
    ).toBeVisible();
    /*
     * Credentials is the one step left, so the dialog is that one page:
     * no step list beside it saying "Credentials" on its own.
     */
    expect(await screen.findByLabelText(/^API token/)).toBeVisible();
    expect(
      within(dialog()).queryByRole("navigation", { name: "Progress" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByLabelText(/^Okta organization URL/),
    ).not.toBeInTheDocument();

    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Update credentials"));
    });
    expect(
      (
        await screen.findAllByText(/Enter at least one credential to update/)
      )[0],
    ).toBeVisible();
    expect(ModelAPI.updateById).not.toHaveBeenCalled();

    fireEvent.change(screen.getByLabelText(/^API token/), {
      target: { value: OKTA_TOKEN },
    });
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Update credentials"));
    });

    await waitFor((): void => {
      expect(ModelAPI.updateById).toHaveBeenCalledTimes(1);
    });
    const update: { data: JSONObject } = jest.mocked(ModelAPI.updateById).mock
      .calls[0]?.[0] as { data: JSONObject };
    expect(update.data).toEqual({
      secrets: JSON.stringify({ apiToken: OKTA_TOKEN }),
    });
    expect(onSaved).toHaveBeenCalledTimes(1);
  });

  /*
   * optional-secret-cannot-be-cleared: switching AWS from temporary to a
   * long-lived key left the stale session token merged back in, so every
   * request failed. The Remove toggle sends null, which deletes the key.
   */
  test("an optional secret gets a Remove toggle on edit that tests and saves it as null", async (): Promise<void> => {
    const { onSaved }: { onSaved: CallbackMock } = await renderModal({
      connection: awsConnection(),
    });

    fill(/^Access key ID/, AWS_LONG_LIVED_KEY_ID);
    await next();
    expect(activeStep()).toBe("Credentials");

    // Only the optional session token can be removed.
    expect(
      removeToggles().map((toggle: HTMLElement): string => {
        return toggle.getAttribute("aria-checked") || "";
      }),
    ).toEqual(["false"]);
    const removeToken: HTMLElement = screen.getByRole("switch", {
      name: /^Remove the stored Session token/,
    });

    fireEvent.change(screen.getByLabelText(/^Secret access key/), {
      target: { value: AWS_SECRET },
    });
    // Typed before the toggle is turned on: the toggle wins and this is ignored.
    fireEvent.change(screen.getByLabelText(/^Session token/), {
      target: { value: "typed-token-ignored" },
    });
    await act(async (): Promise<void> => {
      fireEvent.click(removeToken);
    });
    expect(removeToken).toHaveAttribute("aria-checked", "true");

    await act(async (): Promise<void> => {
      fireEvent.click(testButton());
    });
    expect(await screen.findByText("All checks passed")).toBeVisible();
    const testCall: JSONObject = jest.mocked(API.post).mock
      .calls[0]?.[0] as unknown as JSONObject;
    expect(testCall["data"]).toEqual({
      connectionId: CONNECTION_ID,
      config: { region: "us-east-1", accessKeyId: AWS_LONG_LIVED_KEY_ID },
      secrets: { secretAccessKey: AWS_SECRET, sessionToken: null },
      alertingOnly: true,
    });

    await next();
    expect(activeStep()).toBe("Polling");
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Save changes"));
    });

    await waitFor((): void => {
      expect(ModelAPI.updateById).toHaveBeenCalledTimes(1);
    });
    const update: { data: JSONObject } = jest.mocked(ModelAPI.updateById).mock
      .calls[0]?.[0] as { data: JSONObject };
    expect(update.data["config"]).toEqual({
      region: "us-east-1",
      accessKeyId: AWS_LONG_LIVED_KEY_ID,
    });
    expect(JSON.parse(update.data["secrets"] as string)).toEqual({
      secretAccessKey: AWS_SECRET,
      sessionToken: null,
    });
    expect(update.data["secrets"]).not.toContain("typed-token-ignored");
    expect(onSaved).toHaveBeenCalledTimes(1);
  });

  test("a required secret has no Remove toggle", async (): Promise<void> => {
    await renderModal({ connection: oktaConnection() });
    await next();

    expect(activeStep()).toBe("Credentials");
    expect(screen.getByLabelText(/^API token/)).toBeVisible();
    expect(removeToggles()).toHaveLength(0);
  });

  test("Update credentials can remove an optional credential without entering a new one", async (): Promise<void> => {
    const { onSaved }: { onSaved: CallbackMock } = await renderModal({
      connection: splunkConnection(),
      credentialsOnly: true,
    });

    expect(dialog()).toHaveTextContent(
      "Turn on a Remove toggle to delete an optional one.",
    );
    expect(removeToggles()).toHaveLength(2);

    // Switching from a revoked token to username and password.
    await act(async (): Promise<void> => {
      fireEvent.click(
        screen.getByRole("switch", {
          name: /^Remove the stored Authentication token/,
        }),
      );
    });
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Update credentials"));
    });

    await waitFor((): void => {
      expect(ModelAPI.updateById).toHaveBeenCalledTimes(1);
    });
    const update: { data: JSONObject } = jest.mocked(ModelAPI.updateById).mock
      .calls[0]?.[0] as { data: JSONObject };
    expect(update.data).toEqual({
      secrets: JSON.stringify({ apiToken: null }),
    });
    expect(onSaved).toHaveBeenCalledTimes(1);
  });
});

/*
 * Google SecOps used to have its own page, form and model. As a catalog
 * provider it has to keep everything that form guaranteed: an explicit
 * region pick from Google's list, a key edited as JSON and stored as the
 * pasted text, and "Data to import" (Alerts always, Detections optional)
 * mapped onto alertingOnly with the right polarity.
 */
describe("SecurityEventConnectionFormModal (poll interval bounds)", () => {
  /*
   * Every provider shares one Poll Interval field, bounded to whole minutes
   * from 1 to 1440. The retired Google SecOps form suite pinned those bounds
   * and nothing else did once it was deleted, so a dropped or widened
   * validation would let a connection be saved that polls never or
   * constantly. The edit form is used because it reaches the Polling step
   * without choosing a provider; the field is the same on create.
   */
  beforeEach((): void => {
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.restoreAllMocks();
  });

  function pollIntervalInput(): HTMLElement {
    return screen.getByRole("spinbutton", { name: /^Poll Interval/ });
  }

  async function openPollingStep(): Promise<CallbackMock> {
    const { onSaved }: { onSaved: CallbackMock } = await renderModal({
      connection: oktaConnection(),
    });
    await next();
    await next();
    expect(activeStep()).toBe("Polling");
    await openPollingMoreFields();
    expect(pollIntervalInput()).toHaveValue(10);
    return onSaved;
  }

  async function saveWithInterval(value: string): Promise<void> {
    fireEvent.change(pollIntervalInput(), { target: { value } });
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Save changes"));
    });
  }

  test.each([
    {
      value: "0",
      error: "Poll Interval (Minutes) should not be less than 1.",
    },
    {
      value: "1441",
      error: "Poll Interval (Minutes) should not be more than 1440.",
    },
  ])(
    "$value minutes blocks saving with the form's bound message",
    async ({ value, error }: { value: string; error: string }) => {
      const onSaved: CallbackMock = await openPollingStep();

      await saveWithInterval(value);

      expect(await screen.findByText(error)).toBeVisible();
      expect(activeStep()).toBe("Polling");
      expect(ModelAPI.updateById).not.toHaveBeenCalled();
      expect(onSaved).not.toHaveBeenCalled();
    },
  );

  test.each([1, 1440])(
    "%s minutes is inside the bounds and is saved",
    async (minutes: number) => {
      const onSaved: CallbackMock = await openPollingStep();

      await saveWithInterval(String(minutes));

      await waitFor((): void => {
        expect(ModelAPI.updateById).toHaveBeenCalledTimes(1);
      });
      const update: { id: ObjectID; data: JSONObject } = jest.mocked(
        ModelAPI.updateById,
      ).mock.calls[0]?.[0] as { id: ObjectID; data: JSONObject };
      expect(update.data["pollIntervalInMinutes"]).toBe(minutes);
      expect(
        screen.queryByText(/^Poll Interval \(Minutes\) should not be/),
      ).not.toBeInTheDocument();
      expect(onSaved).toHaveBeenCalledTimes(1);
    },
  );

  /*
   * A bad interval folded away still stops the save, and its fold opens by
   * itself to say why.
   */
  test("a bad interval under More fields opens it to say why", async () => {
    const { onSaved }: { onSaved: CallbackMock } = await renderModal({
      connection: oktaConnection(),
    });
    await next();
    await next();
    expect(activeStep()).toBe("Polling");
    await openPollingMoreFields();
    fireEvent.change(pollIntervalInput(), { target: { value: "0" } });

    // Folded again, the fold holds the bad value out of sight.
    await act(async (): Promise<void> => {
      fireEvent.click(pollingMoreFields());
    });
    expect(pollingMoreFields()).toHaveAttribute("aria-expanded", "false");

    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Save changes"));
    });

    expect(
      await screen.findByText(
        "Poll Interval (Minutes) should not be less than 1.",
      ),
    ).toBeVisible();
    expect(pollingMoreFields()).toHaveAttribute("aria-expanded", "true");
    expect(ModelAPI.updateById).not.toHaveBeenCalled();
    expect(onSaved).not.toHaveBeenCalled();
  });

  test("Open Cases From says what a threshold opens, and leaves Never to its own choice", async () => {
    await openPollingStep();

    /*
     * The Never choice reads "Never - import as events only" in the
     * dropdown itself, so the field's description does not explain it
     * again: its old closing "Never imports them as events only." read
     * as if the setting never imported anything.
     */
    expect(
      screen.getByText(
        "Alerts at or above this severity open security cases, grouped by user, host or address.",
      ),
    ).toBeVisible();
    expect(
      screen.queryByText("Never imports them as events only.", {
        exact: false,
      }),
    ).not.toBeInTheDocument();
  });
});

describe("SecurityEventConnectionFormModal (Google SecOps)", () => {
  beforeEach((): void => {
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.restoreAllMocks();
  });

  async function openGoogleConnectionStep(): Promise<UserEvent> {
    await renderModal();
    await chooseProvider("Google SecOps");
    await next();
    expect(activeStep()).toBe("Connection");
    return userEvent.setup({ delay: null });
  }

  async function selectRegion(user: UserEvent, region: string): Promise<void> {
    await user.click(regionCombobox());
    await user.click(
      await screen.findByRole("option", { name: region, exact: true }),
    );
  }

  async function reachGoogleCredentials(user: UserEvent): Promise<void> {
    await selectRegion(user, GOOGLE_REGION);
    fill(/^Instance resource name/, GOOGLE_INSTANCE);
    await next();
    expect(activeStep()).toBe("Credentials");
  }

  async function pasteKey(value: string): Promise<void> {
    await act(async (): Promise<void> => {
      fireEvent.change(serviceAccountEditor(), { target: { value } });
    });
  }

  test("the region is a required pick from exactly Google's endpoint list, with nothing preselected", async (): Promise<void> => {
    const user: UserEvent = await openGoogleConnectionStep();

    expect(screen.getByText("Google SecOps settings")).toBeVisible();
    expect(
      screen.getByRole("link", { name: /Google SecOps setup guide/ }),
    ).toHaveAttribute(
      "href",
      expect.stringMatching(/\/integrations\/google-secops$/),
    );
    expect(screen.getByText("Select a region", { exact: true })).toBeVisible();
    expect(
      screen.getByPlaceholderText(
        "projects/{project}/locations/{location}/instances/{instance}",
      ),
    ).toBeVisible();

    await user.click(regionCombobox());
    const listbox: HTMLElement = await screen.findByRole("listbox");
    expect(
      within(listbox)
        .getAllByRole("option")
        .map((option: HTMLElement): string => {
          return option.textContent || "";
        }),
    ).toEqual(EXPECTED_GOOGLE_REGIONS);
    expect([...GOOGLE_SECOPS_SUPPORTED_REGIONS]).toEqual(
      EXPECTED_GOOGLE_REGIONS,
    );
    await user.keyboard("{Escape}");

    // Nothing is preselected: leaving the step without a pick is refused.
    fill(/^Instance resource name/, GOOGLE_INSTANCE);
    await next();
    expect(await screen.findByText("Region is required.")).toBeVisible();
    expect(activeStep()).toBe("Connection");
  });

  test("typed text is not a region selection", async (): Promise<void> => {
    const user: UserEvent = await openGoogleConnectionStep();

    await user.type(regionCombobox(), "us-central1");
    expect(regionCombobox()).toHaveValue("us-central1");
    expect(screen.queryByRole("option")).not.toBeInTheDocument();
    fill(/^Instance resource name/, GOOGLE_INSTANCE);
    await next();

    expect(await screen.findByText("Region is required.")).toBeVisible();
    expect(activeStep()).toBe("Connection");
    expect(API.post).not.toHaveBeenCalled();
  });

  test("the key is a JSON editor, and testing waits for it to be pasted", async (): Promise<void> => {
    const user: UserEvent = await openGoogleConnectionStep();
    await reachGoogleCredentials(user);

    const editor: HTMLElement = serviceAccountEditor();
    expect(editor.tagName).toBe("TEXTAREA");
    expect(editor).toHaveAttribute(
      "placeholder",
      '{ "client_email": "...", "private_key": "..." }',
    );
    expect(
      within(dialog()).queryByLabelText(/^Service account JSON/, {
        selector: 'input[type="password"]',
      }),
    ).not.toBeInTheDocument();
    expect(screen.getByText("Google SecOps credentials")).toBeVisible();

    expect(testButton()).toBeDisabled();
    expect(screen.getByText(GOOGLE_NEEDS_KEY_MESSAGE)).toBeVisible();

    await pasteKey(GOOGLE_KEY);
    expect(testButton()).toBeEnabled();
    expect(
      screen.queryByText(GOOGLE_NEEDS_KEY_MESSAGE),
    ).not.toBeInTheDocument();
  });

  test.each(["{", '{"client_email":"reader@example.com",}', "credentials"])(
    "malformed service-account JSON %j cannot leave the Credentials step",
    async (malformed: string): Promise<void> => {
      const user: UserEvent = await openGoogleConnectionStep();
      await reachGoogleCredentials(user);
      await pasteKey(malformed);
      await next();

      expect(
        (
          await screen.findAllByText(/Service account JSON is not valid JSON\./)
        )[0],
      ).toBeVisible();
      expect(activeStep()).toBe("Credentials");
      expect(ModelAPI.create).not.toHaveBeenCalled();
    },
  );

  test("Test these settings sends the scalar region and the pasted key byte for byte", async (): Promise<void> => {
    const user: UserEvent = await openGoogleConnectionStep();
    await reachGoogleCredentials(user);
    await pasteKey(GOOGLE_KEY);

    await act(async (): Promise<void> => {
      fireEvent.click(testButton());
    });
    expect(await screen.findByText("All checks passed")).toBeVisible();

    const body: JSONObject = lastPostBody();
    expect(body).toEqual({
      provider: GOOGLE,
      config: {
        region: GOOGLE_REGION,
        instanceResourceName: GOOGLE_INSTANCE,
        // The last step's switch, off unless turned on.
        closeAlertsWhenCaseCloses: false,
      },
      secrets: { serviceAccountJson: GOOGLE_KEY },
      alertingOnly: true,
    });
    const secrets: JSONObject = body["secrets"] as JSONObject;
    expect(typeof secrets["serviceAccountJson"]).toBe("string");
    expect(secrets["serviceAccountJson"]).toContain("\n");
    expect((body["config"] as JSONObject)["region"]).not.toEqual({
      label: GOOGLE_REGION,
      value: GOOGLE_REGION,
    });
  });

  test("Data to import replaces the Alerts only toggle: Alerts fixed, Detections off by default", async (): Promise<void> => {
    const { onSaved }: { onSaved: CallbackMock } = await renderModal();
    await chooseProvider("Google SecOps");
    await next();
    const user: UserEvent = userEvent.setup({ delay: null });
    await reachGoogleCredentials(user);
    await pasteKey(GOOGLE_KEY);
    await next();
    expect(activeStep()).toBe("Polling");

    const group: HTMLElement = screen.getByRole("group", {
      name: "Data to import",
    });
    expect(group).toBeVisible();
    expect(
      screen.getByText(
        "Alerts are always imported because Google's API always returns them. Select Detections to also import rule matches that did not generate an alert.",
      ),
    ).toBeVisible();
    expect(alertsCheckbox()).toBeChecked();
    expect(alertsCheckbox()).toBeDisabled();
    expect(alertsCheckbox()).toHaveAttribute(
      "title",
      "Google's alerts API always includes alerts.",
    );
    expect(detectionsCheckbox()).not.toBeChecked();
    expect(detectionsCheckbox()).toBeEnabled();
    expect(
      screen.queryByRole("switch", { name: /^Alerts only/ }),
    ).not.toBeInTheDocument();

    // The fixed option is not an input a person can clear.
    expect(alertsCheckbox()).toHaveAttribute("readonly");

    fill(/^Name/, "Customer SecOps");
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Create connection"));
    });

    await waitFor((): void => {
      expect(ModelAPI.create).toHaveBeenCalledTimes(1);
    });
    const created: { model: SecurityEventConnection } = jest.mocked(
      ModelAPI.create,
    ).mock.calls[0]?.[0] as { model: SecurityEventConnection };
    expect(created.model.provider).toBe(GOOGLE);
    expect(created.model.alertingOnly).toBe(true);
    expect(created.model.config).toEqual({
      region: GOOGLE_REGION,
      instanceResourceName: GOOGLE_INSTANCE,
      closeAlertsWhenCaseCloses: false,
    });
    expect(typeof created.model.secrets).toBe("string");
    expect(JSON.parse(created.model.secrets as string)).toEqual({
      serviceAccountJson: GOOGLE_KEY,
    });
    expect(created.model.pollIntervalInMinutes).toBe(5);
    expect(created.model.isEnabled).toBe(true);
    expect(onSaved).toHaveBeenCalledTimes(1);
  });

  /*
   * The last step reads in the order things happen: what is imported (Data
   * to import, where another product's Alerts only switch sits), which of
   * it opens a case, then what closing a case does in Google SecOps.
   */
  test("the last step asks what to import, then what opens a case, then what closing one does", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("Google SecOps");
    await next();
    const user: UserEvent = userEvent.setup({ delay: null });
    await reachGoogleCredentials(user);
    await pasteKey(GOOGLE_KEY);
    await next();
    expect(activeStep()).toBe("Polling");

    const dataToImport: HTMLElement = screen.getByRole("group", {
      name: "Data to import",
    });
    const openCasesFrom: HTMLElement = screen.getAllByText("Open Cases From", {
      exact: true,
    })[0]!;
    const closeAlerts: HTMLElement = screen.getByRole("switch", {
      name: /^Close alerts when their case closes/,
    });

    const follows: (first: HTMLElement, second: HTMLElement) => boolean = (
      first: HTMLElement,
      second: HTMLElement,
    ): boolean => {
      return Boolean(
        first.compareDocumentPosition(second) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      );
    };

    expect(follows(dataToImport, openCasesFrom)).toBe(true);
    expect(follows(openCasesFrom, closeAlerts)).toBe(true);
    // Off until someone turns it on, and it says what the key then needs.
    expect(closeAlerts).not.toBeChecked();
    expect(
      screen.getByText(
        "Closing a security case closes its Google SecOps alerts too, with the case's verdict and closing note. The connection's service account needs the Chronicle API Editor role.",
      ),
    ).toBeVisible();
  });

  test("selecting Detections creates the connection with alertingOnly false and keeps it across steps", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("Google SecOps");
    await next();
    const user: UserEvent = userEvent.setup({ delay: null });
    await reachGoogleCredentials(user);
    await pasteKey(GOOGLE_KEY);
    await next();

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByText("Detections", { exact: true }));
    });
    expect(detectionsCheckbox()).toBeChecked();
    fill(/^Name/, "Customer SecOps");

    await goToStep("Credentials");
    expect(serviceAccountEditor()).toHaveValue(GOOGLE_KEY);
    await goToStep("Connection");
    expect(screen.getByText(GOOGLE_REGION, { exact: true })).toBeVisible();
    await next();
    await next();
    expect(activeStep()).toBe("Polling");
    expect(detectionsCheckbox()).toBeChecked();

    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Create connection"));
    });
    await waitFor((): void => {
      expect(ModelAPI.create).toHaveBeenCalledTimes(1);
    });
    const created: { model: SecurityEventConnection } = jest.mocked(
      ModelAPI.create,
    ).mock.calls[0]?.[0] as { model: SecurityEventConnection };
    expect(created.model.alertingOnly).toBe(false);
    expect(JSON.parse(created.model.secrets as string)).toEqual({
      serviceAccountJson: GOOGLE_KEY,
    });
  });

  test("editing shows the stored scope, keeps the key optional and tests the unsaved scope with the stored key", async (): Promise<void> => {
    const { onSaved }: { onSaved: CallbackMock } = await renderModal({
      connection: googleConnection(false),
    });

    expect(
      screen.getByRole("dialog", { name: "Edit connection: Customer SecOps" }),
    ).toBeVisible();
    expect(screen.getByText(GOOGLE_REGION, { exact: true })).toBeVisible();
    expect(screen.getByLabelText(/^Instance resource name/)).toHaveValue(
      GOOGLE_INSTANCE,
    );

    await next();
    expect(activeStep()).toBe("Credentials");
    expect(serviceAccountEditor()).toHaveValue("");
    expect(serviceAccountEditor()).toHaveAttribute("placeholder", "Unchanged");
    expect(
      screen.getByText(/Leave blank to keep the stored value\./),
    ).toBeVisible();
    expect(removeToggles()).toHaveLength(0);
    expect(testButton()).toBeEnabled();

    await act(async (): Promise<void> => {
      fireEvent.click(testButton());
    });
    expect(await screen.findByText("All checks passed")).toBeVisible();
    expect(lastPostBody()).toEqual({
      connectionId: CONNECTION_ID,
      config: {
        region: GOOGLE_REGION,
        instanceResourceName: GOOGLE_INSTANCE,
        closeAlertsWhenCaseCloses: false,
      },
      secrets: {},
      alertingOnly: false,
    });

    // A blank key does not block the step on edit.
    await next();
    expect(activeStep()).toBe("Polling");
    expect(detectionsCheckbox()).toBeChecked();
    await act(async (): Promise<void> => {
      fireEvent.click(detectionsCheckbox());
    });
    expect(detectionsCheckbox()).not.toBeChecked();

    // The unsaved scope change is what the next test runs with.
    await goToStep("Credentials");
    await act(async (): Promise<void> => {
      fireEvent.click(testButton());
    });
    await waitFor((): void => {
      expect(API.post).toHaveBeenCalledTimes(2);
    });
    expect(lastPostBody()).toEqual({
      connectionId: CONNECTION_ID,
      config: {
        region: GOOGLE_REGION,
        instanceResourceName: GOOGLE_INSTANCE,
        closeAlertsWhenCaseCloses: false,
      },
      secrets: {},
      alertingOnly: true,
    });

    await next();
    expect(activeStep()).toBe("Polling");
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Save changes"));
    });
    await waitFor((): void => {
      expect(ModelAPI.updateById).toHaveBeenCalledTimes(1);
    });
    const update: { data: JSONObject } = jest.mocked(ModelAPI.updateById).mock
      .calls[0]?.[0] as { data: JSONObject };
    expect(update.data).toEqual({
      name: "Customer SecOps",
      description: "",
      config: {
        region: GOOGLE_REGION,
        instanceResourceName: GOOGLE_INSTANCE,
        closeAlertsWhenCaseCloses: false,
      },
      isEnabled: true,
      pollIntervalInMinutes: 5,
      alertingOnly: true,
      caseMinimumSeverity: "",
    });
    expect(update.data).not.toHaveProperty("secrets");
    expect(onSaved).toHaveBeenCalledTimes(1);
  });

  test("an alerts-only connection opens with Detections cleared, and checking it saves alertingOnly false", async (): Promise<void> => {
    await renderModal({ connection: googleConnection(true) });
    await next();
    await next();
    expect(activeStep()).toBe("Polling");
    expect(alertsCheckbox()).toBeChecked();
    expect(detectionsCheckbox()).not.toBeChecked();

    await act(async (): Promise<void> => {
      fireEvent.click(detectionsCheckbox());
    });
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Save changes"));
    });
    await waitFor((): void => {
      expect(ModelAPI.updateById).toHaveBeenCalledTimes(1);
    });
    const update: { data: JSONObject } = jest.mocked(ModelAPI.updateById).mock
      .calls[0]?.[0] as { data: JSONObject };
    expect(update.data["alertingOnly"]).toBe(false);
  });

  test("editing with a new key sends it as the pasted string, newlines intact", async (): Promise<void> => {
    await renderModal({ connection: googleConnection(true) });
    await next();
    await pasteKey(GOOGLE_KEY);
    await next();
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Save changes"));
    });
    await waitFor((): void => {
      expect(ModelAPI.updateById).toHaveBeenCalledTimes(1);
    });
    const update: { data: JSONObject } = jest.mocked(ModelAPI.updateById).mock
      .calls[0]?.[0] as { data: JSONObject };
    expect(JSON.parse(update.data["secrets"] as string)).toEqual({
      serviceAccountJson: GOOGLE_KEY,
    });
  });

  test("Update credentials rotates the key in a JSON editor and sends only the new key string", async (): Promise<void> => {
    const { onSaved }: { onSaved: CallbackMock } = await renderModal({
      connection: googleConnection(true),
      credentialsOnly: true,
    });

    expect(
      screen.getByRole("dialog", {
        name: "Update credentials: Customer SecOps",
      }),
    ).toBeVisible();
    expect(serviceAccountEditor().tagName).toBe("TEXTAREA");
    // The one step left is the page: no step list of one.
    expect(
      within(dialog()).queryByRole("navigation", { name: "Progress" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("group", { name: "Data to import" }),
    ).not.toBeInTheDocument();

    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Update credentials"));
    });
    expect(
      (
        await screen.findAllByText(/Enter at least one credential to update/)
      )[0],
    ).toBeVisible();

    await pasteKey(GOOGLE_KEY);
    await act(async (): Promise<void> => {
      fireEvent.click(testButton());
    });
    expect(await screen.findByText("All checks passed")).toBeVisible();
    expect(lastPostBody()).toEqual({
      connectionId: CONNECTION_ID,
      secrets: { serviceAccountJson: GOOGLE_KEY },
    });

    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Update credentials"));
    });
    await waitFor((): void => {
      expect(ModelAPI.updateById).toHaveBeenCalledTimes(1);
    });
    const update: { data: JSONObject } = jest.mocked(ModelAPI.updateById).mock
      .calls[0]?.[0] as { data: JSONObject };
    expect(update.data).toEqual({
      secrets: JSON.stringify({ serviceAccountJson: GOOGLE_KEY }),
    });
    expect(
      JSON.parse(update.data["secrets"] as string)["serviceAccountJson"],
    ).toBe(GOOGLE_KEY);
    expect(onSaved).toHaveBeenCalledTimes(1);
  });
});

describe("form value mapping", () => {
  const okta: string = SecurityEventConnectorProvider.OktaSystemLog;
  const aws: string = SecurityEventConnectorProvider.AwsSecurityHub;

  test("strips the provider namespace, drops blanks and unwraps hashed passwords", (): void => {
    const submission: ReturnType<typeof readSecurityEventConnectionForm> =
      readSecurityEventConnectionForm({
        provider: okta,
        name: "  Acme Okta ",
        description: "",
        [configFieldName(okta, "orgUrl")]: ` ${OKTA_ORG_URL} `,
        [configFieldName(okta, "filter")]: "",
        [secretFieldName(okta, "apiToken")]: new HashedString(
          OKTA_TOKEN,
        ) as unknown as string,
        // A stale value from a previously selected provider must not leak.
        [configFieldName(aws, "region")]: "us-east-1",
        [secretFieldName(aws, "secretAccessKey")]: "aws-secret",
        pollIntervalInMinutes: "30",
        isEnabled: false,
        alertingOnly: true,
      });

    expect(submission).toEqual({
      provider: okta,
      name: "Acme Okta",
      description: undefined,
      config: { orgUrl: OKTA_ORG_URL },
      secrets: { apiToken: OKTA_TOKEN },
      isEnabled: false,
      pollIntervalInMinutes: 30,
      alertingOnly: true,
      caseMinimumSeverity: "",
    });
  });

  test("dropdown values are accepted as raw strings or react-select options", (): void => {
    const sentinel: string = SecurityEventConnectorProvider.MicrosoftSentinel;
    const asOption: ReturnType<typeof readSecurityEventConnectionForm> =
      readSecurityEventConnectionForm({
        provider: sentinel,
        [configFieldName(sentinel, "cloud")]: {
          label: "Azure Government (US)",
          value: "usgov",
        },
      });
    expect(asOption.config["cloud"]).toBe("usgov");

    const asString: ReturnType<typeof readSecurityEventConnectionForm> =
      readSecurityEventConnectionForm({
        provider: sentinel,
        [configFieldName(sentinel, "cloud")]: "public",
      });
    expect(asString.config["cloud"]).toBe("public");

    const region: ReturnType<typeof readSecurityEventConnectionForm> =
      readSecurityEventConnectionForm({
        provider: GOOGLE,
        [configFieldName(GOOGLE, "region")]: {
          label: GOOGLE_REGION,
          value: GOOGLE_REGION,
        },
      });
    expect(region.config).toEqual({
      region: GOOGLE_REGION,
      closeAlertsWhenCaseCloses: false,
    });
  });

  test("refuses to map without a provider", (): void => {
    expect((): void => {
      readSecurityEventConnectionForm({ name: "No provider" });
    }).toThrow("Choose a provider before saving.");
    expect((): void => {
      readSecurityEventConnectionForm({ provider: "not-a-provider" });
    }).toThrow("Choose a provider before saving.");
  });

  /*
   * The failure mode of f5279e6ec1: a credential stored as something other
   * than the text that was entered. A JSON secret is never trimmed, parsed
   * or wrapped on its way into the secrets blob.
   */
  test("a JSON secret is kept as the exact pasted string", (): void => {
    const padded: string = `  ${GOOGLE_KEY}\n\n`;
    const submission: ReturnType<typeof readSecurityEventConnectionForm> =
      readSecurityEventConnectionForm({
        provider: GOOGLE,
        [configFieldName(GOOGLE, "region")]: GOOGLE_REGION,
        [configFieldName(GOOGLE, "instanceResourceName")]:
          ` ${GOOGLE_INSTANCE} `,
        [secretFieldName(GOOGLE, "serviceAccountJson")]: padded,
        alertingOnly: false,
      });

    expect(submission.secrets).toEqual({ serviceAccountJson: padded });
    expect(submission.config).toEqual({
      region: GOOGLE_REGION,
      instanceResourceName: GOOGLE_INSTANCE,
      closeAlertsWhenCaseCloses: false,
    });
    expect(submission.alertingOnly).toBe(false);
    expect(
      securityEventConnectionUpdatePayload(submission, true)["secrets"],
    ).toBe(JSON.stringify({ serviceAccountJson: padded }));
    expect(
      JSON.parse(
        securityEventConnectionUpdatePayload(submission, true)[
          "secrets"
        ] as string,
      )["serviceAccountJson"],
    ).toBe(padded);
  });

  test("a blank JSON secret means unchanged, and a non-string value is sent as its JSON text", (): void => {
    for (const blank of ["", "   ", "\n\t\n", null, undefined]) {
      expect(
        readSecurityEventConnectionForm({
          provider: GOOGLE,
          [secretFieldName(GOOGLE, "serviceAccountJson")]: blank,
        }).secrets,
      ).toEqual({});
    }

    const parsed: JSONObject = { client_email: "reader@acme.example" };
    expect(
      readSecurityEventConnectionForm({
        provider: GOOGLE,
        [secretFieldName(GOOGLE, "serviceAccountJson")]: parsed,
      }).secrets,
    ).toEqual({ serviceAccountJson: JSON.stringify(parsed) });

    // Defensive: a wrapped value still yields its text, never an envelope.
    expect(
      readSecurityEventConnectionForm({
        provider: GOOGLE,
        [secretFieldName(GOOGLE, "serviceAccountJson")]: new HashedString(
          GOOGLE_KEY,
        ) as unknown as string,
      }).secrets,
    ).toEqual({ serviceAccountJson: GOOGLE_KEY });
  });

  test("the test body carries unsaved settings on create and the id plus overlays and scope on edit", (): void => {
    const values: JSONObject = {
      provider: okta,
      [configFieldName(okta, "orgUrl")]: OKTA_ORG_URL,
      [secretFieldName(okta, "apiToken")]: "",
      alertingOnly: false,
    };

    expect(securityEventConnectionTestBody({ values })).toEqual({
      provider: okta,
      config: { orgUrl: OKTA_ORG_URL },
      secrets: {},
      alertingOnly: false,
    });

    expect(
      securityEventConnectionTestBody({
        values,
        connection: oktaConnection(),
      }),
    ).toEqual({
      connectionId: CONNECTION_ID,
      config: { orgUrl: OKTA_ORG_URL },
      secrets: {},
      alertingOnly: false,
    });

    // Credentials only: the stored settings are tested with the new secrets.
    expect(
      securityEventConnectionTestBody({
        values: {
          ...values,
          [secretFieldName(okta, "apiToken")]: OKTA_TOKEN,
        },
        connection: oktaConnection(),
        credentialsOnly: true,
      }),
    ).toEqual({
      connectionId: CONNECTION_ID,
      secrets: { apiToken: OKTA_TOKEN },
    });
  });

  test("the edit test body reports Data to import in alertingOnly's polarity", (): void => {
    const base: JSONObject = {
      [configFieldName(GOOGLE, "region")]: GOOGLE_REGION,
      [configFieldName(GOOGLE, "instanceResourceName")]: GOOGLE_INSTANCE,
    };

    expect(
      securityEventConnectionTestBody({
        values: { ...base, alertingOnly: false },
        connection: googleConnection(true),
      })["alertingOnly"],
    ).toBe(false);
    expect(
      securityEventConnectionTestBody({
        values: { ...base, alertingOnly: true },
        connection: googleConnection(false),
      })["alertingOnly"],
    ).toBe(true);
    // Anything but an explicit false is alerts-only, as the saved default is.
    expect(
      securityEventConnectionTestBody({
        values: { ...base },
        connection: googleConnection(false),
      })["alertingOnly"],
    ).toBe(true);
  });

  test("a Remove toggle maps an optional secret to null and is ignored for a required one", (): void => {
    const submission: ReturnType<typeof readSecurityEventConnectionForm> =
      readSecurityEventConnectionForm({
        provider: aws,
        [configFieldName(aws, "region")]: "us-east-1",
        [configFieldName(aws, "accessKeyId")]: AWS_LONG_LIVED_KEY_ID,
        [secretFieldName(aws, "secretAccessKey")]: AWS_SECRET,
        [removeSecretFieldName(aws, "secretAccessKey")]: true,
        [secretFieldName(aws, "sessionToken")]: "typed-token-ignored",
        [removeSecretFieldName(aws, "sessionToken")]: true,
      });

    expect(submission.secrets).toEqual({
      secretAccessKey: AWS_SECRET,
      sessionToken: null,
    });

    // A removal alone is a change worth sending.
    expect(
      securityEventConnectionUpdatePayload(
        { ...submission, secrets: { sessionToken: null } },
        false,
      )["secrets"],
    ).toBe(JSON.stringify({ sessionToken: null }));

    // A create body has nothing stored to remove, so a null never leaves.
    expect(
      securityEventConnectionTestBody({
        values: {
          provider: aws,
          [secretFieldName(aws, "secretAccessKey")]: AWS_SECRET,
          [removeSecretFieldName(aws, "sessionToken")]: true,
        },
      })["secrets"],
    ).toEqual({ secretAccessKey: AWS_SECRET });
  });

  test("the update payload omits secrets when none were entered", (): void => {
    const submission: ReturnType<typeof readSecurityEventConnectionForm> =
      readSecurityEventConnectionForm({
        provider: okta,
        name: "Acme Okta",
        [configFieldName(okta, "orgUrl")]: OKTA_ORG_URL,
        pollIntervalInMinutes: 5,
      });

    expect(securityEventConnectionUpdatePayload(submission, false)).toEqual({
      name: "Acme Okta",
      description: "",
      config: { orgUrl: OKTA_ORG_URL },
      isEnabled: true,
      pollIntervalInMinutes: 5,
      alertingOnly: true,
      caseMinimumSeverity: "",
    });
    expect(
      securityEventConnectionUpdatePayload(
        { ...submission, secrets: { apiToken: OKTA_TOKEN } },
        true,
      ),
    ).toEqual({ secrets: JSON.stringify({ apiToken: OKTA_TOKEN }) });
  });
});

describe("field types and test readiness", () => {
  function field(overrides: Partial<ConnectorField>): ConnectorField {
    return {
      key: "value",
      title: "Value",
      description: "",
      type: "text",
      required: true,
      ...overrides,
    };
  }

  test("a json field renders as the JSON editor for config and secrets; other secrets stay masked", (): void => {
    expect(fieldTypeFor(field({ type: "json" }))).toBe(
      FormFieldSchemaType.JSON,
    );
    expect(secretFieldTypeFor(field({ type: "json" }))).toBe(
      FormFieldSchemaType.JSON,
    );
    expect(secretFieldTypeFor(field({ type: "password" }))).toBe(
      FormFieldSchemaType.Password,
    );
    // Whatever else a secret is declared as, it is never shown in clear text.
    expect(secretFieldTypeFor(field({ type: "text" }))).toBe(
      FormFieldSchemaType.Password,
    );
    expect(fieldTypeFor(field({ type: "dropdown" }))).toBe(
      FormFieldSchemaType.Dropdown,
    );
    expect(fieldTypeFor(field({ type: "url" }))).toBe(FormFieldSchemaType.URL);
    expect(fieldTypeFor(field({ type: "number" }))).toBe(
      FormFieldSchemaType.Number,
    );
    expect(fieldTypeFor(field({ type: "toggle" }))).toBe(
      FormFieldSchemaType.Toggle,
    );
    expect(fieldTypeFor(field({ type: "text" }))).toBe(
      FormFieldSchemaType.Text,
    );
  });

  test("the Google SecOps catalog entry is what the form above relies on", (): void => {
    const definition: SecurityEventConnectorDefinition | undefined =
      getSecurityEventConnectorDefinition(GOOGLE);

    expect(
      definition?.configFields.map((item: ConnectorField) => {
        return [item.key, item.type, item.required, item.defaultValue];
      }),
    ).toEqual([
      ["region", "dropdown", true, undefined],
      ["instanceResourceName", "text", true, undefined],
      ["closeAlertsWhenCaseCloses", "toggle", false, false],
    ]);
    expect(
      definition?.secretFields.map((item: ConnectorField) => {
        return [item.key, item.title, item.type, item.required];
      }),
    ).toEqual([["serviceAccountJson", "Service account JSON", "json", true]]);
    expect(definition?.supportsAlertingOnlyToggle).toBe(true);
    expect(definition?.alertingOnlyControl?.title).toBe("Data to import");
  });

  test("the needs-credentials message names what is missing in the form's own words", (): void => {
    expect(
      connectionTestNeedsSecretsMessage([
        field({ title: "Service account JSON", type: "json" }),
      ]),
    ).toBe(GOOGLE_NEEDS_KEY_MESSAGE);
    expect(
      connectionTestNeedsSecretsMessage([
        field({ title: "Client ID", type: "password" }),
        field({ title: "Client secret", type: "password" }),
        field({ title: "Key", type: "json" }),
      ]),
    ).toBe(
      "Enter the Client ID, Client secret and Key to test these settings before saving. A saved connection can be tested from its row's Test connection action.",
    );
    expect(
      connectionTestNeedsSecretsMessage([
        field({ title: "API token", type: "password" }),
        field({ title: "Secret", type: "password" }),
      ]),
    ).toBe(
      "Enter the API token and Secret to test these settings before saving. A saved connection can be tested from its row's Test connection action.",
    );
  });

  test("testing is blocked without a provider, and on create only by a blank required secret", (): void => {
    expect(connectionTestDisabledReason({ values: {} })).toBe(
      CONNECTION_TEST_CHOOSE_PROVIDER_MESSAGE,
    );
    expect(
      connectionTestDisabledReason({ values: { provider: "not-a-provider" } }),
    ).toBe(CONNECTION_TEST_CHOOSE_PROVIDER_MESSAGE);

    expect(connectionTestDisabledReason({ values: { provider: GOOGLE } })).toBe(
      GOOGLE_NEEDS_KEY_MESSAGE,
    );
    expect(
      connectionTestDisabledReason({
        values: {
          provider: GOOGLE,
          [secretFieldName(GOOGLE, "serviceAccountJson")]: "  \n ",
        },
      }),
    ).toBe(GOOGLE_NEEDS_KEY_MESSAGE);
    expect(
      connectionTestDisabledReason({
        values: {
          provider: GOOGLE,
          [secretFieldName(GOOGLE, "serviceAccountJson")]: GOOGLE_KEY,
        },
      }),
    ).toBeUndefined();

    // An optional secret left blank never blocks.
    expect(
      connectionTestDisabledReason({
        values: {
          provider: SecurityEventConnectorProvider.AwsSecurityHub,
          [secretFieldName(
            SecurityEventConnectorProvider.AwsSecurityHub,
            "secretAccessKey",
          )]: AWS_SECRET,
        },
      }),
    ).toBeUndefined();

    // A saved connection tests with what is stored.
    expect(
      connectionTestDisabledReason({
        values: {},
        connection: googleConnection(true),
      }),
    ).toBeUndefined();
  });
});

describe("the connection's case threshold", () => {
  test("reads Never and nothing as no threshold, a known level as itself", () => {
    expect(readCaseSeverityChoice("Never")).toBe("");
    expect(readCaseSeverityChoice("")).toBe("");
    expect(readCaseSeverityChoice(undefined)).toBe("");
    expect(readCaseSeverityChoice("Critical")).toBe("Critical");
    expect(
      readCaseSeverityChoice({ label: "Low and above", value: "Low" }),
    ).toBe("Low");
  });

  test("reads a level it does not offer as High, the default", () => {
    expect(readCaseSeverityChoice("Severe")).toBe("High");
  });

  test("sends the threshold with the rest of an edit", () => {
    expect(
      securityEventConnectionUpdatePayload(
        {
          provider: SecurityEventConnectorProvider.OktaSystemLog,
          name: "Acme Okta",
          description: undefined,
          config: { orgUrl: "https://acme.okta.com" },
          secrets: {},
          isEnabled: true,
          pollIntervalInMinutes: 5,
          alertingOnly: true,
          caseMinimumSeverity: "Medium",
        },
        false,
      )["caseMinimumSeverity"],
    ).toBe("Medium");
    // A credentials-only update touches nothing else.
    expect(
      securityEventConnectionUpdatePayload(
        {
          provider: SecurityEventConnectorProvider.OktaSystemLog,
          name: "Acme Okta",
          description: undefined,
          config: {},
          secrets: { apiToken: "t" },
          isEnabled: true,
          pollIntervalInMinutes: 5,
          alertingOnly: true,
          caseMinimumSeverity: "Medium",
        },
        true,
      ),
    ).not.toHaveProperty("caseMinimumSeverity");
  });
});

/*
 * Microsoft Sentinel, Defender XDR and Entra ID read a tenant in the Azure
 * public cloud unless told otherwise, so the Connection step folds Cloud
 * under More fields, last, with the public cloud picked - and the folded
 * line says so when a connection is in another one.
 */
describe("SecurityEventConnectionFormModal (a Microsoft connection's Cloud)", () => {
  beforeEach((): void => {
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.restoreAllMocks();
  });

  function foldedItems(): Array<string> {
    return within(dialog())
      .getAllByTestId("folded-section-item")
      .map((item: HTMLElement): string => {
        return `${item.textContent}:${item.getAttribute("data-item-set")}`;
      });
  }

  function moreFields(): HTMLElement {
    return within(dialog()).getByRole("button", { name: /^More fields/ });
  }

  async function openMoreFields(): Promise<void> {
    if (moreFields().getAttribute("aria-expanded") !== "true") {
      await act(async (): Promise<void> => {
        fireEvent.click(moreFields());
      });
    }
  }

  function entraConnection(cloud: string): SecurityEventConnection {
    const connection: SecurityEventConnection = new SecurityEventConnection();
    connection._id = CONNECTION_ID;
    connection.name = "Contoso Entra";
    connection.provider = SecurityEventConnectorProvider.MicrosoftEntraId;
    connection.config = {
      tenantId: "b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c",
      clientId: "00001111-aaaa-2222-bbbb-3333cccc4444",
      cloud,
    };
    connection.pollIntervalInMinutes = 5;
    connection.isEnabled = true;
    connection.alertingOnly = false;
    connection.caseMinimumSeverity = "High";
    return connection;
  }

  test.each([
    "Microsoft Entra ID",
    "Microsoft Sentinel",
    "Microsoft Defender XDR",
  ])(
    "%s: Cloud waits under More fields, the public cloud picked",
    async (title: string): Promise<void> => {
      await renderModal();
      await chooseProvider(title);
      await next();

      expect(activeStep()).toBe("Connection");
      expect(moreFields()).toHaveAttribute("aria-expanded", "false");
      expect(foldedItems()).toEqual(["Cloud:false"]);
      // Folded, the step asks only for what every connection needs.
      expect(
        screen.queryByRole("combobox", { name: /^Cloud/ }),
      ).not.toBeInTheDocument();

      await openMoreFields();

      const cloud: HTMLElement = screen.getByRole("combobox", {
        name: /^Cloud/,
      });

      expect(cloud).toBeVisible();
      // The public cloud is what the dropdown shows as picked.
      expect(
        cloud
          .closest(".ou-select__control")
          ?.querySelector(".ou-select__single-value")?.textContent,
      ).toBe("Azure public cloud");
    },
  );

  test("Entra ID in another cloud: picked under More fields, named on the folded line, and saved", async (): Promise<void> => {
    const user: UserEvent = userEvent.setup({ delay: null });
    await renderModal();
    await chooseProvider("Microsoft Entra ID");
    await next();
    fill(/^Directory \(tenant\) ID/, "b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c");
    fill(/^Application \(client\) ID/, "00001111-aaaa-2222-bbbb-3333cccc4444");
    await openMoreFields();

    await user.click(screen.getByRole("combobox", { name: /^Cloud/ }));
    const listbox: HTMLElement = await screen.findByRole("listbox");

    expect(
      within(listbox)
        .getAllByRole("option")
        .map((option: HTMLElement): string => {
          return option.textContent || "";
        }),
    ).toEqual([
      "Azure public cloud",
      "Azure public cloud, Microsoft 365 GCC",
      "Azure Government (US), GCC High",
      "Azure Government (US), DoD",
    ]);

    await user.click(
      within(listbox).getByRole("option", {
        name: "Azure Government (US), DoD",
      }),
    );

    // Folded again, the line says the cloud is set, and to what.
    await act(async (): Promise<void> => {
      fireEvent.click(moreFields());
    });
    expect(foldedItems()).toEqual(["Cloud: Azure Government (US), DoD:true"]);

    await next();
    expect(activeStep()).toBe("Credentials");
    fireEvent.change(screen.getByLabelText(/^Client secret/), {
      target: { value: "entra-secret-synthetic" },
    });
    await next();
    expect(activeStep()).toBe("Polling");
    fill(/^Name/, "Contoso Entra");
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Create connection"));
    });

    await waitFor((): void => {
      expect(ModelAPI.create).toHaveBeenCalledTimes(1);
    });
    const created: { model: SecurityEventConnection } = jest.mocked(
      ModelAPI.create,
    ).mock.calls[0]?.[0] as { model: SecurityEventConnection };

    expect(created.model.config).toMatchObject({
      tenantId: "b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c",
      clientId: "00001111-aaaa-2222-bbbb-3333cccc4444",
      cloud: "dod",
    });
  });

  test("editing a connection in Azure Government says so on the folded line; one in the public cloud does not", async (): Promise<void> => {
    await renderModal({ connection: entraConnection("usgov") });

    expect(activeStep()).toBe("Connection");
    expect(foldedItems()).toEqual([
      "Cloud: Azure Government (US), GCC High:true",
    ]);

    cleanup();
    await renderModal({ connection: entraConnection("public") });

    expect(foldedItems()).toEqual(["Cloud:false"]);
  });

  test("the background and app sign-ins option is asked with the connection's other options, off", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("Microsoft Entra ID");
    await next();
    fill(/^Directory \(tenant\) ID/, "b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c");
    fill(/^Application \(client\) ID/, "00001111-aaaa-2222-bbbb-3333cccc4444");

    // Not a setting of the Connection step.
    expect(
      screen.queryByRole("switch", { name: /^Background and app sign-ins/ }),
    ).not.toBeInTheDocument();

    await next();
    fireEvent.change(screen.getByLabelText(/^Client secret/), {
      target: { value: "entra-secret-synthetic" },
    });
    await next();
    expect(activeStep()).toBe("Polling");

    const option: HTMLElement = screen.getByRole("switch", {
      name: /^Background and app sign-ins/,
    });

    expect(option).toHaveAttribute("aria-checked", "false");
  });
});

describe("getConnectionStepFields", () => {
  test("a product's settings in the catalog's order, the folded ones last, its options left to the last step", () => {
    const entra: SecurityEventConnectorDefinition =
      getSecurityEventConnectorDefinition(
        SecurityEventConnectorProvider.MicrosoftEntraId,
      )!;

    expect(
      getConnectionStepFields(entra).map((field: ConnectorField): string => {
        return field.key;
      }),
    ).toEqual(["tenantId", "clientId", "cloud"]);

    // A folded setting written first in the catalog still comes last.
    const reordered: SecurityEventConnectorDefinition = {
      ...entra,
      configFields: [
        entra.configFields.find((field: ConnectorField): boolean => {
          return field.key === "cloud";
        })!,
        ...entra.configFields.filter((field: ConnectorField): boolean => {
          return field.key !== "cloud";
        }),
      ],
    };

    expect(
      getConnectionStepFields(reordered).map(
        (field: ConnectorField): string => {
          return field.key;
        },
      ),
    ).toEqual(["tenantId", "clientId", "cloud"]);
  });

  test("a product with nothing folded keeps every setting where the catalog has it", () => {
    const okta: SecurityEventConnectorDefinition =
      getSecurityEventConnectorDefinition(
        SecurityEventConnectorProvider.OktaSystemLog,
      )!;

    expect(
      getConnectionStepFields(okta).map((field: ConnectorField): string => {
        return field.key;
      }),
    ).toEqual(
      okta.configFields
        .filter((field: ConnectorField): boolean => {
          return !field.isOption;
        })
        .map((field: ConnectorField): string => {
          return field.key;
        }),
    );
  });
});

/*
 * A CrowdSec connection (#11158) is sent its alerts by CrowdSec's
 * notification plugin and never polled. Its form walks to an Alerts step
 * in place of Polling - its name, which alerts open cases and whether to
 * block with CrowdSec, and no poll interval - and its settings say they
 * are for blocking alone, so a connection made to receive alerts asks for
 * nothing but a name.
 */
describe("SecurityEventConnectionFormModal (a CrowdSec connection, #11158)", () => {
  const CREATED_ID: string = "55555555-5555-4555-8555-555555555555";

  function stepTitles(): Array<string> {
    return within(progress())
      .getAllByRole("listitem")
      .map((item: HTMLElement): string => {
        return item.textContent || "";
      });
  }

  function crowdsecConnection(): SecurityEventConnection {
    const connection: SecurityEventConnection = new SecurityEventConnection();
    connection._id = CONNECTION_ID;
    connection.projectId = PROJECT_ID;
    connection.name = "Edge CrowdSec";
    connection.provider = SecurityEventConnectorProvider.CrowdSec;
    connection.config = {
      lapiUrl: "https://crowdsec.example.com:8080",
      machineId: "oneuptime",
      blockIndicators: true,
    };
    connection.isEnabled = true;
    connection.pollIntervalInMinutes = 5;
    connection.alertingOnly = true;
    connection.caseMinimumSeverity = "Medium";
    return connection;
  }

  beforeEach((): void => {
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("its last step is Alerts, never Polling, once CrowdSec is picked", async (): Promise<void> => {
    await renderModal();

    expect(stepTitles()).toEqual([
      "Provider",
      "Connection",
      "Credentials",
      "Polling",
    ]);

    await chooseProvider("CrowdSec");

    expect(stepTitles()).toEqual([
      "Provider",
      "Connection",
      "Credentials",
      "Alerts",
    ]);
  });

  test("its settings are for blocking alone, and say so", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("CrowdSec");
    await next();

    expect(activeStep()).toBe("Connection");
    expect(screen.getByText("CrowdSec settings")).toBeVisible();
    expect(
      screen.getByText(
        "Only to block addresses in CrowdSec. Leave them empty to receive its alerts alone.",
      ),
    ).toBeVisible();
    expect(screen.getByLabelText(/^Local API URL/)).toBeVisible();
    expect(screen.getByLabelText(/^Machine ID/)).toBeVisible();
    expect(
      screen.getByRole("link", { name: /CrowdSec setup guide/ }),
    ).toHaveAttribute(
      "href",
      expect.stringMatching(/\/integrations\/crowdsec$/),
    );

    // Nothing here is required: a connection that only receives alerts walks on.
    await next();
    expect(activeStep()).toBe("Credentials");
    expect(screen.getByLabelText(/^Machine password/)).toHaveAttribute(
      "type",
      "password",
    );
    await next();
    expect(activeStep()).toBe("Alerts");
  });

  test("the Alerts step asks its name, what opens a case and whether to block - and no poll interval", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("CrowdSec");
    await next();
    await next();
    await next();
    expect(activeStep()).toBe("Alerts");

    expect(screen.getByLabelText(/^Name/)).toBeVisible();
    expect(
      screen.getByRole("combobox", { name: /^Open Cases From/ }),
    ).toBeVisible();
    const block: HTMLElement = screen.getByRole("switch", {
      name: /^Block addresses with CrowdSec/,
    });
    expect(block).toHaveAttribute("aria-checked", "false");
    expect(
      screen.queryByRole("switch", { name: /^Alerts only/ }),
    ).not.toBeInTheDocument();

    // More fields holds a description and Enabled, at their defaults.
    expect(
      within(dialog())
        .getAllByTestId("folded-section-item")
        .map((item: HTMLElement): string => {
          return `${item.textContent}:${item.getAttribute("data-item-set")}`;
        }),
    ).toEqual(["Description:false", "Enabled:false"]);
    await openPollingMoreFields();
    expect(
      screen.queryByRole("spinbutton", { name: /^Poll Interval/ }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("switch", { name: /^Enabled/ })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(
      screen.getByText(
        "On, its alerts open cases as Open Cases From says. Off, they are kept as events alone.",
      ),
    ).toBeVisible();
  });

  test("made with a name alone, it receives alerts, blocks nothing, and is handed back with its id", async (): Promise<void> => {
    jest
      .mocked(ModelAPI.create)
      .mockResolvedValue(
        new HTTPResponse(200, { _id: CREATED_ID } as JSONObject, {}),
      );
    const { onSaved }: { onSaved: CallbackMock } = await renderModal();
    await chooseProvider("CrowdSec");
    await next();
    await next();
    await next();
    expect(activeStep()).toBe("Alerts");

    fill(/^Name/, "Edge CrowdSec");
    await act(async (): Promise<void> => {
      fireEvent.click(footerButton("Create connection"));
    });

    await waitFor((): void => {
      expect(ModelAPI.create).toHaveBeenCalledTimes(1);
    });
    const created: { model: SecurityEventConnection } = jest.mocked(
      ModelAPI.create,
    ).mock.calls[0]?.[0] as { model: SecurityEventConnection };
    expect(created.model.provider).toBe("crowdsec");
    expect(created.model.name).toBe("Edge CrowdSec");
    // Neither blocks nor challenges until someone turns it on (#11516).
    expect(created.model.config).toEqual({
      blockIndicators: false,
      challengeWithCaptcha: false,
    });
    expect(JSON.parse(created.model.secrets || "{}")).toEqual({});
    expect(created.model.isEnabled).toBe(true);
    expect(created.model.caseMinimumSeverity).toBe("High");

    await waitFor((): void => {
      expect(onSaved).toHaveBeenCalledTimes(1);
    });
    const handedBack: SecurityEventConnection | undefined = (
      onSaved.mock.calls[0] as unknown as Array<
        SecurityEventConnection | undefined
      >
    )[0];
    expect(handedBack?.id?.toString()).toBe(CREATED_ID);
    expect(handedBack?.provider).toBe("crowdsec");
    expect(handedBack?.name).toBe("Edge CrowdSec");
  });

  test("going back to a product OneUptime polls brings Polling back, with its interval", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("CrowdSec");
    expect(stepTitles()[3]).toBe("Alerts");

    await chooseProvider("Okta System Log");
    expect(stepTitles()[3]).toBe("Polling");

    await next();
    fill(/^Okta organization URL/, OKTA_ORG_URL);
    await next();
    fireEvent.change(screen.getByLabelText(/^API token/), {
      target: { value: OKTA_TOKEN },
    });
    await next();
    expect(activeStep()).toBe("Polling");
    await openPollingMoreFields();
    expect(
      screen.getByRole("spinbutton", { name: /^Poll Interval/ }),
    ).toHaveValue(5);
  });

  test("editing one walks Connection, Credentials and Alerts, its settings as stored", async (): Promise<void> => {
    await renderModal({ connection: crowdsecConnection() });

    expect(stepTitles()).toEqual(["Connection", "Credentials", "Alerts"]);
    expect(screen.getByLabelText(/^Local API URL/)).toHaveValue(
      "https://crowdsec.example.com:8080",
    );
    expect(screen.getByLabelText(/^Machine ID/)).toHaveValue("oneuptime");

    await next();
    expect(activeStep()).toBe("Credentials");
    await next();
    expect(activeStep()).toBe("Alerts");
    expect(screen.getByLabelText(/^Name/)).toHaveValue("Edge CrowdSec");
    expect(
      screen.getByRole("switch", { name: /^Block addresses with CrowdSec/ }),
    ).toHaveAttribute("aria-checked", "true");
  });

  test("its Alerts step asks whether its bouncers can show a captcha, off on a new connection (#11516)", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("CrowdSec");
    await next();
    await next();
    await next();
    expect(activeStep()).toBe("Alerts");

    expect(
      screen.getByRole("switch", { name: /^Challenge with a captcha/ }),
    ).toHaveAttribute("aria-checked", "false");
    expect(
      screen.getByText(
        "Your bouncers can show a captcha: OneUptime challenges with a captcha decision. A firewall bouncer cannot, and lets the address through.",
      ),
    ).toBeVisible();
  });

  test("its certificates wait folded under More fields on the Credentials step, each a box of lines (#11517)", async (): Promise<void> => {
    await renderModal();
    await chooseProvider("CrowdSec");
    await next();
    await next();
    expect(activeStep()).toBe("Credentials");

    // The password is asked first, alone; the certificates are folded, named on the line.
    expect(screen.getByLabelText(/^Machine password/)).toBeVisible();
    expect(
      within(dialog())
        .getAllByTestId("folded-section-item")
        .map((item: HTMLElement): string => {
          return `${item.textContent}:${item.getAttribute("data-item-set")}`;
        }),
    ).toEqual([
      "CA certificate:false",
      "Client certificate:false",
      "Client key:false",
    ]);
    expect(
      screen.queryByRole("textbox", { name: /^CA certificate/ }),
    ).not.toBeInTheDocument();

    await act(async (): Promise<void> => {
      fireEvent.click(
        within(dialog()).getByRole("button", { name: /^More fields/ }),
      );
    });

    for (const [name, placeholder] of [
      [/^CA certificate/, "-----BEGIN CERTIFICATE-----"],
      [/^Client certificate/, "-----BEGIN CERTIFICATE-----"],
      [/^Client key/, "-----BEGIN PRIVATE KEY-----"],
    ] as Array<[RegExp, string]>) {
      const box: HTMLElement = screen.getByRole("textbox", { name });

      expect(box.tagName).toBe("TEXTAREA");
      expect(box).toHaveAttribute("placeholder", placeholder);
    }
  });

  test("editing keeps each stored certificate, and offers to remove it inside the fold (#11517)", async (): Promise<void> => {
    await renderModal({ connection: crowdsecConnection() });
    await next();
    expect(activeStep()).toBe("Credentials");

    // Only the password's Remove toggle is out; the certificates' wait with them.
    expect(removeToggles()).toHaveLength(1);

    await act(async (): Promise<void> => {
      fireEvent.click(
        within(dialog()).getByRole("button", { name: /^More fields/ }),
      );
    });

    expect(removeToggles()).toHaveLength(4);
  });

  test("a pasted certificate and key are sent as they were pasted, lines and all", (): void => {
    const crowdsec: string = SecurityEventConnectorProvider.CrowdSec;
    const certificate: string =
      "-----BEGIN CERTIFICATE-----\nMIIBsynthetic\nline2\n-----END CERTIFICATE-----";
    const key: string =
      "-----BEGIN PRIVATE KEY-----\nMIGHsynthetic\n-----END PRIVATE KEY-----";
    const submission: ReturnType<typeof readSecurityEventConnectionForm> =
      readSecurityEventConnectionForm({
        provider: crowdsec,
        name: "Edge CrowdSec",
        [configFieldName(crowdsec, "lapiUrl")]:
          "https://crowdsec.example.com:8080",
        [secretFieldName(crowdsec, "caCertificate")]: `\n${certificate}\n`,
        [secretFieldName(crowdsec, "clientCertificate")]: certificate,
        [secretFieldName(crowdsec, "clientKey")]: key,
      });

    expect(submission.secrets).toEqual({
      caCertificate: certificate,
      clientCertificate: certificate,
      clientKey: key,
    });
  });

  test("a PEM field is a box of lines, never a masked one-line input", (): void => {
    const pem: ConnectorField = {
      key: "clientKey",
      title: "Client key",
      description: "",
      type: "pem",
      required: false,
    };

    expect(fieldTypeFor(pem)).toBe(FormFieldSchemaType.LongText);
    expect(secretFieldTypeFor(pem)).toBe(FormFieldSchemaType.LongText);
  });
});
