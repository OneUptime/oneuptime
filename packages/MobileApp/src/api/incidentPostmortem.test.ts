import apiClient from "./client";
import {
  fetchIncidentPostmortem,
  fetchIncidentPostmortemActionItems,
} from "./incidentPostmortem";
import { describe, expect, test, beforeEach } from "@jest/globals";

jest.mock("./client", () => {
  return {
    __esModule: true,
    default: { post: jest.fn() },
  };
});

/*
 * An incident's postmortem as the phone reads it. Servers in the field are
 * of every age, so each read is checked for what it does when the server
 * does not have the newest part of it: the page must still show what the
 * server does have, and must not turn a missing feature into an error.
 */

function postMock(): jest.Mock {
  return apiClient.post as unknown as jest.Mock;
}

function bodyOf(call: number): Record<string, unknown> {
  return postMock().mock.calls[call]![1] as Record<string, unknown>;
}

function httpError(status: number): Error {
  return Object.assign(new Error(`Request failed with status ${status}`), {
    isAxiosError: true,
    response: { status },
  });
}

beforeEach(() => {
  postMock().mockReset();
});

describe("fetchIncidentPostmortem", () => {
  test("reads the note, where it stands and whether it is published, for that one incident", async () => {
    postMock().mockResolvedValueOnce({
      data: {
        data: [
          {
            _id: "incident-1",
            postmortemNote: "## Summary\nPool exhausted.",
            postmortemPostedAt: "2026-09-12T10:00:00Z",
            showPostmortemOnStatusPage: true,
            postmortemStatus: {
              _id: "s-3",
              name: "Completed",
              isCompletedStatus: true,
            },
          },
        ],
      },
    });

    await expect(
      fetchIncidentPostmortem("project-1", "incident-1"),
    ).resolves.toEqual({
      note: "## Summary\nPool exhausted.",
      status: { _id: "s-3", name: "Completed", isCompletedStatus: true },
      postedAt: "2026-09-12T10:00:00Z",
      showOnStatusPage: true,
    });

    const call: Array<unknown> = postMock().mock.calls[0]!;
    expect(call[0]).toBe("/api/incident/get-list?skip=0&limit=1");
    expect(bodyOf(0)["query"]).toEqual({ _id: "incident-1" });
    expect(call[2]).toEqual({ headers: { tenantid: "project-1" } });
    expect(
      Object.keys(bodyOf(0)["select"] as Record<string, unknown>).sort(),
    ).toEqual([
      "_id",
      "postmortemNote",
      "postmortemPostedAt",
      "postmortemStatus",
      "showPostmortemOnStatusPage",
    ]);
  });

  test("asks a server older than postmortem statuses again without one, and still shows its note", async () => {
    postMock()
      .mockRejectedValueOnce(httpError(400))
      .mockResolvedValueOnce({
        data: { data: [{ _id: "incident-1", postmortemNote: "Written." }] },
      });

    await expect(
      fetchIncidentPostmortem("project-1", "incident-1"),
    ).resolves.toEqual({
      note: "Written.",
      status: null,
      postedAt: null,
      showOnStatusPage: false,
    });
    expect(bodyOf(1)["select"]).not.toHaveProperty("postmortemStatus");
  });

  test("returns null for an incident that is not there, and an empty note when none is written", async () => {
    postMock().mockResolvedValueOnce({ data: { data: [] } });
    await expect(
      fetchIncidentPostmortem("project-1", "gone"),
    ).resolves.toBeNull();

    postMock().mockResolvedValueOnce({
      data: { data: [{ _id: "incident-2", postmortemNote: null }] },
    });
    await expect(
      fetchIncidentPostmortem("project-1", "incident-2"),
    ).resolves.toMatchObject({ note: "", status: null });
  });

  test("lets any other failure through, so the page can offer a retry", async () => {
    postMock().mockRejectedValueOnce(httpError(500));

    await expect(
      fetchIncidentPostmortem("project-1", "incident-1"),
    ).rejects.toThrow("500");
    expect(postMock()).toHaveBeenCalledTimes(1);
  });
});

describe("fetchIncidentPostmortemActionItems", () => {
  test("reads the incident's items with their owners, what is owed first", async () => {
    postMock().mockResolvedValueOnce({
      data: {
        data: [
          {
            _id: "item-1",
            title: "Raise the pool limit",
            status: "Done",
            closedAt: "2026-09-11T10:00:00Z",
            ownerUser: { _id: "user-1", name: "Alex Morgan" },
          },
          {
            _id: "item-2",
            title: "Alert on pool saturation",
            status: "Open",
            priority: "High",
            dueDate: "2026-09-25T00:00:00Z",
            link: {
              _type: "URL",
              value: "https://acme.atlassian.net/browse/OPS-12",
            },
          },
          { _id: "item-3", title: "Something new", status: "InReview" },
        ],
      },
    });

    const items: Awaited<
      ReturnType<typeof fetchIncidentPostmortemActionItems>
    > = await fetchIncidentPostmortemActionItems("project-1", "incident-1");

    expect(
      items!.map((item: { _id: string; status: string }) => {
        return [item._id, item.status];
      }),
    ).toEqual([
      ["item-2", "Open"],
      ["item-3", "Open"],
      ["item-1", "Done"],
    ]);
    expect(items![0]).toMatchObject({
      priority: "High",
      link: "https://acme.atlassian.net/browse/OPS-12",
    });
    expect(items![2]).toEqual({
      _id: "item-1",
      title: "Raise the pool limit",
      status: "Done",
      priority: null,
      ownerUser: { _id: "user-1", name: "Alex Morgan" },
      dueDate: null,
      link: null,
      closedAt: "2026-09-11T10:00:00Z",
    });

    const call: Array<unknown> = postMock().mock.calls[0]!;
    expect(call[0]).toBe(
      "/api/incident-postmortem-action-item/get-list?skip=0&limit=50",
    );
    expect(bodyOf(0)["query"]).toEqual({ incidentId: "incident-1" });
    expect(bodyOf(0)["select"]).toMatchObject({ priority: true, link: true });
    expect(call[2]).toEqual({ headers: { tenantid: "project-1" } });
  });

  test("asks a server older than priorities and links again without them, and still lists its items", async () => {
    postMock()
      .mockRejectedValueOnce(httpError(400))
      .mockResolvedValueOnce({
        data: {
          data: [{ _id: "item-1", title: "Write the runbook", status: "Open" }],
        },
      });

    await expect(
      fetchIncidentPostmortemActionItems("project-1", "incident-1"),
    ).resolves.toEqual([
      {
        _id: "item-1",
        title: "Write the runbook",
        status: "Open",
        priority: null,
        ownerUser: null,
        dueDate: null,
        link: null,
        closedAt: null,
      },
    ]);
    expect(postMock()).toHaveBeenCalledTimes(2);
    expect(bodyOf(1)["query"]).toEqual({ incidentId: "incident-1" });
    expect(bodyOf(1)["select"]).not.toHaveProperty("priority");
    expect(bodyOf(1)["select"]).not.toHaveProperty("link");
  });

  test.each([403, 404])(
    "returns null when the items cannot be read (%s), so the note still shows",
    async (status: number) => {
      postMock().mockRejectedValueOnce(httpError(status));

      await expect(
        fetchIncidentPostmortemActionItems("project-1", "incident-1"),
      ).resolves.toBeNull();
    },
  );

  test("lets a server failure through, and does not ask twice", async () => {
    postMock().mockRejectedValueOnce(httpError(502));

    await expect(
      fetchIncidentPostmortemActionItems("project-1", "incident-1"),
    ).rejects.toThrow("502");
    expect(postMock()).toHaveBeenCalledTimes(1);
  });
});
