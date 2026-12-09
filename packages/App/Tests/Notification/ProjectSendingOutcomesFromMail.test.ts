import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import Path from "path";
import Handlebars from "handlebars";
import nodemailer, { Transporter } from "nodemailer";
import Hostname from "Common/Types/API/Hostname";
import Email from "Common/Types/Email";
import EmailMessage from "Common/Types/Email/EmailMessage";
import EmailServer from "Common/Types/Email/EmailServer";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import ObjectID from "Common/Types/ObjectID";
import Port from "Common/Types/Port";
import { ProjectSendingPart } from "Common/Types/ProjectSending/ProjectSendingHealth";
import { ServerSendingFailureScope } from "Common/Types/ServerSending/ServerSendingStatus";
import ProjectSendingOutcomes, {
  ProjectSenderType,
  ProjectSendingRecord,
} from "Common/Server/Utils/ProjectSending/ProjectSendingOutcomes";
import ServerSendingOutcomes, {
  ServerSendingOutcome,
} from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import MailService from "../../FeatureSet/Notification/Services/MailService";
import "../../FeatureSet/Notification/Utils/Handlebars";

/*
 * HOW A PROJECT'S OWN MAIL SERVER'S EMAILS WENT, AS MAILSERVICE TELLS IT
 * (#12937).
 *
 * An email through a project's own SMTP config tells ProjectSendingOutcomes
 * how it went, naming the config: it went out, or the mail server refused
 * it, in its words and whose problem that is - one address that does not
 * exist is that recipient's, a refused login the config's. One through the
 * server's own settings never tells a project's config.
 *
 * MailService runs as it is; the mail transports, the database and the
 * server's settings are stood in for.
 */

jest.mock("../../FeatureSet/Notification/Config", () => {
  return {
    getEmailServerType: jest.fn(),
    getGlobalSMTPConfig: jest.fn(),
    getSendgridConfig: jest.fn(),
    getGlobalEmailProviderServer: jest.fn(),
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  return { IsDevelopment: false };
});

jest.mock("Common/Server/Services/EmailLogService", () => {
  return { __esModule: true, default: { create: jest.fn() } };
});

jest.mock("Common/Server/Services/UserOnCallLogTimelineService", () => {
  return {
    __esModule: true,
    default: { findOneById: jest.fn(), updateOneBy: jest.fn() },
  };
});

jest.mock("Common/Models/DatabaseModels/EmailLog", () => {
  return {
    __esModule: true,
    default: jest.fn().mockImplementation(() => {
      return {};
    }),
  };
});

jest.mock("Common/Models/DatabaseModels/GlobalConfig", () => {
  return {
    EmailServerType: {
      Sendgrid: "Sendgrid",
      CustomSMTP: "Custom SMTP",
      AmazonSES: "Amazon SES",
      Mailgun: "Mailgun",
      Postmark: "Postmark",
      Resend: "Resend",
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    EXTERNAL_FAULT: {},
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
      info: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Telemetry/AppMetrics", () => {
  return {
    __esModule: true,
    default: {
      getNotificationCounter: () => {
        return { add: jest.fn() };
      },
      getNotificationDuration: () => {
        return { record: jest.fn() };
      },
    },
  };
});

jest.mock("Common/Server/Utils/DataSource/EgressGuard", () => {
  return { __esModule: true, default: { assertHostnameAllowed: jest.fn() } };
});

jest.mock("nodemailer", () => {
  return { __esModule: true, default: { createTransport: jest.fn() } };
});

jest.mock("@sendgrid/mail", () => {
  return {
    __esModule: true,
    default: { setApiKey: jest.fn(), send: jest.fn() },
  };
});

jest.mock(
  "../../FeatureSet/Notification/Services/MailProviders/MicrosoftGraphMailProvider",
  () => {
    return { __esModule: true, default: jest.fn() };
  },
);

jest.mock("../../FeatureSet/Notification/Services/SMTPOAuthService", () => {
  return { __esModule: true, default: { getAccessToken: jest.fn() } };
});

import {
  getEmailServerType,
  getGlobalSMTPConfig,
  getSendgridConfig,
} from "../../FeatureSet/Notification/Config";

type SendMail = (mail: unknown) => Promise<{ messageId: string }>;

const sendMail: ReturnType<typeof jest.fn<SendMail>> = jest.fn<SendMail>();

const PROJECT_ID: ObjectID = new ObjectID(
  "12937000-0000-4000-8000-0000000000a1",
);

const SMTP_CONFIG_ID: ObjectID = new ObjectID(
  "12937000-0000-4000-8000-000000000002",
);

const records: Array<ProjectSendingRecord> = [];
const serverOutcomes: Array<ServerSendingOutcome> = [];

function smtpServer(host: string, id?: ObjectID): EmailServer {
  return {
    id: id,
    host: new Hostname(host),
    port: new Port(587),
    secure: true,
    username: undefined,
    password: undefined,
    fromName: "Status page",
    fromEmail: new Email("status@example.test"),
  };
}

// The project's mail server, as a status page hands it (ProjectSmtpConfig).
const PROJECT_MAIL_SERVER: EmailServer = smtpServer(
  "smtp.project.example.test",
  SMTP_CONFIG_ID,
);

function message(): EmailMessage {
  return {
    toEmail: new Email("subscriber@example.test"),
    subject: "Checkout API is down",
    isSubjectLiteral: true,
    templateType: EmailTemplateType.SimpleMessage,
    vars: { subject: "Checkout API is down", message: "We are on it." },
    body: "",
  };
}

function smtpError(
  text: string,
  extra: Record<string, unknown>,
): Error & Record<string, unknown> {
  return Object.assign(new Error(text), extra);
}

beforeAll(async () => {
  const partialsDir: string = Path.resolve(
    __dirname,
    "../../FeatureSet/Notification/Templates/Partials",
  );
  const partialNames: Array<string> = fs
    .readdirSync(partialsDir)
    .filter((name: string): boolean => {
      return name.endsWith(".hbs");
    })
    .map((name: string): string => {
      return name.slice(0, -4);
    });
  const deadline: number = Date.now() + 15000;

  while (
    partialNames.some((name: string): boolean => {
      return typeof Handlebars.partials[name] !== "function";
    })
  ) {
    if (Date.now() >= deadline) {
      throw new Error("Production email partial registration did not finish");
    }

    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 10);
    });
  }
});

beforeEach(() => {
  jest.clearAllMocks();
  records.length = 0;
  serverOutcomes.length = 0;

  ProjectSendingOutcomes.register(
    async (record: ProjectSendingRecord): Promise<void> => {
      records.push(record);
    },
  );
  ServerSendingOutcomes.register(
    async (outcome: ServerSendingOutcome): Promise<void> => {
      serverOutcomes.push(outcome);
    },
  );

  sendMail.mockResolvedValue({ messageId: "mocked-delivery" });
  jest.mocked(nodemailer.createTransport).mockReturnValue({
    sendMail,
    close: jest.fn(),
  } as unknown as Transporter);

  (getEmailServerType as unknown as jest.Mock).mockResolvedValue(
    "Custom SMTP" as never,
  );
  (getGlobalSMTPConfig as unknown as jest.Mock).mockResolvedValue(
    smtpServer("smtp.installation.example.test") as never,
  );
  (getSendgridConfig as unknown as jest.Mock).mockResolvedValue(null as never);
});

afterEach(async () => {
  ProjectSendingOutcomes.register(null);
  ServerSendingOutcomes.register(null);
  jest.restoreAllMocks();
  await MailService.cleanup();
});

describe("an email through a project's own mail server", () => {
  test("that went out: the config's email works", async () => {
    await MailService.send(message(), {
      projectId: PROJECT_ID,
      emailServer: PROJECT_MAIL_SERVER,
    });

    expect(sendMail).toHaveBeenCalledTimes(1);
    expect(records).toHaveLength(1);
    expect(records[0]!.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(records[0]!.senderType).toBe(ProjectSenderType.SmtpConfig);
    expect(records[0]!.senderId.toString()).toBe(SMTP_CONFIG_ID.toString());
    expect(records[0]!.outcome).toEqual({
      kind: ProjectSendingPart.Email,
      succeeded: true,
    });
    // The server's own email is told nothing of it.
    expect(serverOutcomes).toEqual([]);
  });

  test("whose login the mail server refused: its words, and the config's problem", async () => {
    sendMail.mockRejectedValue(
      smtpError("Invalid login: 535 5.7.8 Authentication credentials invalid", {
        code: "EAUTH",
        responseCode: 535,
        command: "AUTH PLAIN",
      }),
    );

    await expect(
      MailService.send(message(), {
        projectId: PROJECT_ID,
        emailServer: PROJECT_MAIL_SERVER,
      }),
    ).rejects.toThrow("535");

    expect(records).toHaveLength(1);
    expect(records[0]!.senderId.toString()).toBe(SMTP_CONFIG_ID.toString());
    expect(records[0]!.outcome).toMatchObject({
      kind: ProjectSendingPart.Email,
      succeeded: false,
      scope: ServerSendingFailureScope.Server,
    });
    expect(records[0]!.outcome.reason).toContain(
      "535 5.7.8 Authentication credentials invalid",
    );
    expect(serverOutcomes).toEqual([]);
  });

  test("to an address that does not exist: that recipient's, never the config's", async () => {
    sendMail.mockRejectedValue(
      smtpError(
        "Can't send mail - all recipients were rejected: 550 5.1.1 <subscriber@example.test>: Recipient address rejected: User unknown",
        { code: "EENVELOPE", responseCode: 550, command: "RCPT TO" },
      ),
    );

    await expect(
      MailService.send(message(), {
        projectId: PROJECT_ID,
        emailServer: PROJECT_MAIL_SERVER,
      }),
    ).rejects.toThrow("550");

    expect(records[0]!.outcome).toMatchObject({
      succeeded: false,
      scope: ServerSendingFailureScope.Recipient,
    });
  });

  test("one OneUptime could not put together never reached it, and tells nothing", async () => {
    jest
      .spyOn(MailService, "render")
      .mockRejectedValue(new Error("template broke") as never);

    await expect(
      MailService.send(message(), {
        projectId: PROJECT_ID,
        emailServer: PROJECT_MAIL_SERVER,
      }),
    ).rejects.toThrow("template broke");

    expect(records).toEqual([]);
  });

  test("a mail server handed without its config's id names no config", async () => {
    await MailService.send(message(), {
      projectId: PROJECT_ID,
      emailServer: smtpServer("smtp.project.example.test"),
    });

    expect(records).toEqual([]);
  });
});

describe("an email through the server's own mail server", () => {
  test("never tells a project's config, whether it goes out or not", async () => {
    await MailService.send(message(), { projectId: PROJECT_ID });

    sendMail.mockRejectedValue(
      smtpError("Invalid login: 535 5.7.8 Authentication failed", {
        code: "EAUTH",
        responseCode: 535,
        command: "AUTH PLAIN",
      }),
    );

    await expect(
      MailService.send(message(), { projectId: PROJECT_ID }),
    ).rejects.toThrow("535");

    expect(records).toEqual([]);
    expect(serverOutcomes).toHaveLength(2);
  });
});
