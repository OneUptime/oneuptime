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
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import Route from "../../../Types/API/Route";
import {
  DataObservabilityStoragePathsRequest,
  DataObservabilityStoragePathStore,
} from "../../../Types/DataObservability/DataObservabilityApiTypes";
import ObjectID from "../../../Types/ObjectID";
import { EMPTY_TABLE_CLEAR_FILTERS_TEST_ID } from "../../../UI/Components/Table/TableEmptyStateBuilders";
import DataObservabilityApi from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataObservabilityApi";
import DataObservabilityStoragePathsPage, {
  STORAGE_PATHS_PAGINATION_TEST_ID,
  STORAGE_PATHS_SEARCH_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/StoragePaths";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
        i18n: { language: "en" },
      };
    },
  };
});

// What watching a path costs is read and tested on its own.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/WatchedTablesCost",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

jest.setTimeout(60000);

/*
 * STORAGE PATHS: EVERY BUCKET OF A PROJECT IS REACHED (#18863).
 *
 * The page lists the buckets by name. The server searches and pages them, so
 * a bucket is found, and given its paths, however many there are. A list that
 * fits at a glance shows neither the search nor the pages.
 */

const pageProps: PageComponentProps = {
  pageRoute: new Route("/dashboard/data-observability/storage-paths"),
  currentProject: null,
  hasPaymentMethod: false,
} as unknown as PageComponentProps;

function bucket(index: number): DataObservabilityStoragePathStore {
  return {
    dataStoreId: `10000000-0000-4000-8000-${String(index).padStart(12, "0")}`,
    name: `bucket-${String(index).padStart(3, "0")}`,
    kind: "AWS S3 Bucket",
    watchedPaths: "",
    status: null,
    message: null,
    collectedAt: null,
  };
}

let buckets: Array<DataObservabilityStoragePathStore>;
let requests: Array<DataObservabilityStoragePathsRequest>;

beforeEach(() => {
  requests = [];
  buckets = Array.from(
    { length: 60 },
    (_: unknown, index: number): DataObservabilityStoragePathStore => {
      return bucket(index + 1);
    },
  );

  jest
    .spyOn(DataObservabilityApi, "getStoragePaths")
    .mockImplementation(
      async (request: DataObservabilityStoragePathsRequest) => {
        requests.push(request);

        const found: Array<DataObservabilityStoragePathStore> = buckets.filter(
          (store: DataObservabilityStoragePathStore): boolean => {
            return store.name.includes(request.search || "");
          },
        );
        const skip: number = request.skip || 0;

        return {
          stores: found.slice(skip, skip + (request.limit || 500)),
          count: found.length,
        };
      },
    );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function openPage(): Promise<void> {
  await act(async () => {
    render(
      <MemoryRouter>
        <DataObservabilityStoragePathsPage {...pageProps} />
      </MemoryRouter>,
    );
  });
}

function shownBuckets(): Array<string> {
  return screen
    .queryAllByText(/^bucket-\d+$/)
    .map((element: HTMLElement): string => {
      return element.textContent || "";
    });
}

function searchFor(text: string): void {
  fireEvent.change(screen.getByTestId(STORAGE_PATHS_SEARCH_TEST_ID), {
    target: { value: text },
  });
}

describe("a list that fits at a glance", () => {
  test("shows its buckets, without a search or pages", async () => {
    buckets = buckets.slice(0, 10);

    await openPage();

    expect(shownBuckets()).toHaveLength(10);
    expect(requests).toEqual([{ skip: 0, limit: 25 }]);
    expect(screen.queryByTestId(STORAGE_PATHS_SEARCH_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(STORAGE_PATHS_PAGINATION_TEST_ID)).toBeNull();
  });

  test("with no bucket at all, says where buckets come from", async () => {
    buckets = [];

    await openPage();

    expect(
      screen.getByText(
        "No bucket found yet. Connect a cloud account, and its buckets show up here within a day.",
      ),
    ).toBeInTheDocument();
  });
});

describe("a longer list", () => {
  test("shows a page at a time, and the next one on request", async () => {
    await openPage();

    expect(shownBuckets()).toHaveLength(25);
    expect(
      screen.getByTestId(STORAGE_PATHS_PAGINATION_TEST_ID),
    ).toHaveTextContent("60");

    fireEvent.click(screen.getByRole("button", { name: "Go to next page" }));

    await waitFor(() => {
      expect(shownBuckets()[0]).toBe("bucket-026");
    });

    expect(requests[1]).toEqual({ skip: 25, limit: 25 });
  });

  test("finds a bucket of a later page by its name, from the first page of what matches", async () => {
    await openPage();

    fireEvent.click(screen.getByRole("button", { name: "Go to next page" }));

    await waitFor(() => {
      expect(requests).toHaveLength(2);
    });

    searchFor(" bucket-059 ");

    await waitFor(() => {
      expect(shownBuckets()).toEqual(["bucket-059"]);
    });

    expect(requests[2]).toEqual({ search: "bucket-059", skip: 0, limit: 25 });

    // Its paths are saved, and the list still shows what was searched for.
    const saved: Array<string> = [];

    jest
      .spyOn(DataObservabilityApi, "saveStoragePaths")
      .mockImplementation(async (dataStoreId: ObjectID): Promise<void> => {
        saved.push(dataStoreId.toString());
      });

    fireEvent.click(screen.getByRole("button", { name: "Edit Paths" }));
    fireEvent.click(await screen.findByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(requests).toHaveLength(4);
    });

    expect(saved).toEqual([bucket(59).dataStoreId]);
    expect(requests[3]).toEqual({ search: "bucket-059", skip: 0, limit: 25 });
  });

  test("says that nothing matches, and shows every bucket again once the search is cleared", async () => {
    await openPage();

    searchFor("orders");

    expect(
      await screen.findByTestId("data-observability-storage-paths-no-match"),
    ).toHaveTextContent("No bucket matches your search");
    expect(screen.queryByTestId(STORAGE_PATHS_PAGINATION_TEST_ID)).toBeNull();

    fireEvent.click(screen.getByTestId(EMPTY_TABLE_CLEAR_FILTERS_TEST_ID));

    await waitFor(() => {
      expect(shownBuckets()).toHaveLength(25);
    });

    expect(requests[2]).toEqual({ skip: 0, limit: 25 });
  });
});
