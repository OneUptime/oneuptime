import CallService from "../../../../Server/Services/CallService";
import MailService from "../../../../Server/Services/MailService";
import SmsService from "../../../../Server/Services/SmsService";
import TelegramService from "../../../../Server/Services/TelegramService";
import WebhookService from "../../../../Server/Services/WebhookService";
import WhatsAppService from "../../../../Server/Services/WhatsAppService";
import QueueJobConnections from "../../../../Server/Infrastructure/Postgres/QueueJobConnections";
import ClientRefusalLog from "../../../../Server/Utils/ClientRefusalLog";
import logger from "../../../../Server/Utils/Logger";
import BlockedProjectNotifications from "../../../../Server/Utils/Notification/BlockedProjectNotifications";
import InProcessNotificationApi, {
  NotificationApiAnswer,
  NotificationApiHandler,
} from "../../../../Server/Utils/Notification/InProcessNotificationApi";
import ErrorClassResolver from "../../../../Server/Utils/Telemetry/ErrorClassResolver";
import TelemetryContext from "../../../../Server/Utils/Telemetry/TelemetryContext";
import EmptyResponseData from "../../../../Types/API/EmptyResponse";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import TwilioConfig from "../../../../Types/CallAndSMS/TwilioConfig";
import Email from "../../../../Types/Email";
import EmailTemplateType from "../../../../Types/Email/EmailTemplateType";
import APIException from "../../../../Types/Exception/ApiException";
import BadDataException from "../../../../Types/Exception/BadDataException";
import Exception from "../../../../Types/Exception/Exception";
import ExceptionCode from "../../../../Types/Exception/ExceptionCode";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import {
  ERROR_REFERENCE_FIELD,
  getUnexplainedServerErrorMessage,
  isErrorReference,
} from "../../../../Types/Exception/UnexplainedError";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Phone from "../../../../Types/Phone";
import {
  UNIT_OF_WORK_ATTRIBUTE_KEY,
  UnitOfWork,
} from "../../../../Types/Telemetry/UnitOfWork";
import API from "../../../../Utils/API";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * THE NOTIFICATION API, CALLED IN THE PROCESS THAT SERVES IT (#12335).
 *
 * Every email, SMS, call, WhatsApp and Telegram message and outgoing
 * webhook was an HTTP request from Common's service for it to the
 * notification API - in the default deployment, a request from the App
 * process to itself. Where the process serves the API, its routes'
 * handlers are served here (InProcessNotificationApi.serve), and each
 * service hands its route the body there and then: the very JSON it would
 * have posted, answered as the request would have been. Elsewhere it posts,
 * as before.
 */

const EMAIL_ROUTE: string = "/api/notification/email/send";

const ROUTES: Array<string> = [
  EMAIL_ROUTE,
  "/api/notification/sms/send",
  "/api/notification/call/make-call",
  "/api/notification/whatsapp/send",
  "/api/notification/telegram/send",
  "/api/notification/webhook/send",
];

const PROJECT_ID: ObjectID = new ObjectID(
  "a0000000-0000-4000-8000-00000000000a",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "b0000000-0000-4000-8000-00000000000b",
);
const TIMELINE_ID: ObjectID = new ObjectID(
  "c0000000-0000-4000-8000-00000000000c",
);

const TWILIO: TwilioConfig = {
  accountSid: "AC-project",
  authToken: "token",
  primaryPhoneNumber: new Phone("+15550000100"),
  secondaryPhoneNumbers: [new Phone("+445550000100")],
};

interface Channel {
  name: string;
  route: string;
  send: () => Promise<unknown>;
}

// One message on each channel, as a notification sends it.
const CHANNELS: Array<Channel> = [
  {
    name: "email",
    route: EMAIL_ROUTE,
    send: (): Promise<unknown> => {
      return MailService.sendMail(
        {
          toEmail: new Email("owner@acme.example"),
          templateType: EmailTemplateType.SimpleMessage,
          vars: { subject: "Checkout is down", message: "It is." },
          subject: "Checkout is down",
          isSubjectLiteral: true,
          ccEmails: [new Email("copy@acme.example")],
        },
        {
          projectId: PROJECT_ID,
          incidentId: INCIDENT_ID,
          userOnCallLogTimelineId: TIMELINE_ID,
        },
      );
    },
  },
  {
    name: "SMS",
    route: "/api/notification/sms/send",
    send: (): Promise<unknown> => {
      return SmsService.sendSms(
        { to: new Phone("+15550000001"), message: "Checkout is down." },
        {
          projectId: PROJECT_ID,
          incidentId: INCIDENT_ID,
          customTwilioConfig: TWILIO,
          failIfNotSent: true,
        },
      );
    },
  },
  {
    name: "call",
    route: "/api/notification/call/make-call",
    send: (): Promise<unknown> => {
      return CallService.makeCall(
        {
          to: new Phone("+15550000002"),
          data: [{ sayMessage: "Checkout is down." }],
        },
        {
          projectId: PROJECT_ID,
          userOnCallLogTimelineId: TIMELINE_ID,
          customTwilioConfig: TWILIO,
        },
      );
    },
  },
  {
    name: "WhatsApp",
    route: "/api/notification/whatsapp/send",
    send: (): Promise<unknown> => {
      return WhatsAppService.sendWhatsAppMessage(
        {
          to: new Phone("+15550000003"),
          body: "",
          templateKey: "oneuptime_incident_created_owner_notification",
          templateVariables: { incident_title: "Checkout is down" },
        },
        { projectId: PROJECT_ID, incidentId: INCIDENT_ID },
      );
    },
  },
  {
    name: "Telegram",
    route: "/api/notification/telegram/send",
    send: (): Promise<unknown> => {
      return TelegramService.sendTelegramMessage(
        {
          to: "chat-1",
          body: "<b>Checkout is down</b>",
          parseMode: "HTML",
          disableWebPagePreview: true,
        },
        { projectId: PROJECT_ID, incidentId: INCIDENT_ID },
      );
    },
  },
  {
    name: "webhook",
    route: "/api/notification/webhook/send",
    send: (): Promise<unknown> => {
      return WebhookService.sendWebhook(
        {
          url: "https://hooks.acme.example/oneuptime",
          eventType: "incident.created",
          payload: { incidentId: INCIDENT_ID.toString(), at: "now" },
          secret: "s3cret",
        },
        { projectId: PROJECT_ID, incidentId: INCIDENT_ID },
      );
    },
  },
];

function taken(): HTTPResponse<EmptyResponseData> {
  return new HTTPResponse<EmptyResponseData>(200, {} as EmptyResponseData, {});
}

// Served with a handler that refuses with `error`: the answer to a post.
async function answerTo(error: unknown): Promise<HTTPErrorResponse> {
  InProcessNotificationApi.serve(EMAIL_ROUTE, async (): Promise<void> => {
    throw error;
  });

  const answer: NotificationApiAnswer | null =
    await InProcessNotificationApi.post({
      route: EMAIL_ROUTE,
      body: {},
      timeoutInMs: 1000,
    });

  expect(answer).toBeInstanceOf(HTTPErrorResponse);

  return answer as HTTPErrorResponse;
}

describe("InProcessNotificationApi", () => {
  let post: ReturnType<typeof jest.spyOn>;
  let logError: SpyInstance<typeof logger.error>;
  let logDebug: SpyInstance<typeof logger.debug>;
  let logWarn: SpyInstance<typeof logger.warn>;

  beforeEach(() => {
    post = jest.spyOn(API, "post").mockResolvedValue(taken() as never);
    logError = jest.spyOn(logger, "error").mockImplementation((): void => {});
    logDebug = jest.spyOn(logger, "debug").mockImplementation((): void => {});
    logWarn = jest.spyOn(logger, "warn").mockImplementation((): void => {});
    ClientRefusalLog.counter.clear();
    // No project here is blocked, and nothing asks the database.
    jest
      .spyOn(BlockedProjectNotifications, "getRefusal")
      .mockResolvedValue(null);
  });

  afterEach(() => {
    for (const route of ROUTES) {
      InProcessNotificationApi.serve(route, null);
    }
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("a route this process does not serve answers null: its caller posts the request", async () => {
    expect(InProcessNotificationApi.isServed(EMAIL_ROUTE)).toBe(false);
    expect(
      await InProcessNotificationApi.post({
        route: EMAIL_ROUTE,
        body: { toEmail: "owner@acme.example" },
        timeoutInMs: 1000,
      }),
    ).toBeNull();
  });

  test("a route served here is handed the body as it crosses the wire, and answers 200 with nothing in it", async () => {
    const handed: Array<JSONObject> = [];
    const body: JSONObject = {
      projectId: PROJECT_ID as unknown as JSONObject,
      toEmail: new Email("owner@acme.example") as unknown as JSONObject,
      vars: { title: "Checkout is down" },
      left: undefined as unknown as JSONObject,
    };

    InProcessNotificationApi.serve(
      EMAIL_ROUTE,
      async (received: JSONObject): Promise<void> => {
        handed.push(received);
      },
    );

    const answer: NotificationApiAnswer | null =
      await InProcessNotificationApi.post({
        route: EMAIL_ROUTE,
        body: body,
        timeoutInMs: 1000,
      });

    expect(answer).toBeInstanceOf(HTTPResponse);
    expect(answer).not.toBeInstanceOf(HTTPErrorResponse);
    expect(answer!.statusCode).toBe(200);
    expect(answer!.data).toEqual({});

    // The JSON a request carries: ids and emails as JSON writes them, nothing undefined.
    expect(handed).toEqual([JSON.parse(JSON.stringify(body))]);
    expect(handed[0]).not.toBe(body);
    expect(Object.keys(handed[0]!)).not.toContain("left");
  });

  test("the route's code runs as the request did: an HTTP request's unit of work, an id of its own, the caller's own scope untouched", async () => {
    const seen: Array<Record<string, string | number | boolean>> = [];
    const insideRequest: Array<boolean> = [];

    InProcessNotificationApi.serve(EMAIL_ROUTE, async (): Promise<void> => {
      await Promise.resolve();
      seen.push({ ...TelemetryContext.getAttributes() });
      insideRequest.push(ErrorClassResolver.isInsideHttpRequest());
    });

    await TelemetryContext.runWithContext(
      {
        [UNIT_OF_WORK_ATTRIBUTE_KEY]: UnitOfWork.WorkerJob,
        projectId: PROJECT_ID.toString(),
      },
      async (): Promise<void> => {
        await InProcessNotificationApi.post({
          route: EMAIL_ROUTE,
          body: {},
          timeoutInMs: 1000,
        });
        await InProcessNotificationApi.post({
          route: EMAIL_ROUTE,
          body: {},
          timeoutInMs: 1000,
        });

        // The job is still a job once its notifications are sent.
        expect(
          TelemetryContext.getAttributes()[UNIT_OF_WORK_ATTRIBUTE_KEY],
        ).toBe(UnitOfWork.WorkerJob);
        expect(TelemetryContext.getAttributes()["requestId"]).toBeUndefined();
        expect(ErrorClassResolver.isInsideHttpRequest()).toBe(false);
      },
    );

    /*
     * A refusal of the route's - SMS turned off for a project - is a
     * tenant's setting, as it was over HTTP, and never an Issue.
     */
    expect(insideRequest).toEqual([true, true]);
    expect(seen[0]![UNIT_OF_WORK_ATTRIBUTE_KEY]).toBe(UnitOfWork.HttpRequest);
    // Its log lines name the project the job named.
    expect(seen[0]!["projectId"]).toBe(PROJECT_ID.toString());
    // Each send an id of its own.
    expect(typeof seen[0]!["requestId"]).toBe("string");
    expect(seen[1]!["requestId"]).not.toBe(seen[0]!["requestId"]);
  });

  test("the route's database work is no queue job's, as the request's was not: it never waits behind the jobs that sent it", async () => {
    const queueOfRoute: Array<string | undefined> = [];

    InProcessNotificationApi.serve(EMAIL_ROUTE, async (): Promise<void> => {
      queueOfRoute.push(QueueJobConnections.currentQueue());
      await Promise.resolve();
      // Through its awaits too.
      queueOfRoute.push(QueueJobConnections.currentQueue());
    });

    await QueueJobConnections.runAsQueueJob(
      "Worker",
      async (): Promise<void> => {
        await InProcessNotificationApi.post({
          route: EMAIL_ROUTE,
          body: {},
          timeoutInMs: 1000,
        });

        // The job is still the job once its notification is sent.
        expect(QueueJobConnections.currentQueue()).toBe("Worker");
      },
    );

    /*
     * Over HTTP the route's reads and writes came from the pool as a
     * request's do, never from the queue jobs' capped share (#7920): so they
     * still do, and no connection a job holds or waits for is ever needed to
     * hand its notification over.
     */
    expect(queueOfRoute).toEqual([undefined, undefined]);
  });

  test("a refusal is answered as the API's error handler answers it, and logged as it logs it", async () => {
    // A refusal of what was sent: its status and its words, at debug.
    const turnedOff: BadDataException = new BadDataException(
      "SMS is turned off for this project.",
    );
    const refused: HTTPErrorResponse = await answerTo(turnedOff);
    expect(refused.statusCode).toBe(400);
    expect(refused.message).toBe("SMS is turned off for this project.");
    // A refusal is the client's: it names no reference (#12828).
    expect(refused.data).toEqual({
      error: "SMS is turned off for this project.",
    });
    expect(logDebug).toHaveBeenCalledWith(turnedOff);
    expect(logError).not.toHaveBeenCalled();
    // Counted by its route, as a request's refusal is: a warn line a minute at most.
    expect(
      logWarn.mock.calls.filter((call: Array<unknown>): boolean => {
        return String(call[0]).includes(`(POST ${EMAIL_ROUTE} 400)`);
      }),
    ).toHaveLength(1);

    const notAllowed: HTTPErrorResponse = await answerTo(
      new NotAuthorizedException("Not allowed."),
    );
    expect(notAllowed.statusCode).toBe(422);
    expect(notAllowed.message).toBe("Not allowed.");

    /*
     * A code that is no status answers 500, with its words and the send's
     * reference, which its error line carries (#12828), at error.
     */
    const providerDown: APIException = new APIException(
      "The mail provider timed out.",
    );
    const down: HTTPErrorResponse = await answerTo(providerDown);
    expect(down.statusCode).toBe(500);
    expect(down.message).toBe("The mail provider timed out.");
    expect(
      isErrorReference((down.data as JSONObject)[ERROR_REFERENCE_FIELD]),
    ).toBe(true);
    expect(logError).toHaveBeenCalledWith(providerDown);

    // Another service's answer, passed on as it came, with the send's reference.
    const passedOn: HTTPErrorResponse = await answerTo(
      new HTTPErrorResponse(
        502,
        { error: "The SMTP server refused the sender address." },
        {},
      ),
    );
    expect(passedOn.statusCode).toBe(502);
    expect(passedOn.message).toBe(
      "The SMTP server refused the sender address.",
    );
    expect(passedOn.data).toEqual({
      error: "The SMTP server refused the sender address.",
      [ERROR_REFERENCE_FIELD]: expect.stringMatching(/^[0-9a-f]{8}$/),
    });
  });

  test("an error that explains nothing: a sentence that says the server ran into a problem, with a reference its log lines carry", async () => {
    const answers: Array<HTTPErrorResponse> = [
      await answerTo(
        new TypeError("Cannot read properties of undefined (reading 'id')"),
      ),
      await answerTo(new Exception(ExceptionCode.BadDataException, "")),
      await answerTo(new HTTPErrorResponse(503, {}, {})),
    ];

    expect(
      answers.map((answer: HTTPErrorResponse): number => {
        return answer.statusCode;
      }),
    ).toEqual([500, 400, 503]);

    for (const answer of answers) {
      const reference: unknown = (answer.data as JSONObject)[
        ERROR_REFERENCE_FIELD
      ];

      expect(isErrorReference(reference)).toBe(true);
      expect(answer.message).toBe(
        getUnexplainedServerErrorMessage(reference as string),
      );
      // The line that names the reference beside the route.
      expect(logError).toHaveBeenCalledWith(
        expect.stringContaining(
          `Unexplained error, reference ${reference as string}: POST ${EMAIL_ROUTE}, called in process,`,
        ),
      );
    }

    // The error itself is logged too, before that line.
    expect(logError).toHaveBeenCalledWith(expect.any(TypeError));
  });

  test("not done in time: thrown as API.post throws, the send going on and a refusal it ends in logged", async () => {
    let finish!: (error?: Error) => void;

    InProcessNotificationApi.serve(EMAIL_ROUTE, (): Promise<void> => {
      return new Promise<void>(
        (resolve: () => void, reject: (error: Error) => void): void => {
          finish = (error?: Error): void => {
            if (error) {
              reject(error);
            } else {
              resolve();
            }
          };
        },
      );
    });

    const unhandled: Array<unknown> = [];
    const onUnhandled: (reason: unknown) => void = (reason: unknown): void => {
      unhandled.push(reason);
    };
    process.on("unhandledRejection", onUnhandled);

    try {
      await expect(
        InProcessNotificationApi.post({
          route: EMAIL_ROUTE,
          body: {},
          timeoutInMs: 20,
        }),
      ).rejects.toThrow(
        new APIException(
          `Request failed to ${EMAIL_ROUTE}: timeout of 20ms exceeded.`,
        ),
      );

      // The send was not cut off: it is refused later, and that is logged.
      const full: BadDataException = new BadDataException(
        "The mailbox is full.",
      );
      finish(full);

      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 10);
      });

      expect(logDebug).toHaveBeenCalledWith(full);
      expect(unhandled).toEqual([]);
    } finally {
      process.off("unhandledRejection", onUnhandled);
    }
  });

  test("a send that answers in time leaves no timer behind", async () => {
    jest.useFakeTimers();

    InProcessNotificationApi.serve(EMAIL_ROUTE, async (): Promise<void> => {});

    await InProcessNotificationApi.post({
      route: EMAIL_ROUTE,
      body: {},
      timeoutInMs: 30_000,
    });

    expect(jest.getTimerCount()).toBe(0);
  });

  test("serving a route with null stops serving it here", async () => {
    InProcessNotificationApi.serve(EMAIL_ROUTE, async (): Promise<void> => {});
    expect(InProcessNotificationApi.isServed(EMAIL_ROUTE)).toBe(true);

    InProcessNotificationApi.serve(EMAIL_ROUTE, null);

    expect(InProcessNotificationApi.isServed(EMAIL_ROUTE)).toBe(false);
    expect(
      await InProcessNotificationApi.post({
        route: EMAIL_ROUTE,
        body: {},
        timeoutInMs: 1000,
      }),
    ).toBeNull();
  });

  describe("each notification service", () => {
    for (const channel of CHANNELS) {
      test(`${channel.name}: posts its request where the route is not served here, and hands the route that same JSON where it is`, async () => {
        // Not served here: posted, as before.
        await channel.send();

        expect(API.post).toHaveBeenCalledTimes(1);

        const request: { url: { toString: () => string }; data: JSONObject } =
          jest.mocked(API.post).mock.calls[0]![0] as unknown as {
            url: { toString: () => string };
            data: JSONObject;
          };
        const posted: JSONObject = JSON.parse(JSON.stringify(request.data));

        // To the route it is served at.
        expect(request.url.toString()).toContain(channel.route);

        // Served here: handed over, and nothing posted.
        const handed: Array<JSONObject> = [];
        const handler: NotificationApiHandler = async (
          body: JSONObject,
        ): Promise<void> => {
          handed.push(body);
        };
        InProcessNotificationApi.serve(channel.route, handler);

        const answer: unknown = await channel.send();

        expect(API.post).toHaveBeenCalledTimes(1);
        expect(handed).toEqual([posted]);
        expect(answer).toBeInstanceOf(HTTPResponse);
        expect((answer as HTTPResponse<EmptyResponseData>).statusCode).toBe(
          200,
        );
      });

      test(`${channel.name}: a refusal in process is the HTTPErrorResponse the request would have answered`, async () => {
        InProcessNotificationApi.serve(
          channel.route,
          async (): Promise<void> => {
            throw new BadDataException("Not sent: the channel is turned off.");
          },
        );

        const answer: unknown = await channel.send();

        expect(API.post).not.toHaveBeenCalled();
        expect(answer).toBeInstanceOf(HTTPErrorResponse);
        expect((answer as HTTPErrorResponse).statusCode).toBe(400);
        expect((answer as HTTPErrorResponse).message).toBe(
          "Not sent: the channel is turned off.",
        );
      });
    }

    test("a project a master admin blocked is refused before anything is handed over, as before", async () => {
      const blocked: HTTPErrorResponse = new HTTPErrorResponse(
        403,
        { message: "This project's notifications are blocked." },
        {},
      );

      jest
        .spyOn(BlockedProjectNotifications, "getRefusal")
        .mockResolvedValue(blocked);

      const handler: NotificationApiHandler = jest.fn(
        async (): Promise<void> => {},
      );
      InProcessNotificationApi.serve("/api/notification/sms/send", handler);

      expect(await CHANNELS[1]!.send()).toBe(blocked);
      expect(handler).not.toHaveBeenCalled();
      expect(post).not.toHaveBeenCalled();
    });

    test("an email's own timeout bounds its send in process too", async () => {
      InProcessNotificationApi.serve(EMAIL_ROUTE, (): Promise<void> => {
        return new Promise<void>((): void => {});
      });

      await expect(
        MailService.sendMail(
          {
            toEmail: new Email("owner@acme.example"),
            templateType: EmailTemplateType.SimpleMessage,
            vars: {},
            subject: "s",
          },
          { projectId: PROJECT_ID, timeoutInMs: 15 },
        ),
      ).rejects.toThrow("timeout of 15ms exceeded");
      expect(post).not.toHaveBeenCalled();
    });

    test("10,000 subscriber emails make no request at all where the route is served here", async () => {
      let handled: number = 0;

      InProcessNotificationApi.serve(EMAIL_ROUTE, async (): Promise<void> => {
        handled++;
      });

      for (let subscriber: number = 0; subscriber < 10_000; subscriber++) {
        await MailService.sendMail(
          {
            toEmail: new Email(`subscriber${subscriber}@acme.example`),
            templateType: EmailTemplateType.SubscriberIncidentCreated,
            vars: { incidentTitle: "Checkout is down" },
            subject: "Checkout is down",
          },
          { projectId: PROJECT_ID, incidentId: INCIDENT_ID },
        );
      }

      expect(handled).toBe(10_000);
      expect(post).not.toHaveBeenCalled();
    });
  });
});
