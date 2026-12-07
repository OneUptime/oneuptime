import EmptyResponseData from "../../../Types/API/EmptyResponse";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import StatusCode from "../../../Types/API/StatusCode";
import APIException from "../../../Types/Exception/ApiException";
import { getErrorDetails } from "../../../Types/Exception/BadDataExceptionWithDetails";
import { isEmptyErrorPhrase } from "../../../Types/Exception/ErrorMessageRule";
import Exception from "../../../Types/Exception/Exception";
import {
  ERROR_REFERENCE_FIELD,
  getUnexplainedServerErrorMessage,
  toErrorReference,
} from "../../../Types/Exception/UnexplainedError";
import { JSONObject } from "../../../Types/JSON";
import {
  UNIT_OF_WORK_ATTRIBUTE_KEY,
  UnitOfWork,
} from "../../../Types/Telemetry/UnitOfWork";
import QueueJobConnections from "../../Infrastructure/Postgres/QueueJobConnections";
import { answeredStatusOf, isAnsweredAsClientRefusal } from "../ClientRefusal";
import ClientRefusalLog from "../ClientRefusalLog";
import logger from "../Logger";
import { withServerErrorReference } from "../ServerErrorReference";
import TelemetryContext from "../Telemetry/TelemetryContext";
import crypto from "crypto";

/*
 * THE NOTIFICATION API, CALLED IN THE PROCESS THAT SERVES IT (#12335).
 *
 * Every email, SMS, call, WhatsApp and Telegram message and outgoing
 * webhook OneUptime sends is posted by Common's service for it
 * (MailService, SmsService, CallService, WhatsAppService, TelegramService,
 * WebhookService) to the notification API (App/FeatureSet/Notification/API)
 * at AppApiHostname: one HTTP request per message, carrying the whole
 * envelope and the cluster key, through Express on both sides. A status
 * page with 100,000 subscribers made 100,000 of them per update, and every
 * owner and on-call message made one too.
 *
 * Yet the API and the workers that send nearly all of these run in one
 * process wherever the App mounts every feature set: its default role,
 * "all", on Docker Compose and in the Helm chart. There each request left
 * the process only to come back into the same code. So the process that
 * serves the API hands each route's handler to serve() as it starts
 * (Notification/Index.ts), and post() hands that handler the body there and
 * then - as the route would have read it, the JSON that crosses the wire -
 * and answers as the request would have been answered:
 *
 *   - sent: a 200 with nothing in it;
 *   - refused - the handler threw: the status and the words the API's error
 *     handler answers with (StartServer's expressErrorHandler), as an
 *     HTTPErrorResponse, so every caller that counts or reports a refusal
 *     (SubscriberNotificationDeliveryRecord, an invitation sent again) reads
 *     it as before;
 *   - not done in time: thrown, as API.post throws when its request times
 *     out. The send goes on, as a request's goes on on the server, and a
 *     refusal it ends in is logged.
 *
 * The handler runs as the request did: in a unit of work of its own, an
 * HTTP request's, with an id of its own (StartServer seeds both). So a
 * refusal in the route's code - SMS turned off for a project, too little
 * balance - is logged and classified as it was when it came in over HTTP: a
 * tenant's setting, at warn, never an Issue (ErrorClassResolver), and an
 * error nothing explained is answered with a reference that every log line
 * of the send carries. And its database reads and writes are no queue job's,
 * as the request's were not: they draw on the pool as a request does, never
 * on the queue jobs' capped share (QueueJobConnections, #7920), so a send
 * never waits behind the jobs that sent it.
 *
 * What is sent, and everything the API does for it - the email log, the
 * on-call timeline, the delivery metrics - is the route's own code either
 * way. Where the process does not serve the API (a worker split off with
 * ENABLED_FEATURES, the ingest tier), post() answers null and the caller
 * posts its request, as before.
 */

// A route's handler: what it does with the body it was posted.
export type NotificationApiHandler = (body: JSONObject) => Promise<void>;

export type NotificationApiAnswer =
  | HTTPResponse<EmptyResponseData>
  | HTTPErrorResponse;

export default class InProcessNotificationApi {
  private static handlers: Map<string, NotificationApiHandler> = new Map<
    string,
    NotificationApiHandler
  >();

  /*
   * Serves `route` - its path as callers post to it, such as
   * "/api/notification/email/send" - in this process with `handler`. Null
   * stops serving it here.
   */
  public static serve(
    route: string,
    handler: NotificationApiHandler | null,
  ): void {
    if (handler) {
      this.handlers.set(route, handler);
    } else {
      this.handlers.delete(route);
    }
  }

  // Whether this process serves `route` itself.
  public static isServed(route: string): boolean {
    return this.handlers.has(route);
  }

  /*
   * `route`'s answer to `body`, in this process: null when this process
   * does not serve it, and the caller posts the request.
   */
  public static async post(data: {
    route: string;
    body: JSONObject;
    timeoutInMs: number;
  }): Promise<NotificationApiAnswer | null> {
    const handler: NotificationApiHandler | undefined = this.handlers.get(
      data.route,
    );

    if (!handler) {
      return null;
    }

    // What the route's JSON parser would hand it.
    const body: JSONObject = InProcessNotificationApi.overTheWire(data.body);

    const requestId: string = crypto.randomUUID();

    /*
     * Never rejects: a refusal is an answer, as it is over HTTP. Run as the
     * request ran: outside the queue job that sent it, if any, and in a unit
     * of work of its own.
     */
    const sending: Promise<NotificationApiAnswer> =
      QueueJobConnections.runOutsideQueueJob(
        (): Promise<NotificationApiAnswer> => {
          return TelemetryContext.runWithContext(
            {
              requestId: requestId,
              [UNIT_OF_WORK_ATTRIBUTE_KEY]: UnitOfWork.HttpRequest,
            },
            async (): Promise<NotificationApiAnswer> => {
              try {
                await handler(body);

                return new HTTPResponse<EmptyResponseData>(
                  200,
                  {} as EmptyResponseData,
                  {},
                );
              } catch (error) {
                return InProcessNotificationApi.answerRefusal({
                  route: data.route,
                  requestId: requestId,
                  error: error,
                });
              }
            },
          );
        },
      );

    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    const timedOut: Promise<null> = new Promise<null>(
      (resolve: (value: null) => void): void => {
        timer = setTimeout(
          (): void => {
            resolve(null);
          },
          Math.max(0, data.timeoutInMs),
        );
      },
    );

    try {
      const answer: NotificationApiAnswer | null = await Promise.race([
        sending,
        timedOut,
      ]);

      if (!answer) {
        // In axios's words, as API.post throws them for a request.
        throw new APIException(
          `Request failed to ${data.route}: timeout of ${data.timeoutInMs}ms exceeded.`,
        );
      }

      return answer;
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }

  // A JSON object as it reads once it crossed the wire.
  private static overTheWire(value: JSONObject): JSONObject {
    return JSON.parse(JSON.stringify(value)) as JSONObject;
  }

  /*
   * What the API's error handler answers a route that threw `error` with
   * (StartServer's expressErrorHandler): the status of an Exception's code
   * - 500 for a code that is no status - and its message; another
   * service's answer as it came; and for an error that explains nothing, a
   * sentence that says the server ran into a problem. A failure's answer
   * names the send's reference beside its message, as that handler's does
   * (#12828). Logged as that handler logs it: a client's refusal at debug,
   * everything else at error.
   */
  private static answerRefusal(data: {
    route: string;
    requestId: string;
    error: unknown;
  }): HTTPErrorResponse {
    const error: unknown = data.error;

    if (isAnsweredAsClientRefusal(error)) {
      logger.debug(error);
      // Counted by its route, as a request's is: a warn line a minute at most.
      ClientRefusalLog.counter.record({
        route: `POST ${data.route}`,
        status: answeredStatusOf(error),
        message: (error as Error).message,
      });
    } else {
      logger.error(error);
    }

    if (error instanceof HTTPErrorResponse) {
      const status: number = StatusCode.isValidStatusCode(error.statusCode)
        ? error.statusCode
        : 500;

      if (isEmptyErrorPhrase(error.message)) {
        return InProcessNotificationApi.answerUnexplained({
          route: data.route,
          requestId: data.requestId,
          status: status,
        });
      }

      return new HTTPErrorResponse(
        status,
        InProcessNotificationApi.overTheWire(
          withServerErrorReference(
            (error.jsonData as JSONObject | null) ?? { error: error.message },
            { status: status, requestId: data.requestId },
          ),
        ),
        {},
      );
    }

    if (error instanceof Exception) {
      const status: number = answeredStatusOf(error);

      if (isEmptyErrorPhrase(error.message)) {
        return InProcessNotificationApi.answerUnexplained({
          route: data.route,
          requestId: data.requestId,
          status: status,
        });
      }

      return new HTTPErrorResponse(
        status,
        InProcessNotificationApi.overTheWire(
          withServerErrorReference(
            { ...getErrorDetails(error), error: error.message },
            { status: status, requestId: data.requestId },
          ),
        ),
        {},
      );
    }

    return InProcessNotificationApi.answerUnexplained({
      route: data.route,
      requestId: data.requestId,
      status: 500,
    });
  }

  /*
   * The answer to a send that failed in a way nothing explained, as
   * sendUnexplainedError answers a request: a sentence that says the server
   * ran into a problem, with a reference - the start of the send's id,
   * which every log line of the send carries - and one more line that names
   * it beside the route.
   */
  private static answerUnexplained(data: {
    route: string;
    requestId: string;
    status: number;
  }): HTTPErrorResponse {
    const reference: string | null = toErrorReference(data.requestId);

    logger.error(
      `Unexplained error${reference ? `, reference ${reference}` : ""}: POST ${data.route}, called in process, failed with the error logged before this line, and its answer says only that the server ran into a problem.`,
    );

    const body: JSONObject = {
      error: getUnexplainedServerErrorMessage(reference),
    };

    if (reference) {
      body[ERROR_REFERENCE_FIELD] = reference;
    }

    return new HTTPErrorResponse(
      StatusCode.isValidStatusCode(data.status) && data.status >= 400
        ? data.status
        : 500,
      body,
      {},
    );
  }
}
