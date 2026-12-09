import GlobalConfigService from "../../../../Server/Services/GlobalConfigService";
import ProjectService from "../../../../Server/Services/ProjectService";
import ServerAlertDestinationStore from "../../../../Server/Utils/ServerAlerts/ServerAlertDestinationStore";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import Project from "../../../../Models/DatabaseModels/Project";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ServerAlertDestinationsUtil, {
  MAX_SERVER_ALERT_DESTINATIONS,
  SERVER_ALERT_DESTINATION_PROBLEMS,
  ServerAlertDestination,
  ServerAlertDestinationKind,
} from "../../../../Types/ServerSending/ServerAlertDestinations";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

/*
 * THE ALERT DESTINATIONS, AS THE SERVER KEEPS THEM (#12789).
 *
 * One encrypted column of the settings row, written as OneUptime itself
 * once each destination was checked: by its kind's rules, a Slack or Teams
 * address by the hosts their senders post to, a project by this server's
 * projects. At most ten. Removing one already gone changes nothing.
 */

const PROJECT_ID: string = "9b5a7a7e-6c2f-4f39-a0f4-0d5c0a2f3e11";

const WEBHOOK: ServerAlertDestination = {
  id: "webhook",
  kind: ServerAlertDestinationKind.Webhook,
  name: "Ops webhook",
  url: "https://hooks.example.test/oneuptime",
  secret: "a-shared-secret-of-enough-length",
  addedAt: "2026-12-05T10:00:00.000Z",
};

const LOCAL_PROJECT: ServerAlertDestination = {
  id: "local",
  kind: ServerAlertDestinationKind.ProjectOnThisServer,
  name: "Platform project",
  projectId: PROJECT_ID,
  addedAt: "2026-12-05T10:00:00.000Z",
};

let kept: string | undefined;
let writes: SpyInstance<typeof GlobalConfigService.updateOneById>;
let projectRead: SpyInstance<typeof ProjectService.findOneById>;

const keep: (destinations: Array<ServerAlertDestination>) => void = (
  destinations: Array<ServerAlertDestination>,
): void => {
  kept = ServerAlertDestinationsUtil.toStored(destinations);
};

const written: () => Array<ServerAlertDestination> =
  (): Array<ServerAlertDestination> => {
    const data: { serverAlertDestinations?: string } = writes.mock.calls[0]![0]
      .data as { serverAlertDestinations?: string };

    return ServerAlertDestinationsUtil.read(data.serverAlertDestinations);
  };

beforeEach(() => {
  kept = undefined;

  jest
    .spyOn(GlobalConfigService, "findOneById")
    .mockImplementation((async (): Promise<GlobalConfig> => {
      const config: GlobalConfig = new GlobalConfig();

      if (kept !== undefined) {
        config.serverAlertDestinations = kept;
      }

      return config;
    }) as never);

  writes = jest
    .spyOn(GlobalConfigService, "updateOneById")
    .mockResolvedValue(undefined as never);

  projectRead = jest
    .spyOn(ProjectService, "findOneById")
    .mockImplementation((async (): Promise<Project> => {
      const project: Project = new Project();
      project.name = "Platform";
      return project;
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("adding one", () => {
  test("a webhook that passes is kept after those there, as OneUptime itself", async () => {
    keep([LOCAL_PROJECT]);

    const destinations: Array<ServerAlertDestination> =
      await ServerAlertDestinationStore.add({
        kind: "webhook",
        name: "Ops webhook",
        url: "https://hooks.example.test/oneuptime",
        secret: "a-shared-secret-of-enough-length",
      });

    expect(destinations).toHaveLength(2);
    expect(destinations[1]).toMatchObject({
      kind: ServerAlertDestinationKind.Webhook,
      name: "Ops webhook",
      secret: "a-shared-secret-of-enough-length",
    });
    expect(written()).toEqual(destinations);
    expect(writes.mock.calls[0]![0].props).toEqual({ isRoot: true });
  });

  test.each([
    [
      "a webhook with no secret",
      { kind: "webhook", name: "Hook", url: "https://a.test" },
      SERVER_ALERT_DESTINATION_PROBLEMS.secret,
    ],
    [
      "a Slack address that is not an incoming webhook",
      {
        kind: "slack",
        name: "Chat",
        url: "https://hooks.slack.com.example.test/services/T000/B000/x",
      },
      SERVER_ALERT_DESTINATION_PROBLEMS.slackUrl,
    ],
    [
      "a Teams address on no host Teams posts from",
      {
        kind: "microsoftTeams",
        name: "Chat",
        url: "https://example.test/webhookb2/x",
      },
      SERVER_ALERT_DESTINATION_PROBLEMS.teamsUrl,
    ],
    [
      "an unknown kind",
      { kind: "fax", name: "Fax" },
      SERVER_ALERT_DESTINATION_PROBLEMS.kind,
    ],
  ])(
    "%s is refused with why, and nothing is written",
    async (_name: string, input: unknown, problem: string) => {
      await expect(ServerAlertDestinationStore.add(input)).rejects.toEqual(
        new BadDataException(problem),
      );
      expect(writes).not.toHaveBeenCalled();
    },
  );

  test("a project that is not on this server is refused", async () => {
    projectRead.mockResolvedValue(null as never);

    await expect(
      ServerAlertDestinationStore.add({
        kind: "projectOnThisServer",
        name: "Platform",
        projectId: PROJECT_ID,
      }),
    ).rejects.toEqual(
      new BadDataException(SERVER_ALERT_DESTINATION_PROBLEMS.project),
    );
    expect(writes).not.toHaveBeenCalled();
  });

  test("an eleventh is refused", async () => {
    keep(
      Array.from(
        { length: MAX_SERVER_ALERT_DESTINATIONS },
        (_value: unknown, index: number): ServerAlertDestination => {
          return { ...WEBHOOK, id: `webhook-${index}` };
        },
      ),
    );

    await expect(
      ServerAlertDestinationStore.add({
        kind: "webhook",
        name: "One more",
        url: "https://hooks.example.test/more",
        secret: "a-shared-secret-of-enough-length",
      }),
    ).rejects.toEqual(
      new BadDataException(SERVER_ALERT_DESTINATION_PROBLEMS.tooMany),
    );
  });
});

describe("removing one", () => {
  test("keeps the others", async () => {
    keep([WEBHOOK, LOCAL_PROJECT]);

    expect(await ServerAlertDestinationStore.remove("webhook")).toEqual([
      LOCAL_PROJECT,
    ]);
    expect(written()).toEqual([LOCAL_PROJECT]);
  });

  test("one already gone changes nothing", async () => {
    keep([LOCAL_PROJECT]);

    expect(await ServerAlertDestinationStore.remove("webhook")).toEqual([
      LOCAL_PROJECT,
    ]);
    expect(writes).not.toHaveBeenCalled();
  });
});

describe("finding one, and its row", () => {
  test("one not kept is refused", async () => {
    keep([WEBHOOK]);

    expect(await ServerAlertDestinationStore.find("webhook")).toEqual(WEBHOOK);
    await expect(ServerAlertDestinationStore.find("gone")).rejects.toEqual(
      new BadDataException(SERVER_ALERT_DESTINATION_PROBLEMS.notFound),
    );
  });

  test("a project on this server is shown by its name", async () => {
    const rows: Array<{ target: string }> =
      await ServerAlertDestinationStore.toRows([WEBHOOK, LOCAL_PROJECT]);

    expect(rows[1]!.target).toBe("Platform");
    expect(rows[0]!.target).not.toContain("oneuptime");
  });
});
