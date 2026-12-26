import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import * as React from "react";
import { ReactElement } from "react";
import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import DataSource from "../../../Models/DatabaseModels/DataSource";
import DeviceManagementConnection from "../../../Models/DatabaseModels/DeviceManagementConnection";
import LlmObservabilityConnection from "../../../Models/DatabaseModels/LlmObservabilityConnection";
import SecurityEventConnection from "../../../Models/DatabaseModels/SecurityEventConnection";
import SecurityEventDestination from "../../../Models/DatabaseModels/SecurityEventDestination";
import VideoCallConnection from "../../../Models/DatabaseModels/VideoCallConnection";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import DataSourceType from "../../../Types/DataSource/DataSourceType";
import DeviceManagementProvider from "../../../Types/DeviceManagement/DeviceManagementProvider";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import LlmConnectionProvider from "../../../Types/LlmObservability/LlmConnectionProvider";
import ObjectID from "../../../Types/ObjectID";
import SecurityEventConnectorProvider from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import SecurityEventDestinationProvider from "../../../Types/SecurityEvent/Destinations/SecurityEventDestinationProvider";
import VideoCallProvider from "../../../Types/VideoCall/VideoCallProvider";
import Field from "../../../UI/Components/Forms/Types/Field";
import FormValues from "../../../UI/Components/Forms/Types/FormValues";
import {
  ENTER_CREDENTIAL_AGAIN,
  SAVED_CREDENTIAL_NOTICE_TEST_ID,
} from "../../../UI/Components/Forms/Utils/SavedCredentialField";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";
import { getCredentialsAskedAgain } from "../../Helpers/CredentialsAskedAgain";
import { PROJECT_ID } from "./SideMenuHarness";

/*
 * A saved credential is sent only to the address it was entered for (#18850).
 * Every dialog that edits a connection asks for it again as soon as the
 * address is another one, and keeps it while the address is as it was saved,
 * however it is spelled. How the field is drawn and held back, the forms share
 * (Common/Tests/UI/Components/Forms/SavedCredentialField.test.tsx).
 */

interface DrawnForm {
  formProps: {
    initialValues: JSONObject;
    fields: Array<Field<JSONObject>>;
  };
  onSubmit: (values: JSONObject) => Promise<void>;
}

let mockForm: DrawnForm | null = null;

jest.mock("../../../UI/Components/FormModal/BasicFormModal", () => {
  return {
    __esModule: true,
    default: (props: unknown): null => {
      mockForm = props as DrawnForm;
      return null;
    },
  };
});

let mockDetail: { formFields: Array<Field<DataSource>> } | null = null;

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: unknown): null => {
      mockDetail = props as { formFields: Array<Field<DataSource>> };
      return null;
    },
  };
});

jest.mock("../../../UI/Components/ModelDelete/ModelDelete", () => {
  return {
    __esModule: true,
    default: (): null => {
      return null;
    },
  };
});

// A device manager's new sign-in is tested before it is saved.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/DeviceManagement/DeviceManagementApi",
  () => {
    return {
      ...(jest.requireActual(
        "../../../../App/FeatureSet/Dashboard/src/Components/DeviceManagement/DeviceManagementApi",
      ) as Record<string, unknown>),
      runDeviceManagementTest: async (): Promise<unknown> => {
        return { status: "pass", message: "", tenant: "" };
      },
    };
  },
);

import CloudConnectionFormModal from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectionFormModal";
import LlmConnectionFormModal from "../../../../App/FeatureSet/Dashboard/src/Components/AI/Connect/LlmConnectionFormModal";
import SecurityEventConnectionFormModal from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventConnectionFormModal";
import SecurityEventDestinationFormModal from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventDestinationFormModal";
import VideoCallConnectionFormModal from "../../../../App/FeatureSet/Dashboard/src/Components/VideoCall/VideoCallConnectionFormModal";
import DataSourceViewPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Dashboards/Settings/DataSourceView";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import WorkspaceOneConnectionFormModal from "../../../../App/FeatureSet/Dashboard/src/Components/DeviceManagement/WorkspaceOneConnectionFormModal";

const TENANT: string = "contoso.onmicrosoft.com";
const CLIENT_ID: string = "11111111-2222-4333-8444-555555555555";
const SECRET: string = "a made-up secret";

interface Dialog {
  name: string;
  draw: () => ReactElement;
  // The address as it is saved, the same one in another spelling, another one.
  saved: string;
  same: string;
  another: string;
  // What the form calls the credential, and the key it is saved under.
  title: string;
  key: string;
}

function asSaved<
  TModel extends { _id?: string | undefined; name?: string | undefined },
>(model: TModel, values: Partial<TModel>): TModel {
  return Object.assign(model, {
    _id: "44444444-4444-4444-8444-444444444444",
    name: "Production",
    ...values,
  });
}

const dialogProps: { onClose: () => void; onSaved: () => void } = {
  onClose: (): void => {
    // Not exercised.
  },
  onSaved: (): void => {
    // Not exercised.
  },
};

const DIALOGS: Array<Dialog> = [
  {
    name: "a security event connection",
    draw: (): ReactElement => {
      return (
        <SecurityEventConnectionFormModal
          connection={asSaved(new SecurityEventConnection(), {
            provider: SecurityEventConnectorProvider.ElasticSecurity,
            config: { kibanaUrl: "https://kibana.example.com" },
          })}
          {...dialogProps}
        />
      );
    },
    saved: "https://kibana.example.com",
    same: "https://Kibana.example.com/",
    another: "https://kibana-2.example.com",
    title: "API key",
    key: "apiKey",
  },
  {
    name: "a security event destination",
    draw: (): ReactElement => {
      return (
        <SecurityEventDestinationFormModal
          destination={asSaved(new SecurityEventDestination(), {
            provider: SecurityEventDestinationProvider.Splunk,
            config: { hecUrl: "https://splunk.example.com:8088" },
          })}
          {...dialogProps}
        />
      );
    },
    saved: "https://splunk.example.com:8088",
    same: "https://SPLUNK.example.com:8088/",
    another: "https://splunk.example.com:8089",
    title: "HEC token",
    key: "hecToken",
  },
  {
    name: "a cloud connection",
    draw: (): ReactElement => {
      return (
        <CloudConnectionFormModal
          provider={CloudProvider.Azure}
          connection={asSaved(new CloudConnection(), {
            provider: CloudProvider.Azure,
            config: { tenantId: TENANT, clientId: CLIENT_ID },
          })}
          {...dialogProps}
        />
      );
    },
    saved: TENANT,
    same: "Contoso.onmicrosoft.com",
    another: "fabrikam.onmicrosoft.com",
    title: "Client secret",
    key: "clientSecret",
  },
  {
    name: "an AI tool's connection",
    draw: (): ReactElement => {
      return (
        <LlmConnectionFormModal
          provider={LlmConnectionProvider.Microsoft365Copilot}
          connection={asSaved(new LlmObservabilityConnection(), {
            provider: LlmConnectionProvider.Microsoft365Copilot,
            config: { tenantId: TENANT, clientId: CLIENT_ID },
          })}
          {...dialogProps}
        />
      );
    },
    saved: TENANT,
    same: "Contoso.onmicrosoft.com",
    another: "fabrikam.onmicrosoft.com",
    title: "Client secret",
    key: "clientSecret",
  },
  {
    name: "a video call connection",
    draw: (): ReactElement => {
      return (
        <VideoCallConnectionFormModal
          provider={VideoCallProvider.Zoom}
          connection={asSaved(new VideoCallConnection(), {
            provider: VideoCallProvider.Zoom,
            config: {
              accountId: "acmeAccount1",
              clientId: "acmeClient1",
              hostEmail: "calls@example.com",
            },
          })}
          {...dialogProps}
        />
      );
    },
    saved: "acmeAccount1",
    same: " acmeAccount1 ",
    another: "acmeAccount2",
    title: "Client secret",
    key: "clientSecret",
  },
  {
    name: "a device manager's connection",
    draw: (): ReactElement => {
      return (
        <WorkspaceOneConnectionFormModal
          connection={asSaved(new DeviceManagementConnection(), {
            provider: DeviceManagementProvider.WorkspaceOne,
            config: {
              tenant: "https://as1234.awmdm.com",
              authMethod: "oauth",
              clientId: "acmeClient1",
              region: "emea",
            },
          })}
          {...dialogProps}
        />
      );
    },
    saved: "emea",
    // One of a list, so it has one spelling.
    same: "emea",
    another: "apac",
    title: "Client Secret",
    key: "clientSecret",
  },
];

let updated: Array<JSONObject> = [];

beforeEach(() => {
  mockForm = null;
  updated = [];
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
  getJestSpyOn(ModelAPI, "updateById").mockImplementation(
    async (request: unknown): Promise<HTTPResponse<JSONObject>> => {
      updated.push((request as { data: JSONObject }).data);
      return new HTTPResponse<JSONObject>(200, {}, {});
    },
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function opened(dialog: Dialog): Promise<DrawnForm> {
  await act(async () => {
    render(dialog.draw());
  });

  return mockForm!;
}

// The form's values with the address the dialog holds changed to this one.
function withAddress(
  form: DrawnForm,
  dialog: Dialog,
  address: string,
): JSONObject {
  const values: JSONObject = form.formProps.initialValues;
  const name: string | undefined = Object.keys(values).find(
    (key: string): boolean => {
      return values[key] === dialog.saved;
    },
  );

  expect(name).toBeDefined();

  return { ...values, [name!]: address };
}

// The one field the form draws for the credential, with these values in it.
function credentialField(
  form: DrawnForm,
  dialog: Dialog,
  values: JSONObject,
): Field<JSONObject> {
  const drawn: Array<Field<JSONObject>> = form.formProps.fields.filter(
    (field: Field<JSONObject>): boolean => {
      return (
        field.title === dialog.title &&
        (!field.showIf || field.showIf(values as FormValues<JSONObject>))
      );
    },
  );

  expect(drawn).toHaveLength(1);

  return drawn[0]!;
}

function isRequired(field: Field<JSONObject>, values: JSONObject): boolean {
  return typeof field.required === "function"
    ? field.required(values as FormValues<JSONObject>)
    : Boolean(field.required);
}

describe.each(DIALOGS)("the form of $name", (dialog: Dialog) => {
  test("keeps the credential while the address is as it was saved", async () => {
    const form: DrawnForm = await opened(dialog);

    for (const address of [dialog.saved, dialog.same]) {
      const values: JSONObject = withAddress(form, dialog, address);
      const field: Field<JSONObject> = credentialField(form, dialog, values);

      expect(field.placeholder).toBe("Unchanged");
      expect(isRequired(field, values)).toBe(false);
      expect(
        field.customValidation?.(values as FormValues<JSONObject>) || null,
      ).toBeNull();
    }

    await act(async () => {
      await form.onSubmit(withAddress(form, dialog, dialog.same));
    });

    expect(updated).toHaveLength(1);
    expect(updated[0]!["secrets"]).toBeUndefined();
  });

  test("asks for it again at another address, and sends the one entered there", async () => {
    const form: DrawnForm = await opened(dialog);
    const values: JSONObject = withAddress(form, dialog, dialog.another);
    const field: Field<JSONObject> = credentialField(form, dialog, values);

    expect(field.placeholder).not.toBe("Unchanged");
    expect(isRequired(field, values)).toBe(true);
    expect(field.customValidation?.(values as FormValues<JSONObject>)).toBe(
      ENTER_CREDENTIAL_AGAIN,
    );

    render(<>{field.getFooterElement?.(values as FormValues<JSONObject>)}</>);

    expect(
      screen.getByTestId(SAVED_CREDENTIAL_NOTICE_TEST_ID),
    ).toHaveTextContent(ENTER_CREDENTIAL_AGAIN);

    const entered: JSONObject = {
      ...values,
      [Object.keys(field.field || {})[0]!]: SECRET,
    };

    expect(
      field.customValidation?.(entered as FormValues<JSONObject>) || null,
    ).toBeNull();

    await act(async () => {
      await form.onSubmit(entered);
    });

    const secrets: JSONValue = updated[0]!["secrets"] as JSONValue;

    expect(typeof secrets === "string" ? JSON.parse(secrets) : secrets).toEqual(
      { [dialog.key]: SECRET },
    );
  });
});

// Update Credentials replaces them at the saved address.
describe("the form of a data source's page", () => {
  const web: JSONObject = {
    dataSourceType: DataSourceType.Prometheus,
    url: "https://prometheus.example.com",
  };
  const database: JSONObject = {
    dataSourceType: DataSourceType.PostgreSQL,
    databaseHost: "db.example.com",
    databasePort: 5432,
  };

  test.each([
    { saved: web, changed: { name: "Metrics" }, asked: [] },
    {
      saved: web,
      changed: { url: "https://Prometheus.example.com/" },
      asked: [],
    },
    {
      saved: web,
      changed: { url: "https://prometheus-2.example.com" },
      asked: ["Password", "API Token", "Custom HTTP Headers"],
    },
    { saved: database, changed: { databaseHost: "DB.example.com" }, asked: [] },
    {
      saved: database,
      changed: { databaseHost: "db-2.example.com" },
      asked: ["Password"],
    },
    { saved: database, changed: { databasePort: 5433 }, asked: ["Password"] },
  ])(
    "asks for $asked with $changed",
    async ({
      saved,
      changed,
      asked,
    }: {
      saved: JSONObject;
      changed: JSONObject;
      asked: Array<string>;
    }) => {
      await act(async () => {
        render(
          <DataSourceViewPage {...({} as unknown as PageComponentProps)} />,
        );
      });

      expect(
        Object.keys(
          getCredentialsAskedAgain<DataSource>({
            fields: mockDetail!.formFields,
            saved,
            changed,
          }),
        ),
      ).toEqual(asked);
    },
  );
});
