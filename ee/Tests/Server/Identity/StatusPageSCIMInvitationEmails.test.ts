import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import StatusPageSCIMRouter from "../../../Server/Identity/API/StatusPageSCIM";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "Common/Server/Utils/Express";
import DatabaseConfig from "Common/Server/DatabaseConfig";
import Redis from "Common/Server/Infrastructure/Redis";
import MailService from "Common/Server/Services/MailService";
import StatusPagePrivateUserService from "Common/Server/Services/StatusPagePrivateUserService";
import StatusPageService from "Common/Server/Services/StatusPageService";
import PublicMessageRateLimit, {
  TeamMessageKind,
} from "Common/Server/Utils/RateLimit/PublicMessageRateLimit";
import InvitationEmailWindow from "Common/Server/Utils/TeamMember/InvitationEmailWindow";
import StatusPageSCIM from "Common/Models/DatabaseModels/StatusPageSCIM";
import Hostname from "Common/Types/API/Hostname";
import Protocol from "Common/Types/API/Protocol";
import EmailMessage from "Common/Types/Email/EmailMessage";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  createLicenseSnapshotWithStatus,
  installFakeEnterpriseModule,
  uninstallEnterpriseModule,
} from "Common/Tests/Server/Enterprise/FakeEnterpriseModule";
import { setTestBillingEnabled } from "Common/Tests/Server/Enterprise/TestBillingFlag";
import {
  InMemoryTable,
  StoredRow,
  useInMemoryTable,
} from "Common/Tests/Server/TestingUtils/InMemoryRepository";
import { stubProjectDirectory } from "Common/Tests/Server/TestingUtils/ProjectDirectory";
import FakeCounterRedis from "Common/Tests/Server/TestingUtils/Redis/FakeCounterRedis";
import { createServer, Server } from "http";
import { AddressInfo } from "net";

/*
 * ---------------------------------------------------------------------------
 * STATUS PAGE SCIM INVITATIONS, THROUGH THE REAL PRIVATE-USER HOOKS (#10259).
 *
 * Mirrors ProjectSCIMInvitationEmails.test.ts for status pages: the real
 * StatusPageSCIM router runs over HTTP, and every private user it creates or
 * deletes runs StatusPagePrivateUserService's own hooks (onBeforeCreate,
 * onCreatePermitted, onCreateSuccess, onCreateError) against in-memory rows
 * and FakeCounterRedis.
 *
 * A status page SCIM connection that creates, deletes (or deactivates with
 * active=False) and creates the same private user again creates the private
 * user each time, and emails them once per hour at most.
 * ---------------------------------------------------------------------------
 */

jest.mock("Common/Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("Common/Tests/Server/Enterprise/TestBillingFlag") =
    jest.requireActual(
      "Common/Tests/Server/Enterprise/TestBillingFlag",
    ) as typeof import("Common/Tests/Server/Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn(),
      isConnected: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Identity/Middleware/SCIMAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedSCIMRequest: (
        _req: ExpressRequest,
        _res: ExpressResponse,
        next: NextFunction,
      ): void => {
        next();
      },
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      getLogLevel: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

jest.mock("../../../Server/Identity/Utils/SCIMLogger", () => {
  return {
    createStatusPageSCIMLog: jest.fn().mockResolvedValue(undefined),
    createProjectSCIMLog: jest.fn().mockResolvedValue(undefined),
  };
});

type MockedFn = ReturnType<typeof jest.fn>;

const PROJECT_ID: string = "10259ccc-1111-4111-8111-111111111111";
const STATUS_PAGE_ID: string = "10259ccc-2222-4222-8222-222222222222";
const OTHER_STATUS_PAGE_ID: string = "10259ccc-3333-4333-8333-333333333333";
const SCIM_ID: string = "10259ccc-4444-4444-8444-444444444444";

const USER_SCHEMA: string = "urn:ietf:params:scim:schemas:core:2.0:User";
const PATCH_SCHEMA: string = "urn:ietf:params:scim:api:messages:2.0:PatchOp";

const ADDRESS: string = "sam.rivera@acme.example";
const HOUR_IN_MS: number = 60 * 60 * 1000;

function scimCreate(address: string = ADDRESS): JSONObject {
  return {
    schemas: [USER_SCHEMA],
    userName: address,
    emails: [{ primary: true, value: address, type: "work" }],
    active: true,
  };
}

function entraDeactivate(): JSONObject {
  return {
    schemas: [PATCH_SCHEMA],
    Operations: [{ op: "Replace", path: "active", value: "False" }],
  };
}

interface HttpResult {
  status: number;
  body: JSONObject;
}

let httpServer: Server;
let baseUrl: string;
let activeStatusPageId: string;
let scimConfig: StatusPageSCIM;
let redis: FakeCounterRedis;
let now: number;
let mails: Array<EmailMessage>;
let privateUsersTable: InMemoryTable;

async function send(
  method: string,
  path: string,
  body?: JSONObject,
): Promise<HttpResult> {
  const response: globalThis.Response = await fetch(
    `${baseUrl}/status-page-scim/v2/${SCIM_ID}${path}`,
    {
      method,
      headers: { "Content-Type": "application/scim+json" },
      ...(body ? { body: JSON.stringify(body) } : {}),
    },
  );
  const text: string = await response.text();

  return {
    status: response.status,
    body: (text ? JSON.parse(text) : {}) as JSONObject,
  };
}

function welcomeEmails(): Array<EmailMessage> {
  return mails.filter((mail: EmailMessage): boolean => {
    return mail.templateType === EmailTemplateType.StatusPageWelcomeEmail;
  });
}

function projectCount(): number {
  return redis.count(
    PublicMessageRateLimit.getProjectContactCounterKey({
      counterName: TeamMessageKind.Invitation,
      projectId: new ObjectID(PROJECT_ID),
      contact: PublicMessageRateLimit.forEmail(ADDRESS),
    }),
  );
}

beforeAll(async () => {
  installFakeEnterpriseModule({
    snapshot: createLicenseSnapshotWithStatus("valid"),
  });

  const app: ExpressApplication = createExpressApp();
  app.use(ExpressJson({ type: ["application/json", "application/scim+json"] }));
  app.use(
    (req: ExpressRequest, _res: ExpressResponse, next: NextFunction): void => {
      (req as OneUptimeRequest).bearerTokenData = {
        projectId: new ObjectID(PROJECT_ID),
        statusPageId: new ObjectID(activeStatusPageId),
        scimConfig: scimConfig,
      };
      next();
    },
  );
  app.use(StatusPageSCIMRouter);
  httpServer = createServer(app);
  await new Promise<void>((resolve: () => void) => {
    httpServer.listen(0, "127.0.0.1", resolve);
  });
  baseUrl = `http://127.0.0.1:${(httpServer.address() as AddressInfo).port}`;
});

afterAll(async () => {
  uninstallEnterpriseModule();
  await new Promise<void>((resolve: () => void) => {
    httpServer.close(() => {
      resolve();
    });
  });
});

beforeEach(() => {
  setTestBillingEnabled(true);
  stubProjectDirectory({});

  activeStatusPageId = STATUS_PAGE_ID;
  scimConfig = new StatusPageSCIM(new ObjectID(SCIM_ID));
  scimConfig.projectId = new ObjectID(PROJECT_ID);
  scimConfig.statusPageId = new ObjectID(STATUS_PAGE_ID);
  scimConfig.autoProvisionUsers = true;
  scimConfig.autoDeprovisionUsers = true;

  redis = new FakeCounterRedis();
  (Redis.getClient as unknown as MockedFn).mockReturnValue(redis);
  (Redis.isConnected as unknown as MockedFn).mockReturnValue(true);

  now = Date.UTC(2037, 0, 1, 9, 0, 0);
  jest.spyOn(Date, "now").mockImplementation((): number => {
    return now;
  });

  mails = [];

  useInMemoryTable(StatusPageService, [
    {
      _id: STATUS_PAGE_ID,
      projectId: PROJECT_ID,
      name: "Acme Internal",
      pageTitle: "Acme Internal Status",
      requireSsoForLogin: false,
      version: 1,
    },
    {
      _id: OTHER_STATUS_PAGE_ID,
      projectId: PROJECT_ID,
      name: "Acme Secondary",
      pageTitle: "Acme Secondary Status",
      requireSsoForLogin: false,
      version: 1,
    },
  ] as Array<StoredRow>);
  privateUsersTable = useInMemoryTable(StatusPagePrivateUserService, []);

  jest
    .spyOn(StatusPageService, "getStatusPageURL")
    .mockResolvedValue("https://status.acme.example");
  jest
    .spyOn(DatabaseConfig, "getHost")
    .mockResolvedValue(new Hostname("oneuptime.test"));
  jest
    .spyOn(DatabaseConfig, "getHttpProtocol")
    .mockResolvedValue(Protocol.HTTPS);
  jest
    .spyOn(MailService, "sendMail")
    .mockImplementation(async (mail: unknown) => {
      mails.push(mail as EmailMessage);
      return undefined as never;
    });
});

afterEach(() => {
  setTestBillingEnabled(false);
  jest.restoreAllMocks();
});

describe("status page SCIM create-delete-create loop (#10259)", () => {
  test("Okta create, DELETE, create loop creates the private user each time and emails once an hour", async () => {
    const statuses: Array<number> = [];

    for (let round: number = 0; round < 10; round++) {
      const created: HttpResult = await send("POST", "/Users", scimCreate());
      statuses.push(created.status);
      const deleted: HttpResult = await send(
        "DELETE",
        `/Users/${created.body["id"]}`,
      );
      statuses.push(deleted.status);
      now += 4 * 60 * 1000;
    }

    expect(statuses).toEqual(
      Array.from({ length: 10 }).flatMap((): Array<number> => {
        return [201, 204];
      }),
    );

    // Forty minutes of create-delete-create: one email, counted once.
    expect(welcomeEmails()).toHaveLength(1);
    expect(welcomeEmails()[0]!.toEmail.toString()).toBe(ADDRESS);
    expect(projectCount()).toBe(1);
    expect(privateUsersTable.inserts).toHaveLength(10);

    // An hour later, the window ends and the next create emails them again.
    now += HOUR_IN_MS;
    const afterWindow: HttpResult = await send("POST", "/Users", scimCreate());
    expect(afterWindow.status).toBe(201);
    expect(welcomeEmails()).toHaveLength(2);
    expect(projectCount()).toBe(1);
  });

  test("Entra ID create, PATCH active=False, create loop creates the private user each time and emails once an hour", async () => {
    const statuses: Array<number> = [];

    for (let round: number = 0; round < 8; round++) {
      const created: HttpResult = await send("POST", "/Users", scimCreate());
      statuses.push(created.status);
      const deactivated: HttpResult = await send(
        "PATCH",
        `/Users/${created.body["id"]}`,
        entraDeactivate(),
      );
      statuses.push(deactivated.status);
      now += 4 * 60 * 1000;
    }

    expect(statuses).toEqual(
      Array.from({ length: 8 }).flatMap((): Array<number> => {
        return [201, 200];
      }),
    );
    expect(welcomeEmails()).toHaveLength(1);
    expect(projectCount()).toBe(1);

    // Creating one more time leaves the user provisioned with still only 1 email sent.
    const finalCreate: HttpResult = await send("POST", "/Users", scimCreate());
    expect(finalCreate.status).toBe(201);
    expect(privateUsersTable.rows).toHaveLength(1);
    expect(welcomeEmails()).toHaveLength(1);
  });

  test("when the private user signs in, the window ends and a subsequent SCIM create emails them again", async () => {
    const first: HttpResult = await send("POST", "/Users", scimCreate());
    expect(first.status).toBe(201);
    expect(welcomeEmails()).toHaveLength(1);

    // The private user signs in (closing the status page invitation email window).
    await InvitationEmailWindow.endForStatusPage({
      statusPageId: new ObjectID(STATUS_PAGE_ID),
      email: ADDRESS,
    });

    await send("DELETE", `/Users/${first.body["id"]}`);

    const second: HttpResult = await send("POST", "/Users", scimCreate());
    expect(second.status).toBe(201);
    expect(welcomeEmails()).toHaveLength(2);
    expect(projectCount()).toBe(2);
  });

  test("each status page has its own window for the same email address", async () => {
    expect((await send("POST", "/Users", scimCreate())).status).toBe(201);
    expect(welcomeEmails()).toHaveLength(1);

    activeStatusPageId = OTHER_STATUS_PAGE_ID;
    scimConfig.statusPageId = new ObjectID(OTHER_STATUS_PAGE_ID);

    expect((await send("POST", "/Users", scimCreate())).status).toBe(201);
    expect(welcomeEmails()).toHaveLength(2);
    expect(projectCount()).toBe(2);
  });
});
