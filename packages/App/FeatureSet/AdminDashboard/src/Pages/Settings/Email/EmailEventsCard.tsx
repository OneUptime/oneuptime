import { DELIVERY_API_ROUTE } from "../../Health/Delivery";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { formatReaderFigure } from "Common/Types/DateLanguage";
import {
  EMAIL_EVENT_PROVIDERS,
  EMAIL_EVENT_PROVIDER_NAMES,
  EmailEventProvider,
  getEmailEventsUrl,
} from "Common/Types/Email/EmailEvents";
import EmailReputation, {
  EmailReputationCounts,
  EmailReputationRates,
} from "Common/Types/Email/EmailReputation";
import { JSONObject } from "Common/Types/JSON";
import { NotificationDeliveryAnswer } from "Common/Types/NotificationDelivery/NotificationDeliveryLedger";
import ObjectID from "Common/Types/ObjectID";
import CopyableValueList from "Common/UI/Components/CopyableValueList/CopyableValueList";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

/*
 * BOUNCES AND SPAM COMPLAINTS: Admin Dashboard > Settings > Email (#12950).
 *
 * Where the server's mail service is told to post its events - one
 * address for each mail service, to paste into it - and what they are
 * checked with: an event not signed with what is saved here is refused,
 * and a mail service with nothing saved has its events refused. Above
 * them, the server's bounce and complaint rates of the last 24 hours,
 * which OneUptime Health warns of (EmailReputation); unread counts say so,
 * never 0%.
 *
 * The secrets are never shown: a row says only which mail services have
 * what their events are checked with.
 */

// What tells each mail service's events apart from anyone else's post: set, or not.
const SECRET_COLUMNS: Readonly<
  Record<EmailEventProvider, Array<keyof GlobalConfig>>
> = {
  [EmailEventProvider.AmazonSes]: ["amazonSesEventTopicArns"],
  [EmailEventProvider.SendGrid]: ["sendgridEventWebhookVerificationKey"],
  [EmailEventProvider.Mailgun]: ["mailgunWebhookSigningKey"],
  [EmailEventProvider.Postmark]: [
    "postmarkWebhookUsername",
    "postmarkWebhookPassword",
  ],
  [EmailEventProvider.Resend]: ["resendWebhookSigningSecret"],
};

// The mail services whose events are checked: every column of theirs set.
export const getEmailEventProvidersSetUp: (
  item: GlobalConfig,
) => Array<EmailEventProvider> = (
  item: GlobalConfig,
): Array<EmailEventProvider> => {
  return EMAIL_EVENT_PROVIDERS.filter(
    (provider: EmailEventProvider): boolean => {
      return SECRET_COLUMNS[provider].every(
        (column: keyof GlobalConfig): boolean => {
          const value: unknown = item[column];

          return typeof value === "string" && value.trim().length > 0;
        },
      );
    },
  );
};

// A rate as the reader writes a percent: "0.25%", "6.3%".
export const formatEmailRate: (percent: number) => string = (
  percent: number,
): string => {
  return formatReaderFigure(percent, {
    decimals: EmailReputation.getRateDecimals(percent),
    dropTrailingZeros: true,
    isPercent: true,
  });
};

// The rates of the last 24 hours, as GET /admin/health/delivery counts them.
const EmailRatesLine: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();
  const [answer, setAnswer] = useState<NotificationDeliveryAnswer | null>(null);
  const [error, setError] = useState<string>("");

  useEffect(() => {
    let isCurrent: boolean = true;

    API.get<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(DELIVERY_API_ROUTE),
    })
      .then((response: HTTPResponse<JSONObject> | HTTPErrorResponse) => {
        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        if (isCurrent) {
          setAnswer(response.data as unknown as NotificationDeliveryAnswer);
        }
      })
      .catch((err: unknown) => {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      });

    return () => {
      isCurrent = false;
    };
  }, []);

  if (error) {
    return (
      <span className="text-sm text-red-700" data-testid="email-events-rates">
        <ErrorInSentence message={error} showWhereToLook={true} />
      </span>
    );
  }

  if (!answer) {
    return (
      <span className="text-sm text-gray-500" data-testid="email-events-rates">
        {t("common.loading")}
      </span>
    );
  }

  const counts: EmailReputationCounts | undefined = answer.emailReputation;

  if (!answer.isChecked || !counts) {
    return (
      <span className="text-sm text-red-700" data-testid="email-events-rates">
        {translator.translateText(
          "Valkey, which keeps the counts, could not be read. Check that Valkey is running, then refresh.",
        )}
      </span>
    );
  }

  const rates: EmailReputationRates = EmailReputation.getRates(counts);

  if (rates.bouncePercent === null || rates.complaintPercent === null) {
    return (
      <span className="text-sm text-gray-500" data-testid="email-events-rates">
        {translator.translateText(
          "The server sent no email through its own settings in the last 24 hours.",
        )}
      </span>
    );
  }

  const isHigh: boolean =
    EmailReputation.isBounceRateHigh(counts) ||
    EmailReputation.isComplaintRateHigh(counts);

  return (
    <span
      className={isHigh ? "text-sm text-red-700" : "text-sm text-gray-900"}
      data-testid="email-events-rates"
    >
      {translator.translateTemplate(
        "{{bounceRate}} bounced and {{complaintRate}} were marked as spam, of {{sent}}.",
        {
          bounceRate: formatEmailRate(rates.bouncePercent),
          complaintRate: formatEmailRate(rates.complaintPercent),
          sent: translator.translatePlural(
            {
              one: "{{count}} email",
              other: "{{count}} emails",
            },
            Math.max(counts.sent, counts.bounced + counts.complained),
          ),
        },
      )}
    </span>
  );
};

const EmailEventsCard: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();

  return (
    <CardModelDetail<GlobalConfig>
      name="Email Events"
      cardProps={{
        title: t("pages.settings.email.eventsCardTitle"),
        description: t("pages.settings.email.eventsCardDescription"),
      }}
      isEditable={true}
      editButtonText={t("pages.settings.email.eventsEditButton")}
      // Titled like the button that opens it, not "Edit Global Config".
      editModalTitle={t("pages.settings.email.eventsEditButton")}
      formFields={[
        {
          field: { amazonSesEventTopicArns: true },
          title: "Amazon SNS Topic ARNs",
          description:
            "The SNS topics your Amazon SES identity or configuration set sends bounces, complaints and deliveries to. One a line.",
          fieldType: FormFieldSchemaType.LongText,
          required: false,
          placeholder: "arn:aws:sns:us-east-1:123456789012:ses-events",
          disableSpellCheck: true,
        },
        {
          field: { sendgridEventWebhookVerificationKey: true },
          title: "SendGrid Verification Key",
          description:
            "The public key SendGrid shows once Signed Event Webhook Requests is turned on in its Mail Settings.",
          fieldType: FormFieldSchemaType.LongText,
          required: false,
          disableSpellCheck: true,
        },
        {
          field: { mailgunWebhookSigningKey: true },
          title: "Mailgun Webhook Signing Key",
          description:
            "The HTTP webhook signing key in Mailgun's Sending > Webhooks. It is stored encrypted.",
          fieldType: FormFieldSchemaType.EncryptedText,
          required: false,
          disableSpellCheck: true,
        },
        {
          field: { postmarkWebhookUsername: true },
          title: "Postmark Webhook Username",
          description:
            "Put this username and the password below in the webhook's URL in Postmark, as basic auth.",
          fieldType: FormFieldSchemaType.Text,
          required: false,
          disableSpellCheck: true,
        },
        {
          field: { postmarkWebhookPassword: true },
          title: "Postmark Webhook Password",
          description:
            "A long random password of your own. It is stored encrypted.",
          fieldType: FormFieldSchemaType.EncryptedText,
          required: false,
          disableSpellCheck: true,
        },
        {
          field: { resendWebhookSigningSecret: true },
          title: "Resend Signing Secret",
          description:
            'The webhook\'s signing secret in Resend, starting with "whsec_". It is stored encrypted.',
          fieldType: FormFieldSchemaType.EncryptedText,
          required: false,
          disableSpellCheck: true,
        },
      ]}
      modelDetailProps={{
        modelType: GlobalConfig,
        id: "model-detail-global-config-email-events",
        selectMoreFields: {
          amazonSesEventTopicArns: true,
          sendgridEventWebhookVerificationKey: true,
          mailgunWebhookSigningKey: true,
          postmarkWebhookUsername: true,
          postmarkWebhookPassword: true,
          resendWebhookSigningSecret: true,
        },
        fields: [
          {
            field: { amazonSesEventTopicArns: true },
            title: "Last 24 Hours",
            fieldType: FieldType.Element,
            getElement: (): ReactElement => {
              return <EmailRatesLine />;
            },
          },
          {
            field: { sendgridEventWebhookVerificationKey: true },
            title: "Events Read From",
            fieldType: FieldType.Element,
            getElement: (item: GlobalConfig): ReactElement => {
              const providers: Array<EmailEventProvider> =
                getEmailEventProvidersSetUp(item);

              if (providers.length === 0) {
                return (
                  <span
                    className="text-sm text-gray-500"
                    data-testid="email-events-providers"
                  >
                    {translator.translateText(
                      "No mail service yet: every event is refused, and nothing bounces here.",
                    )}
                  </span>
                );
              }

              return (
                <span
                  className="text-sm text-gray-900"
                  data-testid="email-events-providers"
                >
                  {providers
                    .map((provider: EmailEventProvider): string => {
                      return EMAIL_EVENT_PROVIDER_NAMES[provider];
                    })
                    .join(", ")}
                </span>
              );
            },
          },
          {
            field: { mailgunWebhookSigningKey: true },
            title: "Event URLs",
            fieldType: FieldType.Element,
            getElement: (): ReactElement => {
              return (
                <CopyableValueList
                  dataTestId="email-events-urls"
                  values={EMAIL_EVENT_PROVIDERS.map(
                    (
                      provider: EmailEventProvider,
                    ): { label: string; value: string } => {
                      return {
                        label: EMAIL_EVENT_PROVIDER_NAMES[provider],
                        value: getEmailEventsUrl(
                          APP_API_URL.toString(),
                          provider,
                        ),
                      };
                    },
                  )}
                />
              );
            },
          },
        ],
        modelId: ObjectID.getZeroObjectID(),
      }}
    />
  );
};

export default EmailEventsCard;
