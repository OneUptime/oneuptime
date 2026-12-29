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
import { Mock } from "jest-mock";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import {
  AWS_ROLE_ARN_INVALID,
  AWS_ROLE_SETUP_FOR_AN_ACCESS_KEY,
  AWS_ROLE_SETUP_FOR_THE_SERVER,
  AWS_SERVER_IDENTITY_MISSING,
  AWS_SERVER_IDENTITY_NOT_ALLOWED,
  getAwsSecurityHubFieldError,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/AwsSecurityHubSignIn";
import SecurityEventConnectionFormModal, {
  configFieldName,
  connectionTestDisabledReason,
  getConnectionStepFields,
  hasCredentialsStep,
  isSecretStored,
  readSecurityEventConnectionForm,
  secretFieldName,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventConnectionFormModal";
import SecurityEventConnection from "../../../Models/DatabaseModels/SecurityEventConnection";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { AWS_SECURITY_HUB_ROLE_SETUP_ROUTE } from "../../../Types/SecurityEvent/Connectors/AwsSecurityHubRoleSetup";
import { SecurityConnectorTestReport } from "../../../Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import {
  SecurityEventConnectorDefinition,
  SecurityEventConnectorField,
  getSecurityEventConnectorDefinition,
} from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * HOW AN AWS SECURITY HUB CONNECTION SIGNS IN, ON ITS FORM (#14913): with an
 * access key, or as the server OneUptime runs on where whoever runs it
 * allows that, and from either on to an IAM role. The form asks only what
 * the way picked needs, says what to make the role with, and sends nothing
 * that was typed for the other way. The real form and its folds are
 * exercised; only transport and the project id are replaced.
 */

type CallbackMock = Mock<() => void>;

const AWS: SecurityEventConnectorProvider =
  SecurityEventConnectorProvider.AwsSecurityHub;
const DEFINITION: SecurityEventConnectorDefinition =
  getSecurityEventConnectorDefinition(AWS)!;
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CONNECTION_ID: string = "22222222-2222-4222-8222-222222222222";
const KEY_ID: string = "AKIASYNTHETIC0000002";
const SECRET: string = "aws-secret-access-key-synthetic";
const ROLE_ARN: string = "arn:aws:iam::123456789012:role/OneUptimeSecurityHub";
const EXTERNAL_ID: string = "oneuptime-0123456789abcdef0123456789abcdef";
const SERVER_ACCOUNT: string = "arn:aws:iam::210987654321:root";

const SERVER_NAME: RegExp = /^This server's AWS identity/;
const ACCESS_KEY_NAME: RegExp = /^Access key(?! ID)/;

// What the server says of itself (GET aws-role-setup).
const NOT_ALLOWED: JSONObject = {
  isServerIdentityAllowed: false,
  externalId: EXTERNAL_ID,
};
const ALLOWED: JSONObject = {
  isServerIdentityAllowed: true,
  externalId: EXTERNAL_ID,
  trustedPrincipalArn: SERVER_ACCOUNT,
};
const ALLOWED_WITHOUT_AN_IDENTITY: JSONObject = {
  isServerIdentityAllowed: true,
  externalId: EXTERNAL_ID,
};

function report(): SecurityConnectorTestReport {
  return {
    provider: AWS,
    status: "pass",
    startedAt: "2026-12-29T12:00:00.000Z",
    completedAt: "2026-12-29T12:00:01.000Z",
    durationMs: 1000,
    summary: "AWS Security Hub is reachable.",
    checks: [],
  };
}

function mockTransport(setup: JSONObject | HTTPErrorResponse): void {
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest
    .spyOn(ModelAPI, "getCommonHeaders")
    .mockReturnValue({ tenantid: PROJECT_ID.toString() });
  jest
    .spyOn(ModelAPI, "create")
    .mockResolvedValue(new HTTPResponse(200, {}, {}));
  jest
    .spyOn(ModelAPI, "updateById")
    .mockResolvedValue(new HTTPResponse(200, {}, {}));
  jest
    .spyOn(API, "get")
    .mockResolvedValue(
      setup instanceof HTTPErrorResponse
        ? setup
        : new HTTPResponse(200, setup, {}),
    );
  jest
    .spyOn(API, "post")
    .mockResolvedValue(
      new HTTPResponse(200, report() as unknown as JSONObject, {}),
    );
}

function savedConnection(config: JSONObject): SecurityEventConnection {
  const connection: SecurityEventConnection = new SecurityEventConnection();
  connection._id = CONNECTION_ID;
  connection.projectId = PROJECT_ID;
  connection.name = "Org Security Hub";
  connection.provider = AWS;
  connection.config = config;
  connection.isEnabled = true;
  connection.pollIntervalInMinutes = 5;
  connection.alertingOnly = true;
  return connection;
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

function steps(): Array<string> {
  return within(progress())
    .getAllByRole("listitem")
    .map((item: HTMLElement): string => {
      return item.textContent || "";
    });
}

async function press(name: string | RegExp): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(within(dialog()).getByRole("button", { name }));
  });
}

// The steps are the form's way back.
async function goToStep(title: string): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(within(progress()).getByText(title));
  });
  expect(activeStep()).toBe(title);
}

async function fill(label: RegExp, value: string): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.change(within(dialog()).getByLabelText(label), {
      target: { value },
    });
  });
}

async function pick(name: RegExp): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(within(dialog()).getByRole("radio", { name }));
  });
}

function signInChoice(): HTMLElement | null {
  return within(dialog()).queryByRole("radiogroup", {
    name: /^How OneUptime signs in/,
  });
}

function queryField(label: RegExp): HTMLElement | null {
  return within(dialog()).queryByLabelText(label);
}

function moreFields(): HTMLElement | null {
  return within(dialog()).queryByRole("button", { name: /^More fields/ });
}

async function renderModal(
  props: {
    connection?: SecurityEventConnection;
    credentialsOnly?: boolean;
  } = {},
): Promise<{ onSaved: CallbackMock }> {
  const onSaved: CallbackMock = jest.fn<() => void>();
  await act(async (): Promise<void> => {
    render(
      <MemoryRouter>
        <SecurityEventConnectionFormModal
          connection={props.connection}
          credentialsOnly={props.credentialsOnly}
          onClose={jest.fn<() => void>()}
          onSaved={onSaved}
        />
      </MemoryRouter>,
    );
  });
  await waitFor((): void => {
    expect(dialog()).toBeVisible();
  });
  return { onSaved };
}

// A new connection's form on its Connection step, AWS Security Hub picked.
async function renderNewAwsConnection(): Promise<{ onSaved: CallbackMock }> {
  const rendered: { onSaved: CallbackMock } = await renderModal();
  await pick(/AWS Security Hub/);
  await waitFor((): void => {
    expect(API.get).toHaveBeenCalledTimes(1);
  });
  await press("Next");
  expect(activeStep()).toBe("Connection");
  return rendered;
}

function lastTestBody(): JSONObject {
  const calls: Array<Array<unknown>> = jest.mocked(API.post).mock.calls;
  return (calls[calls.length - 1]?.[0] as { data: JSONObject }).data;
}

function created(): SecurityEventConnection {
  expect(ModelAPI.create).toHaveBeenCalledTimes(1);
  return (
    jest.mocked(ModelAPI.create).mock.calls[0]?.[0] as unknown as {
      model: SecurityEventConnection;
    }
  ).model;
}

function updated(): JSONObject {
  expect(ModelAPI.updateById).toHaveBeenCalledTimes(1);
  return (
    jest.mocked(ModelAPI.updateById).mock.calls[0]?.[0] as {
      data: JSONObject;
    }
  ).data;
}

async function nameAndCreate(): Promise<void> {
  expect(activeStep()).toBe("Polling");
  await fill(/^Name/, "Org Security Hub");
  await press("Create connection");
  await waitFor((): void => {
    expect(ModelAPI.create).toHaveBeenCalledTimes(1);
  });
}

afterEach((): void => {
  cleanup();
  jest.restoreAllMocks();
});

describe("where whoever runs the server keeps its AWS identity to itself", () => {
  beforeEach((): void => {
    mockTransport(NOT_ALLOWED);
  });

  test("the form asks for an access key, and never how to sign in", async (): Promise<void> => {
    await renderNewAwsConnection();

    expect(signInChoice()).toBeNull();
    expect(queryField(/^Region/)).toBeVisible();
    expect(queryField(/^Access key ID/)).toBeVisible();
    // Few give a role beside a key: it is folded.
    expect(moreFields()).toHaveAttribute("aria-expanded", "false");
    expect(queryField(/^IAM role ARN/)).not.toBeVisible();
    expect(steps()).toEqual([
      "Provider",
      "Connection",
      "Credentials",
      "Polling",
    ]);

    const asked: { url: URL; headers: JSONObject } = jest.mocked(API.get).mock
      .calls[0]?.[0] as unknown as { url: URL; headers: JSONObject };
    expect(asked.url.toString()).toMatch(
      new RegExp(`${AWS_SECURITY_HUB_ROLE_SETUP_ROUTE}$`),
    );
    // A custom route is sent the project by its caller.
    expect(asked.headers).toEqual({ tenantid: PROJECT_ID.toString() });
  });

  test("a new connection with a key says nothing of a choice it was not given", async (): Promise<void> => {
    const { onSaved }: { onSaved: CallbackMock } =
      await renderNewAwsConnection();
    await fill(/^Region/, "us-east-1");
    await fill(/^Access key ID/, KEY_ID);
    await press("Next");
    expect(activeStep()).toBe("Credentials");
    await fill(/^Secret access key/, SECRET);

    await press("Test these settings");
    expect(lastTestBody()).toEqual({
      provider: AWS,
      config: { region: "us-east-1", accessKeyId: KEY_ID },
      secrets: { secretAccessKey: SECRET },
      alertingOnly: true,
    });

    await press("Next");
    await nameAndCreate();
    expect(created().config).toEqual({
      region: "us-east-1",
      accessKeyId: KEY_ID,
    });
    expect(onSaved).toHaveBeenCalledTimes(1);
  });

  test("an access key goes on to a role, whose trust policy the form gives", async (): Promise<void> => {
    await renderNewAwsConnection();
    await fill(/^Region/, "us-gov-west-1");
    await fill(/^Access key ID/, KEY_ID);
    await press(/^More fields/);
    await press("Set Up the Role in AWS");

    expect(dialog()).toHaveTextContent(AWS_ROLE_SETUP_FOR_AN_ACCESS_KEY);
    expect(
      screen.getByTestId("aws-security-hub-role-external-id"),
    ).toHaveTextContent(EXTERNAL_ID);
    /*
     * The key's account is not known here: the policy names the example's,
     * in the partition the Region is of.
     */
    const policy: HTMLElement = screen.getByTestId(
      "aws-security-hub-role-trust-policy",
    );
    expect(policy).toHaveTextContent("arn:aws-us-gov:iam::123456789012:root");
    expect(policy).toHaveTextContent("sts:ExternalId");
    expect(policy).toHaveTextContent(EXTERNAL_ID);
    expect(
      screen.getByTestId("aws-security-hub-role-guide-link"),
    ).toHaveAttribute(
      "href",
      expect.stringMatching(/\/integrations\/aws-security-hub$/),
    );

    // A user's ARN is easily copied in place of the role's.
    await fill(/^IAM role ARN/, "arn:aws:iam::123456789012:user/OneUptime");
    await press("Next");
    expect(activeStep()).toBe("Connection");
    expect(within(dialog()).getByText(AWS_ROLE_ARN_INVALID)).toBeVisible();

    await fill(/^IAM role ARN/, ` ${ROLE_ARN} `);
    await press("Next");
    expect(activeStep()).toBe("Credentials");
    await fill(/^Secret access key/, SECRET);
    await press("Next");
    await nameAndCreate();
    expect(created().config).toEqual({
      region: "us-gov-west-1",
      accessKeyId: KEY_ID,
      roleArn: ROLE_ARN,
    });
  });

  test("other products ask the server nothing", async (): Promise<void> => {
    await renderModal();
    await pick(/Okta System Log/);
    await press("Next");
    expect(activeStep()).toBe("Connection");
    expect(API.get).not.toHaveBeenCalled();

    // Changed to AWS, it is asked, once.
    await goToStep("Provider");
    await pick(/AWS Security Hub/);
    await pick(/Okta System Log/);
    await pick(/AWS Security Hub/);
    expect(API.get).toHaveBeenCalledTimes(1);
  });
});

describe("where whoever runs the server allows its AWS identity", () => {
  beforeEach((): void => {
    mockTransport(ALLOWED);
  });

  test("the two ways are cards, and an access key is picked to start with", async (): Promise<void> => {
    await renderNewAwsConnection();
    const choice: HTMLElement = signInChoice()!;

    expect(
      within(choice).getByRole("radio", { name: ACCESS_KEY_NAME }),
    ).toBeChecked();
    expect(
      within(choice).getByRole("radio", { name: SERVER_NAME }),
    ).not.toBeChecked();
    // Each says what it means, before one is picked.
    expect(choice).toHaveTextContent(
      "An IAM user's access key ID and secret access key, stored encrypted.",
    );
    expect(choice).toHaveTextContent(
      "No key is stored, and its credentials renew on their own.",
    );
    // One is always picked, so it is not marked as one to leave out.
    expect(dialog()).not.toHaveTextContent("How OneUptime signs in (Optional)");
    expect(queryField(/^Access key ID/)).toBeVisible();
  });

  test("as the server, no key and no credentials are asked for, and it is tested before the last step", async (): Promise<void> => {
    await renderNewAwsConnection();
    await pick(SERVER_NAME);

    expect(queryField(/^Access key ID/)).toBeNull();
    // What most have in mind who sign in without a key is asked in the open.
    expect(moreFields()).toBeNull();
    expect(queryField(/^IAM role ARN/)).toBeVisible();
    expect(steps()).toEqual(["Provider", "Connection", "Polling"]);

    // The test is where the settings are, and says what it waits for.
    expect(
      screen.getByRole("button", { name: "Test these settings" }),
    ).toBeDisabled();
    expect(dialog()).toHaveTextContent(
      "Enter the Region to test these settings before saving.",
    );
    await fill(/^Region/, "eu-central-1");
    await press("Test these settings");
    expect(lastTestBody()).toEqual({
      provider: AWS,
      config: { region: "eu-central-1", authMethod: "server-identity" },
      secrets: {},
      alertingOnly: true,
    });

    await press("Next");
    await nameAndCreate();
    expect(created().config).toEqual({
      region: "eu-central-1",
      authMethod: "server-identity",
    });
    expect(JSON.parse(String(created().secrets))).toEqual({});
  });

  test("the role the server signs in to trusts the server's own account", async (): Promise<void> => {
    await renderNewAwsConnection();
    await pick(SERVER_NAME);
    await fill(/^Region/, "eu-central-1");
    await press("Set Up the Role in AWS");

    expect(dialog()).toHaveTextContent(AWS_ROLE_SETUP_FOR_THE_SERVER);
    const policy: HTMLElement = screen.getByTestId(
      "aws-security-hub-role-trust-policy",
    );
    expect(policy).toHaveTextContent(SERVER_ACCOUNT);
    expect(policy).toHaveTextContent(EXTERNAL_ID);
    expect(policy).not.toHaveTextContent("123456789012");

    await fill(/^IAM role ARN/, ROLE_ARN);
    await press("Next");
    await nameAndCreate();
    expect(created().config).toEqual({
      region: "eu-central-1",
      authMethod: "server-identity",
      roleArn: ROLE_ARN,
    });
  });

  test("what was typed for one way is not sent with the other, and is there again when it is picked again", async (): Promise<void> => {
    await renderNewAwsConnection();
    await fill(/^Region/, "eu-central-1");
    await fill(/^Access key ID/, KEY_ID);
    await press("Next");
    await fill(/^Secret access key/, SECRET);
    await goToStep("Connection");

    await pick(SERVER_NAME);
    await press("Test these settings");
    expect(lastTestBody()).toEqual({
      provider: AWS,
      config: { region: "eu-central-1", authMethod: "server-identity" },
      secrets: {},
      alertingOnly: true,
    });

    await pick(ACCESS_KEY_NAME);
    expect(queryField(/^Access key ID/)).toHaveValue(KEY_ID);
    await press("Next");
    expect(activeStep()).toBe("Credentials");
    await press("Test these settings");
    expect(lastTestBody()).toEqual({
      provider: AWS,
      config: { region: "eu-central-1", accessKeyId: KEY_ID },
      secrets: { secretAccessKey: SECRET },
      alertingOnly: true,
    });
  });

  test("a connection from before the choice is saved as it was", async (): Promise<void> => {
    const config: JSONObject = { region: "us-east-1", accessKeyId: KEY_ID };
    await renderModal({ connection: savedConnection(config) });

    expect(
      within(signInChoice()!).getByRole("radio", { name: ACCESS_KEY_NAME }),
    ).toBeChecked();
    await press("Next");
    await press("Test these settings");
    expect(lastTestBody()["config"]).toEqual(config);
    await press("Next");
    await press("Save changes");
    await waitFor((): void => {
      expect(updated()["config"]).toEqual(config);
    });
    expect(updated()).not.toHaveProperty("secrets");
  });

  test("one that says it signs in with a key goes on saying it", async (): Promise<void> => {
    const config: JSONObject = {
      region: "us-east-1",
      authMethod: "access-key",
      accessKeyId: KEY_ID,
    };
    await renderModal({ connection: savedConnection(config) });
    await press("Next");
    await press("Next");
    await press("Save changes");
    await waitFor((): void => {
      expect(updated()["config"]).toEqual(config);
    });
  });

  test("a connection moves from its key to the server's identity, and back to a key it is asked for", async (): Promise<void> => {
    await renderModal({
      connection: savedConnection({
        region: "us-east-1",
        accessKeyId: KEY_ID,
        roleArn: ROLE_ARN,
      }),
    });
    // The role is set, so its fold says so.
    expect(moreFields()).toHaveTextContent("IAM role ARN");
    await pick(SERVER_NAME);
    expect(steps()).toEqual(["Connection", "Polling"]);
    expect(queryField(/^IAM role ARN/)).toHaveValue(ROLE_ARN);
    await press("Next");
    await press("Save changes");
    await waitFor((): void => {
      expect(updated()["config"]).toEqual({
        region: "us-east-1",
        authMethod: "server-identity",
        roleArn: ROLE_ARN,
      });
    });
    expect(updated()).not.toHaveProperty("secrets");
    cleanup();

    jest.mocked(ModelAPI.updateById).mockClear();
    await renderModal({
      connection: savedConnection({
        region: "us-east-1",
        authMethod: "server-identity",
      }),
    });
    expect(
      within(signInChoice()!).getByRole("radio", { name: SERVER_NAME }),
    ).toBeChecked();
    expect(steps()).toEqual(["Connection", "Polling"]);

    await pick(ACCESS_KEY_NAME);
    await press("Next");
    // Its key's id is asked for, as it has none.
    expect(activeStep()).toBe("Connection");
    await fill(/^Access key ID/, KEY_ID);
    await press("Next");
    expect(activeStep()).toBe("Credentials");
    // Nothing is stored that a blank could keep, or a toggle remove.
    expect(dialog()).not.toHaveTextContent("Leave blank to keep");
    expect(
      within(dialog()).queryByRole("switch", { name: /^Remove the stored/ }),
    ).toBeNull();
    expect(
      screen.getByRole("button", { name: "Test these settings" }),
    ).toBeDisabled();
    await press("Next");
    expect(activeStep()).toBe("Credentials");
    await fill(/^Secret access key/, SECRET);
    await press("Next");
    await press("Save changes");
    await waitFor((): void => {
      expect(updated()["config"]).toEqual({
        region: "us-east-1",
        authMethod: "access-key",
        accessKeyId: KEY_ID,
      });
    });
    expect(JSON.parse(String(updated()["secrets"]))).toEqual({
      secretAccessKey: SECRET,
    });
  });
});

describe("where the server's identity would not work", () => {
  test("a server without one says who can give it one, and shows no role it could not sign in to", async (): Promise<void> => {
    mockTransport(ALLOWED_WITHOUT_AN_IDENTITY);
    await renderNewAwsConnection();
    // Of no concern to who signs in with a key.
    expect(screen.queryByTestId("aws-server-identity-unavailable")).toBeNull();
    await pick(SERVER_NAME);
    expect(
      screen.getByTestId("aws-server-identity-unavailable"),
    ).toHaveTextContent(AWS_SERVER_IDENTITY_MISSING);
    expect(screen.queryByTestId("aws-security-hub-role-setup")).toBeNull();
  });

  test("a connection saved while it was allowed says that it is not any more, and can be moved to a key", async (): Promise<void> => {
    mockTransport(NOT_ALLOWED);
    await renderModal({
      connection: savedConnection({
        region: "us-east-1",
        authMethod: "server-identity",
      }),
    });
    expect(
      screen.getByTestId("aws-server-identity-unavailable"),
    ).toHaveTextContent(AWS_SERVER_IDENTITY_NOT_ALLOWED);
    await pick(ACCESS_KEY_NAME);
    expect(screen.queryByTestId("aws-server-identity-unavailable")).toBeNull();
    expect(queryField(/^Access key ID/)).toBeVisible();
  });

  test("a server that does not answer leaves the form usable with a key", async (): Promise<void> => {
    mockTransport(
      new HTTPErrorResponse(500, { message: "The server is restarting." }, {}),
    );
    await renderNewAwsConnection();
    expect(signInChoice()).toBeNull();
    await fill(/^Region/, "us-east-1");
    await fill(/^Access key ID/, KEY_ID);
    await press(/^More fields/);
    expect(
      screen.getByTestId("aws-security-hub-role-setup-error"),
    ).toHaveTextContent("The server is restarting.");
    await press("Next");
    expect(activeStep()).toBe("Credentials");
  });

  test("an answer that is none is not drawn as a trust policy", async (): Promise<void> => {
    mockTransport({ isServerIdentityAllowed: true });
    await renderNewAwsConnection();
    expect(signInChoice()).toBeNull();
    await press(/^More fields/);
    expect(
      screen.getByTestId("aws-security-hub-role-setup-error"),
    ).toHaveTextContent(
      "OneUptime could not read the role's setup from the server.",
    );
  });

  test("Update credentials asks the server nothing: it changes a key alone", async (): Promise<void> => {
    mockTransport(ALLOWED);
    await renderModal({
      connection: savedConnection({
        region: "us-east-1",
        accessKeyId: KEY_ID,
      }),
      credentialsOnly: true,
    });
    expect(queryField(/^Secret access key/)).toBeVisible();
    expect(API.get).not.toHaveBeenCalled();
  });
});

describe("what the form holds of an AWS connection", () => {
  const name: (key: string) => string = (key: string): string => {
    return configFieldName(AWS, key);
  };

  test("the role is asked at one of two places, never at both", (): void => {
    const roles: Array<SecurityEventConnectorField> = getConnectionStepFields(
      DEFINITION,
    ).filter((field: SecurityEventConnectorField): boolean => {
      return field.key === "roleArn";
    });
    expect(
      roles.map((field: SecurityEventConnectorField) => {
        return [Boolean(field.isAdvanced), field.showWhen];
      }),
    ).toEqual([
      [false, { key: "authMethod", values: ["server-identity"] }],
      [true, { key: "authMethod", values: ["access-key"] }],
    ]);
  });

  test("the Credentials step is there for whoever has credentials to give", (): void => {
    expect(hasCredentialsStep(undefined, {})).toBe(true);
    expect(hasCredentialsStep(DEFINITION, {})).toBe(true);
    expect(
      hasCredentialsStep(DEFINITION, { [name("authMethod")]: "access-key" }),
    ).toBe(true);
    expect(
      hasCredentialsStep(DEFINITION, {
        [name("authMethod")]: "server-identity",
      }),
    ).toBe(false);
  });

  test("a blank key is kept only by a connection that has one", (): void => {
    const field: SecurityEventConnectorField = DEFINITION.secretFields[0]!;
    const isStored: (config: JSONObject | undefined) => boolean = (
      config: JSONObject | undefined,
    ): boolean => {
      return isSecretStored({
        definition: DEFINITION,
        field,
        connection: config && savedConnection(config),
      });
    };
    expect(isStored(undefined)).toBe(false);
    expect(isStored({ region: "us-east-1", accessKeyId: KEY_ID })).toBe(true);
    expect(
      isStored({ region: "us-east-1", authMethod: "server-identity" }),
    ).toBe(false);
  });

  test("a test waits for what the way picked needs", (): void => {
    const values: JSONObject = {
      provider: AWS,
      [name("authMethod")]: "server-identity",
    };
    expect(connectionTestDisabledReason({ values })).toBe(
      "Enter the Region to test these settings before saving. A saved connection can be tested from its row's Test connection action.",
    );
    expect(
      connectionTestDisabledReason({
        values: { ...values, [name("region")]: "us-east-1" },
      }),
    ).toBeUndefined();
    // With a key it is asked beside the key, whose step comes after the rest.
    expect(
      connectionTestDisabledReason({
        values: { ...values, [name("authMethod")]: "access-key" },
      }),
    ).toBe(
      "Enter the Secret access key to test these settings before saving. A saved connection can be tested from its row's Test connection action.",
    );
  });

  test("nothing of the way that was not picked is sent", (): void => {
    const values: JSONObject = {
      provider: AWS,
      [name("region")]: "us-east-1",
      [name("accessKeyId")]: KEY_ID,
      [secretFieldName(AWS, "secretAccessKey")]: SECRET,
      [secretFieldName(AWS, "sessionToken")]: "typed-token",
    };
    const asTheServer: ReturnType<typeof readSecurityEventConnectionForm> =
      readSecurityEventConnectionForm({
        ...values,
        [name("authMethod")]: "server-identity",
      });
    expect(asTheServer.config).toEqual({
      region: "us-east-1",
      authMethod: "server-identity",
    });
    expect(asTheServer.secrets).toEqual({});
  });

  test("only a role's ARN is taken for one", (): void => {
    for (const [arn, error] of [
      ["", null],
      [ROLE_ARN, null],
      ["arn:aws-cn:iam::123456789012:role/path/Reader", null],
      ["arn:aws:iam::123456789012:user/OneUptime", AWS_ROLE_ARN_INVALID],
      ["OneUptimeSecurityHub", AWS_ROLE_ARN_INVALID],
    ] as Array<[string, string | null]>) {
      expect(
        getAwsSecurityHubFieldError({
          fieldKey: "roleArn",
          config: { roleArn: arn },
        }),
      ).toBe(error);
    }
    // Under no other field.
    expect(
      getAwsSecurityHubFieldError({
        fieldKey: "region",
        config: { roleArn: "OneUptimeSecurityHub" },
      }),
    ).toBeNull();
  });
});
