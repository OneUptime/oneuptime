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
import * as React from "react";
import Includes from "../../../Types/BaseDatabase/Includes";
import ObjectID from "../../../Types/ObjectID";
import Query from "../../../Types/BaseDatabase/Query";
import Service from "../../../Models/DatabaseModels/Service";
import { ServiceOperationalStatus } from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/OperationalOverlay";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Services catalog live Health column & "Needs attention" quick filter (#11997).
 * Verifies one batched operational status lookup (no N+1), Pill rendering for
 * Healthy / active incidents / active alerts, and one-click filtering to
 * degraded/impacted services.
 */

const fetchOperationalStatusesMock: MockFunction = getJestMockFunction();

interface CapturedColumn {
  id?: string;
  title: string;
  getElement?: (item: Service) => React.ReactElement;
  getExportValue?: (item: Service) => string;
}

interface CapturedTableProps {
  columns: Array<CapturedColumn>;
  topContent?: React.ReactElement;
  query: Query<Service>;
  emptyState: {
    isFiltered?: boolean;
    onClearFilters?: () => void;
  };
  onFetchSuccess?: (data: Array<Service>) => void;
}

let lastTableProps: CapturedTableProps | null = null;
let mockRows: Array<Service> = [];

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Topology/OperationalOverlay",
  () => {
    return {
      __esModule: true,
      fetchServiceOperationalStatuses: (...args: Array<unknown>) => {
        return fetchOperationalStatusesMock(...args);
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ProductOnboarding/UseProductFirstRun",
  () => {
    return {
      __esModule: true,
      default: () => {
        return {
          isFirstRun: false,
          refreshToken: false,
          showCreateForm: false,
          startButton: undefined,
          onRecordCreated: () => {},
          getTopContent: (content: React.ReactElement) => {
            return content;
          },
          getEmptyState: (opts: unknown) => {
            return opts;
          },
        };
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/useResourceOwners",
  () => {
    return {
      __esModule: true,
      default: () => {
        return {
          getOwnersForResource: () => {
            return [];
          },
          isLoadingOwners: false,
          onResourcesFetched: () => {},
          filterBar: <div data-testid="mock-filter-bar" />,
          emptyState: {},
          mergeFiltersIntoQuery: (base: Query<Service>) => {
            return base;
          },
          facetSaveState: {},
          restoreFacetState: () => {},
        };
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/CustomFields/useCustomFieldFacets",
  () => {
    return {
      __esModule: true,
      default: () => {
        return { facets: [], isLoading: false };
      },
    };
  },
);

jest.mock("../../../UI/Components/BulkUpdate/BulkLabelActions", () => {
  return {
    __esModule: true,
    default: () => {
      return { bulkActions: [], modals: null };
    },
  };
});

jest.mock("../../../UI/Components/BulkUpdate/BulkOwnerActions", () => {
  return {
    __esModule: true,
    default: () => {
      return { bulkActions: [], modals: null };
    },
  };
});

jest.mock("../../../UI/Components/BulkUpdate/BulkArchiveActions", () => {
  return {
    __esModule: true,
    default: () => {
      return { archiveBulkActions: [], archiveRowActions: [] };
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: CapturedTableProps): React.ReactElement => {
      lastTableProps = props;
      const healthColumn: CapturedColumn | undefined = props.columns.find(
        (col: CapturedColumn) => {
          return col.title === "Health";
        },
      );
      return (
        <div data-testid="mock-model-table">
          <div data-testid="mock-top-content">{props.topContent}</div>
          <div data-testid="mock-rows">
            {mockRows.map((service: Service): React.ReactElement => {
              return (
                <div
                  key={service._id?.toString()}
                  data-testid={`service-row-${service.name}`}
                >
                  {healthColumn?.getElement
                    ? healthColumn.getElement(service)
                    : null}
                </div>
              );
            })}
          </div>
        </div>
      );
    },
  };
});

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      getCurrentRoute: () => {
        return "/dashboard/project/service";
      },
      navigate: () => {},
    },
  };
});

import ServicesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Service/Services";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";

const PAGE_PROPS: PageComponentProps = {} as PageComponentProps;

function makeService(id: string, name: string): Service {
  const service: Service = new Service();
  service._id = id;
  service.name = name;
  return service;
}

const CHECKOUT_ID: string = "10000000-0000-4000-8000-000000000001";
const PAYMENTS_ID: string = "10000000-0000-4000-8000-000000000002";
const AUTH_ID: string = "10000000-0000-4000-8000-000000000003";

describe("ServicesPage live Health column & Needs attention filter", () => {
  beforeEach(() => {
    lastTableProps = null;
    mockRows = [
      makeService(CHECKOUT_ID, "checkout-api"),
      makeService(PAYMENTS_ID, "payments-api"),
      makeService(AUTH_ID, "auth-api"),
    ];
    fetchOperationalStatusesMock.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  test("batches operational health in a single call and renders Healthy / incident / alert Pills", async () => {
    const statusMap: Map<string, ServiceOperationalStatus> = new Map([
      [
        "checkout-api",
        {
          serviceId: CHECKOUT_ID,
          activeIncidentCount: 2,
          worstIncidentSeverityName: "Critical",
          worstIncidentSeverityColor: "#dc2626",
          incidents: [],
          activeAlertCount: 1,
          worstAlertSeverityName: "Warning",
          worstAlertSeverityColor: "#f59e0b",
          alerts: [],
        },
      ],
      [
        "payments-api",
        {
          serviceId: PAYMENTS_ID,
          activeIncidentCount: 0,
          worstIncidentSeverityName: null,
          worstIncidentSeverityColor: null,
          incidents: [],
          activeAlertCount: 3,
          worstAlertSeverityName: "Warning",
          worstAlertSeverityColor: "#f59e0b",
          alerts: [],
        },
      ],
    ]);
    fetchOperationalStatusesMock.mockResolvedValue(statusMap as never);

    render(<ServicesPage {...PAGE_PROPS} />);

    // Trigger onFetchSuccess with all 3 visible services
    await act(async () => {
      lastTableProps?.onFetchSuccess?.(mockRows);
    });

    await waitFor(() => {
      expect(
        within(screen.getByTestId("service-row-checkout-api")).getByTestId(
          "service-health-incidents",
        ),
      ).toHaveTextContent("2 active incidents");
    });

    // Exactly ONE batched lookup for all 3 services (no N+1)
    expect(fetchOperationalStatusesMock).toHaveBeenCalledTimes(1);
    expect(fetchOperationalStatusesMock).toHaveBeenCalledWith([
      "checkout-api",
      "payments-api",
      "auth-api",
    ]);

    // checkout-api has both incidents and alerts Pills
    expect(
      within(screen.getByTestId("service-row-checkout-api")).getByTestId(
        "service-health-alerts",
      ),
    ).toHaveTextContent("1 active alert");

    // payments-api has alerts Pill only
    expect(
      within(screen.getByTestId("service-row-payments-api")).getByTestId(
        "service-health-alerts",
      ),
    ).toHaveTextContent("3 active alerts");

    // auth-api has neither incidents nor alerts -> Healthy Pill
    expect(
      within(screen.getByTestId("service-row-auth-api")).getByTestId(
        "service-health-healthy",
      ),
    ).toHaveTextContent("Healthy");

    // Needs attention chip reports 2 impacted services
    expect(
      screen.getByTestId("services-needs-attention-count"),
    ).toHaveTextContent("2");
  });

  test("toggling Needs attention filters the table query to impacted services only and restores on clear", async () => {
    const statusMap: Map<string, ServiceOperationalStatus> = new Map([
      [
        "checkout-api",
        {
          serviceId: CHECKOUT_ID,
          activeIncidentCount: 1,
          worstIncidentSeverityName: "Critical",
          worstIncidentSeverityColor: "#dc2626",
          incidents: [],
          activeAlertCount: 0,
          worstAlertSeverityName: null,
          worstAlertSeverityColor: null,
          alerts: [],
        },
      ],
    ]);
    fetchOperationalStatusesMock.mockResolvedValue(statusMap as never);

    render(<ServicesPage {...PAGE_PROPS} />);
    await act(async () => {
      lastTableProps?.onFetchSuccess?.(mockRows);
    });

    await waitFor(() => {
      expect(
        screen.getByTestId("services-needs-attention-count"),
      ).toHaveTextContent("1");
    });

    const filterButton: HTMLElement = screen.getByTestId(
      "services-needs-attention-filter",
    );
    expect(filterButton).toHaveAttribute("aria-pressed", "false");
    expect(lastTableProps?.query).toEqual({ isArchived: false });

    // Click "Needs attention" -> filters query by impacted service IDs
    fireEvent.click(filterButton);
    expect(filterButton).toHaveAttribute("aria-pressed", "true");
    const filteredIds: Includes = lastTableProps?.query._id as Includes;
    expect(filteredIds).toBeInstanceOf(Includes);
    expect(
      (filteredIds.values as Array<ObjectID>).map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([CHECKOUT_ID]);
    expect(lastTableProps?.emptyState.isFiltered).toBe(true);

    // Clear via emptyState.onClearFilters resets the toggle
    act(() => {
      lastTableProps?.emptyState.onClearFilters?.();
    });
    expect(filterButton).toHaveAttribute("aria-pressed", "false");
    expect(lastTableProps?.query).toEqual({ isArchived: false });
  });
});
