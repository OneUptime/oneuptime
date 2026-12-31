import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { FunctionComponent } from "react";
import { MemoryRouter } from "react-router-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import NetworkDeviceDiscoveryScan from "../../../Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ModelForm, {
  FormType,
  ModelField,
} from "../../../UI/Components/Forms/ModelForm";
import {
  ENTER_CREDENTIAL_AGAIN,
  ENTER_CREDENTIAL_AGAIN_IF_SAVED,
} from "../../../UI/Components/Forms/Utils/SavedCredentialField";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";

/*
 * THE NETWORK FORMS, FOR SOMEONE WHO MAY CHANGE THE SNMP CREDENTIALS AND NOT
 * READ THEM.
 *
 * Blank keeps what is stored, another hostname or scan target asks for it
 * again before Save, and "Ping only" removes it, at any address. The pages'
 * own fields, in the form that draws and sends them.
 */

refuseRequestsTo(["/network-device-discovery-import/active"]);

let mockFields: Array<ModelField<BaseModel>> = [];

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: {
      name: string;
      formFields: Array<ModelField<BaseModel>>;
    }): null => {
      if (props.name === "Device Settings") {
        mockFields = props.formFields;
      }
      return null;
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: { formFields: Array<ModelField<BaseModel>> }): null => {
      mockFields = props.formFields;
      return null;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/ArchiveResourceCard",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

import DiscoveryPage from "../../../../App/FeatureSet/Dashboard/src/Pages/NetworkDevice/Discovery";
import NetworkDeviceSettingsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/NetworkDevice/View/Settings";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import ProbeUtil from "../../../../App/FeatureSet/Dashboard/src/Utils/Probe";

const ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");
const PING_ONLY: string =
  "Ping only — clear this device's own SNMP credentials";

let sent: Array<JSONObject> = [];

// The page's own fields for `columns`, in an edit form over `stored`.
async function renderEdit(data: {
  page: FunctionComponent<PageComponentProps>;
  modelType: DatabaseBaseModelType;
  stored: JSONObject;
  columns: Array<string>;
}): Promise<void> {
  const Page: FunctionComponent<PageComponentProps> = data.page;

  render(
    <MemoryRouter>
      <Page
        pageRoute={new Route("/dashboard/network-devices")}
        currentProject={null}
        hasPaymentMethod={true}
      />
    </MemoryRouter>,
  );
  await waitFor(() => {
    expect(mockFields.length).toBeGreaterThan(0);
  });
  cleanup();

  const fields: Array<ModelField<BaseModel>> = mockFields.filter(
    (field: ModelField<BaseModel>): boolean => {
      return data.columns.includes(
        field.overrideFieldKey || Object.keys(field.field || {})[0] || "",
      );
    },
  );
  const modelAPI: typeof ModelAPI = {
    getItem: async (): Promise<BaseModel> => {
      return BaseModel.fromJSON(
        { _id: ID.toString(), ...data.stored },
        data.modelType,
      ) as BaseModel;
    },
    createOrUpdate: async (request: {
      model: BaseModel;
    }): Promise<{ data: JSONObject }> => {
      sent.push(BaseModel.toJSON(request.model, data.modelType));
      return { data: {} };
    },
  } as unknown as typeof ModelAPI;

  await act(async (): Promise<void> => {
    render(
      <MemoryRouter>
        <ModelForm<BaseModel>
          modelType={data.modelType}
          modelAPI={modelAPI}
          id="edit-form"
          name="Edit"
          fields={fields}
          formType={FormType.Update}
          modelIdToEdit={ID}
          submitButtonText="Save"
          onSuccess={() => {
            // not exercised
          }}
        />
      </MemoryRouter>,
    );
  });
}

function renderDevice(stored: JSONObject): Promise<void> {
  return renderEdit({
    page: NetworkDeviceSettingsPage,
    modelType: NetworkDevice,
    stored: { hostname: "10.0.0.1", snmpPort: 161, ...stored },
    columns: [
      "hostname",
      "pingOnly",
      "snmpVersion",
      "snmpCommunityString",
      "snmpV3SecurityLevel",
      "snmpV3Username",
      "snmpV3AuthKey",
      "snmpV3PrivKey",
      "snmpPort",
    ],
  });
}

function renderScan(): Promise<void> {
  return renderEdit({
    page: DiscoveryPage,
    modelType: NetworkDeviceDiscoveryScan,
    stored: { cidr: "192.168.1.0/24", isSnmpEnabled: true },
    columns: ["cidr", "isSnmpEnabled", "snmpConfigs"],
  });
}

async function change(placeholder: string, value: string): Promise<void> {
  const box: HTMLElement = await screen.findByPlaceholderText(placeholder);

  await act(async (): Promise<void> => {
    fireEvent.change(box, { target: { value } });
  });
}

async function pressSave(): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
  });
}

async function save(): Promise<JSONObject> {
  await pressSave();
  await waitFor(() => {
    expect(sent).toHaveLength(1);
  });

  return sent[0]!;
}

beforeEach(() => {
  sent = [];
  mockFields = [];
  const permissions: Array<Permission> = [
    Permission.EditNetworkDevice,
    Permission.EditNetworkDeviceDiscoveryScan,
    Permission.Viewer,
  ];
  jest.spyOn(PermissionUtil, "getAllPermissions").mockReturnValue(permissions);
  jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue({
    permissions: permissions.map((permission: Permission) => {
      return {
        _type: "UserPermission",
        permission,
        labelIds: [],
        isBlockPermission: false,
      };
    }),
  } as never);
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(ID);
  jest.spyOn(Navigation, "getLastParamAsObjectID").mockReturnValue(ID);
  jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  jest
    .spyOn(ModelAPI, "getItem")
    .mockResolvedValue(new NetworkDevice() as never);
  jest
    .spyOn(ModelAPI, "getList")
    .mockResolvedValue({ data: [], count: 0, skip: 0, limit: 10 } as never);
  PermissionGate.clearPermissionPropsCache();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a network device's own SNMP credentials", () => {
  test("are asked for again at another hostname", async () => {
    await renderDevice({ snmpVersion: "V2c" });
    await change("10.0.0.1 or switch-01.example.com", "10.0.0.2");

    expect(
      screen.getByText(ENTER_CREDENTIAL_AGAIN_IF_SAVED),
    ).toBeInTheDocument();

    await change("public", "a made-up community");
    const saved: JSONObject = await save();

    expect(saved["hostname"]).toBe("10.0.0.2");
    expect(saved["snmpCommunityString"]).toBe("a made-up community");
  });

  test("are removed by Ping only, with a hostname change in the same save", async () => {
    await renderDevice({
      snmpVersion: "V3",
      snmpV3SecurityLevel: "authPriv",
      snmpV3Username: "netops",
    });
    await change("10.0.0.1 or switch-01.example.com", "10.0.0.2");
    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("checkbox", { name: PING_ONLY }));
    });

    // Nothing is asked of a device that is only pinged.
    expect(screen.queryByText("SNMP v3 Username")).toBeNull();
    expect(screen.queryByText(ENTER_CREDENTIAL_AGAIN)).toBeNull();

    expect(await save()).toMatchObject({
      hostname: "10.0.0.2",
      snmpCommunityString: null,
      snmpV3Username: null,
      snmpV3AuthKey: null,
      snmpV3PrivKey: null,
    });
  });

  test("are removed by Ping only at the saved hostname, and kept without it", async () => {
    await renderDevice({ snmpVersion: "V2c" });
    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("checkbox", { name: PING_ONLY }));
    });
    expect((await save())["snmpCommunityString"]).toBeNull();

    cleanup();
    sent = [];
    await renderDevice({ snmpVersion: "V2c" });
    expect("snmpCommunityString" in (await save())).toBe(false);
  });
});

describe("a discovery scan's credentials", () => {
  test("are kept while nothing is typed in them", async () => {
    await renderScan();

    expect("snmpConfigs" in (await save())).toBe(false);
  });

  test("are asked for again for another scan target", async () => {
    await renderScan();
    await change("192.168.1.0/24", "192.168.2.0/24");

    expect(screen.getByText(ENTER_CREDENTIAL_AGAIN)).toBeInTheDocument();

    await pressSave();
    expect(sent).toEqual([]);

    await change("public", "a made-up community");
    const saved: JSONObject = await save();

    expect(saved["cidr"]).toBe("192.168.2.0/24");
    expect(JSON.stringify(saved["snmpConfigs"])).toContain(
      "a made-up community",
    );
  });
});
