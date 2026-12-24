import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render } from "@testing-library/react";
import * as React from "react";
import { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * A TABLE NOBODY READS IS NOT CALLED LATE (#18826).
 *
 * When a database stops being watched, or is archived, nobody knows when its
 * tables change. Their freshness says that they are not watched, on the
 * table's page and in Tables, and a data product names them so in place of
 * On Time or Late. The lists are captured instead of rendered.
 */

const mockCapturedTableProps: Array<Record<string, unknown>> = [];

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): null => {
      mockCapturedTableProps.push(props);
      return null;
    },
  };
});

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

import DataAssetTable from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataAssetTable";
import DataProductOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/DataProduct/View/Overview";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import DataAsset from "../../../Models/DatabaseModels/DataAsset";
import DataProduct from "../../../Models/DatabaseModels/DataProduct";
import Route from "../../../Types/API/Route";
import DataAssetKind from "../../../Types/DataObservability/DataAssetKind";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";

interface CapturedColumn {
  title?: string;
  getElement?: (item: DataAsset) => ReactElement;
}

const HOUR_IN_MS: number = 60 * 60 * 1000;

const pageProps: PageComponentProps = {
  pageRoute: new Route(`/dashboard/${PROJECT_ID}/data-observability`),
  currentProject: null,
  hasPaymentMethod: true,
};

// An hourly table that was last seen changing a day ago.
function table(id: string, isRead: boolean): DataAsset {
  return Object.assign(new DataAsset(), {
    _id: id,
    assetKey: "public.orders",
    assetKind: DataAssetKind.Table,
    lastChangedAt: new Date(Date.now() - 24 * HOUR_IN_MS),
    updateIntervalInSeconds: 3600,
    lastCollectedAt: isRead ? new Date() : undefined,
  });
}

const READ: DataAsset = table("18826000-0000-4000-8000-000000000001", true);
const NOT_READ: DataAsset = table(
  "18826000-0000-4000-8000-000000000002",
  false,
);

// What the column `title` of the list draws of a table, as text.
function drawn(title: string, item: DataAsset): string {
  const list: Record<string, unknown> =
    mockCapturedTableProps[mockCapturedTableProps.length - 1]!;
  const column: CapturedColumn | undefined = (
    list["columns"] as Array<CapturedColumn>
  ).find((candidate: CapturedColumn): boolean => {
    return candidate.title === title;
  });
  expect(column).toBeDefined();
  const { container } = render(
    <MemoryRouter>{column!.getElement!(item)}</MemoryRouter>,
  );
  const text: string = container.textContent || "";
  return text;
}

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/data-observability`);
  mockCapturedTableProps.length = 0;
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a table whose database is not watched", () => {
  test("is not called late in Tables", async () => {
    await act(async () => {
      render(
        <MemoryRouter>
          <DataAssetTable isDropped={false} />
        </MemoryRouter>,
      );
    });
    expect(
      mockCapturedTableProps[mockCapturedTableProps.length - 1]![
        "selectMoreFields"
      ],
    ).toMatchObject({ lastCollectedAt: true });

    expect(drawn("Freshness", NOT_READ)).toBe("Not watched");
    expect(drawn("Freshness", READ)).toMatch(/late/i);
  });

  test("is named so by its data product, which is judged by the others", async () => {
    getJestSpyOn(ModelAPI, "getItem").mockResolvedValue(
      Object.assign(new DataProduct(), {
        _id: "18826000-0000-4000-8000-000000000003",
        name: "Revenue",
        dataAssets: [READ, NOT_READ],
        lateDataAssetIds: [READ._id],
      }),
    );
    await act(async () => {
      render(
        <MemoryRouter>
          <DataProductOverview {...pageProps} />
        </MemoryRouter>,
      );
    });

    expect(drawn("By the SLA", NOT_READ)).toBe("Not watched");
    expect(drawn("By the SLA", READ)).toBe("Late");
  });
});
