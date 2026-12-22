import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import CloudAccount from "../../../Models/DatabaseModels/CloudAccount";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import Includes from "../../../Types/BaseDatabase/Includes";
import { CloudRelationshipKind } from "../../../Types/Cloud/CloudInventory";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import CloudResourceInventoryCards, {
  getCloudResourceConnectionsRoute,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudResourceInventoryCards";

/*
 * What a resource's inventory says on its Overview: what it is connected
 * to both ways - a link to each resource the account holds, the cloud's
 * own id for one it does not - its endpoints, tags and settings; nothing
 * for a resource no connection lists.
 */

const ACCOUNT: string = "123456789012";
const INSTANCE_ID: string = "0193c0de-6666-4aaa-8bbb-000000000006";
const SUBNET_ID: string = "0193c0de-7777-4aaa-8bbb-000000000007";
const ALB_ID: string = "0193c0de-8888-4aaa-8bbb-000000000008";

function row(data: Partial<CloudResource> & { _id: string }): CloudResource {
  const resource: CloudResource = new CloudResource();
  Object.assign(resource, data);
  return resource;
}

function instance(overrides: Partial<CloudResource> = {}): CloudResource {
  return row({
    _id: INSTANCE_ID,
    name: "web-1",
    cloudProvider: "aws",
    cloudAccountId: ACCOUNT,
    cloudResourceType: "AWS::EC2::Instance",
    providerResourceId: `arn:aws:ec2:eu-west-1:${ACCOUNT}:instance/i-0web`,
    inventoriedAt: new Date(),
    cloudRelationships: [
      {
        kind: CloudRelationshipKind.RunsIn,
        target: "subnet-0abc",
        targetType: "AWS::EC2::Subnet",
      },
      {
        kind: CloudRelationshipKind.ProtectedBy,
        target: "sg-0gone",
        targetType: "AWS::EC2::SecurityGroup",
      },
    ],
    cloudEndpoints: ["ec2-203-0-113-10.compute-1.amazonaws.com"],
    cloudTags: { team: "payments", env: "production" },
    cloudProperties: {
      InstanceType: "m5.large",
      Placement: { AvailabilityZone: "eu-west-1a" },
    },
    ...overrides,
  });
}

const NEIGHBOURS: Array<CloudResource> = [
  row({
    _id: SUBNET_ID,
    name: "private-a",
    cloudResourceType: "AWS::EC2::Subnet",
    providerResourceId: `arn:aws:ec2:eu-west-1:${ACCOUNT}:subnet/subnet-0abc`,
  }),
  row({
    _id: ALB_ID,
    name: "web-alb",
    cloudResourceType: "AWS::ElasticLoadBalancingV2::LoadBalancer",
    providerResourceId: `arn:aws:elasticloadbalancing:eu-west-1:${ACCOUNT}:loadbalancer/app/web-alb/1`,
    cloudRelationships: [
      {
        kind: CloudRelationshipKind.RoutesTo,
        target: "i-0web",
        targetType: "AWS::EC2::Instance",
      },
    ],
  }),
];

let listSpy: jest.Spied<typeof ModelAPI.getList>;

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/cloud/${INSTANCE_ID}`);
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
  listSpy = jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: NEIGHBOURS,
    count: NEIGHBOURS.length,
    skip: 0,
    limit: 2000,
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function renderCards(resource: CloudResource): Promise<void> {
  await act(async () => {
    render(
      <MemoryRouter>
        <CloudResourceInventoryCards resource={resource} />
      </MemoryRouter>,
    );
  });
}

function card(title: string): HTMLElement {
  const heading: HTMLElement = screen.getByText(title, {
    selector: "h2, h3, h4, p, span, div",
  });
  return (heading.closest("[data-testid='card']") ||
    heading.closest("section") ||
    heading.parentElement!.parentElement!.parentElement!) as HTMLElement;
}

describe("a listed resource's inventory", () => {
  test("its connections both ways, named after the resources the account holds", async () => {
    await renderCards(instance());

    expect(await screen.findByText("Connected Resources")).toBeInTheDocument();
    expect(screen.getByText("Runs in")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "private-a" })).toHaveAttribute(
      "href",
      expect.stringContaining(`/cloud/${SUBNET_ID}`),
    );
    // Not held: the cloud's own id, as written.
    expect(screen.getByText("Protected by")).toBeInTheDocument();
    expect(screen.getByText("sg-0gone")).toBeInTheDocument();
    // What names it: the load balancer.
    expect(screen.getByText("Gets traffic from")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "web-alb" })).toHaveAttribute(
      "href",
      expect.stringContaining(`/cloud/${ALB_ID}`),
    );
  });

  test("reads its neighbours from its own account, live ones only", async () => {
    await renderCards(instance());
    await screen.findByText("Connected Resources");

    const request: { query: Record<string, unknown>; limit: number } =
      listSpy.mock.calls[0]![0];

    expect(request.query["cloudProvider"]).toBe("aws");
    expect(request.query["isArchived"]).toBe(false);
    expect((request.query["cloudAccountId"] as Includes).values).toContain(
      ACCOUNT,
    );
    expect(request.limit).toBe(2000);
  });

  test("its endpoints, tags and settings, as its cloud lists them", async () => {
    await renderCards(instance());

    expect(
      await screen.findByText("ec2-203-0-113-10.compute-1.amazonaws.com"),
    ).toBeInTheDocument();
    expect(screen.getByText("team")).toBeInTheDocument();
    expect(screen.getByText("payments")).toBeInTheDocument();
    expect(screen.getByText("Placement.AvailabilityZone")).toBeInTheDocument();
    expect(screen.getByText("eu-west-1a")).toBeInTheDocument();
  });

  test("says when the account holds more than were read", async () => {
    listSpy.mockResolvedValue({
      data: NEIGHBOURS,
      count: 4500,
      skip: 0,
      limit: 2000,
    });

    await renderCards(instance());

    expect(
      await screen.findByText(
        /The account has 4,500 resources: the first 2 were read/,
      ),
    ).toBeInTheDocument();
  });

  test("neighbours that cannot be read: what it names itself, said so", async () => {
    listSpy.mockRejectedValue(new Error("Request failed"));

    await renderCards(instance());

    expect(
      await screen.findByText(
        "The account's other resources could not be read, so only what this resource names is shown.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("subnet-0abc")).toBeInTheDocument();
  });

  test("a listed resource with no tags says so; one connected to nothing too", async () => {
    listSpy.mockResolvedValue({ data: [], count: 0, skip: 0, limit: 2000 });

    await renderCards(
      instance({
        cloudTags: {},
        cloudRelationships: [],
        cloudEndpoints: [],
        cloudProperties: {},
      }),
    );

    expect(await screen.findByText("It has no tags.")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Its cloud's inventory lists nothing it is connected to.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText("Endpoints")).not.toBeInTheDocument();
    expect(screen.queryByText("Configuration")).not.toBeInTheDocument();
  });
});

describe("what each connection is", () => {
  function typeNextTo(text: string): string {
    const item: HTMLElement = screen.getByText(text).closest("li")!;
    return (
      within(item).queryByTestId("cloud-connection-type")?.textContent || ""
    );
  }

  test("a subnet and a security group read as words, never as the cloud's type", async () => {
    await renderCards(instance());
    await screen.findByText("Connected Resources");

    // Held: the account lists the subnet, by the catalog's label (#9375).
    expect(typeNextTo("private-a")).toBe("VPC Subnet");
    // Not held: the cloud's id, with what it is.
    expect(typeNextTo("sg-0gone")).toBe("Security Group");
    // The catalog's own label for a type it lists.
    expect(typeNextTo("web-alb")).toBe(
      "Elastic Load Balancer (ALB, NLB, GWLB)",
    );

    for (const raw of [
      "AWS::EC2::Subnet",
      "AWS::EC2::SecurityGroup",
      "AWS::ElasticLoadBalancingV2::LoadBalancer",
    ]) {
      expect(screen.queryByText(raw)).not.toBeInTheDocument();
    }
  });

  /*
   * #5702's review: on a Persian page "web-1" and "EC2 Instance" - two
   * Latin runs side by side - were read as one, left to right, with no gap
   * between them. Each is set apart (bdi), so the line keeps the page's
   * reading order and the gap.
   */
  test("the name and its kind are each set apart, with the gap between them", async () => {
    await renderCards(instance());
    await screen.findByText("Connected Resources");

    const rows: Array<HTMLElement> = screen.getAllByTestId(
      "cloud-connected-resource",
    );
    expect(rows.length).toBeGreaterThan(0);

    for (const row of rows) {
      const name: HTMLElement = within(row).getByTestId(
        "cloud-connected-resource-name",
      );
      expect(name.tagName).toBe("BDI");
      expect(name.textContent).toBeTruthy();

      const kind: HTMLElement | null = within(row).queryByTestId(
        "cloud-connection-type",
      );

      if (kind) {
        /*
         * The gap is on the span, in the page's direction, so it is beside
         * the name either way; the kind itself is set apart inside it (a
         * Latin kind on a bdi of its own would put its start on the far
         * side, read right to left).
         */
        expect(kind.tagName).toBe("SPAN");
        expect(kind).toHaveClass("ml-2");
        expect(kind.children).toHaveLength(1);
        expect(kind.firstElementChild!.tagName).toBe("BDI");
        expect(kind.firstElementChild!.textContent).toBe(kind.textContent);
        // The name comes first, then its kind.
        expect(
          name.compareDocumentPosition(kind) & Node.DOCUMENT_POSITION_FOLLOWING,
        ).toBeTruthy();
      }
    }

    // A linked name is set apart inside its link.
    const linked: HTMLElement = within(
      screen.getByText("web-alb").closest("li")!,
    ).getByTestId("cloud-connected-resource-name");
    expect(linked.closest("a")).not.toBeNull();
  });

  test("a type no catalog names reads in words, with its service", async () => {
    listSpy.mockResolvedValue({ data: [], count: 0, skip: 0, limit: 2000 });

    await renderCards(
      instance({
        cloudRelationships: [
          {
            kind: CloudRelationshipKind.AttachedTo,
            target: "tgw-attach-0abc",
            targetType: "AWS::EC2::TransitGatewayAttachment",
          },
        ],
      }),
    );
    await screen.findByText("Connected Resources");

    expect(typeNextTo("tgw-attach-0abc")).toBe(
      "Transit Gateway Attachment (EC2)",
    );
  });

  test("an Azure subnet and a Google Cloud subnetwork read as subnets too", async () => {
    listSpy.mockResolvedValue({ data: [], count: 0, skip: 0, limit: 2000 });

    await renderCards(
      instance({
        cloudProvider: "azure",
        cloudResourceType: "Microsoft.Compute/virtualMachines",
        cloudRelationships: [
          {
            kind: CloudRelationshipKind.RunsIn,
            target:
              "/subscriptions/0000/resourceGroups/rg/providers/Microsoft.Network/virtualNetworks/vnet/subnets/default",
            targetType: "Microsoft.Network/virtualNetworks/subnets",
          },
        ],
      }),
    );
    await screen.findByText("Connected Resources");

    expect(
      typeNextTo(
        "/subscriptions/0000/resourceGroups/rg/providers/Microsoft.Network/virtualNetworks/vnet/subnets/default",
      ),
      // Listed (#9375), so named by the catalog's label, as written.
    ).toBe("Virtual Network Subnet");
    cleanup();

    await renderCards(
      instance({
        cloudProvider: "gcp",
        cloudResourceType: "gce_instance",
        cloudRelationships: [
          {
            kind: CloudRelationshipKind.RunsIn,
            target:
              "//compute.googleapis.com/projects/p/regions/us-central1/subnetworks/default",
            targetType: "compute.googleapis.com/Subnetwork",
          },
        ],
      }),
    );
    await screen.findByText("Connected Resources");

    expect(
      typeNextTo(
        "//compute.googleapis.com/projects/p/regions/us-central1/subnetworks/default",
      ),
      // Listed, so named by the catalog's label, as written.
    ).toBe("VPC Subnet");
  });
});

describe("the way to its connections drawn", () => {
  const ACCOUNT_ROW_ID: string = "0193c0de-9999-4aaa-8bbb-000000000009";

  function answerAccount(rows: Array<{ _id: string }>): void {
    listSpy.mockImplementation((request: { modelType: unknown }) => {
      if (request.modelType === CloudAccount) {
        return Promise.resolve({
          data: rows.map((data: { _id: string }): CloudAccount => {
            const account: CloudAccount = new CloudAccount();
            Object.assign(account, data);
            return account;
          }),
          count: rows.length,
          skip: 0,
          limit: 1,
        });
      }

      return Promise.resolve({
        data: NEIGHBOURS,
        count: NEIGHBOURS.length,
        skip: 0,
        limit: 2000,
      });
    });
  }

  test("Open in Topology opens its account's Connections with it in the middle", async () => {
    answerAccount([{ _id: ACCOUNT_ROW_ID }]);
    const navigate: jest.Spied<typeof Navigation.navigate> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation(() => {
        // Followed by the router in the app.
      });

    await renderCards(instance());

    const button: HTMLElement = await screen.findByRole("button", {
      name: "Open in Topology",
    });

    await act(async () => {
      button.click();
    });

    const route: string = String(navigate.mock.calls[0]![0]);

    expect(route).toContain(`/cloud/accounts/${ACCOUNT_ROW_ID}/topology`);
    expect(route).toContain("view=connections");
    expect(route).toContain(`node=${INSTANCE_ID}`);
  });

  test("finds its account by its cloud and account id, whatever the case", async () => {
    answerAccount([{ _id: ACCOUNT_ROW_ID }]);

    await renderCards(instance({ cloudAccountId: "abcdef01-AAAA-4bbb" }));
    await screen.findByRole("button", { name: "Open in Topology" });

    const request: { query: Record<string, unknown>; limit: number } =
      listSpy.mock.calls
        .map((call: Array<any>) => {
          return call[0];
        })
        .find((call: { modelType: unknown }) => {
          return call.modelType === CloudAccount;
        });

    expect(request.query["provider"]).toBe("aws");
    expect((request.query["accountId"] as Includes).values).toEqual(
      expect.arrayContaining([
        "abcdef01-AAAA-4bbb",
        "abcdef01-aaaa-4bbb",
        "ABCDEF01-AAAA-4BBB",
      ]),
    );
    expect(request.limit).toBe(1);
  });

  test("an account OneUptime does not hold offers nothing more", async () => {
    answerAccount([]);

    await renderCards(instance());
    await screen.findByText("Connected Resources");

    expect(
      screen.queryByRole("button", { name: "Open in Topology" }),
    ).not.toBeInTheDocument();
  });

  test("the route is the account's Topology on Connections, with the resource picked", () => {
    const route: string = getCloudResourceConnectionsRoute({
      accountRowId: new ObjectID(ACCOUNT_ROW_ID),
      resourceId: INSTANCE_ID,
    }).toString();

    expect(route).toContain(`/cloud/accounts/${ACCOUNT_ROW_ID}/topology?`);
    expect(route).toContain("view=connections");
    expect(route).toContain(`node=${INSTANCE_ID}`);
  });
});

describe("a resource no connection lists", () => {
  test("draws none of it, and reads nothing it does not need", async () => {
    const unlisted: CloudResource = instance();

    // What a listing writes, never written for this one.
    Object.assign(unlisted, {
      inventoriedAt: undefined,
      cloudTags: undefined,
      cloudRelationships: undefined,
      cloudEndpoints: undefined,
      cloudProperties: undefined,
      cloudAccountId: undefined,
    });

    await renderCards(unlisted);

    expect(screen.queryByText("Connected Resources")).not.toBeInTheDocument();
    expect(screen.queryByText("Tags")).not.toBeInTheDocument();
    expect(listSpy).not.toHaveBeenCalled();
  });
});

describe("the cards", () => {
  test("each says what it is in a line under its title", async () => {
    await renderCards(instance());
    await screen.findByText("Connected Resources");

    for (const title of [
      "Connected Resources",
      "Endpoints",
      "Tags",
      "Configuration",
    ]) {
      expect(within(card(title)).getByText(title)).toBeInTheDocument();
    }
  });
});
