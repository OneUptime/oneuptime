import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A DATA SECURITY ISSUE'S LINKED PULL REQUESTS, AS THEY HAPPEN (#11290).
 *
 * The issue's How to Fix card read its links when it was drawn, and again
 * only after its reader's own action: a pull request a colleague linked,
 * or one that merged or reached production meanwhile, showed only after a
 * reload, although the links announce their changes. Now the card hears
 * them on the live connection the Dashboard keeps open, and reads the
 * issue's links again, as its reader:
 *
 *   - a colleague's link, its merge, its deploy and production's verdict
 *     show as they happen, and a link a colleague takes off goes;
 *   - a link that now stands elsewhere - merged, closed, a new verdict -
 *     has the page read the issue again, since the verdict may resolve it;
 *   - what the card draws is only ever its own read: a change heard names
 *     nothing but a link's id, and a reader whose read is refused sees
 *     nothing, before or after it;
 *   - a change of another issue's link is not read for; an older read that
 *     answers late is let go; leaving the page stops listening, and a page
 *     drawn with no live connection open opens none.
 *
 * Who the server tells at all - only the people whose read finds the link
 * - is DataSecurityIssuePullRequestLivePostgres.test.ts's, on a real
 * Postgres.
 */

const getListMock: MockFunction = getJestMockFunction();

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

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      create: jest.fn(),
      deleteItem: jest.fn(),
    },
  };
});

import IssueLinkedPullRequests from "../../../../App/FeatureSet/Dashboard/src/Components/DataSecurity/IssueLinkedPullRequests";
import { ISSUE_LINKED_PULL_REQUESTS_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/DataSecurity/IssueLinkedPullRequestsCopy";
import {
  LINKED_PULL_REQUEST_LIVE_EVENTS,
  LINKED_PULL_REQUEST_SELECT,
  getLinkedPullRequestId,
  hasLinkedPullRequestMoved,
  isHeardLinkChangeForCard,
} from "../../../../App/FeatureSet/Dashboard/src/Components/DataSecurity/IssueLinkedPullRequestsModel";
import DataSecurityIssuePullRequest from "../../../Models/DatabaseModels/DataSecurityIssuePullRequest";
import User from "../../../Models/DatabaseModels/User";
import FixProductionCheck from "../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../Types/AI/FixProductionStatus";
import URL from "../../../Types/API/URL";
import PullRequestState from "../../../Types/CodeRepository/PullRequestState";
import { LINKED_FIX_SHOWN_PRODUCTION_COLUMNS } from "../../../Types/DataSecurity/DataSecurityIssuePullRequestLink";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import { setOpenLiveConnection } from "../../../UI/Utils/LiveConnection";
import PermissionUtil from "../../../UI/Utils/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import UserUtil from "../../../UI/Utils/User";

const PROJECT_ID: string = "8d8d8d8d-1111-4111-8111-111111111111";
const ISSUE_ID: string = "8d8d8d8d-2222-4222-8222-222222222222";
const LINK_ID: string = "8d8d8d8d-3333-4333-8333-333333333333";
const SECOND_LINK_ID: string = "8d8d8d8d-3333-4333-8333-444444444444";
// A link of another issue in the same project.
const OTHER_ISSUES_LINK_ID: string = "8d8d8d8d-3333-4333-8333-555555555555";
const ADDRESS: string = "https://github.com/acme/checkout/pull/482";
const MERGED_AT: Date = new Date("2026-11-20T10:00:00.000Z");
const DEPLOYED_AT: Date = new Date("2026-11-20T12:00:00.000Z");

// What the issue's links are on the server: what each read of the card gets.
let onServer: Array<DataSecurityIssuePullRequest>;

function link(
  id: string,
  overrides: Partial<DataSecurityIssuePullRequest> = {},
): DataSecurityIssuePullRequest {
  const row: DataSecurityIssuePullRequest = new DataSecurityIssuePullRequest();
  row._id = id;
  row.pullRequestUrl = URL.fromString(ADDRESS);
  row.repoOrganizationName = "acme";
  row.repoName = "checkout";
  row.pullRequestNumber = id === SECOND_LINK_ID ? 483 : 482;
  row.pullRequestState = PullRequestState.Open;
  row.productionCheck = FixProductionCheck.TelemetryLeak;
  Object.assign(row, overrides);
  return row;
}

function maya(): User {
  const user: User = new User();
  user.name = new Name("Maya Patel");
  user.email = new Email("maya@acme-corp.io");
  return user;
}

function merged(
  overrides: Partial<DataSecurityIssuePullRequest> = {},
): DataSecurityIssuePullRequest {
  return link(LINK_ID, {
    createdByUser: maya(),
    pullRequestState: PullRequestState.Merged,
    mergedAt: MERGED_AT,
    productionStatus: FixProductionStatus.AwaitingDeploy,
    productionStatusAt: MERGED_AT,
    productionSummary:
      "Merged. Waiting for a recorded deploy of the service that contains the fix.",
    ...overrides,
  });
}

/*
 * The Dashboard's live connection, as far as the card uses it: who listens
 * to what, and the server's announcements, each to the listeners of its
 * kind still listening.
 */
interface Listener {
  eventType: ModelEventType;
  modelName: string;
  tenantId: string;
  onEvent: (modelId: ObjectID) => void;
  isStopped: boolean;
}

let listeners: Array<Listener>;

const LIVE_CONNECTION: {
  listenToModelEvent: (
    request: {
      eventType: ModelEventType;
      modelType: { name: string };
      tenantId: ObjectID;
    },
    onEvent: (modelId: ObjectID) => void,
  ) => () => void;
} = {
  listenToModelEvent: (
    request: {
      eventType: ModelEventType;
      modelType: { name: string };
      tenantId: ObjectID;
    },
    onEvent: (modelId: ObjectID) => void,
  ): (() => void) => {
    const listener: Listener = {
      eventType: request.eventType,
      modelName: request.modelType.name,
      tenantId: request.tenantId.toString(),
      onEvent,
      isStopped: false,
    };

    listeners.push(listener);

    return (): void => {
      listener.isStopped = true;
    };
  },
};

// The server announcing a link's change to this reader's page.
async function serverAnnounces(
  eventType: ModelEventType,
  linkId: string,
): Promise<void> {
  await act(async () => {
    for (const listener of listeners) {
      if (
        !listener.isStopped &&
        listener.eventType === eventType &&
        listener.modelName === "DataSecurityIssuePullRequest"
      ) {
        listener.onEvent(new ObjectID(linkId));
      }
    }
  });
}

function items(): Array<HTMLElement> {
  return screen.queryAllByTestId(`${ISSUE_LINKED_PULL_REQUESTS_TEST_ID}-item`);
}

function card(
  onChanged?: () => void,
  refreshToggle: string = "first",
): React.ReactElement {
  return (
    <MemoryRouter>
      <IssueLinkedPullRequests
        issueId={new ObjectID(ISSUE_ID)}
        refreshToggle={refreshToggle}
        onChanged={onChanged}
      />
    </MemoryRouter>
  );
}

// Draws the card, once its first read is answered: what the server holds, or nothing.
async function drawCard(
  onChanged?: () => void,
  shows: number = onServer.length,
): Promise<ReturnType<typeof render>> {
  const drawn: ReturnType<typeof render> = render(card(onChanged));

  await waitFor(() => {
    expect(getListMock).toHaveBeenCalledTimes(1);
  });
  await act(async () => {
    await Promise.resolve();
  });
  await waitFor(() => {
    expect(items()).toHaveLength(shows);
  });

  return drawn;
}

beforeEach(() => {
  PermissionGate.clearPermissionPropsCache();
  onServer = [];
  listeners = [];

  setOpenLiveConnection(LIVE_CONNECTION as never);
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest.spyOn(PermissionUtil, "getAllPermissions").mockImplementation(() => {
    return [Permission.SecurityViewer];
  });
  jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(false);

  getListMock.mockReset();
  getListMock.mockImplementation(async () => {
    const data: Array<DataSecurityIssuePullRequest> = [...onServer];

    return { data, count: data.length };
  });
});

afterEach(() => {
  cleanup();
  setOpenLiveConnection(null as never);
  jest.restoreAllMocks();
});

describe("the card keeps itself current (#11290)", () => {
  test("it listens in the reader's project for every change of a link: made, changed and taken off", async () => {
    await drawCard();

    expect(
      listeners.map((listener: Listener) => {
        return [listener.eventType, listener.modelName, listener.tenantId];
      }),
    ).toEqual([
      [ModelEventType.Create, "DataSecurityIssuePullRequest", PROJECT_ID],
      [ModelEventType.Update, "DataSecurityIssuePullRequest", PROJECT_ID],
      [ModelEventType.Delete, "DataSecurityIssuePullRequest", PROJECT_ID],
    ]);
  });

  test("a colleague links a pull request: it shows at once, with who linked it, and the issue is not read again", async () => {
    const onChanged: Mock<() => void> = jest.fn<() => void>();

    await drawCard(onChanged);

    expect(items()).toHaveLength(0);

    onServer = [link(LINK_ID, { createdByUser: maya() })];
    await serverAnnounces(ModelEventType.Create, LINK_ID);

    await waitFor(() => {
      expect(items()).toHaveLength(1);
    });
    expect(items()[0]).toHaveTextContent("acme/checkout#482");
    expect(items()[0]).toHaveTextContent("Maya Patel");
    expect(items()[0]).toHaveAttribute(
      "data-pull-request-state",
      PullRequestState.Open,
    );
    expect(onChanged).not.toHaveBeenCalled();
  });

  test("its merge shows at once, and the page reads the issue again", async () => {
    const onChanged: Mock<() => void> = jest.fn<() => void>();
    onServer = [link(LINK_ID, { createdByUser: maya() })];

    await drawCard(onChanged);

    onServer = [merged()];
    await serverAnnounces(ModelEventType.Update, LINK_ID);

    await waitFor(() => {
      expect(items()[0]).toHaveAttribute(
        "data-pull-request-state",
        PullRequestState.Merged,
      );
    });
    expect(items()[0]).toHaveAttribute(
      "data-production-status",
      FixProductionStatus.AwaitingDeploy,
    );
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  test("its deploy and production's verdict show at once, and the page reads the issue again each time", async () => {
    const onChanged: Mock<() => void> = jest.fn<() => void>();
    onServer = [merged()];

    await drawCard(onChanged);

    expect(
      screen.queryByTestId(`${ISSUE_LINKED_PULL_REQUESTS_TEST_ID}-production`),
    ).not.toBeNull();

    // Shipped in 2.4.1: production is watched.
    onServer = [
      merged({
        productionStatus: FixProductionStatus.Watching,
        productionStatusAt: DEPLOYED_AT,
        productionSummary:
          "Version 2.4.1 shipped the fix, and has written none of the data since.",
        deployedAt: DEPLOYED_AT,
        deployedVersion: "2.4.1",
      }),
    ];
    await serverAnnounces(ModelEventType.Update, LINK_ID);

    await waitFor(() => {
      expect(items()[0]).toHaveAttribute(
        "data-production-status",
        FixProductionStatus.Watching,
      );
    });
    expect(
      screen.getByTestId(`${ISSUE_LINKED_PULL_REQUESTS_TEST_ID}-production`),
    ).toHaveTextContent("2.4.1");
    expect(onChanged).toHaveBeenCalledTimes(1);

    // A day of silence later: production showed the fix holds.
    onServer = [
      merged({
        productionStatus: FixProductionStatus.Verified,
        productionStatusAt: new Date(DEPLOYED_AT.getTime() + 25 * 3600000),
        productionSummary:
          "Version 2.4.1 has written none of the data in a day of the same traffic.",
        deployedAt: DEPLOYED_AT,
        deployedVersion: "2.4.1",
      }),
    ];
    await serverAnnounces(ModelEventType.Update, LINK_ID);

    await waitFor(() => {
      expect(items()[0]).toHaveAttribute(
        "data-production-status",
        FixProductionStatus.Verified,
      );
    });
    expect(onChanged).toHaveBeenCalledTimes(2);
  });

  test("a colleague takes a link off: it goes at once, and the issue is not read again", async () => {
    const onChanged: Mock<() => void> = jest.fn<() => void>();
    onServer = [link(LINK_ID), link(SECOND_LINK_ID)];

    await drawCard(onChanged);

    expect(items()).toHaveLength(2);

    onServer = [link(LINK_ID)];
    await serverAnnounces(ModelEventType.Delete, SECOND_LINK_ID);

    await waitFor(() => {
      expect(items()).toHaveLength(1);
    });
    expect(items()[0]).toHaveTextContent("acme/checkout#482");
    expect(onChanged).not.toHaveBeenCalled();
  });

  test("a change of another issue's link is not read for; a link made elsewhere is read for, and changes nothing here", async () => {
    const onChanged: Mock<() => void> = jest.fn<() => void>();
    onServer = [link(LINK_ID)];

    await drawCard(onChanged);

    await serverAnnounces(ModelEventType.Update, OTHER_ISSUES_LINK_ID);
    await serverAnnounces(ModelEventType.Delete, OTHER_ISSUES_LINK_ID);

    expect(getListMock).toHaveBeenCalledTimes(1);

    // A new link names only its id: it may be this issue's, so it is read for.
    await serverAnnounces(ModelEventType.Create, OTHER_ISSUES_LINK_ID);

    await waitFor(() => {
      expect(getListMock).toHaveBeenCalledTimes(2);
    });
    expect(items()).toHaveLength(1);
    expect(onChanged).not.toHaveBeenCalled();
  });

  test("what it draws is only its own read of the issue's links, as its reader: a change heard names nothing more", async () => {
    onServer = [link(LINK_ID)];

    await drawCard();

    // Heard of a link the reader's read does not find: nothing of it is drawn.
    await serverAnnounces(ModelEventType.Create, SECOND_LINK_ID);

    await waitFor(() => {
      expect(getListMock).toHaveBeenCalledTimes(2);
    });
    expect(items()).toHaveLength(1);

    for (const call of getListMock.mock.calls) {
      expect(call[0]).toMatchObject({
        modelType: DataSecurityIssuePullRequest,
        query: { dataSecurityIssueId: new ObjectID(ISSUE_ID) },
        select: LINKED_PULL_REQUEST_SELECT,
      });
    }
  });

  test("a reader whose read is refused sees nothing, before or after a change heard", async () => {
    getListMock.mockImplementation(async () => {
      throw new Error("Refused");
    });

    await drawCard();

    expect(items()).toHaveLength(0);

    await serverAnnounces(ModelEventType.Create, LINK_ID);

    await waitFor(() => {
      expect(getListMock).toHaveBeenCalledTimes(2);
    });
    expect(items()).toHaveLength(0);
    expect(screen.queryByTestId(ISSUE_LINKED_PULL_REQUESTS_TEST_ID)).toBeNull();
  });

  test("a read that fails after a change keeps what the card showed", async () => {
    onServer = [link(LINK_ID)];

    await drawCard();

    getListMock.mockImplementationOnce(async () => {
      throw new Error("The server did not answer.");
    });
    await serverAnnounces(ModelEventType.Update, LINK_ID);

    await waitFor(() => {
      expect(getListMock).toHaveBeenCalledTimes(2);
    });
    expect(items()).toHaveLength(1);
  });

  test("an older read that answers after a newer one is let go", async () => {
    const onChanged: Mock<() => void> = jest.fn<() => void>();
    onServer = [link(LINK_ID)];

    await drawCard(onChanged);

    let answerLate: (value: unknown) => void = (): void => {};

    getListMock
      .mockImplementationOnce(() => {
        return new Promise((resolve: (value: unknown) => void) => {
          answerLate = resolve;
        });
      })
      .mockImplementationOnce(async () => {
        return { data: [merged()], count: 1 };
      });

    await serverAnnounces(ModelEventType.Update, LINK_ID);
    await serverAnnounces(ModelEventType.Update, LINK_ID);

    await waitFor(() => {
      expect(items()[0]).toHaveAttribute(
        "data-pull-request-state",
        PullRequestState.Merged,
      );
    });

    // The first read answers last, with what was true before the merge.
    await act(async () => {
      answerLate({ data: [link(LINK_ID)], count: 1 });
    });

    expect(items()[0]).toHaveAttribute(
      "data-pull-request-state",
      PullRequestState.Merged,
    );
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  test("the page reading the issue again reads the links again, and never tells the page back", async () => {
    const onChanged: Mock<() => void> = jest.fn<() => void>();
    onServer = [link(LINK_ID)];

    const drawn: ReturnType<typeof render> = await drawCard(onChanged);

    onServer = [merged()];
    drawn.rerender(card(onChanged, "second"));

    await waitFor(() => {
      expect(items()[0]).toHaveAttribute(
        "data-pull-request-state",
        PullRequestState.Merged,
      );
    });
    expect(onChanged).not.toHaveBeenCalled();
  });

  test("leaving the page stops listening, and nothing is read after", async () => {
    onServer = [link(LINK_ID)];

    const drawn: ReturnType<typeof render> = await drawCard();

    drawn.unmount();

    expect(
      listeners.every((listener: Listener): boolean => {
        return listener.isStopped;
      }),
    ).toBe(true);

    await serverAnnounces(ModelEventType.Create, SECOND_LINK_ID);

    expect(getListMock).toHaveBeenCalledTimes(1);
  });

  test("drawn with no live connection open, such as in a preview, it opens none and stays as it read", async () => {
    setOpenLiveConnection(null as never);
    onServer = [link(LINK_ID)];

    await drawCard();

    expect(listeners).toEqual([]);
    expect(items()).toHaveLength(1);
  });
});

describe("what the card reads again for, and when it tells the page", () => {
  test("it hears every change a link announces", () => {
    const announced: DataSecurityIssuePullRequest["enableRealtimeEventsOn"] =
      new DataSecurityIssuePullRequest().enableRealtimeEventsOn;

    expect(announced).toEqual({ create: true, update: true, delete: true });
    expect(LINKED_PULL_REQUEST_LIVE_EVENTS).toEqual([
      ModelEventType.Create,
      ModelEventType.Update,
      ModelEventType.Delete,
    ]);
  });

  test("a link made is always read for; a change or a removal only of a link it shows, whatever the id's case", () => {
    const shown: Array<DataSecurityIssuePullRequest> = [link(LINK_ID)];

    expect(
      isHeardLinkChangeForCard({
        eventType: ModelEventType.Create,
        linkId: OTHER_ISSUES_LINK_ID,
        shown,
      }),
    ).toBe(true);
    expect(
      isHeardLinkChangeForCard({
        eventType: ModelEventType.Create,
        linkId: LINK_ID,
        shown: [],
      }),
    ).toBe(true);

    for (const eventType of [ModelEventType.Update, ModelEventType.Delete]) {
      expect(
        isHeardLinkChangeForCard({
          eventType,
          linkId: LINK_ID.toUpperCase(),
          shown,
        }),
      ).toBe(true);
      expect(
        isHeardLinkChangeForCard({
          eventType,
          linkId: OTHER_ISSUES_LINK_ID,
          shown,
        }),
      ).toBe(false);
      expect(
        isHeardLinkChangeForCard({ eventType, linkId: LINK_ID, shown: [] }),
      ).toBe(false);
    }
  });

  test("a link standing elsewhere - merged, closed, a new verdict - tells the page; a new summary, a new link or one gone does not", () => {
    const open: DataSecurityIssuePullRequest = link(LINK_ID);

    expect(
      hasLinkedPullRequestMoved({ before: [open], after: [merged()] }),
    ).toBe(true);
    expect(
      hasLinkedPullRequestMoved({
        before: [open],
        after: [link(LINK_ID, { pullRequestState: PullRequestState.Closed })],
      }),
    ).toBe(true);
    expect(
      hasLinkedPullRequestMoved({
        before: [merged()],
        after: [merged({ productionStatus: FixProductionStatus.Verified })],
      }),
    ).toBe(true);

    expect(
      hasLinkedPullRequestMoved({
        before: [merged()],
        after: [merged({ productionSummary: "Merged, and still waiting." })],
      }),
    ).toBe(false);
    expect(
      hasLinkedPullRequestMoved({
        before: [open],
        after: [open, link(SECOND_LINK_ID)],
      }),
    ).toBe(false);
    expect(
      hasLinkedPullRequestMoved({
        before: [open, link(SECOND_LINK_ID)],
        after: [open],
      }),
    ).toBe(false);
    expect(hasLinkedPullRequestMoved({ before: [], after: [merged()] })).toBe(
      false,
    );
  });

  test("a link's id is compared in one case, whichever of its two names it is read by", () => {
    const byId: DataSecurityIssuePullRequest = new DataSecurityIssuePullRequest(
      new ObjectID(LINK_ID),
    );

    expect(getLinkedPullRequestId(link(LINK_ID.toUpperCase()))).toBe(LINK_ID);
    expect(getLinkedPullRequestId(byId)).toBe(LINK_ID);
  });

  test("what a production check announces a link for is what the card reads of it", () => {
    for (const column of LINKED_FIX_SHOWN_PRODUCTION_COLUMNS) {
      expect([column, column in LINKED_PULL_REQUEST_SELECT]).toEqual([
        column,
        true,
      ]);
    }

    // The baseline is the next check's alone: the card never reads it.
    expect("productionBaseline" in LINKED_PULL_REQUEST_SELECT).toBe(false);
  });
});
