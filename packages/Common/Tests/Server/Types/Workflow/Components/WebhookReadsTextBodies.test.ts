/*
 * A WORKFLOW'S WEBHOOK TRIGGER READS AMAZON SNS'S MESSAGES, PLAIN TEXT AND
 * CLOUDEVENTS.
 *
 * https://github.com/OneUptime/oneuptime/issues/7723: Amazon SNS posts every
 * message to an HTTPS subscription - the subscription confirmation, then
 * every notification - as JSON labelled "Content-Type: text/plain;
 * charset=UTF-8". The Webhook trigger read only JSON and form bodies, so a
 * topic pointed at a workflow started it with an empty Request Body: no
 * field for the next block to read, not even the SubscribeURL a workflow
 * could confirm the subscription with. It reads JSON sent as text/plain as
 * the JSON it is (WebhookRequestBody).
 *
 * https://github.com/OneUptime/oneuptime/issues/8430: any other text started
 * it with an empty Request Body too. It is the text now.
 *
 * https://github.com/OneUptime/oneuptime/issues/8429: Azure Event Grid's
 * CloudEvents arrive as application/cloudevents+json, which was empty as
 * well. Read as its JSON.
 *
 * The real trigger, over HTTP, behind the JSON parser StartServer runs for
 * every route: only WorkflowService is spied on, so no database is touched.
 */

jest.mock("isolated-vm", () => {
  return {};
});

import AppBodyParsers from "../../../../../Server/Middleware/AppBodyParsers";
import WorkflowService from "../../../../../Server/Services/WorkflowService";
import WebhookTrigger, {
  WEBHOOK_TEXT_BODY_LIMIT,
} from "../../../../../Server/Types/Workflow/Components/Webhook";
import { ExecuteWorkflowType } from "../../../../../Server/Types/Workflow/TriggerCode";
import Express, {
  createExpressApp,
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../../../../../Server/Utils/Express";
import { LARGE_REQUEST_BODY_LIMIT } from "../../../../../Server/Utils/RequestBodyLimit";
import {
  RequestBodyRefusal,
  readRequestBodyRefusal,
} from "../../../../../Server/Utils/RequestBodyRefusal";
import Workflow from "../../../../../Models/DatabaseModels/Workflow";
import { JSONObject } from "../../../../../Types/JSON";
import ComponentID from "../../../../../Types/Workflow/ComponentID";
import {
  SNS_CONFIRMATION_HEADERS,
  snsSubscriptionConfirmation,
} from "../../../../Utils/Monitor/SubscriptionConfirmationFixtures";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import http from "http";
import { AddressInfo } from "net";
import zlib from "zlib";

const WORKFLOW_ID: string = "7723cccc-9dad-41d1-80b4-00c04fd430c8";
const SECRET_KEY: string = "7723-webhook-secret";

let server: http.Server;
let origin: string;
const started: Array<ExecuteWorkflowType> = [];

beforeAll(async () => {
  /*
   * The workflow found by the key in the URL - by the key's lookup hash, as
   * the key is kept encrypted (#9012: WorkflowService.findOneByPresentedKey).
   */
  jest
    .spyOn(WorkflowService, "findOneByPresentedKey")
    .mockImplementation((async () => {
      const workflow: Workflow = new Workflow();
      workflow._id = WORKFLOW_ID;
      workflow.triggerId = ComponentID.Webhook;

      return workflow;
    }) as never);

  const router: ExpressRouter = Express.getRouter();

  await new WebhookTrigger().init({
    router: router,
    executeWorkflow: async (run: ExecuteWorkflowType): Promise<void> => {
      started.push(run);
    },
    scheduleWorkflow: async (): Promise<void> => {},
    removeWorkflow: async (): Promise<void> => {},
  });

  // As StartServer, for every route: gzip inflate, JSON, then forms.
  const app: ExpressApplication = createExpressApp();
  app.use((req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    AppBodyParsers.read(req, res, next, LARGE_REQUEST_BODY_LIMIT);
  });
  app.use((req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    AppBodyParsers.readForm(req, res, next, LARGE_REQUEST_BODY_LIMIT);
  });
  app.use("/workflow", router);
  app.use(
    (
      err: unknown,
      _req: ExpressRequest,
      res: ExpressResponse,
      _next: NextFunction,
    ) => {
      const refusal: RequestBodyRefusal | null = readRequestBodyRefusal(err);

      if (refusal) {
        res.status(refusal.status).json({ error: refusal.message });
        return;
      }

      res.status(500).json({ error: String(err) });
    },
  );

  server = app.listen(0, "127.0.0.1");
  await new Promise((resolve: (value: unknown) => void) => {
    server.once("listening", resolve);
  });
  origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

afterAll(async () => {
  jest.restoreAllMocks();
  await new Promise((resolve: (value: unknown) => void) => {
    server.close(resolve);
  });
});

// POSTs to the trigger's URL; the status it answered with.
function post(
  headers: Record<string, string>,
  body: string | Buffer,
): Promise<number> {
  return new Promise(
    (resolve: (status: number) => void, reject: (err: Error) => void) => {
      const outgoing: http.ClientRequest = http.request(
        `${origin}/workflow/trigger/${SECRET_KEY}`,
        { method: "POST", headers: headers },
        (response: http.IncomingMessage) => {
          response.resume();
          response.on("end", () => {
            resolve(response.statusCode || 0);
          });
        },
      );
      outgoing.on("error", reject);
      outgoing.write(body);
      outgoing.end();
    },
  );
}

async function trigger(
  headers: Record<string, string>,
  body: string | Buffer,
): Promise<JSONObject> {
  const before: number = started.length;

  expect(await post(headers, body)).toBe(200);
  expect(started.length).toBe(before + 1);

  return started[before]!.returnValues;
}

describe("a workflow's Webhook trigger", () => {
  test("starts the workflow with the SNS message, as SNS sends it", async () => {
    const values: JSONObject = await trigger(
      { ...SNS_CONFIRMATION_HEADERS },
      JSON.stringify(snsSubscriptionConfirmation()),
    );

    expect(values["request-body"]).toEqual(snsSubscriptionConfirmation());
    expect(
      (values["request-headers"] as JSONObject)["x-amz-sns-message-type"],
    ).toBe("SubscriptionConfirmation");
  });

  test("starts it with the text, for plain text", async () => {
    const values: JSONObject = await trigger(
      { "content-type": "text/plain" },
      "backup finished",
    );

    expect(values["request-body"]).toBe("backup finished");
  });

  test("starts it with the event, for a CloudEvent Azure Event Grid delivers", async () => {
    const event: JSONObject = {
      specversion: "1.0",
      type: "Microsoft.Resources.ResourceWriteSuccess",
      source: "/subscriptions/11111111-2222-3333-4444-555555555555",
      id: "831e1650-001e-001b-66ab-eeb76e069631",
      data: { operationName: "Microsoft.Compute/virtualMachines/write" },
    };

    const values: JSONObject = await trigger(
      { "content-type": "application/cloudevents+json; charset=utf-8" },
      JSON.stringify(event),
    );

    expect(values["request-body"]).toEqual(event);
  });

  test("still starts it with an empty body for a body of another type", async () => {
    const values: JSONObject = await trigger(
      { "content-type": "application/octet-stream" },
      "backup finished",
    );

    expect(values["request-body"]).toEqual({});
  });

  test("reads a JSON body as it always did", async () => {
    const values: JSONObject = await trigger(
      { "content-type": "application/json" },
      JSON.stringify({ event: "deployed" }),
    );

    expect(values["request-body"]).toEqual({ event: "deployed" });
  });

  test("reads text up to the JSON parser's own limit", () => {
    expect(WEBHOOK_TEXT_BODY_LIMIT).toBe("50mb");
  });

  test("REGRESSION (#8947): reads a gzipped JSON body as JSON", async () => {
    const values: JSONObject = await trigger(
      {
        "content-type": "application/json",
        "content-encoding": "gzip",
      },
      zlib.gzipSync(JSON.stringify({ event: "deployed", sha: "abc123" })),
    );

    expect(values["request-body"]).toEqual({
      event: "deployed",
      sha: "abc123",
    });
  });

  test("REGRESSION (#8947): reads a gzipped form body as parsed fields", async () => {
    const values: JSONObject = await trigger(
      {
        "content-type": "application/x-www-form-urlencoded",
        "content-encoding": "gzip",
      },
      zlib.gzipSync("event=deployed&env=prod"),
    );

    expect(values["request-body"]).toEqual({
      event: "deployed",
      env: "prod",
    });
  });

  test("REGRESSION (#8947): reads a gzipped text/plain body as its text or JSON", async () => {
    const plain: JSONObject = await trigger(
      {
        "content-type": "text/plain; charset=utf-8",
        "content-encoding": "gzip",
      },
      zlib.gzipSync("backup finished"),
    );

    expect(plain["request-body"]).toBe("backup finished");

    const sns: JSONObject = await trigger(
      { ...SNS_CONFIRMATION_HEADERS, "content-encoding": "gzip" },
      zlib.gzipSync(JSON.stringify(snsSubscriptionConfirmation())),
    );

    expect(sns["request-body"]).toEqual(snsSubscriptionConfirmation());
  });

  test("REGRESSION (#8947): reads a gzipped +json body as JSON, and another type as {}", async () => {
    const event: JSONObject = { specversion: "1.0", id: "gzip-wf-1" };
    const cloudEvent: JSONObject = await trigger(
      {
        "content-type": "application/cloudevents+json",
        "content-encoding": "gzip",
      },
      zlib.gzipSync(JSON.stringify(event)),
    );

    expect(cloudEvent["request-body"]).toEqual(event);

    const other: JSONObject = await trigger(
      {
        "content-type": "application/octet-stream",
        "content-encoding": "gzip",
      },
      zlib.gzipSync("raw"),
    );

    expect(other["request-body"]).toEqual({});
  });

  test("REGRESSION (#8947): refuses a gzipped malformed JSON body with 400", async () => {
    const status: number = await post(
      {
        "content-type": "application/json",
        "content-encoding": "gzip",
      },
      zlib.gzipSync("{bad json"),
    );

    expect(status).toBe(400);
  });
});
