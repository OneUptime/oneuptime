import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import ServiceRuntimeCard from "../../../../App/FeatureSet/Dashboard/src/Components/Service/ServiceRuntimeCard";
import * as EntityDetailApi from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/EntityDetailApi";
import ServiceViewDependencies from "../../../../App/FeatureSet/Dashboard/src/Pages/Service/View/Dependencies";
import CloudApp from "../../../Models/DatabaseModels/CloudApp";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import InventoryItem from "../../../Models/DatabaseModels/InventoryItem";
import Project from "../../../Models/DatabaseModels/Project";
import Service from "../../../Models/DatabaseModels/Service";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import EntityType from "../../../Types/Telemetry/EntityType";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import { standInForGlobalConfig } from "../../Helpers/GlobalConfigStandIn";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const UPSTREAM_SERVICE_ID: string = "33333333-3333-4333-8333-333333333333";
const UPSTREAM_INV_ID: string = "44444444-4444-4444-8444-444444444444";
const DB_INV_ID: string = "55555555-5555-4555-8555-555555555555";
const CLOUD_APP_ID: string = "66666666-6666-4666-8666-666666666666";
const CLOUD_ENV_ID: ObjectID = new ObjectID(
  "77777777-7777-4777-8777-777777777777",
);
const POD_INV_ID: string = "88888888-8888-4888-8888-888888888888";

describe("Service Dependencies tab & Runtime cross-links (#11677)", () => {
  beforeEach(() => {
    standInForGlobalConfig();
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("ServiceViewDependencies renders upstream/downstream map and links Service neighbors to /service/:id", async () => {
    jest
      .spyOn(Navigation, "getLastParamAsObjectID")
      .mockReturnValue(SERVICE_ID);

    const svc: Service = new Service();
    svc._id = SERVICE_ID.toString();
    svc.name = "Checkout Platform API";
    svc.telemetryServiceName = "checkout-api";

    jest.spyOn(ModelAPI, "getItem").mockResolvedValueOnce(svc as never);

    const ownInv: InventoryItem = new InventoryItem();
    ownInv._id = "99999999-9999-4999-8999-999999999999";
    ownInv.entityKey = "svc-checkout-key";

    const upstreamInv: InventoryItem = new InventoryItem();
    upstreamInv._id = UPSTREAM_INV_ID;
    upstreamInv.resourceType = "Service";
    upstreamInv.resourceId = new ObjectID(UPSTREAM_SERVICE_ID);

    let invListCall: number = 0;
    jest.spyOn(ModelAPI, "getList").mockImplementation((): Promise<never> => {
      invListCall++;
      if (invListCall === 1) {
        return Promise.resolve({
          data: [ownInv],
          count: 1,
          skip: 0,
          limit: 1,
        }) as Promise<never>;
      }
      return Promise.resolve({
        data: [upstreamInv],
        count: 1,
        skip: 0,
        limit: 1,
      }) as Promise<never>;
    });

    jest.spyOn(EntityDetailApi, "fetchEntityAllTime").mockResolvedValue({
      rangeStart: null,
      isScanLimited: false,
      entity: {
        id: ownInv._id,
        key: "svc-checkout-key",
        entityKey: "svc-checkout-key",
        entityType: EntityType.Service,
        type: EntityType.Service,
        name: "checkout-api",
        source: "Telemetry",
        attributes: {},
      },
      sections: {
        calledBy: {
          rows: [
            {
              otherKey: "svc-gateway-key",
              otherKnown: true,
              otherId: UPSTREAM_INV_ID,
              otherName: "api-gateway",
              otherType: EntityType.Service,
              relationshipType: "calls",
              direction: "in",
              callCount: 120,
              errorCount: 2,
              avgDurationMs: 42,
            },
          ],
          total: 1,
          unknownTotal: 0,
          nextOffset: null,
        },
        calls: {
          rows: [
            {
              otherKey: "db-orders-key",
              otherKnown: true,
              otherId: DB_INV_ID,
              otherName: "orders-postgres",
              otherType: EntityType.Database,
              relationshipType: "calls",
              direction: "out",
              callCount: 95,
              errorCount: 0,
              avgDurationMs: 12,
            },
          ],
          total: 1,
          unknownTotal: 0,
          nextOffset: null,
        },
        runsOn: { rows: [], total: 0, unknownTotal: 0, nextOffset: null },
        related: { rows: [], total: 0, unknownTotal: 0, nextOffset: null },
      },
    } as never);

    const project: Project = new Project();
    project.id = PROJECT_ID;

    render(
      <MemoryRouter>
        <ServiceViewDependencies
          pageRoute={
            new Route(
              `/dashboard/${PROJECT_ID.toString()}/service/${SERVICE_ID.toString()}/dependencies`,
            )
          }
          currentProject={project}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    const map: HTMLElement = await screen.findByTestId(
      "service-dependencies-map",
    );
    expect(map).toHaveTextContent("Checkout Platform API");
    expect(map).toHaveTextContent("checkout-api");

    const upstreamLink: HTMLElement = screen.getByRole("link", {
      name: "api-gateway",
    });
    expect(upstreamLink.getAttribute("href")).toContain(
      `/service/${UPSTREAM_SERVICE_ID}`,
    );

    const downstreamDbLink: HTMLElement = screen.getByRole("link", {
      name: "orders-postgres",
    });
    expect(downstreamDbLink.getAttribute("href")).toContain(
      `/inventory/item/${DB_INV_ID}`,
    );
  });

  test("ServiceRuntimeCard links matching App Platforms CloudApp (by telemetryServiceName) and Kubernetes runsOn workloads", async () => {
    const cloudApp: CloudApp = new CloudApp();
    cloudApp._id = CLOUD_APP_ID;
    cloudApp.name = "checkout-ecs-service";
    cloudApp.serviceName = "checkout-api";
    cloudApp.cloudResourceId = CLOUD_ENV_ID;
    cloudApp.cloudPlatform = "aws_ecs";
    cloudApp.currentRevision = "rev-42";
    cloudApp.lastSeenAt = new Date();

    const env: CloudResource = new CloudResource();
    env._id = CLOUD_ENV_ID.toString();
    env.name = "prod-ecs-cluster";
    env.cloudRegion = "us-east-1";
    env.cloudPlatform = "aws_ecs";

    const invItem: InventoryItem = new InventoryItem();
    invItem._id = "99999999-9999-4999-8999-999999999999";
    invItem.entityKey = "svc-checkout-key";

    jest
      .spyOn(ModelAPI, "getList")
      .mockImplementation((args: { modelType: unknown }): Promise<never> => {
        if (args.modelType === CloudApp) {
          return Promise.resolve({
            data: [cloudApp],
            count: 1,
            skip: 0,
            limit: 20,
          }) as Promise<never>;
        }
        if (args.modelType === CloudResource) {
          return Promise.resolve({
            data: [env],
            count: 1,
            skip: 0,
            limit: 1,
          }) as Promise<never>;
        }
        if (args.modelType === InventoryItem) {
          return Promise.resolve({
            data: [invItem],
            count: 1,
            skip: 0,
            limit: 1,
          }) as Promise<never>;
        }
        return Promise.resolve({
          data: [],
          count: 0,
          skip: 0,
          limit: 10,
        }) as Promise<never>;
      });

    jest.spyOn(EntityDetailApi, "fetchEntityAllTime").mockResolvedValueOnce({
      rangeStart: null,
      isScanLimited: false,
      entity: {
        id: invItem._id,
        key: "svc-checkout-key",
        entityKey: "svc-checkout-key",
        entityType: EntityType.Service,
        type: EntityType.Service,
        name: "checkout-api",
        source: "Telemetry",
        attributes: {},
      },
      sections: {
        calls: { rows: [], total: 0, unknownTotal: 0, nextOffset: null },
        calledBy: { rows: [], total: 0, unknownTotal: 0, nextOffset: null },
        runsOn: {
          rows: [
            {
              otherKey: "k8s-deployment-checkout",
              otherKnown: true,
              otherId: POD_INV_ID,
              otherName: "checkout-deployment",
              otherType: EntityType.KubernetesDeployment,
              relationshipType: "runs_on",
              direction: "out",
            },
          ],
          total: 1,
          unknownTotal: 0,
          nextOffset: null,
        },
        related: { rows: [], total: 0, unknownTotal: 0, nextOffset: null },
      },
    } as never);

    render(
      <MemoryRouter>
        <ServiceRuntimeCard
          serviceId={SERVICE_ID}
          serviceName="Checkout Platform API"
          telemetryServiceName="checkout-api"
        />
      </MemoryRouter>,
    );

    const card: HTMLElement = await screen.findByTestId("service-runtime-card");
    expect(card).toHaveTextContent("Runtime & Deployments");
    expect(card).toHaveTextContent("prod-ecs-cluster");

    const appLink: HTMLElement = screen.getByRole("link", {
      name: "checkout-ecs-service",
    });
    expect(appLink.getAttribute("href")).toContain(
      `/app-platforms/${CLOUD_ENV_ID.toString()}/apps/${CLOUD_APP_ID}`,
    );

    const k8sLink: HTMLElement = screen.getByRole("link", {
      name: "checkout-deployment",
    });
    expect(k8sLink.getAttribute("href")).toContain(
      `/inventory/item/${POD_INV_ID}`,
    );
  });
});
