import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import React, { act } from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * An AI insight about something else than a service - a cluster, a host, a
 * function, a web application (issue #20532): its page says the kind where a
 * service's says "Service", with the resource's name, and opens that
 * resource; its explorer link is about it too, on the page and in the inbox.
 * What it is about is told by its ID. The project here has a service of the
 * same name throughout, which the insight is never taken for.
 *
 * The server is played by its columns: an answer holds what was asked for
 * and nothing else.
 */

const INSIGHT_ID: string = "5a880000-1111-4111-8111-111111111111";
const SERVICE_ID: string = "5a880000-2222-4222-8222-222222222222";
const RESOURCE_ID: string = "5a880000-5555-4555-8555-555555555555";

interface ReadRequest {
  modelType: { new (): unknown };
  query?: Record<string, unknown> | undefined;
  select?: Record<string, unknown> | undefined;
}

const getItemMock: jest.Mock<(request: ReadRequest) => unknown> =
  jest.fn() as jest.Mock<(request: ReadRequest) => unknown>;
const getListMock: jest.Mock<(request: ReadRequest) => unknown> =
  jest.fn() as jest.Mock<(request: ReadRequest) => unknown>;

jest.mock("react-router-dom", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "react-router-dom",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    useParams: () => {
      return { id: INSIGHT_ID };
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      // No triage has run, and there are no highlights.
      post: () => {
        return Promise.resolve(
          new HTTPResponse<JSONObject>(200, { run: null, events: [] }, {}),
        );
      },
      getFriendlyMessage: () => {
        return "Request failed";
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (request: ReadRequest) => {
        return Promise.resolve(getItemMock(request));
      },
      getList: (request: ReadRequest) => {
        const data: unknown = getListMock(request);

        return Promise.resolve({ data, count: 1, skip: 0, limit: 10 });
      },
      countByGroup: () => {
        return Promise.resolve({
          groups: [{ values: { status: "ActionRequired" }, count: 1 }],
          hasMore: false,
        });
      },
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (props: { text: string }): React.ReactElement => {
      return React.createElement("div", {}, props.text);
    },
  };
});

// The words a test reads in another language; English otherwise.
const translations: Record<string, string> = {};

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return translations[value] || value;
        },
      };
    },
  };
});

import { getUsedByRowPage } from "../../../../App/FeatureSet/Dashboard/src/Components/UsedBy/UsedByWords";
import AIInsightsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/AIInsights/Insights";
import AIInsightViewPage from "../../../../App/FeatureSet/Dashboard/src/Pages/AIInsights/View/Index";
import {
  AIInsightResource,
  getAIInsightResource,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/AIInsightResource";
import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Service from "../../../Models/DatabaseModels/Service";
import AIInsightSeverity from "../../../Types/AI/AIInsightSeverity";
import AIInsightStatus from "../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../Types/AI/AIInsightType";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { RESOURCE_FACET_CATALOG_KEYS } from "../../../Types/Telemetry/ResourceFacetCatalog";
import Navigation from "../../../UI/Utils/Navigation";

const TITLE: string = "Error-log spike in checkout: 1,300 error logs";

let insight: AIInsight;

function buildInsight(about: {
  resourceType?: string | undefined;
  resourceId?: string | undefined;
  serviceId?: string | undefined;
}): AIInsight {
  const built: AIInsight = new AIInsight();
  built.id = new ObjectID(INSIGHT_ID);
  built.title = TITLE;
  built.insightType = AIInsightType.ErrorLogSpike;
  built.severity = AIInsightSeverity.High;
  built.status = AIInsightStatus.ActionRequired;
  built.serviceName = "checkout";
  built.occurrenceCount = 2;
  built.lastSeenAt = new Date("2026-10-24T09:00:00.000Z");

  if (about.resourceType) {
    built.resourceType = about.resourceType;
  }
  if (about.resourceId) {
    built.resourceId = new ObjectID(about.resourceId);
  }
  if (about.serviceId) {
    built.telemetryServiceId = new ObjectID(about.serviceId);
  }

  return built;
}

// The insight as the server answers a read: the columns it was asked for.
function answer(request: ReadRequest): AIInsight {
  const answered: AIInsight = new AIInsight();
  answered.id = insight.id;

  for (const column of Object.keys(request.select || {})) {
    answered.setValue(column, insight.getValue(column));
  }

  return answered;
}

beforeEach(() => {
  insight = buildInsight({
    resourceType: "ProxmoxCluster",
    resourceId: RESOURCE_ID,
  });

  getItemMock.mockImplementation(answer);
  getListMock.mockImplementation((request: ReadRequest): Array<unknown> => {
    // What waits behind the insight: nothing does here.
    if (request.query?.["evidence"]) {
      return [];
    }

    if (request.modelType === AIInsight) {
      return [answer(request)];
    }

    if (request.modelType === Service) {
      const service: Service = new Service();
      service.id = new ObjectID(SERVICE_ID);
      service.name = "checkout";
      return [service];
    }

    return [];
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();

  for (const key of Object.keys(translations)) {
    delete translations[key];
  }
});

async function renderPage(): Promise<void> {
  await act(async () => {
    render(
      <MemoryRouter>
        <AIInsightViewPage
          pageRoute={new Route("/")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );
  });

  await screen.findByText(TITLE);
}

// The first of the page's details: what the insight is about.
function subject(): { kind: string; name: string; opens: string | null } {
  const fact: HTMLElement = screen.getAllByTestId("insight-fact")[0]!;
  const value: HTMLElement = within(fact).getByTestId("insight-fact-value");

  return {
    kind: fact.querySelector("dt")?.textContent || "",
    name: value.textContent || "",
    opens: value.querySelector("a")?.getAttribute("href") || null,
  };
}

function filtersOf(route: string): unknown {
  return JSON.parse(
    new URLSearchParams(route.substring(route.indexOf("?") + 1)).get(
      "filters",
    ) || "null",
  );
}

describe("the page of an insight about a cluster", () => {
  test("names its kind and opens the cluster, not the service of the same name", async () => {
    await renderPage();

    expect(subject()).toEqual({
      kind: "Proxmox cluster",
      name: "checkout",
      opens: expect.stringMatching(
        new RegExp(`/proxmox/${RESOURCE_ID}$`, "u"),
      ) as unknown,
    });
    expect(screen.queryByText("Service")).not.toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain(SERVICE_ID);
  });

  test("its explorer opens on the cluster's logs", async () => {
    const navigate: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {
        return undefined;
      });

    await renderPage();
    fireEvent.click(
      await screen.findByRole("button", { name: "Investigate in Logs" }),
    );

    expect(filtersOf(String(navigate.mock.calls[0]![0]))).toEqual([
      ["severityText", ["Error", "Fatal"]],
      ["proxmoxClusterId", [RESOURCE_ID]],
    ]);
  });

  test("the kind is a label of its own in the reader's language: it starts with a capital", async () => {
    translations["Proxmox cluster"] = "clúster de Proxmox";

    await renderPage();

    expect(subject().kind).toBe("Clúster de Proxmox");
  });
});

describe("the page of an insight about a service", () => {
  test("says Service and opens the service", async () => {
    insight = buildInsight({
      resourceType: "Service",
      resourceId: SERVICE_ID,
      serviceId: SERVICE_ID,
    });

    await renderPage();

    expect(subject()).toEqual({
      kind: "Service",
      name: expect.stringContaining("checkout") as unknown,
      opens: expect.stringMatching(
        new RegExp(`/service/${SERVICE_ID}$`, "u"),
      ) as unknown,
    });
  });

  test("a name whose kind the insight does not say opens nothing", async () => {
    insight = buildInsight({});

    await renderPage();

    expect(subject()).toEqual({
      kind: "Resource",
      name: "checkout",
      opens: null,
    });
  });
});

describe("the inbox", () => {
  test("a row's explorer link opens on the cluster's logs", async () => {
    await act(async () => {
      render(
        <MemoryRouter>
          <AIInsightsPage
            pageRoute={new Route("/")}
            currentProject={null}
            hasPaymentMethod={true}
          />
        </MemoryRouter>,
      );
    });

    const link: HTMLElement = await screen.findByTitle("Investigate in Logs");

    expect(filtersOf(link.getAttribute("href") || "")).toEqual([
      ["severityText", ["Error", "Fatal"]],
      ["proxmoxClusterId", [RESOURCE_ID]],
    ]);
  });
});

describe("what an insight can be about", () => {
  // Every kind the model's own rule knows, by its table.
  const kinds: Array<string> = new AIInsight()
    .ownedThrough!.parentModels.map((parent: unknown): string => {
      return (
        new (parent as { new (): DatabaseBaseModel })().tableName?.toString() ||
        ""
      );
    })
    .filter((kind: string): boolean => {
      return kind !== "Service";
    });

  test("every kind but a service is named and opens a page", () => {
    expect(kinds.length).toBeGreaterThan(20);

    for (const kind of kinds) {
      const resource: AIInsightResource | null = getAIInsightResource({
        resourceType: kind,
        resourceId: RESOURCE_ID,
      });

      expect([kind, resource?.name]).toEqual([kind, expect.any(String)]);
      expect([kind, getUsedByRowPage(resource!.kind)]).toEqual([
        kind,
        expect.any(String),
      ]);
    }
  });

  test("every filter the explorers have for a resource is one of a kind", () => {
    const facetKeys: Array<string> = kinds
      .map((kind: string): string | undefined => {
        return getAIInsightResource({
          resourceType: kind,
          resourceId: RESOURCE_ID,
        })?.facetKey;
      })
      .filter((facetKey: string | undefined): facetKey is string => {
        return Boolean(facetKey);
      });

    expect(facetKeys.sort()).toEqual([...RESOURCE_FACET_CATALOG_KEYS].sort());
  });

  test("a service, the project itself and what says no kind are none of these", () => {
    for (const resourceType of ["Service", "Project", "", undefined]) {
      expect(
        getAIInsightResource({ resourceType, resourceId: RESOURCE_ID }),
      ).toBeNull();
    }

    expect(getAIInsightResource({ resourceType: "Host" })).toBeNull();
  });
});
