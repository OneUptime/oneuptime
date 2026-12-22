import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import fs from "fs";
import i18next, { i18n as I18nInstance } from "i18next";
import path from "path";
import React, { FunctionComponent, ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import germanLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/de.json";
import englishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import spanishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/es.json";
import {
  DELETED_DATA_TYPE_FALLBACK_NAME,
  DataTypeNamer,
  resetCustomDataTypeNamesCache,
  useDataTypeNamer,
} from "../../../../App/FeatureSet/Dashboard/src/Components/DataSecurity/IssueDataTypes";
import StoreDataTypeList from "../../../../App/FeatureSet/Dashboard/src/Components/DataSecurity/StoreDataTypeList";
import SecurityCaseDataAtRisk from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityCase/Context/SecurityCaseDataAtRisk";
import DataSecurityCustomDataType from "../../../Models/DatabaseModels/DataSecurityCustomDataType";
import DataSensitivity from "../../../Types/DataSecurity/DataSensitivity";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { SecurityCaseDataAtRiskJson } from "../../../Types/SecurityCase/SecurityCaseContext";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * StoreDataTypeList and useDataTypeNamer (#10458):
 * - name a project's custom data types by their own name in the Data Stores
 *   list, in a security case's Data at risk card, and on a store's What's
 *   inside page (sharing one read per page for readers who may read custom
 *   data types);
 * - keep "Custom data type" for readers who may not read custom data types;
 * - read a custom type the project deleted as "A deleted data type", matching
 *   the server (Common/Types/DataSecurity/DataTypeNamer.ts), in every
 *   Dashboard locale;
 * - leave a custom data type's name as written, never double-translating it.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "10458000-0000-4000-8000-000000000001",
);
const EMPLOYEE_TYPE_ID: string = "10458000-0000-4000-8000-0000000000a1";
const POLICY_TYPE_ID: string = "10458000-0000-4000-8000-0000000000a2";
const NETWORK_TYPE_ID: string = "10458000-0000-4000-8000-0000000000a3";
const DELETED_TYPE_ID: string = "10458000-0000-4000-8000-0000000000ff";

const LOCALES_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

function makeCustomType(id: string, name: string): DataSecurityCustomDataType {
  const model: DataSecurityCustomDataType = new DataSecurityCustomDataType();
  model._id = id;
  model.name = name;
  return model;
}

async function createI18n(language: string): Promise<I18nInstance> {
  const instance: I18nInstance = i18next.createInstance();
  await instance.init({
    lng: language,
    fallbackLng: "en",
    resources: {
      en: { translation: englishLocale },
      de: { translation: germanLocale },
      es: { translation: spanishLocale },
    },
    interpolation: { escapeValue: false },
  });
  return instance;
}

const NamerProbe: FunctionComponent<{
  dataTypeId: string;
  knownName?: string | undefined;
}> = (props: {
  dataTypeId: string;
  knownName?: string | undefined;
}): ReactElement => {
  const namer: DataTypeNamer = useDataTypeNamer();

  return (
    <span data-testid="named-data-type">
      {namer(props.dataTypeId, props.knownName)}
    </span>
  );
};

beforeEach(() => {
  resetCustomDataTypeNamesCache();
  PermissionGate.clearPermissionPropsCache();
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest
    .spyOn(PermissionUtil, "getAllPermissions")
    .mockReturnValue([Permission.ProjectOwner]);
});

afterEach(() => {
  cleanup();
  resetCustomDataTypeNamesCache();
  PermissionGate.clearPermissionPropsCache();
  jest.restoreAllMocks();
});

describe("StoreDataTypeList and useDataTypeNamer (#10458)", () => {
  test("names custom data types by their project name and shares one read across lists on a page", async () => {
    const getListSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "getList")
      .mockResolvedValue({
        data: [
          makeCustomType(EMPLOYEE_TYPE_ID, "Employee ID"),
          makeCustomType(POLICY_TYPE_ID, "Policy number"),
        ],
        count: 2,
        skip: 0,
        limit: 100,
      } as never);

    render(
      <>
        <StoreDataTypeList
          dataTypeIds={[
            "email-address",
            `custom:${EMPLOYEE_TYPE_ID}`,
            `custom:${POLICY_TYPE_ID}`,
          ]}
        />
        <StoreDataTypeList dataTypeIds={[`custom:${EMPLOYEE_TYPE_ID}`]} />
      </>,
    );

    await waitFor(() => {
      expect(screen.getAllByText("Employee ID")).toHaveLength(2);
    });

    expect(screen.getByText("Policy number")).toBeInTheDocument();
    expect(screen.getByText("Email address")).toBeInTheDocument();
    expect(screen.queryByText("Custom data type")).toBeNull();
    // Both lists share one per-page read of the project's custom data types.
    expect(getListSpy).toHaveBeenCalledTimes(1);
  });

  test("a security case's Data at risk card names custom data types by their name", async () => {
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [
        makeCustomType(EMPLOYEE_TYPE_ID, "Employee ID"),
        makeCustomType(POLICY_TYPE_ID, "Policy number"),
      ],
      count: 2,
      skip: 0,
      limit: 100,
    } as never);

    const dataAtRisk: SecurityCaseDataAtRiskJson = {
      stores: [
        {
          id: "10458000-0000-4000-8000-0000000000b1",
          name: "hr-warehouse",
          kind: "Database",
          sensitivity: DataSensitivity.Restricted,
          dataTypeIds: [
            `custom:${EMPLOYEE_TYPE_ID}`,
            `custom:${POLICY_TYPE_ID}`,
          ],
          estimatedRecords: null,
          exposure: "internal",
          identityCount: 2,
          externalIdentityCount: 0,
          isNamedByCase: true,
          reachedThrough: [],
        },
      ],
      identities: [],
      hasMoreStores: false,
    };

    render(
      <MemoryRouter>
        <SecurityCaseDataAtRisk dataAtRisk={dataAtRisk} />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByText("Employee ID")).toBeInTheDocument();
    });

    expect(screen.getByText("Policy number")).toBeInTheDocument();
    expect(screen.queryByText("Custom data type")).toBeNull();
  });

  test("a reader who may not read custom types skips the read and still sees Custom data type", async () => {
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.ReadDataStore]);
    PermissionGate.clearPermissionPropsCache();

    const getListSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "getList")
      .mockResolvedValue({ data: [], count: 0, skip: 0, limit: 100 } as never);

    render(
      <StoreDataTypeList
        dataTypeIds={[`custom:${EMPLOYEE_TYPE_ID}`, "email-address"]}
      />,
    );

    expect(screen.getByText("Custom data type")).toBeInTheDocument();
    expect(screen.getByText("Email address")).toBeInTheDocument();
    expect(getListSpy).not.toHaveBeenCalled();
  });

  test("a custom data type deleted by the project reads as A deleted data type", async () => {
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [makeCustomType(EMPLOYEE_TYPE_ID, "Employee ID")],
      count: 1,
      skip: 0,
      limit: 100,
    } as never);

    render(
      <StoreDataTypeList
        dataTypeIds={[
          `custom:${EMPLOYEE_TYPE_ID}`,
          `custom:${DELETED_TYPE_ID}`,
        ]}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("A deleted data type")).toBeInTheDocument();
    });

    expect(screen.getByText("Employee ID")).toBeInTheDocument();
    expect(screen.queryByText("Custom data type")).toBeNull();
  });

  test("keeps a custom data type's name as written in another language while translating built-in and deleted labels", async () => {
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [makeCustomType(NETWORK_TYPE_ID, "Network")],
      count: 1,
      skip: 0,
      limit: 100,
    } as never);

    const spanish: I18nInstance = await createI18n("es");

    render(
      <I18nextProvider i18n={spanish}>
        <StoreDataTypeList
          dataTypeIds={[
            `custom:${NETWORK_TYPE_ID}`,
            `custom:${DELETED_TYPE_ID}`,
            "email-address",
          ]}
        />
      </I18nextProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText("Network")).toBeInTheDocument();
    });

    // "Network" is the project's custom name, so it is NOT translated to Spanish "Red".
    expect(screen.queryByText("Red")).toBeNull();
    // Deleted and built-in labels are translated in Spanish.
    expect(
      screen.getByText(
        (spanishLocale as unknown as Record<string, string>)[
          DELETED_DATA_TYPE_FALLBACK_NAME
        ]!,
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        (spanishLocale as unknown as Record<string, string>)["Email address"]!,
      ),
    ).toBeInTheDocument();
  });

  test("useDataTypeNamer prefers the current custom name, falls back to a finding's kept name, then A deleted data type", async () => {
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [makeCustomType(EMPLOYEE_TYPE_ID, "Employee ID")],
      count: 1,
      skip: 0,
      limit: 100,
    } as never);

    // Live custom type uses the project's current name over an older kept name.
    const { rerender } = render(
      <NamerProbe
        dataTypeId={`custom:${EMPLOYEE_TYPE_ID}`}
        knownName="Old employee code"
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("named-data-type")).toHaveTextContent(
        "Employee ID",
      );
    });

    // Deleted custom type keeps the finding's remembered name when it is a real name.
    rerender(
      <NamerProbe
        dataTypeId={`custom:${DELETED_TYPE_ID}`}
        knownName="Former badge number"
      />,
    );
    expect(screen.getByTestId("named-data-type")).toHaveTextContent(
      "Former badge number",
    );

    // Deleted custom type whose kept name is blank or an id reads as deleted.
    rerender(
      <NamerProbe
        dataTypeId={`custom:${DELETED_TYPE_ID}`}
        knownName={`custom:${DELETED_TYPE_ID}`}
      />,
    );
    expect(screen.getByTestId("named-data-type")).toHaveTextContent(
      "A deleted data type",
    );
  });

  test("translates A deleted data type in all 17 non-English Dashboard locales", () => {
    const locales: Array<string> = fs
      .readdirSync(LOCALES_DIRECTORY)
      .filter((file: string): boolean => {
        return file.endsWith(".json") && file !== "en.json";
      })
      .map((file: string): string => {
        return file.replace(".json", "");
      });

    expect(locales).toHaveLength(17);

    for (const language of locales) {
      const locale: Record<string, string> = JSON.parse(
        fs.readFileSync(
          path.join(LOCALES_DIRECTORY, `${language}.json`),
          "utf8",
        ),
      ) as Record<string, string>;

      const value: string | undefined = locale[DELETED_DATA_TYPE_FALLBACK_NAME];
      expect([language, typeof value]).toEqual([language, "string"]);
      expect([language, value !== DELETED_DATA_TYPE_FALLBACK_NAME]).toEqual([
        language,
        true,
      ]);
      expect([language, Boolean(value?.trim())]).toEqual([language, true]);
    }
  });
});
