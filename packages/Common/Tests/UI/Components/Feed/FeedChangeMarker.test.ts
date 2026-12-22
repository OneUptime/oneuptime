import { afterEach, describe, expect, jest, test } from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../../MockType";

/*
 * #12431: WHETHER A FEED HAS CHANGED, IN A FEW BYTES.
 *
 * getFeedChangeMarker asks for the feed's newest row - its id alone - under
 * the query the feed's window is read with, and answers with the feed's row
 * count and that id. A live feed compares answers and reads its window only
 * when the answer is new (useFeedItems).
 */

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
    },
  };
});

import getFeedChangeMarker from "../../../../UI/Components/Feed/FeedChangeMarker";
import IncidentFeed, {
  IncidentFeedEventType,
} from "../../../../Models/DatabaseModels/IncidentFeed";
import Includes from "../../../../Types/BaseDatabase/Includes";
import Query from "../../../../Types/BaseDatabase/Query";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../../Types/ObjectID";

const INCIDENT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const NEWEST_ROW_ID: string = "33333333-3333-4333-8333-333333333333";

function rowWithId(id: string): IncidentFeed {
  const row: IncidentFeed = new IncidentFeed();
  row._id = id;
  return row;
}

afterEach(() => {
  getListMock.mockReset();
});

describe("getFeedChangeMarker", () => {
  test("asks for the newest row's id alone, under the feed's own query, filter included", async () => {
    getListMock.mockResolvedValue({ data: [], count: 0 } as never);
    const query: Query<IncidentFeed> = {
      incidentId: INCIDENT_ID,
      incidentFeedEventType: new Includes([
        IncidentFeedEventType.PublicNote,
      ]) as never,
    };

    await getFeedChangeMarker<IncidentFeed>({
      modelType: IncidentFeed,
      query: query,
    });

    expect(getListMock).toHaveBeenCalledTimes(1);
    expect(getListMock.mock.calls[0]![0]).toEqual({
      modelType: IncidentFeed,
      query: query,
      select: { _id: true },
      // The last created first, rows created together in the same order each time.
      sort: {
        createdAt: SortOrder.Descending,
        _id: SortOrder.Descending,
      },
      skip: 0,
      limit: 1,
    });
  });

  test("answers with the feed's row count and its newest row's id", async () => {
    getListMock.mockResolvedValue({
      data: [rowWithId(NEWEST_ROW_ID)],
      count: 57,
    } as never);

    await expect(
      getFeedChangeMarker<IncidentFeed>({
        modelType: IncidentFeed,
        query: { incidentId: INCIDENT_ID },
      }),
    ).resolves.toBe(`57|${NEWEST_ROW_ID}`);
  });

  test("an empty feed has a marker too", async () => {
    getListMock.mockResolvedValue({ data: [], count: 0 } as never);

    await expect(
      getFeedChangeMarker<IncidentFeed>({
        modelType: IncidentFeed,
        query: { incidentId: INCIDENT_ID },
      }),
    ).resolves.toBe("0|");
  });

  test("a row added, or one taken away, changes the marker", async () => {
    const markerOf: (data: {
      rows: Array<string>;
      count: number;
    }) => Promise<string> = async (data: {
      rows: Array<string>;
      count: number;
    }): Promise<string> => {
      getListMock.mockResolvedValueOnce({
        data: data.rows.map(rowWithId),
        count: data.count,
      } as never);

      return getFeedChangeMarker<IncidentFeed>({
        modelType: IncidentFeed,
        query: { incidentId: INCIDENT_ID },
      });
    };

    const before: string = await markerOf({ rows: [NEWEST_ROW_ID], count: 3 });
    const added: string = await markerOf({
      rows: ["44444444-4444-4444-8444-444444444444"],
      count: 4,
    });
    const takenAway: string = await markerOf({
      rows: [NEWEST_ROW_ID],
      count: 2,
    });
    // A row added and an older one taken away between two looks.
    const addedAndTakenAway: string = await markerOf({
      rows: ["55555555-5555-4555-8555-555555555555"],
      count: 3,
    });

    expect(new Set([before, added, takenAway, addedAndTakenAway]).size).toBe(4);
    await expect(markerOf({ rows: [NEWEST_ROW_ID], count: 3 })).resolves.toBe(
      before,
    );
  });

  test("a failed read fails the marker: the feed keeps what is on show", async () => {
    getListMock.mockRejectedValue(new Error("Network error") as never);

    await expect(
      getFeedChangeMarker<IncidentFeed>({
        modelType: IncidentFeed,
        query: { incidentId: INCIDENT_ID },
      }),
    ).rejects.toThrow("Network error");
  });
});
