import MailService from "../../../../Server/Services/MailService";
import ServerAlertSending, {
  ServerAlertSendOutcome,
} from "../../../../Server/Utils/ServerAlerts/ServerAlertSending";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import EmptyResponseData from "../../../../Types/API/EmptyResponse";
import Email from "../../../../Types/Email";
import EmailTemplateType from "../../../../Types/Email/EmailTemplateType";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * AN OUTAGE NOTIFICATION BY EMAIL (#12787).
 *
 * The job and the Outage Notifications card's Send Test email through the
 * server's own email, with the simple message template - which takes its
 * body as HTML. A body names what the server holds (a probe's, a
 * replica's, a channel's name), so it goes in as text: escaped, never
 * markup. The subject is the title as written.
 */

describe("ServerAlertSending.email", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the body goes in as text, escaped, and the title as the subject", async () => {
    const sendMail: SpyInstance<typeof MailService.sendMail> = jest
      .spyOn(MailService, "sendMail")
      .mockResolvedValue(new HTTPResponse<EmptyResponseData>(200, {}, {}));

    const outcome: ServerAlertSendOutcome = await ServerAlertSending.email({
      to: new Email("ada@example.test"),
      title: "Custom channel <Ops> stopped delivering pages",
      body: 'Custom channel <a href="https://evil.example">Ops</a> & friends stopped.',
    });

    expect(outcome).toEqual({ took: true, said: null });
    expect(sendMail).toHaveBeenCalledTimes(1);

    const mail: Parameters<typeof MailService.sendMail>[0] =
      sendMail.mock.calls[0]![0];

    expect(mail.templateType).toBe(EmailTemplateType.SimpleMessage);
    expect(mail.subject).toBe("Custom channel <Ops> stopped delivering pages");
    expect(mail.isSubjectLiteral).toBe(true);
    expect(mail.vars["message"]).toBe(
      "Custom channel &lt;a href=&quot;https://evil.example&quot;&gt;Ops&lt;/a&gt; &amp; friends stopped.",
    );
  });

  test("a body's lines stay lines: each line break a <br>, the words escaped", async () => {
    const sendMail: SpyInstance<typeof MailService.sendMail> = jest
      .spyOn(MailService, "sendMail")
      .mockResolvedValue(new HTTPResponse<EmptyResponseData>(200, {}, {}));

    await ServerAlertSending.email({
      to: new Email("ada@example.test"),
      title: "OneUptime Health of oneuptime.example.com this week",
      body: "What needed attention:\n- To fix: <ClickHouse>\r\n\nhttps://oneuptime.example.com/admin/health",
    });

    expect(sendMail.mock.calls[0]![0].vars["message"]).toBe(
      "What needed attention:<br>\n- To fix: &lt;ClickHouse&gt;<br>\n<br>\nhttps://oneuptime.example.com/admin/health",
    );
  });

  test("a refusal says what the server said", async () => {
    jest
      .spyOn(MailService, "sendMail")
      .mockResolvedValue(
        new HTTPErrorResponse(
          400,
          { message: "SMTP is not set up." },
          {},
        ) as unknown as HTTPResponse<EmptyResponseData>,
      );

    expect(
      await ServerAlertSending.email({
        to: new Email("ada@example.test"),
        title: "Title",
        body: "Body.",
      }),
    ).toEqual({ took: false, said: "SMTP is not set up." });
  });

  test("a send that throws is not taken, and says why", async () => {
    jest
      .spyOn(MailService, "sendMail")
      .mockRejectedValue(new Error("connect ECONNREFUSED"));

    expect(
      await ServerAlertSending.email({
        to: new Email("ada@example.test"),
        title: "Title",
        body: "Body.",
      }),
    ).toEqual({ took: false, said: "connect ECONNREFUSED" });
  });
});
