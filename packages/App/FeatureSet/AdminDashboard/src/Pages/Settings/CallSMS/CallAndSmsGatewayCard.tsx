import { UseSavedProvidersResult } from "./SavedProviders";
import { UseServerTwilioEnvironmentResult } from "./ServerTwilioEnvironmentCard";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import CallAndSmsProviders, {
  CALL_AND_SMS_GATEWAY_URL_TITLE,
  CALL_AND_SMS_PROVIDER_TITLE,
  CallAndSmsProvider,
} from "Common/Types/CallAndSMS/CallAndSmsProvider";
import CallAndSmsProviderResolver from "Common/Types/CallAndSMS/CallAndSmsProviderResolver";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { translationKey } from "Common/Types/Translator";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import FieldType from "Common/UI/Components/Types/FieldType";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import { joinSentences } from "Common/UI/Utils/SentenceSeparator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import React, { FunctionComponent, ReactElement, useState } from "react";

/*
 * The first card on Settings > Call and SMS: what carries the server's SMS
 * and calls (Common/Types/CallAndSMS/CallAndSmsProvider). Twilio - the
 * account on the card below, what every installation sent through - or the
 * installation's own gateway: a URL OneUptime posts each SMS and call to,
 * signed with a secret made for the admin when the gateway is first saved
 * (GlobalConfigService). Projects with a Twilio config of their own still
 * send through it, as the card says.
 *
 * Asked first, as the Twilio card asks what its account is used for: then
 * only what that answer needs. The secret waits under More fields, since it
 * is made for the admin; clearing it and saving makes a new one.
 *
 * Check Gateway posts one signed request to the gateway as saved, to
 * nobody (CallAndSmsGatewayTest): whether the gateway answers, for whoever
 * builds it. It was called Send Test, on every server, beside the page's
 * Send test SMS and Make test call, which do send one - two kinds of test
 * with one name, and on a server that sends through Twilio it only said it
 * had nothing to try (#7029). Now it says what it checks, and is offered
 * only while the server sends through its gateway.
 *
 * A provider of SMS alone, or of calls alone, comes before this one: one
 * that GLOBAL_SMS_PROVIDER or GLOBAL_CALL_PROVIDER names (#20647), or one
 * chosen on the card below (#20732). With one of the two the card says that
 * it counts for the other alone. With both, which leave it nothing to count
 * for, it is not drawn.
 */

export const CALL_AND_SMS_GATEWAY_CARD_TEST_ID: string =
  "call-and-sms-gateway-card";

// Where Check Gateway asks the server to try the gateway.
export const CALL_AND_SMS_GATEWAY_TEST_PATH: string =
  "/global-config/call-and-sms-gateway/test";

// What Check Gateway and its dialog say.
export const CHECK_GATEWAY_COPY: {
  button: string;
  title: string;
  checking: string;
  answered: string;
} = {
  button: "Check Gateway",
  title: "Check Gateway",
  checking: "Checking your gateway…",
  answered: "Your gateway answered the test request.",
};

export const CALL_AND_SMS_GATEWAY_CARD_COPY: {
  title: string;
  description: string;
  countsForCallsOnly: string;
  countsForSmsOnly: string;
} = {
  title: translationKey("SMS and Call Provider"),
  description: translationKey(
    "What OneUptime sends SMS and calls through: the Twilio account below, or your own gateway. Projects with a Twilio config of their own still send through it.",
  ),
  countsForCallsOnly: translationKey(
    "This counts for calls only. What SMS go out through is set below.",
  ),
  countsForSmsOnly: translationKey(
    "This counts for SMS only. What calls go out through is set below.",
  ),
};

const advancedSection: FormFieldCollapsibleSection<GlobalConfig> =
  getAdvancedFormSection<GlobalConfig>();

// Whether the form's answer is the installation's own gateway.
const isGatewayChosen: (values: FormValues<GlobalConfig>) => boolean = (
  values: FormValues<GlobalConfig>,
): boolean => {
  return CallAndSmsProviders.isGateway(values.callAndSmsProvider);
};

// Whether a saved config sends through the installation's own gateway.
const sendsThroughGateway: (item: GlobalConfig) => boolean = (
  item: GlobalConfig,
): boolean => {
  return CallAndSmsProviders.isGateway(item.callAndSmsProvider);
};

export interface ComponentProps {
  /*
   * The provider was saved: the page reads what is saved again, and where
   * SMS and calls stand.
   */
  onSaveSuccess?: (() => void) | undefined;
  // What the server says its variables set, the page's one reading.
  environment: UseServerTwilioEnvironmentResult;
  /*
   * What is saved, the page's one reading. While it cannot be read, which the
   * card below says, this one is drawn as counting for both.
   */
  saved: UseSavedProvidersResult;
}

const CallAndSmsGatewayCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { environment, saved } = props;
  // Whether the server sends through its gateway, as saved: Check Gateway is offered then.
  const [isGatewaySaved, setIsGatewaySaved] = useState<boolean>(false);
  const [isTestShown, setIsTestShown] = useState<boolean>(false);
  const [isTesting, setIsTesting] = useState<boolean>(false);
  const [testMessage, setTestMessage] = useState<string>("");
  const [testError, setTestError] = useState<string>("");

  const sendTest: () => Promise<void> = async (): Promise<void> => {
    setIsTestShown(true);
    setIsTesting(true);
    setTestMessage("");
    setTestError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            CALL_AND_SMS_GATEWAY_TEST_PATH,
          ),
          data: {},
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        setTestError(API.getFriendlyMessage(response));
      } else {
        const data: JSONObject = response.data as JSONObject;
        const message: string = (data["statusMessage"] as string) || "";

        if (data["ok"]) {
          setTestMessage(message);
        } else {
          setTestError(message);
        }
      }
    } catch (err) {
      setTestError(API.getFriendlyMessage(err));
    }

    setIsTesting(false);
  };

  // Until both are known: no button that may not apply.
  if (environment.isLoading || (!saved.config && !saved.error)) {
    return (
      <div data-testid={CALL_AND_SMS_GATEWAY_CARD_TEST_ID}>
        <Card
          title={CALL_AND_SMS_GATEWAY_CARD_COPY.title}
          description={CALL_AND_SMS_GATEWAY_CARD_COPY.description}
        >
          <DetailListSkeleton fields={1} />
        </Card>
      </div>
    );
  }

  const areSmsApart: boolean = Boolean(
    environment.answer?.smsProvider ||
      CallAndSmsProviderResolver.getProviderOfItsOwn(
        saved.config,
        TwilioMessageKind.SMS,
      ),
  );
  const areCallsApart: boolean = Boolean(
    environment.answer?.callProvider ||
      CallAndSmsProviderResolver.getProviderOfItsOwn(
        saved.config,
        TwilioMessageKind.Call,
      ),
  );

  if (areSmsApart && areCallsApart) {
    return <></>;
  }

  const getWhatItCountsFor: () => string = (): string => {
    if (!areSmsApart && !areCallsApart) {
      return "";
    }

    return (
      translator.translateText(
        areSmsApart
          ? CALL_AND_SMS_GATEWAY_CARD_COPY.countsForCallsOnly
          : CALL_AND_SMS_GATEWAY_CARD_COPY.countsForSmsOnly,
      ) || ""
    );
  };

  return (
    <div data-testid={CALL_AND_SMS_GATEWAY_CARD_TEST_ID}>
      <CardModelDetail<GlobalConfig>
        name="SMS and Call Provider"
        cardProps={{
          title: CALL_AND_SMS_GATEWAY_CARD_COPY.title,
          description: joinSentences([
            getWhatItCountsFor(),
            translator.translateText(
              CALL_AND_SMS_GATEWAY_CARD_COPY.description,
            ) || "",
          ]),
          buttons: isGatewaySaved
            ? [
                {
                  title: CHECK_GATEWAY_COPY.button,
                  buttonStyle: ButtonStyleType.NORMAL,
                  icon: IconProp.CheckCircle,
                  onClick: () => {
                    void sendTest();
                  },
                },
              ]
            : [],
        }}
        isEditable={true}
        editButtonText="Edit Provider"
        editModalTitle="Edit Provider"
        onSaveSuccess={() => {
          props.onSaveSuccess?.();
        }}
        formFields={[
          {
            field: {
              callAndSmsProvider: true,
            },
            title: CALL_AND_SMS_PROVIDER_TITLE,
            fieldType: FormFieldSchemaType.RadioButton,
            required: true,
            // Twilio where nothing is stored, as every installation sent through.
            defaultValue: CallAndSmsProvider.Twilio,
            hideColumnDescription: true,
            radioButtonOptions: [
              {
                title: "Twilio",
                description:
                  "SMS and calls go out through the Twilio account below.",
                value: CallAndSmsProvider.Twilio,
              },
              {
                title: "Your own gateway",
                description:
                  "OneUptime posts each SMS and call to a URL you run, which sends it through your own provider. Nothing goes through Twilio.",
                value: CallAndSmsProvider.Gateway,
              },
            ],
          },
          {
            field: {
              callAndSmsGatewayUrl: true,
            },
            title: CALL_AND_SMS_GATEWAY_URL_TITLE,
            fieldType: FormFieldSchemaType.URL,
            required: true,
            placeholder: "https://sms-gateway.example.com/oneuptime",
            description:
              "OneUptime posts each SMS and call here as a signed JSON request. It can be on your private network.",
            showIf: isGatewayChosen,
          },
          {
            field: {
              callAndSmsGatewaySecret: true,
            },
            title: "Signing Secret",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            collapsibleSection: advancedSection,
            description:
              "Made for you when you save. Your gateway checks the X-OneUptime-Signature header of every request with it. Clear it and save to make a new one.",
            showIf: isGatewayChosen,
          },
        ]}
        modelDetailProps={{
          modelType: GlobalConfig,
          id: "model-detail-call-and-sms-gateway",
          onItemLoaded: (item: GlobalConfig): void => {
            setIsGatewaySaved(sendsThroughGateway(item));
          },
          fields: [
            {
              field: {
                callAndSmsProvider: true,
              },
              title: CALL_AND_SMS_PROVIDER_TITLE,
              fieldType: FieldType.Element,
              getElement: (item: GlobalConfig): ReactElement => {
                return (
                  <span>
                    {sendsThroughGateway(item)
                      ? translator.translateText("Your own gateway")
                      : translator.translateText("Twilio")}
                  </span>
                );
              },
            },
            {
              field: {
                callAndSmsGatewayUrl: true,
              },
              title: CALL_AND_SMS_GATEWAY_URL_TITLE,
              placeholder: "None",
              showIf: sendsThroughGateway,
            },
            {
              field: {
                callAndSmsGatewaySecret: true,
              },
              title: "Signing Secret",
              fieldType: FieldType.HiddenText,
              description:
                "Your gateway checks the X-OneUptime-Signature header of every request with this secret.",
              placeholder: "None",
              showIf: sendsThroughGateway,
            },
          ],
          modelId: ObjectID.getZeroObjectID(),
        }}
      />

      {isTestShown ? (
        <ConfirmModal
          title={CHECK_GATEWAY_COPY.title}
          error={testError}
          description={
            isTesting
              ? CHECK_GATEWAY_COPY.checking
              : testMessage || (testError ? "" : CHECK_GATEWAY_COPY.answered)
          }
          submitButtonText={"Close"}
          isLoading={isTesting}
          onSubmit={() => {
            setIsTestShown(false);
            setTestMessage("");
            setTestError("");
          }}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default CallAndSmsGatewayCard;
