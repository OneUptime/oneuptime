import Entities from "../../../Models/DatabaseModels/Index";
import CodeRepository from "../../../Models/DatabaseModels/CodeRepository";
import DataSecurityIssuePullRequest from "../../../Models/DatabaseModels/DataSecurityIssuePullRequest";
import IO from "../../../Server/Infrastructure/SocketIO";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../Server/Services/DatabaseService";
import DataSecurityIssuePullRequestService from "../../../Server/Services/DataSecurityIssuePullRequestService";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import DataSecurityFixTarget from "../../../Server/Utils/AI/CodeFix/DataSecurityFixTarget";
import FixProductionVerifier, {
  VerifierRun,
} from "../../../Server/Utils/AI/CodeFix/FixProductionVerifier";
import StoreConfigurationFixWatch from "../../../Server/Utils/AI/CodeFix/StoreConfigurationFixWatch";
import { CodeHostPullRequestState } from "../../../Server/Utils/CodeRepository/CodeHost/CodeHostTypes";
import LinkedPullRequestFollower from "../../../Server/Utils/CodeRepository/LinkedPullRequests/LinkedPullRequestFollower";
import LinkedPullRequestReader from "../../../Server/Utils/CodeRepository/LinkedPullRequests/LinkedPullRequestReader";
import DataSecurityLinkedFixes, {
  DATA_SECURITY_ISSUE_PULL_REQUESTS,
  LINKED_FIX_SELECT,
} from "../../../Server/Utils/DataSecurity/DataSecurityLinkedFixes";
import Realtime from "../../../Server/Utils/Realtime";
import RealtimeReaders, {
  RealtimeReaderIdentity,
} from "../../../Server/Utils/Realtime/RealtimeReaders";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import FixProductionCheck from "../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../Types/AI/FixProductionStatus";
import URL from "../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { PlanType } from "../../../Types/Billing/SubscriptionPlan";
import CodeRepositoryType from "../../../Types/CodeRepository/CodeRepositoryType";
import PullRequestState from "../../../Types/CodeRepository/PullRequestState";
import { DataStoreKind } from "../../../Types/DataSecurity/DataStoreKind";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import UserType from "../../../Types/UserType";
import RealtimeUtil from "../../../Utils/Realtime";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import { DataSource } from "typeorm";

/*
 * TWO READERS ON ONE DATA SECURITY ISSUE, AGAINST A MIGRATED POSTGRES
 * (#11290).
 *
 * A colleague links a pull request on the issue, OneUptime sees it merge,
 * then its deploy, then production's verdict. A second reader has the
 * issue open: each step reaches their page as it happens, and nothing of
 * it reaches anyone whose own read does not find the link - a project
 * member who may not read Data Security issues, a Security Viewer whose
 * team blocks reading them, a socket whose person is not in the project.
 *
 * Everything between the change and the socket is the product's own: the
 * link's service writing it to Postgres (with its hooks, for the link),
 * the one follower of linked pull requests and the production check
 * writing without them (the merge, the deploy, the verdict), Realtime's
 * queue and audience, and each reader's read decided by the service's
 * real permission check on the real tables. Only the code host, the
 * production check's reads of the store, and socket.io itself are stood
 * in for. Before #11290, the merge, the deploy and the verdict reached
 * nobody: they are written without the hooks a person's change runs.
 *
 * Opt in with RUN_POSTGRES_DATA_SECURITY_LINK_LIVE_TESTS=true against a
 * database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_DATA_SECURITY_LINK_LIVE_TESTS=true \
 *   DATA_SECURITY_LINK_LIVE_TEST_DATABASE_HOST=127.0.0.1 \
 *   DATA_SECURITY_LINK_LIVE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/DataSecurityIssuePullRequestLivePostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_DATA_SECURITY_LINK_LIVE_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.mock("../../../Server/Infrastructure/SocketIO", () => {
  return {
    __esModule: true,
    default: {
      getSocketServer: jest.fn(),
    },
  };
});

interface HeardEvent {
  room: string;
  payload: JSONObject;
}

interface FakeSocket {
  id: string;
  rooms: Set<string>;
  data: Record<string, unknown>;
  heard: Array<HeardEvent>;
}

// socket.io's server, as far as Realtime uses it (see RealtimeAudiencePostgres.test.ts).
class FakeSocketServer {
  public sockets: Array<FakeSocket> = [];

  public on(): void {
    // Connections are not modelled here.
  }

  public get local(): this {
    return this;
  }

  public in(rooms: string | Array<string>): {
    fetchSockets: () => Promise<Array<FakeSocket>>;
  } {
    const wanted: Array<string> = Array.isArray(rooms) ? rooms : [rooms];

    return {
      fetchSockets: async (): Promise<Array<FakeSocket>> => {
        return this.sockets.filter((socket: FakeSocket): boolean => {
          return wanted.some((room: string): boolean => {
            return socket.rooms.has(room);
          });
        });
      },
    };
  }

  public to(target: string | Array<string>): {
    emit: (event: string, payload: JSONObject) => void;
  } {
    const targets: Array<string> = Array.isArray(target) ? target : [target];

    return {
      emit: (event: string, payload: JSONObject): void => {
        for (const socket of this.sockets) {
          if (
            targets.length === 0 ||
            targets.some((room: string): boolean => {
              return socket.rooms.has(room);
            })
          ) {
            socket.heard.push({ room: event, payload });
          }
        }
      },
    };
  }

  // A person's page, listening to every change of the project's links.
  public listen(userId: string, rooms: Array<string>): FakeSocket {
    const id: string = `socket-${this.sockets.length + 1}`;
    const socket: FakeSocket = {
      id: id,
      rooms: new Set<string>([id, ...rooms]),
      data: {
        realtimeReader: {
          userId: userId,
          isMasterAdmin: false,
          expiresAtMs: Date.now() + 60 * 60 * 1000,
        },
      },
      heard: [],
    };

    this.sockets.push(socket);
    return socket;
  }
}

function id(): string {
  return ObjectID.generate().toString();
}

describePostgres(
  "two readers on one Data Security issue, against a migrated Postgres (#11290)",
  () => {
    let database: DataSource;
    const server: FakeSocketServer = new FakeSocketServer();

    const projectId: string = id();
    const users: Array<string> = [];

    // Who links the pull request, and who has the issue open.
    const COLLEAGUE: string = id();
    const READER: string = id();
    const OWNER: string = id();
    // Who may not read the issue, so may not read its links.
    const MEMBER: string = id();
    const BLOCKED_VIEWER: string = id();
    // A socket whose person is not in the project at all.
    const OUTSIDER: string = id();

    const STORE_ID: string = id();
    const ISSUE_ID: string = id();
    const REPOSITORY_ID: string = id();
    const ADDRESS: string = "https://github.com/acme/checkout/pull/482";
    const MERGE_SHA: string = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";
    const MERGED_AT: Date = new Date("2026-11-28T10:00:00.000Z");
    const DEPLOYED_AT: Date = new Date("2026-11-28T12:00:00.000Z");

    let linkId: string = "";
    let hostSays: CodeHostPullRequestState = { state: PullRequestState.Open };

    function row(
      permission: Permission,
      options: { isBlock?: boolean } = {},
    ): UserPermission {
      return {
        _type: "UserPermission",
        permission: permission,
        labelIds: [],
        isBlockPermission: Boolean(options.isBlock),
        scope: options.isBlock ? undefined : PermissionScope.All,
      };
    }

    // What each person's requests carry in the project; the outsider has none.
    const PERMISSIONS: Map<string, Array<UserPermission>> = new Map([
      [
        COLLEAGUE,
        [row(Permission.SecurityMember), row(Permission.ReadCodeRepository)],
      ],
      [READER, [row(Permission.SecurityViewer)]],
      [OWNER, [row(Permission.ProjectOwner)]],
      [MEMBER, [row(Permission.ProjectMember)]],
      [
        BLOCKED_VIEWER,
        [
          row(Permission.SecurityViewer),
          row(Permission.ReadDataSecurityIssue, { isBlock: true }),
        ],
      ],
    ]);

    function propsOf(userId: string): DatabaseCommonInteractionProps {
      return {
        userId: new ObjectID(userId),
        userType: UserType.User,
        tenantId: new ObjectID(projectId),
        userTenantAccessPermission: {
          [projectId]: {
            _type: "UserTenantAccessPermission",
            projectId: new ObjectID(projectId),
            permissions: [
              row(Permission.CurrentUser),
              row(Permission.ProjectUser),
              ...(PERMISSIONS.get(userId) || []),
            ],
          },
        },
        userTeamIds: [],
        currentPlan: PlanType.Enterprise,
        isSubscriptionUnpaid: false,
      };
    }

    function runAt(now: Date): VerifierRun {
      return {
        now,
        tokens: new Map<string, string | null>(),
        failedCompares: new Set<string>(),
      };
    }

    function room(eventType: ModelEventType): string {
      return RealtimeUtil.getRoomId(
        projectId,
        new DataSecurityIssuePullRequest().tableName!,
        eventType,
      );
    }

    const EVERY_ROOM: () => Array<string> = (): Array<string> => {
      return [
        room(ModelEventType.Create),
        room(ModelEventType.Update),
        room(ModelEventType.Delete),
      ];
    };

    // What a socket heard, as "<kind of change> <link>".
    function heard(socket: FakeSocket): Array<string> {
      return socket.heard.map((event: HeardEvent): string => {
        const kind: string =
          [
            ModelEventType.Create,
            ModelEventType.Update,
            ModelEventType.Delete,
          ].find((eventType: ModelEventType): boolean => {
            return event.room === room(eventType);
          }) || event.room;

        return `${kind} ${String(event.payload["modelId"]).toLowerCase()}`;
      });
    }

    // What the person's own read of the links finds, of this one.
    async function readBy(userId: string): Promise<Array<string>> {
      try {
        const rows: Array<BaseModel> = await (
          DataSecurityIssuePullRequestService as unknown as DatabaseService<BaseModel>
        ).findBy({
          query: { _id: QueryHelper.any([linkId]) },
          select: { _id: true },
          skip: 0,
          limit: 10,
          props: propsOf(userId),
        });

        return rows.map((found: BaseModel): string => {
          return found.id!.toString().toLowerCase();
        });
      } catch {
        return [];
      }
    }

    // The link as the follower and the check read it.
    async function linkAsFollowed(): Promise<DataSecurityIssuePullRequest> {
      const found: DataSecurityIssuePullRequest | null =
        await DataSecurityIssuePullRequestService.findOneBy({
          query: { _id: linkId },
          select: FixProductionVerifier.linkedFixSelect(),
          props: { isRoot: true },
        });

      expect(found).not.toBeNull();
      return found!;
    }

    async function linkInPostgres(): Promise<Record<string, unknown>> {
      const rows: Array<Record<string, unknown>> = await database.query(
        `SELECT "pullRequestState", "productionStatus", "deployedVersion" FROM "DataSecurityIssuePullRequest" WHERE "_id" = $1`,
        [linkId],
      );

      return rows[0] || {};
    }

    let sockets: Map<string, FakeSocket>;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["DATA_SECURITY_LINK_LIVE_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["DATA_SECURITY_LINK_LIVE_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["DATA_SECURITY_LINK_LIVE_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        synchronize: false,
      });
      await database.initialize();

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);

      (IO.getSocketServer as unknown as jest.Mock).mockReturnValue(server);
      await Realtime.init();

      for (const userId of [...PERMISSIONS.keys(), OUTSIDER]) {
        users.push(userId);
        await database.query(
          `INSERT INTO "User" ("_id","email","slug","version") VALUES ($1,$2,$3,1)`,
          [userId, `link-live-${userId}@example.com`, `s${userId}`],
        );
      }

      await database.query(
        `INSERT INTO "Project" ("_id","name","slug","version") VALUES ($1,'Link live',$2,1)`,
        [projectId, `s${projectId}`],
      );
      await database.query(
        `INSERT INTO "DataStore" ("_id","projectId","name","kind","storeKey","version") VALUES ($1,$2,'Customer exports',$3,$4,1)`,
        [STORE_ID, projectId, DataStoreKind.AwsS3Bucket, `aws-s3:${STORE_ID}`],
      );
      await database.query(
        `INSERT INTO "DataSecurityIssue" ("_id","projectId","dataStoreId","checkId","issueKey","title","severity","status","version") VALUES ($1,$2,$3,'aws-s3-public-access-block',$4,'The bucket is public','High','Open',1)`,
        [ISSUE_ID, projectId, STORE_ID, `k${ISSUE_ID}`],
      );
      await database.query(
        `INSERT INTO "CodeRepository" ("_id","projectId","name","slug","organizationName","repositoryName","repositoryHostedAt","version") VALUES ($1,$2,'checkout',$3,'acme','checkout',$4,1)`,
        [
          REPOSITORY_ID,
          projectId,
          `s${REPOSITORY_ID}`,
          CodeRepositoryType.GitHub,
        ],
      );
    }, 120_000);

    beforeEach(() => {
      server.sockets = [];
      RealtimeReaders.clear();

      jest
        .spyOn(RealtimeReaders, "buildProps")
        .mockImplementation(
          async (
            identity: RealtimeReaderIdentity,
          ): Promise<DatabaseCommonInteractionProps | null> => {
            return PERMISSIONS.has(identity.userId)
              ? propsOf(identity.userId)
              : null;
          },
        );

      // The code host: the repository connected under Code, and what it says of the pull request.
      jest
        .spyOn(LinkedPullRequestReader, "findRepository")
        .mockImplementation(async (): Promise<CodeRepository | null> => {
          return Object.assign(
            new CodeRepository(new ObjectID(REPOSITORY_ID)),
            {
              projectId: new ObjectID(projectId),
              organizationName: "acme",
              repositoryName: "checkout",
              repositoryHostedAt: CodeRepositoryType.GitHub,
            },
          );
        });
      jest
        .spyOn(LinkedPullRequestReader, "readState")
        .mockImplementation(async (): Promise<CodeHostPullRequestState> => {
          return hostSays;
        });
      // The store's configuration check, as the issue's store calls for.
      jest
        .spyOn(DataSecurityFixTarget, "checkOfStore")
        .mockResolvedValue(FixProductionCheck.StoreConfiguration);
      // Its timeline's line, which reaches the project's chat apps: not what this is about.
      jest.spyOn(DataSecurityLinkedFixes, "sayLinked").mockResolvedValue();

      sockets = new Map<string, FakeSocket>();

      for (const userId of [...PERMISSIONS.keys(), OUTSIDER]) {
        sockets.set(userId, server.listen(userId, EVERY_ROOM()));
      }
    });

    afterEach(async () => {
      await Realtime.waitForPendingDeliveries();
    });

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await database.query(`DELETE FROM "Project" WHERE "_id" = $1`, [
          projectId,
        ]);
        await database.query(`DELETE FROM "User" WHERE "_id" = ANY($1)`, [
          users,
        ]);
        await database.destroy();
      }
    }, 300_000);

    // Who heard exactly the given changes, and who heard nothing at all.
    async function expectHeardOnlyByReaders(
      expected: Array<string>,
    ): Promise<void> {
      await Realtime.waitForPendingDeliveries();

      for (const userId of [COLLEAGUE, READER, OWNER]) {
        expect([userId, heard(sockets.get(userId)!)]).toEqual([
          userId,
          expected,
        ]);
        expect(await readBy(userId)).toEqual([linkId]);
      }

      for (const userId of [MEMBER, BLOCKED_VIEWER, OUTSIDER]) {
        expect([userId, heard(sockets.get(userId)!)]).toEqual([userId, []]);
        expect(await readBy(userId)).toEqual([]);
      }

      // A change names its link and nothing more: each page reads it again as its reader.
      for (const socket of server.sockets) {
        for (const event of socket.heard) {
          expect(Object.keys(event.payload)).toEqual(["modelId"]);
        }
      }
    }

    test("a colleague's link, its merge, its deploy and production's verdict reach the other reader as they happen, and nobody who may not read them", async () => {
      // 1. The colleague links their pull request, through the link's own service.
      hostSays = { state: PullRequestState.Open };

      const link: DataSecurityIssuePullRequest =
        new DataSecurityIssuePullRequest();
      link.dataSecurityIssueId = new ObjectID(ISSUE_ID);
      link.pullRequestUrl = URL.fromString(ADDRESS);

      const created: DataSecurityIssuePullRequest =
        await DataSecurityIssuePullRequestService.create({
          data: link,
          props: propsOf(COLLEAGUE),
        });

      linkId = created.id!.toString().toLowerCase();

      await expectHeardOnlyByReaders([`${ModelEventType.Create} ${linkId}`]);

      // 2. OneUptime reads its merge: written without hooks, announced at once.
      for (const socket of server.sockets) {
        socket.heard = [];
      }

      hostSays = {
        state: PullRequestState.Merged,
        mergeCommitSha: MERGE_SHA,
        mergedAt: MERGED_AT,
      };
      // Its check starts at once and finds nothing yet.
      const watch: SpyInstance<typeof StoreConfigurationFixWatch.verify> = jest
        .spyOn(StoreConfigurationFixWatch, "verify")
        .mockResolvedValue();

      await LinkedPullRequestFollower.followOne({
        kind: DATA_SECURITY_ISSUE_PULL_REQUESTS,
        row: await DataSecurityIssuePullRequestService.findOneBy({
          query: { _id: linkId },
          select: LINKED_FIX_SELECT,
          props: { isRoot: true },
        }).then((found: DataSecurityIssuePullRequest | null) => {
          return found!;
        }),
        run: runAt(new Date(MERGED_AT.getTime() + 5 * 60 * 1000)),
      });

      expect(watch).toHaveBeenCalledTimes(1);
      expect(await linkInPostgres()).toMatchObject({
        pullRequestState: PullRequestState.Merged,
        productionStatus: FixProductionStatus.AwaitingDeploy,
      });
      await expectHeardOnlyByReaders([`${ModelEventType.Update} ${linkId}`]);

      // 3. Its deploy, found by its check and written without hooks: announced once the check is done.
      for (const socket of server.sockets) {
        socket.heard = [];
      }

      watch.mockImplementation(async (fix: unknown, run: unknown) => {
        await FixProductionVerifier.settle(
          fix as DataSecurityIssuePullRequest,
          run as VerifierRun,
          {
            status: FixProductionStatus.Watching,
            summary: "Shipped in 2.4.1. Checking the store's configuration.",
          },
          {
            deployedAt: DEPLOYED_AT,
            deployedVersion: "2.4.1",
            deployedCommitSha: MERGE_SHA,
          },
        );
      });

      await FixProductionVerifier.verifyFix(
        await linkAsFollowed(),
        runAt(new Date(DEPLOYED_AT.getTime() + 10 * 60 * 1000)),
      );

      expect(await linkInPostgres()).toMatchObject({
        productionStatus: FixProductionStatus.Watching,
        deployedVersion: "2.4.1",
      });
      await expectHeardOnlyByReaders([`${ModelEventType.Update} ${linkId}`]);

      // 4. Production's verdict.
      for (const socket of server.sockets) {
        socket.heard = [];
      }

      watch.mockImplementation(async (fix: unknown, run: unknown) => {
        await FixProductionVerifier.settle(
          fix as DataSecurityIssuePullRequest,
          run as VerifierRun,
          {
            status: FixProductionStatus.Verified,
            summary: "The store passes its check: the change is applied.",
          },
        );
      });

      await FixProductionVerifier.verifyFix(
        await linkAsFollowed(),
        runAt(new Date(DEPLOYED_AT.getTime() + 2 * 60 * 60 * 1000)),
      );

      expect(await linkInPostgres()).toMatchObject({
        productionStatus: FixProductionStatus.Verified,
      });
      await expectHeardOnlyByReaders([`${ModelEventType.Update} ${linkId}`]);

      // 5. A check that finds nothing new tells nobody.
      for (const socket of server.sockets) {
        socket.heard = [];
      }

      watch.mockResolvedValue();

      await FixProductionVerifier.verifyFix(
        await linkAsFollowed(),
        runAt(new Date(DEPLOYED_AT.getTime() + 3 * 60 * 60 * 1000)),
      );
      await Realtime.waitForPendingDeliveries();

      for (const socket of server.sockets) {
        expect([socket.id, heard(socket)]).toEqual([socket.id, []]);
      }
    });

    test("the colleague takes it off: the other reader hears it, and nobody who may not read it", async () => {
      expect(linkId).not.toBe("");

      // Who could read it before it went, asked now, as the service's delete asks.
      const readers: Map<string, Array<string>> = new Map<
        string,
        Array<string>
      >();

      for (const userId of [...PERMISSIONS.keys()]) {
        readers.set(userId, await readBy(userId));
      }

      await DataSecurityIssuePullRequestService.deleteOneById({
        id: new ObjectID(linkId),
        props: propsOf(COLLEAGUE),
      });
      await Realtime.waitForPendingDeliveries();

      for (const userId of [COLLEAGUE, READER, OWNER]) {
        expect(readers.get(userId)).toEqual([linkId]);
        expect([userId, heard(sockets.get(userId)!)]).toEqual([
          userId,
          [`${ModelEventType.Delete} ${linkId}`],
        ]);
      }

      for (const userId of [MEMBER, BLOCKED_VIEWER, OUTSIDER]) {
        expect([userId, heard(sockets.get(userId)!)]).toEqual([userId, []]);
      }

      expect(
        await database.query(
          `SELECT "_id" FROM "DataSecurityIssuePullRequest" WHERE "_id" = $1`,
          [linkId],
        ),
      ).toEqual([]);
    });
  },
);
