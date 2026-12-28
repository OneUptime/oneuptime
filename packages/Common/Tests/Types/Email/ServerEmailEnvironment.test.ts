import ServerEmailEnvironment, {
  SERVER_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE_VALUES,
  SERVER_EMAIL_ENVIRONMENT_ROUTE,
  SERVER_EMAIL_MAILGUN_REGION_VALUES,
  SERVER_EMAIL_SMTP_AUTH_TYPE_VALUES,
  SERVER_EMAIL_SMTP_OAUTH_PROVIDER_TYPE_VALUES,
  SERVER_EMAIL_SMTP_TRANSPORT_VALUES,
  ServerEmailEnvironmentAnswer,
  ServerEmailEnvironmentField,
  ServerEmailEnvironmentVariable,
} from "../../../Types/Email/ServerEmailEnvironment";
import MailgunRegion from "../../../Types/Email/MailgunRegion";
import { describe, expect, test } from "@jest/globals";

/*
 * THE SERVER'S EMAIL SETTINGS, SET BY ENVIRONMENT VARIABLES (#7738), AS THE
 * ADMIN DASHBOARD READS THEM. What the server makes of the variables is held
 * by its own tests (rust/crates/ou-notifications/tests/integration/
 * email_settings.rs), and the answers it gives by SendingEnvironmentAnswers.
 */

test("the Admin Dashboard asks for them at one route", () => {
  expect(SERVER_EMAIL_ENVIRONMENT_ROUTE).toBe(
    "/global-config/email-environment",
  );
});

describe("the answer as the Admin Dashboard reads it back", () => {
  test.each([
    ["nothing", undefined],
    ["null", null],
    ["a list", []],
    ["a string", "set"],
    ["a number", 7738],
  ])("%s reads as the variables not set", (_name: string, json: unknown) => {
    expect(ServerEmailEnvironment.answerFromJSON(json)).toEqual({
      isSetByEnvironment: false,
      serverType: null,
      fields: [],
      problems: [],
      ignored: [],
    });
  });

  test("the value of a password or a key is never kept, whatever came back", () => {
    const { fields }: ServerEmailEnvironmentAnswer =
      ServerEmailEnvironment.answerFromJSON({
        fields: Object.values(ServerEmailEnvironmentVariable).map(
          (variable: ServerEmailEnvironmentVariable) => {
            return { variable, value: "a value", isSecret: false, isSet: true };
          },
        ),
      });
    const secret: Array<ServerEmailEnvironmentField> = fields.filter(
      (field: ServerEmailEnvironmentField): boolean => {
        return field.isSecret;
      },
    );

    expect(fields).toHaveLength(25);
    expect(
      secret.map((field: ServerEmailEnvironmentField): string => {
        return field.variable;
      }),
    ).toEqual([
      "GLOBAL_EMAIL_SMTP_PASSWORD",
      "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET",
      "GLOBAL_EMAIL_SENDGRID_API_KEY",
      "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY",
      "GLOBAL_EMAIL_MAILGUN_API_KEY",
      "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN",
      "GLOBAL_EMAIL_RESEND_API_KEY",
    ]);

    for (const field of fields) {
      expect(field.isSet).toBe(true);
      expect(field.value).toBe(field.isSecret ? null : "a value");
    }
  });

  test("what is not part of the answer is left out", () => {
    const answer: ServerEmailEnvironmentAnswer =
      ServerEmailEnvironment.answerFromJSON({
        isSetByEnvironment: "yes",
        serverType: "Gmail",
        fields: [
          { variable: "PATH", value: "/usr/bin", isSet: true },
          "GLOBAL_EMAIL_FROM_EMAIL",
          {
            variable: ServerEmailEnvironmentVariable.FromEmail,
            value: 7738,
            isSet: "yes",
          },
        ],
        problems: ["one", 2, "", null],
        ignored: ["GLOBAL_EMAIL_SMTP_HOST", "HOME"],
      });

    expect(answer).toEqual({
      isSetByEnvironment: false,
      serverType: null,
      fields: [
        {
          variable: "GLOBAL_EMAIL_FROM_EMAIL",
          value: null,
          isSecret: false,
          isSet: false,
        },
      ],
      problems: ["one"],
      ignored: ["GLOBAL_EMAIL_SMTP_HOST"],
    });
  });
});

describe("the choices", () => {
  test("each is written in kebab-case, and the Admin Dashboard's own words are taken too", () => {
    const tables: Array<[Readonly<Record<string, string>>, string]> = [
      [SERVER_EMAIL_SMTP_TRANSPORT_VALUES, "transport"],
      [SERVER_EMAIL_SMTP_AUTH_TYPE_VALUES, "auth type"],
      [SERVER_EMAIL_SMTP_OAUTH_PROVIDER_TYPE_VALUES, "provider type"],
      [SERVER_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE_VALUES, "SES sign-in"],
      [SERVER_EMAIL_MAILGUN_REGION_VALUES, "Mailgun region"],
    ];

    for (const [values] of tables) {
      for (const [choice, written] of Object.entries(values)) {
        expect(written).toMatch(/^[a-z]+(-[a-z]+)*$/);
        expect(ServerEmailEnvironment.readChoice(written, values, null)).toBe(
          choice,
        );
        expect(ServerEmailEnvironment.readChoice(choice, values, null)).toBe(
          choice,
        );
        expect(
          ServerEmailEnvironment.readChoice(
            ` ${choice.toUpperCase().replace(/ /g, "_")} `,
            values,
            null,
          ),
        ).toBe(choice);
      }
    }
  });

  test("an empty choice is its default; one that is not a choice is null", () => {
    expect(
      ServerEmailEnvironment.readChoice(
        "",
        SERVER_EMAIL_MAILGUN_REGION_VALUES,
        MailgunRegion.US,
      ),
    ).toBe(MailgunRegion.US);
    expect(
      ServerEmailEnvironment.readChoice(
        "asia",
        SERVER_EMAIL_MAILGUN_REGION_VALUES,
        MailgunRegion.US,
      ),
    ).toBeNull();
  });
});
