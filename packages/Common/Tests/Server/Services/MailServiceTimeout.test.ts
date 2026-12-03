import MailService, {
  DEFAULT_MAIL_SERVICE_HTTP_TIMEOUT_MS,
} from "../../../Server/Services/MailService";
import { getNotificationServiceRetryOptions } from "../../../Server/Utils/Notification/NotificationServiceRetry";
import EmptyResponseData from "../../../Types/API/EmptyResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Email from "../../../Types/Email";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../Utils/API";
import { getJestSpyOn } from "../../Spy";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * MailService.sendMail hands an email to the notification service. Every
 * request is bounded by DEFAULT_MAIL_SERVICE_HTTP_TIMEOUT_MS by default so a
 * hung mail service never wedges a worker; a caller that needs a different
 * bound (such as ProjectService.sendEmailToOwnersAndWait) overrides it with
 * timeoutInMs. Either way it is sent again only when nothing can have been
 * sent (NotificationServiceRetry).
 */
describe("MailService.sendMail's timeout", () => {
  const mail: Record<string, unknown> = {
    toEmail: new Email("owner@acme.example"),
    templateType: EmailTemplateType.SimpleMessage,
    vars: { subject: "API keys stopped working", message: "m" },
    subject: "API keys stopped working",
    isSubjectLiteral: true,
  };

  const taken: () => HTTPResponse<EmptyResponseData> =
    (): HTTPResponse<EmptyResponseData> => {
      return new HTTPResponse<EmptyResponseData>(200, {}, {});
    };

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a timeout given bounds the request to the mail service", async () => {
    const post: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      API,
      "post",
    ).mockResolvedValue(taken());

    await MailService.sendMail(mail as never, {
      projectId: ObjectID.generate(),
      timeoutInMs: 1234,
    });

    expect(post).toHaveBeenCalledTimes(1);

    const request: {
      options?: { timeout?: number };
      data: Record<string, unknown>;
    } = post.mock.calls[0]![0] as {
      options?: { timeout?: number };
      data: Record<string, unknown>;
    };

    /*
     * The request carries the cluster key, so it follows a redirect only on
     * its own server (#5021), timeout or not.
     */
    expect(request.options).toEqual({
      ...getNotificationServiceRetryOptions(),
      timeout: 1234,
      sameServerRedirectsOnly: true,
    });
    // How long to wait is not part of the email.
    expect(request.data["timeoutInMs"]).toBeUndefined();
    expect(request.data["toEmail"]).toBe("owner@acme.example");
  });

  test("no timeout given, defaults to DEFAULT_MAIL_SERVICE_HTTP_TIMEOUT_MS and stays kept to its own server", async () => {
    const post: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      API,
      "post",
    ).mockResolvedValue(taken());

    await MailService.sendMail(mail as never, {
      projectId: ObjectID.generate(),
    });

    const request: {
      options?: Record<string, unknown>;
      headers?: Record<string, unknown>;
    } = post.mock.calls[0]![0] as {
      options?: Record<string, unknown>;
      headers?: Record<string, unknown>;
    };

    expect(request.options).toEqual({
      ...getNotificationServiceRetryOptions(),
      timeout: DEFAULT_MAIL_SERVICE_HTTP_TIMEOUT_MS,
      sameServerRedirectsOnly: true,
    });
    // What the redirect rule protects: the cluster key in the request's headers.
    expect(Object.keys(request.headers || {})).toContain("clusterkey");
  });
});
