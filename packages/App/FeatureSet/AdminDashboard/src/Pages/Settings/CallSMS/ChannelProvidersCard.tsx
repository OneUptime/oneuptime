import {
  CALL_PROVIDER,
  saySetByEnvironment,
  SetByEnvironment,
  SMS_PROVIDER,
} from "../../../Utils/SetByEnvironment";
import { UseSavedProvidersResult } from "./SavedProviders";
import { UseServerTwilioEnvironmentResult } from "./ServerTwilioEnvironmentCard";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import IconProp from "Common/Types/Icon/IconProp";
import { translationKey, Translator } from "Common/Types/Translator";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderCapabilities,
  CallAndSmsProviderType,
} from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import CallAndSmsProviderResolver from "Common/Types/CallAndSMS/CallAndSmsProviderResolver";
import { ProviderFromEnvironment } from "Common/Types/CallAndSMS/ServerTwilioEnvironment";
import getProviderBucket from "Common/Types/CallAndSMS/ProviderBucket";
import { validateProviderConfiguration } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Modal from "Common/UI/Components/Modal/Modal";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import CallAndSmsProviderConfigEditor from "Common/UI/Components/CallAndSMS/CallAndSmsProviderConfigEditor";
import {
  extractInitialProviderFormValues,
  getDeliveryReportSecretFieldKey,
  getProviderSummaryText,
  isProviderTitleProductName,
  splitProviderFormValues,
} from "Common/UI/Components/CallAndSMS/CallAndSmsProviderFormFields";
import { NOTIFICATION_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import useTranslator from "Common/UI/Utils/UseTranslator";

/*
 * WHAT THE SERVER'S SMS GO OUT THROUGH, AND ITS CALLS, on Settings > Call and
 * SMS: each of the two on its own.
 *
 * While GLOBAL_SMS_PROVIDER or GLOBAL_CALL_PROVIDER names the provider of one
 * of them (#20647), the server sends through that one whatever is saved. So
 * the card names it, what is wrong with it and where it is changed, and has
 * no button for it: the server refuses the save. The other one is chosen here
 * as before.
 */

export const CHANNEL_PROVIDERS_CARD_TEST_ID: string =
  "admin-channel-providers-card";

export const PROVIDER_PROBLEM_TITLE: string = translationKey(
  "Nothing goes out until this is fixed:",
);

export interface ComponentProps {
  // A provider was saved: the page reads what is saved again.
  onSaveSuccess: () => void;
  // What is saved, the page's one reading.
  saved: UseSavedProvidersResult;
  /*
   * What the server says its variables set, the page's one reading. A server
   * that cannot say leaves both to choose here, and refuses a wrong save.
   */
  environment: UseServerTwilioEnvironmentResult;
}

// One of the two, by the columns that hold its settings.
interface Channel {
  kind: TwilioMessageKind;
  testId: string;
  label: string;
  buttonTitle: string;
  icon: IconProp;
  providerColumn: "smsProvider" | "callProvider";
  configColumn: "smsProviderConfig" | "callProviderConfig";
  secretsColumn: "smsProviderSecrets" | "callProviderSecrets";
  setBy: SetByEnvironment;
}

interface ChannelPanelProps {
  channel: Channel;
  provider: CallAndSmsProviderType | null;
  // The number or the address it is set up with, of a provider chosen here.
  summary: string;
  // What its variable says, while it is set.
  environment: ProviderFromEnvironment | null | undefined;
  onConfigure: () => void;
}

const ChannelPanel: FunctionComponent<ChannelPanelProps> = (
  props: ChannelPanelProps,
): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();
  const { channel, provider, summary, environment } = props;

  const getName: () => string = (): string => {
    if (!provider) {
      return t("common.none");
    }

    const { label }: CallAndSmsProviderCapabilities =
      CallAndSmsProviderTypes.getCapabilities(provider);

    return isProviderTitleProductName(provider) ? label : t(label);
  };

  return (
    <div
      className="flex flex-col justify-between rounded-lg border border-gray-200 p-4"
      data-testid={`admin-${channel.testId}-provider-panel`}
    >
      <div>
        <div className="text-xs font-semibold uppercase tracking-wide text-gray-500">
          {channel.label}
        </div>
        <div
          className="mt-1 text-base font-semibold text-gray-900"
          data-testid={`admin-${channel.testId}-provider-name`}
        >
          {getName()}
        </div>
        {summary ? (
          <div className="mt-1 truncate text-xs text-gray-500">{summary}</div>
        ) : (
          <></>
        )}
        {environment ? (
          <p className="mt-1 text-sm text-gray-600">
            {saySetByEnvironment(translator, channel.setBy)}
          </p>
        ) : (
          <></>
        )}
        {environment?.problem ? (
          <Alert
            type={AlertType.DANGER}
            className="mt-3"
            strongTitle={PROVIDER_PROBLEM_TITLE}
            // The server's line, in English: it keeps its own direction.
            title={<bdi>{environment.problem}</bdi>}
          />
        ) : (
          <></>
        )}
      </div>
      {environment ? (
        <></>
      ) : (
        <div className="mt-4">
          <Button
            title={channel.buttonTitle}
            isTitleTranslated={true}
            buttonStyle={ButtonStyleType.OUTLINE}
            icon={channel.icon}
            dataTestId={`configure-${channel.testId}-provider-btn`}
            onClick={props.onConfigure}
          />
        </div>
      )}
    </div>
  );
};

const ChannelProvidersCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const { config, error: loadError, reload } = props.saved;

  const [editingKind, setEditingKind] = useState<TwilioMessageKind | null>(
    null,
  );
  const [selectedProvider, setSelectedProvider] =
    useState<CallAndSmsProviderType>(CallAndSmsProviderType.Twilio);
  const [formValues, setFormValues] = useState<
    Record<string, string | number | boolean | undefined>
  >({});
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [modalError, setModalError] = useState<string>("");
  const [savedDeliveryReportSecret, setSavedDeliveryReportSecret] =
    useState<string>("");

  useEffect(() => {
    if (
      editingKind !== TwilioMessageKind.SMS ||
      !getDeliveryReportSecretFieldKey(selectedProvider)
    ) {
      setSavedDeliveryReportSecret("");
      return;
    }

    let isCancelled: boolean = false;

    const loadCallbackSecret: () => Promise<void> = async (): Promise<void> => {
      try {
        const url: URL = URL.fromURL(NOTIFICATION_URL).addRoute(
          new Route("/server-provider/delivery-callback-url"),
        );
        url.addQueryParam("provider", selectedProvider);

        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.get<JSONObject>({ url });

        if (isCancelled || response instanceof HTTPErrorResponse) {
          return;
        }

        const secret: unknown = response.data?.["secret"];
        setSavedDeliveryReportSecret(
          typeof secret === "string" ? secret.trim() : "",
        );
      } catch {
        if (!isCancelled) {
          setSavedDeliveryReportSecret("");
        }
      }
    };

    void loadCallbackSecret();

    return () => {
      isCancelled = true;
    };
  }, [editingKind, selectedProvider]);

  const channels: Array<Channel> = [
    {
      kind: TwilioMessageKind.SMS,
      testId: "sms",
      label: t("pages.settings.callSms.smsProviderLabel"),
      buttonTitle: t("pages.settings.callSms.configureSmsProvider"),
      icon: IconProp.SMS,
      providerColumn: "smsProvider",
      configColumn: "smsProviderConfig",
      secretsColumn: "smsProviderSecrets",
      setBy: SMS_PROVIDER,
    },
    {
      kind: TwilioMessageKind.Call,
      testId: "call",
      label: t("pages.settings.callSms.callProviderLabel"),
      buttonTitle: t("pages.settings.callSms.configureCallProvider"),
      icon: IconProp.Call,
      providerColumn: "callProvider",
      configColumn: "callProviderConfig",
      secretsColumn: "callProviderSecrets",
      setBy: CALL_PROVIDER,
    },
  ];
  const editing: Channel | undefined = channels.find(
    (channel: Channel): boolean => {
      return channel.kind === editingKind;
    },
  );

  // What is saved of a provider for a channel, without its secrets.
  const getSaved: (
    channel: Channel,
    provider: CallAndSmsProviderType,
  ) => JSONObject = (
    channel: Channel,
    provider: CallAndSmsProviderType,
  ): JSONObject => {
    return getProviderBucket(config?.[channel.configColumn], provider);
  };

  const editProvider: (
    channel: Channel,
    provider: CallAndSmsProviderType,
  ) => void = (channel: Channel, provider: CallAndSmsProviderType): void => {
    setEditingKind(channel.kind);
    setSelectedProvider(provider);
    setFormValues(
      extractInitialProviderFormValues(provider, getSaved(channel, provider)),
    );
    setModalError("");
  };

  const handleSave: (channel: Channel) => Promise<void> = async (
    channel: Channel,
  ): Promise<void> => {
    setModalError("");

    const updateData: JSONObject = {
      [channel.providerColumn]: selectedProvider,
    };

    // Twilio's account is on a card of its own.
    if (selectedProvider !== CallAndSmsProviderType.Twilio) {
      const split: { providerConfig: JSONObject; providerSecrets: JSONObject } =
        splitProviderFormValues(selectedProvider, formValues);
      const validationError: string | null = validateProviderConfiguration({
        providerType: selectedProvider,
        config: split.providerConfig,
        secrets: split.providerSecrets,
        scope: "global",
        kind: channel.kind,
        requireCredentials: false,
      });

      if (validationError) {
        setModalError(validationError);
        return;
      }

      updateData[channel.configColumn] = {
        [selectedProvider]: split.providerConfig,
      };

      if (Object.keys(split.providerSecrets).length > 0) {
        updateData[channel.secretsColumn] = JSON.stringify({
          [selectedProvider]: split.providerSecrets,
        });
      }
    }

    setIsSaving(true);

    try {
      await ModelAPI.updateById<GlobalConfig>({
        modelType: GlobalConfig,
        id: ObjectID.getZeroObjectID(),
        data: updateData,
      });

      setEditingKind(null);
      props.onSaveSuccess();
    } catch (err: unknown) {
      setModalError(API.getFriendlyMessage(err));
    } finally {
      setIsSaving(false);
    }
  };

  const getPanel: (channel: Channel) => ReactElement = (
    channel: Channel,
  ): ReactElement => {
    const environment: ProviderFromEnvironment | null | undefined =
      props.environment.answer?.[channel.providerColumn];
    const chosen: CallAndSmsProviderType =
      CallAndSmsProviderResolver.resolveGlobalProvider(config, channel.kind);

    return (
      <ChannelPanel
        key={channel.kind}
        channel={channel}
        provider={environment ? environment.provider : chosen}
        summary={
          environment
            ? ""
            : getProviderSummaryText(chosen, getSaved(channel, chosen))
        }
        environment={environment}
        onConfigure={() => {
          editProvider(channel, chosen);
        }}
      />
    );
  };

  const getBody: () => ReactElement = (): ReactElement => {
    if (loadError) {
      return (
        <ErrorMessage
          message={loadError}
          onRefreshClick={() => {
            void reload();
          }}
        />
      );
    }

    // Until both are known: no name that may be another, no button that may not apply.
    if (!config || props.environment.isLoading) {
      return <DetailListSkeleton fields={channels.length} columns={2} />;
    }

    return (
      <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
        {channels.map(getPanel)}
      </div>
    );
  };

  return (
    <div data-testid={CHANNEL_PROVIDERS_CARD_TEST_ID}>
      <Card
        title={t("pages.settings.callSms.channelProvidersTitle")}
        description={t("pages.settings.callSms.channelProvidersDescription")}
      >
        {getBody()}
      </Card>

      {editing ? (
        <Modal
          title={editing.buttonTitle}
          isTitleTranslated={true}
          isLoading={isSaving}
          error={modalError}
          submitButtonText={t("common.save")}
          onClose={() => {
            setEditingKind(null);
            setModalError("");
          }}
          onSubmit={() => {
            void handleSave(editing);
          }}
        >
          <CallAndSmsProviderConfigEditor
            channel={editing.kind}
            isEditing={true}
            savedDeliveryReportSecret={savedDeliveryReportSecret}
            providerType={selectedProvider}
            values={formValues}
            onProviderTypeChange={(provider: CallAndSmsProviderType) => {
              editProvider(editing, provider);
            }}
            onChange={(
              nextValues: Record<string, string | number | boolean | undefined>,
            ) => {
              setFormValues(nextValues);
            }}
          />
        </Modal>
      ) : (
        <></>
      )}
    </div>
  );
};

export default ChannelProvidersCard;
