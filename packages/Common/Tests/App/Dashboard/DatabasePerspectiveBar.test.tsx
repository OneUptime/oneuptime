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
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import DatabasePerspectiveBar from "../../../../App/FeatureSet/Dashboard/src/Components/DatabaseCrossLinks/DatabasePerspectiveBar";
import DataObservabilityApi from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataObservabilityApi";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import DatabaseServer from "../../../Models/DatabaseModels/DatabaseServer";
import DatabaseServerEndpoint from "../../../Models/DatabaseModels/DatabaseServerEndpoint";
import DataStore from "../../../Models/DatabaseModels/DataStore";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import { standInForGlobalConfig } from "../../Helpers/GlobalConfigStandIn";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const DB_SERVER_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const DATA_STORE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const CLOUD_RESOURCE_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

describe("DatabasePerspectiveBar (#11677)", () => {
  beforeEach(() => {
    standInForGlobalConfig();
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("cross-links Engine Performance, Data Quality, Data Security, and Cloud Infrastructure from DatabaseServer", async () => {
    jest
      .spyOn(DataObservabilityApi, "getStoresOfDatabaseServer")
      .mockResolvedValueOnce([
        {
          dataStoreId: DATA_STORE_ID.toString(),
          name: "orders-prod",
          kind: "PostgreSQL",
          isTableHealthEnabled: true,
        } as never,
      ]);

    const store: DataStore = new DataStore();
    store._id = DATA_STORE_ID.toString();
    store.name = "orders-prod";
    store.kind = "PostgreSQL" as never;
    store.family = "Database";
    store.databaseServerId = DB_SERVER_ID;
    store.cloudResourceId = CLOUD_RESOURCE_ID;
    store.isTableHealthEnabled = true;

    const rds: CloudResource = new CloudResource();
    rds._id = CLOUD_RESOURCE_ID.toString();
    rds.name = "orders-prod";
    rds.cloudProvider = "aws";
    rds.cloudResourceType = "AWS::RDS::DBInstance";
    rds.cloudEndpoints = [
      "orders-prod.c9akciq32.us-east-1.rds.amazonaws.com:5432",
    ] as never;

    jest
      .spyOn(ModelAPI, "getList")
      .mockImplementation((args: { modelType: unknown }): Promise<never> => {
        if (args.modelType === DataStore) {
          return Promise.resolve({
            data: [store],
            count: 1,
            skip: 0,
            limit: 250,
          }) as Promise<never>;
        }
        if (args.modelType === CloudResource) {
          return Promise.resolve({
            data: [rds],
            count: 1,
            skip: 0,
            limit: 250,
          }) as Promise<never>;
        }
        return Promise.resolve({
          data: [],
          count: 0,
          skip: 0,
          limit: 250,
        }) as Promise<never>;
      });

    render(
      <MemoryRouter>
        <DatabasePerspectiveBar
          source={{
            active: "performance",
            databaseServerId: DB_SERVER_ID,
            name: "Orders Postgres",
            dbSystem: "postgresql",
            serverAddress: "orders-prod.c9akciq32.us-east-1.rds.amazonaws.com",
          }}
        />
      </MemoryRouter>,
    );

    const bar: HTMLElement = await screen.findByTestId(
      "database-perspective-bar",
    );
    expect(bar).toBeInTheDocument();

    expect(
      screen.getByTestId("database-perspective-performance"),
    ).toHaveAttribute("aria-current", "page");
    expect(
      screen.getByTestId("database-perspective-quality").getAttribute("href"),
    ).toContain(DATA_STORE_ID.toString());
    expect(
      screen.getByTestId("database-perspective-security").getAttribute("href"),
    ).toContain(DATA_STORE_ID.toString());
    expect(
      screen.getByTestId("database-perspective-cloud").getAttribute("href"),
    ).toContain(CLOUD_RESOURCE_ID.toString());
  });

  test("gracefully omits Data Security when viewer lacks DataStore read permission while keeping Data Quality", async () => {
    jest
      .spyOn(DataObservabilityApi, "getStoresOfDatabaseServer")
      .mockResolvedValueOnce([
        {
          dataStoreId: DATA_STORE_ID.toString(),
          name: "orders-prod",
          kind: "PostgreSQL",
          isTableHealthEnabled: true,
        } as never,
      ]);

    jest
      .spyOn(ModelAPI, "getList")
      .mockImplementation((args: { modelType: unknown }): Promise<never> => {
        if (args.modelType === DataStore) {
          return Promise.reject(new Error("Forbidden"));
        }
        return Promise.resolve({
          data: [],
          count: 0,
          skip: 0,
          limit: 250,
        }) as Promise<never>;
      });

    render(
      <MemoryRouter>
        <DatabasePerspectiveBar
          source={{
            active: "performance",
            databaseServerId: DB_SERVER_ID,
            name: "Orders Postgres",
            dbSystem: "postgresql",
          }}
        />
      </MemoryRouter>,
    );

    await screen.findByTestId("database-perspective-bar");
    expect(
      screen.getByTestId("database-perspective-quality"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("database-perspective-security"),
    ).not.toBeInTheDocument();
  });

  test("hides completely when no sibling perspectives match", async () => {
    jest
      .spyOn(DataObservabilityApi, "getStoresOfDatabaseServer")
      .mockResolvedValueOnce([]);
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 250,
    } as never);

    render(
      <MemoryRouter>
        <DatabasePerspectiveBar
          source={{
            active: "performance",
            databaseServerId: DB_SERVER_ID,
            name: "Standalone DB",
            dbSystem: "postgresql",
          }}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(ModelAPI.getList).toHaveBeenCalled();
    });
    expect(
      screen.queryByTestId("database-perspective-bar"),
    ).not.toBeInTheDocument();
  });

  test("cross-links back from Data Security to Engine Performance via databaseServerId", async () => {
    const server: DatabaseServer = new DatabaseServer();
    server._id = DB_SERVER_ID.toString();
    server.name = "Orders Postgres";
    server.dbSystem = "postgresql";

    jest
      .spyOn(ModelAPI, "getList")
      .mockImplementation((args: { modelType: unknown }): Promise<never> => {
        if (args.modelType === DatabaseServer) {
          return Promise.resolve({
            data: [server],
            count: 1,
            skip: 0,
            limit: 250,
          }) as Promise<never>;
        }
        if (args.modelType === DatabaseServerEndpoint) {
          return Promise.resolve({
            data: [],
            count: 0,
            skip: 0,
            limit: 250,
          }) as Promise<never>;
        }
        return Promise.resolve({
          data: [],
          count: 0,
          skip: 0,
          limit: 250,
        }) as Promise<never>;
      });

    render(
      <MemoryRouter>
        <DatabasePerspectiveBar
          source={{
            active: "security",
            dataStoreId: DATA_STORE_ID,
            name: "orders-prod",
            kind: "PostgreSQL",
            family: "Database",
            databaseServerId: DB_SERVER_ID,
            isTableHealthEnabled: true,
          }}
        />
      </MemoryRouter>,
    );

    await screen.findByTestId("database-perspective-bar");
    expect(screen.getByTestId("database-perspective-security")).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(
      screen
        .getByTestId("database-perspective-performance")
        .getAttribute("href"),
    ).toContain(DB_SERVER_ID.toString());
    expect(
      screen.getByTestId("database-perspective-quality").getAttribute("href"),
    ).toContain(DATA_STORE_ID.toString());
  });
});
