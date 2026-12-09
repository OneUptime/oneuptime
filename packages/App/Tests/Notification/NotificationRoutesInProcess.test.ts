import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import ClusterKeyAuthorization from "Common/Server/Middleware/ClusterKeyAuthorization";
import Express, {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import InProcessNotificationApi, {
  NotificationApiAnswer,
} from "Common/Server/Utils/Notification/InProcessNotificationApi";
import Response from "Common/Server/Utils/Response";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import TwilioConfigJSON from "Common/Types/CallAndSMS/TwilioConfigJSON";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import NotificationFeatureSet from "../../FeatureSet/Notification/Index";
import CallService from "../../FeatureSet/Notification/Services/CallService";
import MailService from "../../FeatureSet/Notification/Services/MailService";
import SmsService from "../../FeatureSet/Notification/Services/SmsService";
import TelegramService from "../../FeatureSet/Notification/Services/TelegramService";
import WebhookService from "../../FeatureSet/Notification/Services/WebhookService";
import WhatsAppService from "../../FeatureSet/Notification/Services/WhatsAppService";
import { NOTIFICATION_ROUTES_IN_PROCESS } from "../../FeatureSet/Notification/Utils/NotificationRoutesInProcess";

/*
 * THE NOTIFICATION API'S SEND ROUTES, SERVED IN THE PROCESS THAT MOUNTS
 * THEM (#12335).
 *
 * Common's MailService, SmsService, CallService, WhatsAppService,
 * TelegramService and WebhookService post every notification to a route of
 * the notification API. Where the process serves that API, they hand the
 * route's handler the body instead (InProcessNotificationApi), and the
 * notification feature set serves each handler as it starts. This starts
 * the feature set, with Express recorded and the senders mocked, and shows
 * that each route callers post to is served in process by the handler the
 * route mounted at that very path runs: the same sender is handed the same
 * notification either way, and a refusal is answered alike.
 */

type RouteHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> | void;

interface RecordedRoute {
  method: string;
  uri: unknown;
  middlewares: Array<unknown>;
  handler: RouteHandler;
}

interface RecordedRouter {
  routes: Array<RecordedRoute>;
}

interface RecordedMount {
  paths: Array<string>;
  router: unknown;
}

interface RecordedExpress {
  mounts: Array<RecordedMount>;
}

jest.mock("Common/Server/Utils/Express", () => {
  type Register = (uri: unknown, ...functions: Array<unknown>) => void;

  const mounts: Array<{ paths: Array<string>; router: unknown }> = [];

  // A router of its own for each module, recording what it serves.
  const getRouter: () => Record<string, unknown> = (): Record<
    string,
    unknown
  > => {
    const routes: Array<Record<string, unknown>> = [];
    const router: Record<string, unknown> = { routes: routes };

    for (const method of ["get", "post", "put", "patch", "delete", "all"]) {
      const register: Register = (
        uri: unknown,
        ...functions: Array<unknown>
      ): void => {
        routes.push({
          method: method.toUpperCase(),
          uri: uri,
          middlewares: functions.slice(0, -1),
          handler: functions[functions.length - 1],
        });
      };

      router[method] = register;
    }

    router["use"] = (): void => {};
    router["param"] = (): void => {};

    return router;
  };

  return {
    __esModule: true,
    default: {
      mounts: mounts,
      getRouter: getRouter,
      getExpressApp: (): unknown => {
        return {
          use: (
            paths: string | Array<string>,
            ...handlers: Array<unknown>
          ): void => {
            mounts.push({
              paths: Array.isArray(paths) ? paths : [paths],
              router: handlers[handlers.length - 1],
            });
          },
        };
      },
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEmptySuccessResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    EXTERNAL_FAULT: {},
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn(() => {
      return {};
    }),
  };
});

jest.mock("Common/Server/Middleware/ClusterKeyAuthorization", () => {
  return {
    __esModule: true,
    default: {
      getClusterKeyHeaders: jest.fn(() => {
        return {};
      }),
      isAuthorizedServiceMiddleware: jest.fn(),
    },
  };
});

// The senders each route hands its notification to.
jest.mock("../../FeatureSet/Notification/Services/MailService", () => {
  return {
    __esModule: true,
    default: {
      send: jest.fn(),
      getEmailServer: jest.fn(),
      carryStatusPageLogosWith: jest.fn(),
      nameServerSupportAddressWith: jest.fn(),
    },
  };
});

jest.mock("../../FeatureSet/Notification/Services/SmsService", () => {
  return { __esModule: true, default: { sendSms: jest.fn() } };
});

jest.mock("../../FeatureSet/Notification/Services/CallService", () => {
  return { __esModule: true, default: { makeCall: jest.fn() } };
});

jest.mock("../../FeatureSet/Notification/Services/WhatsAppService", () => {
  return { __esModule: true, default: { sendWhatsApp: jest.fn() } };
});

jest.mock("../../FeatureSet/Notification/Services/TelegramService", () => {
  return { __esModule: true, default: { sendTelegram: jest.fn() } };
});

jest.mock("../../FeatureSet/Notification/Services/WebhookService", () => {
  return { __esModule: true, default: { sendWebhook: jest.fn() } };
});

// What the feature set starts beside its routes.
jest.mock("Common/Server/Utils/StatusPage/StatusPageCarriedLogo", () => {
  return { __esModule: true, default: { readAddress: jest.fn() } };
});

jest.mock(
  "Common/Server/Utils/HelpAndSupport/HelpAndSupportServerSettings",
  () => {
    return { __esModule: true, default: { getOwnSupportEmail: jest.fn() } };
  },
);

jest.mock("Common/Server/Utils/ServerSending/ServerSendingStatus", () => {
  return { __esModule: true, default: { startRecordingOutcomes: jest.fn() } };
});

jest.mock("Common/Server/Utils/ServerSending/ServerEmailLogWriter", () => {
  return { __esModule: true, default: { startWriting: jest.fn() } };
});

jest.mock("../../FeatureSet/Notification/Utils/Handlebars", () => {
  return {};
});

// The feature set's other routes, none of which a notification is posted to.
jest.mock("../../FeatureSet/Notification/API/BroadcastEmail", () => {
  return { __esModule: true, default: "BroadcastEmailAPI" };
});
jest.mock("../../FeatureSet/Notification/API/EmailEvents", () => {
  return { __esModule: true, default: "EmailEventsAPI" };
});
jest.mock("../../FeatureSet/Notification/API/CallAndSmsGateway", () => {
  return { __esModule: true, default: "CallAndSmsGatewayAPI" };
});
jest.mock("../../FeatureSet/Notification/API/PushRelay", () => {
  return { __esModule: true, default: "PushRelayAPI" };
});
jest.mock("../../FeatureSet/Notification/API/SMTPConfig", () => {
  return { __esModule: true, default: "SMTPConfigAPI" };
});
jest.mock("../../FeatureSet/Notification/API/ServerTestSend", () => {
  return { __esModule: true, default: "ServerTestSendAPI" };
});
jest.mock("../../FeatureSet/Notification/API/ServerAwsIdentity", () => {
  return { __esModule: true, default: "ServerAwsIdentityAPI" };
});
jest.mock("../../FeatureSet/Notification/API/PhoneNumber", () => {
  return { __esModule: true, default: "PhoneNumberAPI" };
});
jest.mock("../../FeatureSet/Notification/API/IncomingCall", () => {
  return { __esModule: true, default: "IncomingCallAPI" };
});
jest.mock(
  "../../FeatureSet/Notification/API/SubscriberNotificationPreview",
  () => {
    return { __esModule: true, default: "SubscriberNotificationPreviewAPI" };
  },
);

const PROJECT_ID: string = "a0000000-0000-4000-8000-00000000000a";
const INCIDENT_ID: string = "b0000000-0000-4000-8000-00000000000b";
const TIMELINE_ID: string = "c0000000-0000-4000-8000-00000000000c";

interface Channel {
  name: string;
  route: string;
  // What Common's service posts, as it crosses the wire.
  body: JSONObject;
  // Who it is for, as the body names them.
  recipient: string;
  sender: Mock<(...args: Array<unknown>) => Promise<unknown>>;
}

// A body as Common's service builds it, through JSON as on the wire.
function onTheWire(body: Record<string, unknown>): JSONObject {
  return JSON.parse(JSON.stringify(body)) as JSONObject;
}

function senderOf(
  service: unknown,
  method: string,
): Mock<(...args: Array<unknown>) => Promise<unknown>> {
  return (service as Record<string, unknown>)[method] as Mock<
    (...args: Array<unknown>) => Promise<unknown>
  >;
}

const CHANNELS: Array<Channel> = [
  {
    name: "email",
    recipient: "owner@acme.example",
    route: "/api/notification/email/send",
    body: onTheWire({
      toEmail: "owner@acme.example",
      templateType: EmailTemplateType.SimpleMessage,
      vars: { subject: "Checkout is down", message: "It is." },
      subject: "Checkout is down",
      isSubjectLiteral: true,
      ccEmails: [new Email("copy@acme.example")],
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      userOnCallLogTimelineId: TIMELINE_ID,
    }),
    sender: senderOf(MailService, "send"),
  },
  {
    name: "SMS",
    recipient: "+15550000001",
    route: "/api/notification/sms/send",
    body: onTheWire({
      to: "+15550000001",
      message: "Checkout is down.",
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      customTwilioConfig: TwilioConfigJSON.toJSON({
        accountSid: "AC-project",
        authToken: "token",
        primaryPhoneNumber: new Phone("+15550000100"),
        secondaryPhoneNumbers: [new Phone("+445550000100")],
      }),
      failIfNotSent: true,
    }),
    sender: senderOf(SmsService, "sendSms"),
  },
  {
    name: "call",
    recipient: "+15550000002",
    route: "/api/notification/call/make-call",
    body: onTheWire({
      callRequest: {
        to: new Phone("+15550000002"),
        data: [{ sayMessage: "Checkout is down." }],
      },
      projectId: PROJECT_ID,
      userOnCallLogTimelineId: TIMELINE_ID,
    }),
    sender: senderOf(CallService, "makeCall"),
  },
  {
    name: "WhatsApp",
    recipient: "+15550000003",
    route: "/api/notification/whatsapp/send",
    body: onTheWire({
      to: "+15550000003",
      body: "",
      templateKey: "oneuptime_incident_created_owner_notification",
      templateVariables: { incident_title: "Checkout is down" },
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
    }),
    sender: senderOf(WhatsAppService, "sendWhatsApp"),
  },
  {
    name: "Telegram",
    recipient: "chat-1",
    route: "/api/notification/telegram/send",
    body: onTheWire({
      to: "chat-1",
      body: "<b>Checkout is down</b>",
      parseMode: "HTML",
      disableWebPagePreview: true,
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
    }),
    sender: senderOf(TelegramService, "sendTelegram"),
  },
  {
    name: "webhook",
    recipient: "https://hooks.acme.example/oneuptime",
    route: "/api/notification/webhook/send",
    body: onTheWire({
      url: "https://hooks.acme.example/oneuptime",
      eventType: "incident.created",
      payload: { incidentId: INCIDENT_ID, title: "Checkout is down" },
      secret: "s3cret",
      certificates: { allowSelfSignedCertificates: true },
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
    }),
    sender: senderOf(WebhookService, "sendWebhook"),
  },
];

let started: Promise<void> | null = null;

// The feature set, started once, as the App starts it.
function start(): Promise<void> {
  if (!started) {
    started = NotificationFeatureSet.init();
  }

  return started;
}

// The route an HTTP request to `path` reaches, and the path it is mounted at.
function routeAt(path: string): RecordedRoute | null {
  for (const mount of (Express as unknown as RecordedExpress).mounts) {
    for (const prefix of mount.paths) {
      if (!path.startsWith(`${prefix}/`)) {
        continue;
      }

      const route: RecordedRoute | undefined = (
        mount.router as RecordedRouter
      ).routes.find((candidate: RecordedRoute): boolean => {
        return (
          candidate.method === "POST" &&
          candidate.uri === path.substring(prefix.length)
        );
      });

      if (route) {
        return route;
      }
    }
  }

  return null;
}

// What `route` does with `body` over HTTP: next's error, if it called next.
async function overHttp(
  route: RecordedRoute,
  body: JSONObject,
): Promise<unknown> {
  const next: Mock<NextFunction> = jest.fn<NextFunction>();

  await route.handler(
    {
      body: onTheWire(body),
      headers: {},
      params: {},
      query: {},
    } as unknown as ExpressRequest,
    {} as ExpressResponse,
    next as unknown as NextFunction,
  );

  return next.mock.calls[0]?.[0];
}

describe("the notification API's send routes, in the process that serves them", () => {
  beforeEach(() => {
    jest.clearAllMocks();

    for (const channel of CHANNELS) {
      channel.sender.mockResolvedValue(undefined);
    }
  });

  test("a process serves them only once its notification feature set starts", async () => {
    // The feature set's modules are loaded; nothing is served before it starts.
    for (const channel of CHANNELS) {
      expect({
        route: channel.route,
        served: InProcessNotificationApi.isServed(channel.route),
      }).toEqual({ route: channel.route, served: started !== null });
    }

    await start();

    for (const channel of CHANNELS) {
      expect({
        route: channel.route,
        served: InProcessNotificationApi.isServed(channel.route),
      }).toEqual({ route: channel.route, served: true });
    }
  });

  test("they are the six routes Common's services post to, each mounted where callers post", async () => {
    await start();

    expect(
      NOTIFICATION_ROUTES_IN_PROCESS.map(
        (served: { route: string }): string => {
          return served.route;
        },
      ),
    ).toEqual(
      CHANNELS.map((channel: Channel): string => {
        return channel.route;
      }),
    );

    for (const channel of CHANNELS) {
      const route: RecordedRoute | null = routeAt(channel.route);

      expect({ route: channel.route, mounted: route !== null }).toEqual({
        route: channel.route,
        mounted: true,
      });

      // Behind the cluster key over HTTP, as before.
      expect(route!.middlewares).toEqual([
        ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
      ]);
    }
  });

  for (const channel of CHANNELS) {
    test(`${channel.name}: the route and the call in process hand the sender the same notification`, async () => {
      await start();

      const route: RecordedRoute = routeAt(channel.route)!;

      // Over HTTP.
      expect(await overHttp(route, channel.body)).toBeUndefined();
      expect(Response.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
      expect(channel.sender).toHaveBeenCalledTimes(1);

      const overTheWire: Array<unknown> = channel.sender.mock.calls[0]!;

      // In process.
      channel.sender.mockClear();

      const answer: NotificationApiAnswer | null =
        await InProcessNotificationApi.post({
          route: channel.route,
          body: channel.body,
          timeoutInMs: 5000,
        });

      expect(answer).toBeInstanceOf(HTTPResponse);
      expect(answer).not.toBeInstanceOf(HTTPErrorResponse);
      expect(answer!.statusCode).toBe(200);
      expect(channel.sender).toHaveBeenCalledTimes(1);
      expect(channel.sender.mock.calls[0]).toEqual(overTheWire);

      // Who it is for, read from the body: never lost on the way.
      expect(JSON.stringify(overTheWire)).toContain(channel.recipient);
    });

    test(`${channel.name}: a refusal is answered in process as the route answers it`, async () => {
      await start();

      const refusal: BadDataException = new BadDataException(
        `${channel.name} is turned off for this project.`,
      );

      channel.sender.mockRejectedValue(refusal);

      // Over HTTP: handed to the API's error handler, which answers 400.
      expect(await overHttp(routeAt(channel.route)!, channel.body)).toBe(
        refusal,
      );

      // In process: that answer.
      const answer: NotificationApiAnswer | null =
        await InProcessNotificationApi.post({
          route: channel.route,
          body: channel.body,
          timeoutInMs: 5000,
        });

      expect(answer).toBeInstanceOf(HTTPErrorResponse);
      expect(answer!.statusCode).toBe(400);
      expect((answer as HTTPErrorResponse).message).toBe(
        `${channel.name} is turned off for this project.`,
      );
    });
  }

  test("a body the route refuses is refused in process with the route's words", async () => {
    await start();

    const answer: NotificationApiAnswer | null =
      await InProcessNotificationApi.post({
        route: "/api/notification/webhook/send",
        body: { eventType: "incident.created" },
        timeoutInMs: 5000,
      });

    expect(answer).toBeInstanceOf(HTTPErrorResponse);
    expect(answer!.statusCode).toBe(400);
    expect((answer as HTTPErrorResponse).message).toBe("`url` is required");
    expect(senderOf(WebhookService, "sendWebhook")).not.toHaveBeenCalled();
  });

  test("an id the sender is handed is the id that was posted", async () => {
    await start();

    await InProcessNotificationApi.post({
      route: "/api/notification/sms/send",
      body: CHANNELS[1]!.body,
      timeoutInMs: 5000,
    });

    const options: JSONObject = senderOf(SmsService, "sendSms").mock
      .calls[0]![2] as JSONObject;

    expect((options["projectId"] as unknown as ObjectID).toString()).toBe(
      PROJECT_ID,
    );
    expect(options["failIfNotSent"]).toBe(true);
  });
});
