import { EmailEventSecrets, getEmailEventSecrets } from "../Config";
import EmailEventIntake, {
  EmailEventIntakeResult,
} from "../Services/EmailEvents/EmailEventIntake";
import { EmailDeliveryEvent } from "../Services/EmailEvents/EmailEventReader";
import EmailEventRecorder from "../Services/EmailEvents/EmailEventRecorder";
import WebhookRequestBody from "Common/Server/Middleware/WebhookRequestBody";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  OneUptimeRequest,
} from "Common/Server/Utils/Express";
import logger, {
  getLogAttributesFromRequest,
  type RequestLike,
} from "Common/Server/Utils/Logger";
import Response from "Common/Server/Utils/Response";
import {
  EMAIL_EVENT_PROVIDER_NAMES,
  EmailEventProvider,
  isEmailEventProvider,
} from "Common/Types/Email/EmailEvents";

/*
 * POST /notification/email/events/<mail service> (#12950).
 *
 * Where the server's own mail service posts what became of its emails:
 * bounces, spam complaints and deliveries (EmailEvents). No sign-in: what
 * the mail service signs each post with is checked against what Settings >
 * Emails saved, and a post that is not signed so is refused before its
 * body is read (EmailEventIntake). What it says is then written, once
 * (EmailEventRecorder).
 *
 *   404  not a mail service whose events the server reads
 *   403  nothing saved to check this mail service's events with
 *   401  not signed with what is saved
 *   503  an event could not be written: the mail service sends it again
 *   200  taken
 *
 * Its log lines say which mail service and why a post was refused, never
 * what an event says: it names people's addresses.
 */

const router: ExpressRouter = Express.getRouter();

/*
 * The most of a text body read: Amazon SNS posts its JSON as text/plain,
 * and one of its messages is at most 256 KB. JSON bodies are read as every
 * Notification API body is.
 */
const SNS_TEXT_BODY_LIMIT: string = "1mb";

// How many events are written at a time: one SendGrid post can hold a thousand.
export const EMAIL_EVENTS_WRITTEN_AT_ONCE: number = 20;

// A refusal is logged once a minute for each mail service: a flood of forged posts is one line.
const REFUSAL_LOG_INTERVAL_MS: number = 60 * 1000;

const lastRefusalLoggedAt: Map<EmailEventProvider, number> = new Map();

const logRefusal: (data: {
  provider: EmailEventProvider;
  result: EmailEventIntakeResult;
  req: ExpressRequest;
}) => void = (data: {
  provider: EmailEventProvider;
  result: EmailEventIntakeResult;
  req: ExpressRequest;
}): void => {
  const now: number = Date.now();
  const last: number | undefined = lastRefusalLoggedAt.get(data.provider);

  if (last !== undefined && now - last < REFUSAL_LOG_INTERVAL_MS) {
    return;
  }

  lastRefusalLoggedAt.set(data.provider, now);

  logger.warn(
    `Refused a post of ${EMAIL_EVENT_PROVIDER_NAMES[data.provider]}'s email events (HTTP ${data.result.httpStatus}): ${data.result.refusal || "no reason given"}`,
    getLogAttributesFromRequest(data.req as RequestLike),
  );
};

/*
 * Writes every event, a few at a time. False when one could not be
 * written: the database failed, and the mail service is asked to send the
 * post again - the events written already are not counted again.
 */
export const recordEmailEvents: (
  events: Array<EmailDeliveryEvent>,
) => Promise<boolean> = async (
  events: Array<EmailDeliveryEvent>,
): Promise<boolean> => {
  let isEveryOneWritten: boolean = true;

  for (
    let start: number = 0;
    start < events.length;
    start += EMAIL_EVENTS_WRITTEN_AT_ONCE
  ) {
    const results: Array<PromiseSettledResult<unknown>> =
      await Promise.allSettled(
        events
          .slice(start, start + EMAIL_EVENTS_WRITTEN_AT_ONCE)
          .map((event: EmailDeliveryEvent): Promise<unknown> => {
            return EmailEventRecorder.record(event);
          }),
      );

    for (const result of results) {
      if (result.status === "rejected") {
        isEveryOneWritten = false;

        logger.error(
          `Could not write an email event: ${(result.reason as Error)?.message || String(result.reason)}`,
        );
      }
    }
  }

  return isEveryOneWritten;
};

router.post(
  "/:provider",
  WebhookRequestBody.getReader(SNS_TEXT_BODY_LIMIT),
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const provider: unknown = req.params["provider"];

      if (!isEmailEventProvider(provider)) {
        res.sendStatus(404);
        return;
      }

      const secrets: EmailEventSecrets = await getEmailEventSecrets();

      const result: EmailEventIntakeResult = await EmailEventIntake.take(
        {
          provider: provider,
          headers: req.headers as Record<
            string,
            string | Array<string> | undefined
          >,
          rawBody: (req as OneUptimeRequest).rawBody || "",
          body: req.body,
        },
        secrets,
      );

      if (result.httpStatus !== 200) {
        logRefusal({ provider: provider, result: result, req: req });
        res.sendStatus(result.httpStatus);
        return;
      }

      if (!(await recordEmailEvents(result.events))) {
        res.sendStatus(503);
        return;
      }

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
