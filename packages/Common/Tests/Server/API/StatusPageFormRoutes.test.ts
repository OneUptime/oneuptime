jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn().mockReturnValue(null),
      isConnected: jest.fn().mockReturnValue(false),
    },
  };
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

import StatusPageAPI from "../../../Server/API/StatusPageAPI";
import Redis from "../../../Server/Infrastructure/Redis";
import FormRateLimit, {
  FormRateLimitBucket,
  FormRateLimitFormSource,
} from "../../../Server/Middleware/FormRateLimit";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import FileService from "../../../Server/Services/FileService";
import FormService, {
  FORM_NOT_AVAILABLE_MESSAGE,
} from "../../../Server/Services/FormService";
import FormSubmissionFollowerService from "../../../Server/Services/FormSubmissionFollowerService";
import FormSubmissionMessageService from "../../../Server/Services/FormSubmissionMessageService";
import FormSubmissionService from "../../../Server/Services/FormSubmissionService";
import StatusPageService from "../../../Server/Services/StatusPageService";
import FormFollowUp from "../../../Server/Utils/Form/FormFollowUp";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import { expressErrorHandler } from "../../../Server/Utils/StartServer";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import File from "../../../Models/DatabaseModels/File";
import Form from "../../../Models/DatabaseModels/Form";
import FormSubmission from "../../../Models/DatabaseModels/FormSubmission";
import FormSubmissionFollower from "../../../Models/DatabaseModels/FormSubmissionFollower";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import Email from "../../../Types/Email";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import { meetsErrorMessageRule } from "../../../Types/Exception/ErrorMessageRule";
import MimeType from "../../../Types/File/MimeType";
import { FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE } from "../../../Types/Form/FormFollowUp";
import { getDefaultFormFields } from "../../../Types/Form/FormField";
import { FORM_SIGN_IN_REQUIRED_MESSAGE } from "../../../Types/Form/FormPrivateUserSignIn";
import FormTargetType from "../../../Types/Form/FormTargetType";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { STATUS_PAGE_NOT_FOUND_MESSAGE } from "../../../Types/StatusPage/StatusPageArchive";
import { STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE } from "../../../Types/StatusPage/StatusPageForms";
import { STATUS_PAGE_SIGN_IN_TO_VIEW_MESSAGE } from "../../../Types/StatusPage/StatusPageSignInMessages";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "@jest/globals";
import CookieParser from "cookie-parser";
import express from "express";
import http from "http";
import { AddressInfo } from "net";
import timers from "timers";

// See PublicFileOwnershipRoutes.test.ts: jsdom has no setImmediate, Express needs it.
if (
  typeof (globalThis as unknown as { setImmediate?: unknown }).setImmediate !==
  "function"
) {
  (globalThis as unknown as { setImmediate: unknown }).setImmediate =
    timers.setImmediate;
}

/*
 * THE ONLY FILES A STATUS PAGE'S FORMS SEND ARE THEIR OWN, TO VISITORS WHO
 * MAY SEE THEM (#13478).
 *
 * A status page that attaches forms (StatusPage.forms) serves them on its
 * Requests tab: the list of its forms, each form, and each request a
 * visitor follows up on. The only stored files those answers carry are a
 * form's logo and favicon, base64, inside the form (GET .../:formId) and
 * inside each of its requests (POST .../:formId/follow-up), read by
 * FormService, which keeps only files of the form's own project
 * (FileOwnership.keepProjectFile; ServedFilesHeldToOwnerGuard).
 *
 * Driven through a real Express app with the real StatusPageAPI router, the
 * real StatusPageForms, FormService and FormFollowUp; only the data layer,
 * the page's access check, the plan check and Redis are stubbed. It pins:
 *
 *   - the list of a page's forms reads no form's logo or favicon and sends
 *     none: the list shows no images;
 *   - a form's images go only with that form, attached to this page, of the
 *     page's own project, and only to a visitor the page and the form let
 *     in - never a form another status page attaches, never one of another
 *     project, never to a visitor the page turned away;
 *   - a request carries its form's images only when the visitor may read
 *     that request: never a request of another form, nor one the visitor
 *     does not follow on a form that does not share its requests;
 *   - never a file of another project, or of none, even when a form's row
 *     names one;
 *   - never a file read by its id: the images travel with their form only.
 *
 * And what the routes answer for an id that names nothing: a status page
 * id that is not an id, a sentence that says to check the link; a form id
 * that is not one, the answer every form a visitor may not use gets
 * (FORM_NOT_AVAILABLE_MESSAGE) - both before anything is read; and a page
 * gone since its access check let the visitor in, the answer that check
 * gives an archived page (STATUS_PAGE_NOT_FOUND_MESSAGE).
 *
 * The routes read the visitor's address only to hold it to each form's IP
 * allowlist and hand it to the form's captcha check; what counts each
 * visitor is FormRateLimit, in front of every one of them, through
 * ClientRateLimitCounter, an IPv6 visitor's /64 with it
 * (ClientRateLimitGuard, RateLimitsCountIpv6Networks). It counts each form
 * by the :formId in its path, a bucket per form for each visitor (#13480).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "5e000000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "5e000000-0000-4000-8000-000000000002",
);

// The page the visitor reads, and another page of the same project.
const PAGE_ID: string = "5e100000-0000-4000-8000-000000000001";
const OTHER_PAGE_ID: string = "5e100000-0000-4000-8000-000000000002";
// A page archived or deleted since its access check: no read finds it.
const GONE_PAGE_ID: string = "5e100000-0000-4000-8000-0000000000ff";

const ALICE: string = "alice@client.com";
const BOB: string = "bob@client.com";

function image(
  id: string,
  fileType: MimeType,
  text: string,
  // The project it was uploaded in; null for none.
  projectId: ObjectID | null,
): File {
  const row: File = new File();
  row._id = id;
  row.name = `${id}.img`;
  row.fileType = fileType;
  row.file = Buffer.from(text);
  row.isPublic = false;

  if (projectId) {
    row.projectId = projectId;
  }

  return row;
}

const LOGO_A: File = image(
  "f5000000-0000-4000-8000-00000000000a",
  MimeType.png,
  "logo of the outage form",
  PROJECT_ID,
);
const FAVICON_A: File = image(
  "f5000000-0000-4000-8000-0000000000fa",
  MimeType.svg,
  "<svg>favicon of the outage form</svg>",
  PROJECT_ID,
);
const LOGO_B: File = image(
  "f5000000-0000-4000-8000-00000000000b",
  MimeType.png,
  "logo of the other page's form",
  PROJECT_ID,
);
const LOGO_C: File = image(
  "f5000000-0000-4000-8000-00000000000c",
  MimeType.png,
  "logo of the change request form",
  PROJECT_ID,
);
const LOGO_S: File = image(
  "f5000000-0000-4000-8000-00000000000e",
  MimeType.png,
  "logo of the sign-in form",
  PROJECT_ID,
);
const LOGO_X: File = image(
  "f5000000-0000-4000-8000-0000000000ff",
  MimeType.png,
  "logo of another project's form",
  OTHER_PROJECT_ID,
);
// Named by a form of this project, as no write lets through.
const FOREIGN_FILE: File = image(
  "f5000000-0000-4000-8000-000000000f0e",
  MimeType.png,
  "another project's private bytes",
  OTHER_PROJECT_ID,
);
const UNOWNED_FILE: File = image(
  "f5000000-0000-4000-8000-000000000000",
  MimeType.png,
  "bytes of a file with no project",
  null,
);

const FILES: Array<File> = [
  LOGO_A,
  FAVICON_A,
  LOGO_B,
  LOGO_C,
  LOGO_S,
  LOGO_X,
  FOREIGN_FILE,
  UNOWNED_FILE,
];

function base64Of(file: File): string {
  return (file.file as Buffer).toString("base64");
}

function buildForm(data: {
  id: string;
  shareKey: string;
  name: string;
  projectId?: ObjectID;
  logo?: File;
  favicon?: File;
  enableFollowUps?: boolean;
  sharesAllRequests?: boolean;
  requireSignIn?: boolean;
}): Form {
  const form: Form = new Form();
  form._id = data.id;
  form.projectId = data.projectId || PROJECT_ID;
  form.name = data.name;
  form.isEnabled = true;
  form.shareKey = new ObjectID(data.shareKey);
  form.targetType = FormTargetType.Incident;
  form.fields = getDefaultFormFields(
    FormTargetType.Incident,
  ) as unknown as JSONArray;
  form.targetSettings = {};
  form.ipWhitelist = "";
  form.requireSignIn = Boolean(data.requireSignIn);
  form.requireSsoForLogin = false;
  form.enableFollowUps = Boolean(data.enableFollowUps);
  form.allowSignedInVisitorsToSeeAllRequests = Boolean(data.sharesAllRequests);

  if (data.logo) {
    form.logoFileId = new ObjectID(data.logo._id!);
    form.logoFile = data.logo;
    form.logoAltText = `${data.name} logo`;
  }

  if (data.favicon) {
    form.faviconFileId = new ObjectID(data.favicon._id!);
    form.faviconFile = data.favicon;
  }

  return form;
}

// Attached to the page; shares every request with its signed-in visitors.
const FORM_A: Form = buildForm({
  id: "5e200000-0000-4000-8000-00000000000a",
  shareKey: "5e300000-0000-4000-8000-00000000000a",
  name: "Report an Outage",
  logo: LOGO_A,
  favicon: FAVICON_A,
  enableFollowUps: true,
  sharesAllRequests: true,
});

// Attached to the other page only.
const FORM_B: Form = buildForm({
  id: "5e200000-0000-4000-8000-00000000000b",
  shareKey: "5e300000-0000-4000-8000-00000000000b",
  name: "Other Page's Form",
  logo: LOGO_B,
  enableFollowUps: true,
});

// Attached to the page; each visitor sees only the requests they follow.
const FORM_C: Form = buildForm({
  id: "5e200000-0000-4000-8000-00000000000c",
  shareKey: "5e300000-0000-4000-8000-00000000000c",
  name: "Request a Change",
  logo: LOGO_C,
  enableFollowUps: true,
});

// Attached to the page; its row names a file of another project and one of none.
const FORM_F: Form = buildForm({
  id: "5e200000-0000-4000-8000-00000000000f",
  shareKey: "5e300000-0000-4000-8000-00000000000f",
  name: "Borrowed Branding",
  logo: FOREIGN_FILE,
  favicon: UNOWNED_FILE,
});

// Attached to the page; asks its visitors to sign in.
const FORM_S: Form = buildForm({
  id: "5e200000-0000-4000-8000-00000000000e",
  shareKey: "5e300000-0000-4000-8000-00000000000e",
  name: "Signed-In Requests",
  logo: LOGO_S,
  requireSignIn: true,
});

// Of another project, though the page's row attaches it, as no write lets through.
const FORM_X: Form = buildForm({
  id: "5e200000-0000-4000-8000-0000000000ff",
  shareKey: "5e300000-0000-4000-8000-0000000000ff",
  name: "Another Project's Form",
  projectId: OTHER_PROJECT_ID,
  logo: LOGO_X,
});

const FORMS: Array<Form> = [FORM_A, FORM_B, FORM_C, FORM_F, FORM_S, FORM_X];

const ATTACHED: Record<string, Array<Form>> = {
  [PAGE_ID]: [FORM_A, FORM_C, FORM_F, FORM_S, FORM_X],
  [OTHER_PAGE_ID]: [FORM_B],
};

function submission(id: string, form: Form, title: string): FormSubmission {
  const row: FormSubmission = new FormSubmission();
  row._id = id;
  row.projectId = PROJECT_ID;
  row.formId = form.id!;
  row.title = title;
  row.targetType = FormTargetType.Incident;
  row.createdAt = new Date("2026-12-08T10:00:00.000Z");
  return row;
}

// Alice's request on the page's outage form.
const REQUEST_A: FormSubmission = submission(
  "5e400000-0000-4000-8000-00000000000a",
  FORM_A,
  "Checkout returns 500",
);
// Alice's request on the other page's form.
const REQUEST_B: FormSubmission = submission(
  "5e400000-0000-4000-8000-00000000000b",
  FORM_B,
  "Search is slow",
);
// Bob's request on the change form, which Alice does not follow.
const REQUEST_C_BOB: FormSubmission = submission(
  "5e400000-0000-4000-8000-0000000000cb",
  FORM_C,
  "Add a CDN header",
);
// Alice's request on the change form.
const REQUEST_C_ALICE: FormSubmission = submission(
  "5e400000-0000-4000-8000-0000000000ca",
  FORM_C,
  "Raise the upload limit",
);

const SUBMISSIONS: Array<FormSubmission> = [
  REQUEST_A,
  REQUEST_B,
  REQUEST_C_BOB,
  REQUEST_C_ALICE,
];

function follower(
  id: string,
  request: FormSubmission,
  email: string,
): FormSubmissionFollower {
  const row: FormSubmissionFollower = new FormSubmissionFollower();
  row._id = id;
  row.projectId = PROJECT_ID;
  row.formId = request.formId!;
  row.formSubmissionId = request.id!;
  row.email = new Email(email);
  row.isSubmitter = true;
  row.createdAt = new Date("2026-12-08T10:00:00.000Z");
  return row;
}

const FOLLOWERS: Array<FormSubmissionFollower> = [
  follower("5e500000-0000-4000-8000-00000000000a", REQUEST_A, ALICE),
  follower("5e500000-0000-4000-8000-00000000000b", REQUEST_B, ALICE),
  follower("5e500000-0000-4000-8000-0000000000cb", REQUEST_C_BOB, BOB),
  follower("5e500000-0000-4000-8000-0000000000ca", REQUEST_C_ALICE, ALICE),
];

/*
 * A row as Postgres hands it back: only the columns the read selected, a
 * relation (a form's logoFile, a page's forms) only when it was selected.
 */
function readColumns<T extends BaseModel>(
  row: T,
  select: Record<string, unknown>,
  read: T,
): T {
  for (const column of Object.keys(select)) {
    if (select[column]) {
      (read as unknown as Record<string, unknown>)[column] = (
        row as unknown as Record<string, unknown>
      )[column];
    }
  }

  return read;
}

function columnText(value: unknown): string {
  return value === undefined || value === null
    ? ""
    : String(value).trim().toLowerCase();
}

/*
 * Whether a row matches a query of the shapes FormFollowUp writes: a value
 * per column, or QueryHelper.any's list of ids.
 */
function matchesQuery(row: BaseModel, query: Record<string, unknown>): boolean {
  return Object.entries(query).every(
    ([column, wanted]: [string, unknown]): boolean => {
      const actual: string = columnText(
        (row as unknown as Record<string, unknown>)[column],
      );

      const parameters: unknown =
        wanted && typeof wanted === "object"
          ? (wanted as { objectLiteralParameters?: unknown })
              .objectLiteralParameters
          : undefined;

      if (parameters && typeof parameters === "object") {
        return Object.values(parameters as Record<string, unknown>)
          .flat()
          .map(columnText)
          .includes(actual);
      }

      return actual === columnText(wanted);
    },
  );
}

// Whether a select reads any file's bytes, however deep.
function readsFileBytes(select: unknown): boolean {
  if (!select || typeof select !== "object") {
    return false;
  }

  return Object.entries(select as Record<string, unknown>).some(
    ([column, value]: [string, unknown]): boolean => {
      return (column === "file" && value === true) || readsFileBytes(value);
    },
  );
}

interface HttpResult {
  status: number;
  raw: string;
  body: JSONObject | null;
}

function send(data: {
  port: number;
  method: "GET" | "POST";
  path: string;
  body?: JSONObject | undefined;
}): Promise<HttpResult> {
  return new Promise<HttpResult>(
    (resolve: (result: HttpResult) => void, reject: (e: Error) => void) => {
      const payload: string = data.body ? JSON.stringify(data.body) : "";
      const headers: http.OutgoingHttpHeaders = { tenantid: "" };

      if (data.method === "POST") {
        headers["content-type"] = "application/json";
        headers["content-length"] = Buffer.byteLength(payload);
      }

      const request: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: data.port,
          path: data.path,
          method: data.method,
          headers,
        },
        (response: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];

          response.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });

          response.on("end", () => {
            const raw: string = Buffer.concat(chunks).toString("utf8");
            let body: JSONObject | null = null;

            try {
              body = raw ? (JSON.parse(raw) as JSONObject) : null;
            } catch {
              body = null;
            }

            resolve({ status: response.statusCode || 0, raw, body });
          });
        },
      );

      request.on("error", reject);

      if (payload) {
        request.write(payload);
      }

      request.end();
    },
  );
}

const FORMS_PATH: string = "/api/status-page/forms";

function listPath(pageId: string): string {
  return `${FORMS_PATH}/${pageId}`;
}

function formPath(pageId: string, form: Form): string {
  return `${FORMS_PATH}/${pageId}/${form.id!.toString()}`;
}

function followUpPath(pageId: string, form: Form): string {
  return `${formPath(pageId, form)}/follow-up`;
}

function accessTo(request: FormSubmission): JSONObject {
  return { access: { submissionId: request.id!.toString() } };
}

// No file but the ones named, in any shape, anywhere in what was answered.
function expectOnlyImagesOf(result: HttpResult, shown: Array<File>): void {
  for (const file of FILES) {
    const bytes: Buffer = file.file as Buffer;

    expect({
      file: file.name,
      base64: result.raw.includes(base64Of(file)),
      text: result.raw.includes(bytes.toString("utf8")),
      // A Buffer as JSON writes it: its bytes, a list of numbers.
      byteList: result.raw.includes(JSON.stringify(Array.from(bytes))),
    }).toEqual({
      file: file.name,
      base64: shown.includes(file),
      text: false,
      byteList: false,
    });
  }
}

/*
 * One app for every test, its router the real StatusPageAPI's, and the
 * data layer each test reads, stubbed afresh.
 */
let server: http.Server;
let port: number;
let signedInAs: string | null = ALICE;
let hasReadAccess: boolean = true;
let pageSelects: Array<Record<string, unknown>> = [];
let fileReadsById: Array<string> = [];

beforeAll(async () => {
  const app: express.Express = express();
  app.use(CookieParser());
  app.use(express.json());
  app.use("/api", new StatusPageAPI().getRouter());
  app.use(expressErrorHandler);

  server = http.createServer(app);

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  port = (server.address() as AddressInfo).port;
});

afterAll(async () => {
  await new Promise<void>((resolve: () => void) => {
    server.close(() => {
      resolve();
    });
  });
});

beforeEach(() => {
  signedInAs = ALICE;
  hasReadAccess = true;
  pageSelects = [];
  fileReadsById = [];

  // The page's own access check: its IP allowlist, its sign-in, its password.
  jest
    .spyOn(StatusPageService, "hasReadAccess")
    .mockImplementation((async () => {
      return hasReadAccess
        ? { hasReadAccess: true }
        : {
            hasReadAccess: false,
            error: new NotAuthenticatedException(
              STATUS_PAGE_SIGN_IN_TO_VIEW_MESSAGE,
            ),
          };
    }) as never);

  // The private user the page signed in: their address carries into its forms.
  jest
    .spyOn(StatusPageService, "getSignedInPrivateUserEmail")
    .mockImplementation((async () => {
      return signedInAs;
    }) as never);

  jest
    .spyOn(StatusPageService, "findOneById")
    .mockImplementation((async (data: {
      id: ObjectID;
      select: Record<string, unknown>;
    }): Promise<StatusPage | null> => {
      pageSelects.push(data.select);

      const attached: Array<Form> | undefined = ATTACHED[data.id.toString()];

      if (!attached) {
        return null;
      }

      const page: StatusPage = new StatusPage();
      page._id = data.id.toString();
      page.projectId = PROJECT_ID;
      page.isArchived = false;
      page.isPublicStatusPage = false;

      const formsSelect: unknown = data.select["forms"];

      if (formsSelect && typeof formsSelect === "object") {
        page.forms = attached.map((form: Form): Form => {
          return readColumns(
            form,
            formsSelect as Record<string, unknown>,
            new Form(),
          );
        });
      }

      return page;
    }) as never);

  // FormService reads a form by its link's key, as root.
  jest.spyOn(FormService, "findOneBy").mockImplementation((async (data: {
    query: { shareKey?: ObjectID };
    select: Record<string, unknown>;
  }): Promise<Form | null> => {
    const form: Form | undefined = FORMS.find((candidate: Form): boolean => {
      return candidate.shareKey?.toString() === data.query.shareKey?.toString();
    });

    return form ? readColumns(form, data.select, new Form()) : null;
  }) as never);

  jest.spyOn(FormService, "isProjectOnPlan").mockResolvedValue(true as never);

  jest
    .spyOn(FormSubmissionFollowerService, "findOneBy")
    .mockImplementation((async (data: {
      query: Record<string, unknown>;
    }): Promise<FormSubmissionFollower | null> => {
      return (
        FOLLOWERS.find((row: FormSubmissionFollower): boolean => {
          return matchesQuery(row, data.query);
        }) || null
      );
    }) as never);

  jest
    .spyOn(FormSubmissionFollowerService, "findBy")
    .mockImplementation((async (data: {
      query: Record<string, unknown>;
    }): Promise<Array<FormSubmissionFollower>> => {
      return FOLLOWERS.filter((row: FormSubmissionFollower): boolean => {
        return matchesQuery(row, data.query);
      });
    }) as never);

  jest
    .spyOn(FormSubmissionService, "findOneBy")
    .mockImplementation((async (data: {
      query: Record<string, unknown>;
    }): Promise<FormSubmission | null> => {
      return (
        SUBMISSIONS.find((row: FormSubmission): boolean => {
          return matchesQuery(row, data.query);
        }) || null
      );
    }) as never);

  jest
    .spyOn(FormSubmissionService, "findOneById")
    .mockImplementation((async (data: {
      id: ObjectID;
    }): Promise<FormSubmission | null> => {
      return (
        SUBMISSIONS.find((row: FormSubmission): boolean => {
          return matchesQuery(row, { _id: data.id });
        }) || null
      );
    }) as never);

  jest.spyOn(FormSubmissionService, "findBy").mockImplementation((async (data: {
    query: Record<string, unknown>;
  }): Promise<Array<FormSubmission>> => {
    return SUBMISSIONS.filter((row: FormSubmission): boolean => {
      return matchesQuery(row, data.query);
    });
  }) as never);

  jest
    .spyOn(FormSubmissionMessageService, "findBy")
    .mockResolvedValue([] as never);
  jest
    .spyOn(FormSubmissionMessageService, "findOneBy")
    .mockResolvedValue(null as never);

  // No route here reads a file by its id: the images travel with their form.
  jest.spyOn(FileService, "findOneById").mockImplementation((async (data: {
    id: ObjectID;
  }) => {
    fileReadsById.push(data.id.toString());
    return null;
  }) as never);
  jest.spyOn(FileService, "findOneBy").mockImplementation((async () => {
    fileReadsById.push("findOneBy");
    return null;
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the files a status page's forms send", () => {
  describe("the list of a page's forms", () => {
    it("reads no form's logo or favicon, and sends none: the list shows no images", async () => {
      const getMyRequests: jest.SpyInstance = jest.spyOn(
        FormFollowUp,
        "getMyRequests",
      );

      const result: HttpResult = await send({
        port,
        method: "GET",
        path: listPath(PAGE_ID),
      });

      expect(result.status).toBe(200);

      // The page's own forms, its project's only.
      expect(
        (result.body!["forms"] as Array<JSONObject>).map(
          (form: JSONObject): unknown => {
            return form["formId"];
          },
        ),
      ).toEqual([
        FORM_A.id!.toString(),
        FORM_C.id!.toString(),
        FORM_F.id!.toString(),
        FORM_S.id!.toString(),
      ]);

      // Alice's requests on the page's forms: never one of another page's form.
      expect(
        (result.body!["requests"] as Array<JSONObject>)
          .map((request: JSONObject): unknown => {
            return request["submissionId"];
          })
          .sort(),
      ).toEqual(
        [REQUEST_A.id!.toString(), REQUEST_C_ALICE.id!.toString()].sort(),
      );

      expectOnlyImagesOf(result, []);

      // Its read of the page's forms selects no file's bytes...
      expect(pageSelects.length).toBeGreaterThan(0);

      for (const select of pageSelects) {
        expect(readsFileBytes(select)).toBe(false);
      }

      // ...so the forms it hands on to the visitor's requests carry none.
      expect(getMyRequests).toHaveBeenCalledTimes(2);

      for (const call of getMyRequests.mock.calls) {
        const form: Form = (call[0] as { form: Form }).form;

        expect({
          form: form.name,
          logoFile: form.logoFile,
          faviconFile: form.faviconFile,
        }).toEqual({
          form: form.name,
          logoFile: undefined,
          faviconFile: undefined,
        });
      }

      expect(fileReadsById).toEqual([]);
    });

    it("sends nothing to a visitor the page turned away", async () => {
      hasReadAccess = false;

      const result: HttpResult = await send({
        port,
        method: "GET",
        path: listPath(PAGE_ID),
      });

      expect(result.status).toBe(401);
      expect(result.body!["error"]).toBe(STATUS_PAGE_SIGN_IN_TO_VIEW_MESSAGE);
      expectOnlyImagesOf(result, []);
      // Turned away before anything of the page was read.
      expect(pageSelects).toEqual([]);
    });
  });

  describe("a form of the page", () => {
    it("sends the form's own logo and favicon, base64, inside the form", async () => {
      const result: HttpResult = await send({
        port,
        method: "GET",
        path: formPath(PAGE_ID, FORM_A),
      });

      expect(result.status).toBe(200);
      expect(result.body!["logo"]).toEqual({
        type: MimeType.png,
        data: base64Of(LOGO_A),
      });
      expect(result.body!["favicon"]).toEqual({
        type: MimeType.svg,
        data: base64Of(FAVICON_A),
      });
      expectOnlyImagesOf(result, [LOGO_A, FAVICON_A]);
      expect(fileReadsById).toEqual([]);
    });

    it("never a form another status page attaches, though that page sends it", async () => {
      const elsewhere: HttpResult = await send({
        port,
        method: "GET",
        path: formPath(PAGE_ID, FORM_B),
      });

      expect(elsewhere.status).toBe(404);
      expect(elsewhere.body!["error"]).toBe(FORM_NOT_AVAILABLE_MESSAGE);
      expectOnlyImagesOf(elsewhere, []);

      // Its own page does send it: what refused it above is the page.
      const onItsPage: HttpResult = await send({
        port,
        method: "GET",
        path: formPath(OTHER_PAGE_ID, FORM_B),
      });

      expect(onItsPage.status).toBe(200);
      expectOnlyImagesOf(onItsPage, [LOGO_B]);
    });

    it("never a form of another project, even when the page's row attaches one", async () => {
      const result: HttpResult = await send({
        port,
        method: "GET",
        path: formPath(PAGE_ID, FORM_X),
      });

      expect(result.status).toBe(404);
      expect(result.body!["error"]).toBe(FORM_NOT_AVAILABLE_MESSAGE);
      expectOnlyImagesOf(result, []);
    });

    it("never a file of another project, or of none, even when a form's row names one", async () => {
      const result: HttpResult = await send({
        port,
        method: "GET",
        path: formPath(PAGE_ID, FORM_F),
      });

      // The form is sent, without the images that are not its project's.
      expect(result.status).toBe(200);
      expect(result.body!["name"]).toBe(FORM_F.name);
      expect(result.body!["logo"]).toBeUndefined();
      expect(result.body!["logoAltText"]).toBeUndefined();
      expect(result.body!["favicon"]).toBeUndefined();
      expectOnlyImagesOf(result, []);
      expect(fileReadsById).toEqual([]);
    });

    it("only to a visitor the page lets in, and the form's sign-in lets in", async () => {
      hasReadAccess = false;

      const turnedAway: HttpResult = await send({
        port,
        method: "GET",
        path: formPath(PAGE_ID, FORM_A),
      });

      expect(turnedAway.status).toBe(401);
      expect(turnedAway.body!["error"]).toBe(
        STATUS_PAGE_SIGN_IN_TO_VIEW_MESSAGE,
      );
      expectOnlyImagesOf(turnedAway, []);

      // A form that asks its visitors to sign in, for a visitor the page did not sign in.
      hasReadAccess = true;
      signedInAs = null;

      const notSignedIn: HttpResult = await send({
        port,
        method: "GET",
        path: formPath(PAGE_ID, FORM_S),
      });

      expect(notSignedIn.status).toBe(401);
      expect(notSignedIn.body!["error"]).toBe(FORM_SIGN_IN_REQUIRED_MESSAGE);
      expectOnlyImagesOf(notSignedIn, []);

      // Signed in by the page, the visitor reads it with its logo.
      signedInAs = ALICE;

      const signedIn: HttpResult = await send({
        port,
        method: "GET",
        path: formPath(PAGE_ID, FORM_S),
      });

      expect(signedIn.status).toBe(200);
      expectOnlyImagesOf(signedIn, [LOGO_S]);
    });
  });

  describe("a request on a form of the page", () => {
    it("carries its form's images for a request the visitor may read", async () => {
      const result: HttpResult = await send({
        port,
        method: "POST",
        path: followUpPath(PAGE_ID, FORM_A),
        body: accessTo(REQUEST_A),
      });

      expect(result.status).toBe(200);
      expect(result.body!["submissionId"]).toBe(REQUEST_A.id!.toString());
      expect(result.body!["logo"]).toEqual({
        type: MimeType.png,
        data: base64Of(LOGO_A),
      });
      expectOnlyImagesOf(result, [LOGO_A, FAVICON_A]);
      expect(fileReadsById).toEqual([]);
    });

    it("never a request of another form, though the visitor follows it and this form shares every request", async () => {
      const result: HttpResult = await send({
        port,
        method: "POST",
        path: followUpPath(PAGE_ID, FORM_A),
        body: accessTo(REQUEST_B),
      });

      expect(result.status).toBe(404);
      expect(result.body!["error"]).toBe(FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE);
      expectOnlyImagesOf(result, []);
    });

    it("never through a form another status page attaches", async () => {
      const result: HttpResult = await send({
        port,
        method: "POST",
        path: followUpPath(PAGE_ID, FORM_B),
        body: accessTo(REQUEST_B),
      });

      expect(result.status).toBe(404);
      expect(result.body!["error"]).toBe(FORM_NOT_AVAILABLE_MESSAGE);
      expectOnlyImagesOf(result, []);
    });

    it("never a request the visitor does not follow, on a form that does not share its requests", async () => {
      const notFollowed: HttpResult = await send({
        port,
        method: "POST",
        path: followUpPath(PAGE_ID, FORM_C),
        body: accessTo(REQUEST_C_BOB),
      });

      expect(notFollowed.status).toBe(404);
      expect(notFollowed.body!["error"]).toBe(
        FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE,
      );
      expectOnlyImagesOf(notFollowed, []);

      // The request the visitor follows on the same form does carry them.
      const followed: HttpResult = await send({
        port,
        method: "POST",
        path: followUpPath(PAGE_ID, FORM_C),
        body: accessTo(REQUEST_C_ALICE),
      });

      expect(followed.status).toBe(200);
      expectOnlyImagesOf(followed, [LOGO_C]);
    });

    it("nothing to a visitor the page turned away", async () => {
      hasReadAccess = false;

      const result: HttpResult = await send({
        port,
        method: "POST",
        path: followUpPath(PAGE_ID, FORM_A),
        body: accessTo(REQUEST_A),
      });

      expect(result.status).toBe(401);
      expectOnlyImagesOf(result, []);
    });
  });
});

describe("what the forms routes answer for an id that names nothing", () => {
  it("a status page id that is not an id: a sentence that says to check the link, before anything is read", async () => {
    for (const path of [
      listPath("not-a-status-page"),
      formPath("not-a-status-page", FORM_A),
    ]) {
      const result: HttpResult = await send({ port, method: "GET", path });

      expect({
        path,
        status: result.status,
        error: result.body!["error"],
      }).toEqual({
        path,
        status: 404,
        error: STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE,
      });
    }

    expect(pageSelects).toEqual([]);
  });

  it("a page gone since its access check let the visitor in: the answer that check gives an archived page", async () => {
    const result: HttpResult = await send({
      port,
      method: "GET",
      path: listPath(GONE_PAGE_ID),
    });

    expect(result.status).toBe(404);
    expect(result.body!["error"]).toBe(STATUS_PAGE_NOT_FOUND_MESSAGE);
  });

  it("a form id that is not one: the answer a form the page does not attach gets, before anything is read", async () => {
    const notAttached: HttpResult = await send({
      port,
      method: "GET",
      path: formPath(PAGE_ID, FORM_B),
    });

    expect(notAttached.status).toBe(404);

    pageSelects = [];

    for (const result of [
      await send({
        port,
        method: "GET",
        path: `${listPath(PAGE_ID)}/not-a-form`,
      }),
      await send({
        port,
        method: "POST",
        path: `${listPath(PAGE_ID)}/not-a-form/follow-up`,
        body: accessTo(REQUEST_A),
      }),
    ]) {
      expect({ status: result.status, error: result.body!["error"] }).toEqual({
        status: 404,
        error: notAttached.body!["error"],
      });
      expect(result.body!["error"]).toBe(FORM_NOT_AVAILABLE_MESSAGE);
    }

    expect(pageSelects).toEqual([]);
  });

  it("each answer to an id that is not one is a sentence that says what happened and what to do", () => {
    expect(
      meetsErrorMessageRule(STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE),
    ).toBe(true);
    expect(meetsErrorMessageRule(FORM_NOT_AVAILABLE_MESSAGE)).toBe(true);
  });
});

interface RouterLayer {
  route?: {
    path: string;
    methods: Record<string, boolean>;
    stack: Array<{ handle: unknown }>;
  };
}

describe("every forms route is counted per visitor before anything is read", () => {
  it("is behind FormRateLimit, ahead of the user middleware and the route: its reads by the Read bucket, its writes by the Submit bucket", () => {
    const buckets: Map<unknown, FormRateLimitBucket> = new Map();

    jest.spyOn(FormRateLimit, "getMiddleware").mockImplementation(((
      bucket: FormRateLimitBucket,
    ) => {
      const limit: (
        req: ExpressRequest,
        res: ExpressResponse,
        next: NextFunction,
      ) => Promise<void> = async (
        _req: ExpressRequest,
        _res: ExpressResponse,
        next: NextFunction,
      ): Promise<void> => {
        next();
      };

      buckets.set(limit, bucket);

      return limit;
    }) as never);

    const layers: Array<RouterLayer> = (
      new StatusPageAPI().getRouter() as unknown as {
        stack: Array<RouterLayer>;
      }
    ).stack;

    const counted: Record<string, Array<FormRateLimitBucket | undefined>> = {};

    for (const layer of layers) {
      if (!layer.route || !layer.route.path.startsWith("/status-page/forms")) {
        continue;
      }

      const handlers: Array<unknown> = layer.route.stack.map(
        (entry: { handle: unknown }): unknown => {
          return entry.handle;
        },
      );

      const limits: Array<unknown> = handlers.filter(
        (handler: unknown): boolean => {
          return buckets.has(handler);
        },
      );

      for (const method of Object.keys(layer.route.methods)) {
        const key: string = `${method.toUpperCase()} ${layer.route.path}`;

        counted[key] = limits.map(
          (limit: unknown): FormRateLimitBucket | undefined => {
            return buckets.get(limit);
          },
        );

        // Counted before the user middleware reads a session, and before the route.
        const at: number = handlers.indexOf(limits[0]);

        expect({
          key,
          isCountedFirst:
            limits.length === 1 &&
            at <
              handlers.indexOf(UserMiddleware.getPublicRouteUserMiddleware) &&
            at < handlers.length - 1,
        }).toEqual({ key, isCountedFirst: true });
      }
    }

    expect(counted).toEqual({
      "GET /status-page/forms/:statusPageId": [FormRateLimitBucket.Read],
      "GET /status-page/forms/:statusPageId/:formId": [
        FormRateLimitBucket.Read,
      ],
      "POST /status-page/forms/:statusPageId/:formId/submit": [
        FormRateLimitBucket.Submit,
      ],
      "POST /status-page/forms/:statusPageId/:formId/follow-up": [
        FormRateLimitBucket.Read,
      ],
      "POST /status-page/forms/:statusPageId/:formId/follow-up/reply": [
        FormRateLimitBucket.Submit,
      ],
      "POST /status-page/forms/:statusPageId/:formId/follow-up/people": [
        FormRateLimitBucket.Submit,
      ],
      "POST /status-page/forms/:statusPageId/:formId/follow-up/stop": [
        FormRateLimitBucket.Submit,
      ],
    });
  });

  /*
   * The routes name a form by its id and have no :shareKey, so a limiter
   * reading the share key put every form of every page in one bucket per
   * visitor (#13480). Each keys its form by the :formId in its path.
   */
  it("keys each form by the :formId in its path, never by a share key the routes do not have", () => {
    const sources: Map<unknown, FormRateLimitFormSource | undefined> =
      new Map();

    jest.spyOn(FormRateLimit, "getMiddleware").mockImplementation(((
      _bucket: FormRateLimitBucket,
      source?: FormRateLimitFormSource,
    ) => {
      const limit: (
        req: ExpressRequest,
        res: ExpressResponse,
        next: NextFunction,
      ) => Promise<void> = async (
        _req: ExpressRequest,
        _res: ExpressResponse,
        next: NextFunction,
      ): Promise<void> => {
        next();
      };

      sources.set(limit, source);

      return limit;
    }) as never);

    const layers: Array<RouterLayer> = (
      new StatusPageAPI().getRouter() as unknown as {
        stack: Array<RouterLayer>;
      }
    ).stack;

    const keyedBy: Record<
      string,
      Array<FormRateLimitFormSource | undefined>
    > = {};

    for (const layer of layers) {
      if (!layer.route || !layer.route.path.startsWith("/status-page/forms")) {
        continue;
      }

      const limits: Array<unknown> = layer.route.stack
        .map((entry: { handle: unknown }): unknown => {
          return entry.handle;
        })
        .filter((handler: unknown): boolean => {
          return sources.has(handler);
        });

      for (const method of Object.keys(layer.route.methods)) {
        keyedBy[`${method.toUpperCase()} ${layer.route.path}`] = limits.map(
          (limit: unknown): FormRateLimitFormSource | undefined => {
            return sources.get(limit);
          },
        );
      }
    }

    // The seven routes, the list of a page's forms among them (it names none).
    expect(Object.keys(keyedBy)).toHaveLength(7);

    for (const [route, source] of Object.entries(keyedBy)) {
      expect({ route, source }).toEqual({
        route,
        source: [FormRateLimitFormSource.FormId],
      });
    }
  });
});

/*
 * The same through the routes themselves, with a Redis that counts (#13480):
 * two forms of one page are a bucket each for a visitor, both in the
 * visitor's one per-address counter, and a form id that is not one counts
 * in the one bucket every such id shares.
 */
interface CountingPipeline {
  incr: (key: string) => CountingPipeline;
  expire: (key: string, ttlSeconds: number) => CountingPipeline;
  exec: () => Promise<Array<[null, number]>>;
}

// INCR and EXPIRE in pipelines, as ClientRateLimitCounter asks.
function countingRedis(counts: Map<string, number>): {
  pipeline: () => CountingPipeline;
} {
  return {
    pipeline: (): CountingPipeline => {
      const results: Array<[null, number]> = [];

      const pipeline: CountingPipeline = {
        incr: (key: string): CountingPipeline => {
          const next: number = (counts.get(key) || 0) + 1;
          counts.set(key, next);
          results.push([null, next]);
          return pipeline;
        },
        expire: (): CountingPipeline => {
          results.push([null, 1]);
          return pipeline;
        },
        exec: async (): Promise<Array<[null, number]>> => {
          return results;
        },
      };

      return pipeline;
    },
  };
}

// form:rl:<bucket>:fi:<form>:<visitor>:<window>
const PER_FORM_KEY: RegExp =
  /^form:rl:([a-z]+):fi:(k:[0-9a-f-]+|invalid|none):/;
// form:rl:<bucket>:i:<visitor>:<window>
const PER_ADDRESS_KEY: RegExp = /^form:rl:([a-z]+):i:/;

describe("each form a status page attaches is counted for a visitor on its own", () => {
  const getClientMock: ReturnType<typeof jest.fn> =
    Redis.getClient as unknown as ReturnType<typeof jest.fn>;
  const isConnectedMock: ReturnType<typeof jest.fn> =
    Redis.isConnected as unknown as ReturnType<typeof jest.fn>;

  let counts: Map<string, number> = new Map();

  beforeEach(() => {
    counts = new Map();
    getClientMock.mockReturnValue(countingRedis(counts));
    isConnectedMock.mockReturnValue(true);
  });

  afterEach(() => {
    getClientMock.mockReturnValue(null);
    isConnectedMock.mockReturnValue(false);
  });

  // What each per-form counter holds, by bucket and form: "read k:<form id>".
  function perForm(): Record<string, number> {
    const found: Record<string, number> = {};

    for (const [key, count] of counts) {
      const match: RegExpMatchArray | null = key.match(PER_FORM_KEY);

      if (match) {
        found[`${match[1]} ${match[2]}`] = count;
      }
    }

    return found;
  }

  // What each per-address counter holds, by bucket.
  function perAddress(): Array<string> {
    return Array.from(counts.entries())
      .filter(([key]: [string, number]): boolean => {
        return PER_ADDRESS_KEY.test(key);
      })
      .map(([key, count]: [string, number]): string => {
        return `${key.match(PER_ADDRESS_KEY)![1]} ${count}`;
      });
  }

  it("two forms of one page: a bucket each, and both in the visitor's one per-address counter", async () => {
    expect(
      (await send({ port, method: "GET", path: formPath(PAGE_ID, FORM_A) }))
        .status,
    ).toBe(200);
    expect(
      (await send({ port, method: "GET", path: formPath(PAGE_ID, FORM_C) }))
        .status,
    ).toBe(200);
    await send({
      port,
      method: "POST",
      path: followUpPath(PAGE_ID, FORM_C),
      body: accessTo(REQUEST_C_ALICE),
    });
    // The list of the page's forms names no form.
    await send({ port, method: "GET", path: listPath(PAGE_ID) });

    expect(perForm()).toEqual({
      [`read k:${FORM_A.id!.toString()}`]: 1,
      [`read k:${FORM_C.id!.toString()}`]: 2,
      "read none": 1,
    });
    expect(perAddress()).toEqual(["read 4"]);
  });

  it("a form id that is not one: the one invalid bucket, whatever it says", async () => {
    for (const formId of ["not-a-form-id", "%25%25%25", "*"]) {
      expect(
        (
          await send({
            port,
            method: "GET",
            path: `${FORMS_PATH}/${PAGE_ID}/${formId}`,
          })
        ).status,
      ).toBe(404);
    }

    expect(perForm()).toEqual({ "read invalid": 3 });
    expect(perAddress()).toEqual(["read 3"]);
  });
});
