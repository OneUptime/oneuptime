import "@testing-library/jest-dom";
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render } from "@testing-library/react";

/*
 * #12431: THE LIVE FEEDS ASK WHETHER THEY CHANGED.
 *
 * An open incident's, alert's or episode's feed is live: it looked for news
 * every 20 seconds by reading its whole window again, both markdown bodies
 * of every row, when nothing had happened. Each of the four now hands
 * useFeedItems a change marker read under its window's own query - the
 * resource, and the reader's event type filter - so a poll that finds
 * nothing new is one row's id and a count.
 *
 * The REAL feeds, with only the network (ModelAPI), the markdown-rendering
 * FeedItem, Icon and the note and runbook modals stubbed, as in
 * FeedFilterSortIntegration.
 */

interface FeedListRequest {
  modelType: { new (): DatabaseBaseModel };
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  skip: number;
  limit: number;
  sort: Record<string, unknown>;
}

const mockGetListCalls: Array<FeedListRequest> = [];
// What the server answers a marker with: the feed's count and newest row.
let mockFeedCount: number = 1;
let mockNewestRowId: string = "90000000-0000-4000-8000-000000000001";

// A marker's read asks for the newest row's id alone.
function isMarkerRequest(request: FeedListRequest): boolean {
  return (
    Object.keys(request.select).length === 1 && request.select["_id"] === true
  );
}

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (request: FeedListRequest): Promise<unknown> => {
        mockGetListCalls.push(request);

        if (isMarkerRequest(request)) {
          const newest: DatabaseBaseModel = new request.modelType();
          newest._id = mockNewestRowId;
          return Promise.resolve({ data: [newest], count: mockFeedCount });
        }

        return Promise.resolve({ data: [], count: 0 });
      },
    },
  };
});

jest.mock("../../../UI/Components/Feed/FeedItem", () => {
  return {
    __esModule: true,
    default: (): React.ReactElement => {
      return React.createElement("li", { "data-testid": "feed-item" });
    },
  };
});

jest.mock("../../../UI/Components/Icon/Icon", () => {
  const actualIconModule: Record<string, unknown> = jest.requireActual(
    "../../../UI/Components/Icon/Icon",
  ) as Record<string, unknown>;

  return {
    ...actualIconModule,
    __esModule: true,
    default: (props: { icon: string }): React.ReactElement => {
      return React.createElement("span", {
        "data-testid": "mock-icon",
        "data-icon": props.icon,
      });
    },
  };
});

jest.mock("../../../UI/Components/ModelFormModal/ModelFormModal", () => {
  return {
    __esModule: true,
    default: (): null => {
      return null;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Runbook/RunbookPicker",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

import IncidentFeedElement from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentFeed";
import AlertFeedElement from "../../../../App/FeatureSet/Dashboard/src/Components/Alert/AlertFeed";
import IncidentEpisodeFeedElement from "../../../../App/FeatureSet/Dashboard/src/Components/IncidentEpisode/IncidentEpisodeFeed";
import AlertEpisodeFeedElement from "../../../../App/FeatureSet/Dashboard/src/Components/AlertEpisode/AlertEpisodeFeed";
import { EventStanding } from "../../../../App/FeatureSet/Dashboard/src/Utils/EventDuration";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentFeed from "../../../Models/DatabaseModels/IncidentFeed";
import AlertFeed from "../../../Models/DatabaseModels/AlertFeed";
import IncidentEpisodeFeed from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import AlertEpisodeFeed from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../Types/ObjectID";
import { DEFAULT_FEED_LIVE_POLL_INTERVAL_IN_MS } from "../../../UI/Components/Feed/useFeedItems";

interface LiveFeedCase {
  name: string;
  modelType: { new (): DatabaseBaseModel };
  resourceKey: string;
  resourceId: ObjectID;
  render: (standing: EventStanding) => React.ReactElement;
}

const LIVE_FEED_CASES: Array<LiveFeedCase> = [
  {
    name: "IncidentFeed",
    modelType: IncidentFeed,
    resourceKey: "incidentId",
    resourceId: new ObjectID("22222222-2222-4222-8222-222222222222"),
    render: (standing: EventStanding): React.ReactElement => {
      return (
        <IncidentFeedElement
          incidentId={new ObjectID("22222222-2222-4222-8222-222222222222")}
          standing={standing}
        />
      );
    },
  },
  {
    name: "AlertFeed",
    modelType: AlertFeed,
    resourceKey: "alertId",
    resourceId: new ObjectID("33333333-3333-4333-8333-333333333333"),
    render: (standing: EventStanding): React.ReactElement => {
      return (
        <AlertFeedElement
          alertId={new ObjectID("33333333-3333-4333-8333-333333333333")}
          standing={standing}
        />
      );
    },
  },
  {
    name: "IncidentEpisodeFeed",
    modelType: IncidentEpisodeFeed,
    resourceKey: "incidentEpisodeId",
    resourceId: new ObjectID("44444444-4444-4444-8444-444444444444"),
    render: (standing: EventStanding): React.ReactElement => {
      return (
        <IncidentEpisodeFeedElement
          incidentEpisodeId={
            new ObjectID("44444444-4444-4444-8444-444444444444")
          }
          standing={standing}
        />
      );
    },
  },
  {
    name: "AlertEpisodeFeed",
    modelType: AlertEpisodeFeed,
    resourceKey: "alertEpisodeId",
    resourceId: new ObjectID("55555555-5555-4555-8555-555555555555"),
    render: (standing: EventStanding): React.ReactElement => {
      return (
        <AlertEpisodeFeedElement
          alertEpisodeId={new ObjectID("55555555-5555-4555-8555-555555555555")}
          standing={standing}
        />
      );
    },
  },
];

async function settle(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 20; i++) {
      await Promise.resolve();
    }
  });
}

async function poll(): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(DEFAULT_FEED_LIVE_POLL_INTERVAL_IN_MS);
  });
  await settle();
}

function windowReads(): Array<FeedListRequest> {
  return mockGetListCalls.filter((request: FeedListRequest): boolean => {
    return !isMarkerRequest(request);
  });
}

function markerReads(): Array<FeedListRequest> {
  return mockGetListCalls.filter(isMarkerRequest);
}

beforeEach(() => {
  jest.useFakeTimers();
  mockGetListCalls.length = 0;
  mockFeedCount = 1;
  mockNewestRowId = "90000000-0000-4000-8000-000000000001";
  window.localStorage.clear();
});

afterEach(() => {
  cleanup();
  jest.clearAllTimers();
  jest.useRealTimers();
  window.localStorage.clear();
});

describe.each(LIVE_FEED_CASES)("$name", (feedCase: LiveFeedCase) => {
  test("an open record's feed polls its marker, read under its window's own query, and reads the window again only once the marker moves", async () => {
    render(feedCase.render(EventStanding.Open));
    await settle();

    expect(windowReads()).toHaveLength(1);
    const windowRead: FeedListRequest = windowReads()[0]!;
    // The window carries the markdown the marker leaves out.
    expect(windowRead.select["moreInformationInMarkdown"]).toBe(true);
    expect(windowRead.query[feedCase.resourceKey]).toEqual(feedCase.resourceId);

    // The first poll: the marker, and the window once more.
    await poll();

    expect(markerReads()).toHaveLength(1);
    expect(windowReads()).toHaveLength(2);
    expect(markerReads()[0]).toEqual({
      modelType: feedCase.modelType,
      query: windowRead.query,
      select: { _id: true },
      sort: { createdAt: SortOrder.Descending, _id: SortOrder.Descending },
      skip: 0,
      limit: 1,
    });

    // Nothing new: the polls ask the marker alone.
    await poll();
    await poll();

    expect(markerReads()).toHaveLength(3);
    expect(windowReads()).toHaveLength(2);

    // A row is added: the next poll reads the window.
    mockFeedCount = 2;
    mockNewestRowId = "90000000-0000-4000-8000-000000000002";
    await poll();

    expect(markerReads()).toHaveLength(4);
    expect(windowReads()).toHaveLength(3);
    expect(windowReads()[2]!.query).toEqual(windowRead.query);
  });

  test("an acknowledged record's feed is live too", async () => {
    render(feedCase.render(EventStanding.Acknowledged));
    await settle();
    await poll();
    await poll();

    expect(markerReads()).toHaveLength(2);
    expect(windowReads()).toHaveLength(2);
  });

  test("a resolved record's feed is not live: nothing is asked after its first read", async () => {
    render(feedCase.render(EventStanding.Resolved));
    await settle();
    await poll();
    await poll();
    await poll();

    expect(markerReads()).toHaveLength(0);
    expect(windowReads()).toHaveLength(1);
  });
});
