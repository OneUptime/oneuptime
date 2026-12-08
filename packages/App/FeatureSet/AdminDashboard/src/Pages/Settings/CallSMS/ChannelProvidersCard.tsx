import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import IconProp from "Common/Types/Icon/IconProp";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderCapabilities,
  CallAndSmsProviderType,
} from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import CallAndSmsProviderResolver from "Common/Types/CallAndSMS/CallAndSmsProviderResolver";
import { extractProviderBucket } from "Common/Types/CallAndSMS/ProviderSecretMerge";
import { validateProviderConfiguration } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Modal from "Common/UI/Components/Modal/Modal";
import CallAndSmsProviderConfigEditor from "Common/UI/Components/CallAndSMS/CallAndSmsProviderConfigEditor";
import {
  extractInitialProviderFormValues,
  getProviderSummaryText,
  isProviderTitleProductName,
  splitProviderFormValues,
} from "Common/UI/Components/CallAndSMS/CallAndSmsProviderFormFields";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

export const CHANNEL_PROVIDERS_CARD_TEST_ID: string =
  "admin-channel-providers-card";

export interface ComponentProps {
  onSaveSuccess?: (() => void) | undefined;
}

const ChannelProvidersCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();

  const [globalConfig, setGlobalConfig] = useState<GlobalConfig | null>(null);
  const [editingChannel, setEditingChannel] =
    useState<TwilioMessageKind | null>(null);
  const [selectedProvider, setSelectedProvider] =
    useState<CallAndSmsProviderType>(CallAndSmsProviderType.Twilio);
  const [formValues, setFormValues] = useState<
    Record<string, string | number | boolean | undefined>
  >({});
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [modalError, setModalError] = useState<string>("");

  const loadConfig: () => Promise<void> = async (): Promise<void> => {
    try {
      const item: GlobalConfig | null = await ModelAPI.getItem<GlobalConfig>({
        modelType: GlobalConfig,
        id: ObjectID.getZeroObjectID(),
        select: {
          _id: true,
          callAndSmsProvider: true,
          callAndSmsGatewayUrl: true,
          smsProvider: true,
          callProvider: true,
          smsProviderConfig: true,
          callProviderConfig: true,
        },
      });
      setGlobalConfig(item);
    } catch {
      // Leave defaults shown if read fails
    }
  };

  useEffect(() => {
    void loadConfig();
  }, []);

  const activeSmsProvider: CallAndSmsProviderType =
    CallAndSmsProviderResolver.resolveGlobalSmsProvider(globalConfig);
  const activeCallProvider: CallAndSmsProviderType =
    CallAndSmsProviderResolver.resolveGlobalCallProvider(globalConfig);

  const smsBucket: JSONObject = extractProviderBucket(
    globalConfig?.smsProviderConfig,
    activeSmsProvider,
  );
  const callBucket: JSONObject = extractProviderBucket(
    globalConfig?.callProviderConfig,
    activeCallProvider,
  );

  const formatProviderName: (providerType: CallAndSmsProviderType) => string = (
    providerType: CallAndSmsProviderType,
  ): string => {
    const cap: CallAndSmsProviderCapabilities =
      CallAndSmsProviderTypes.getCapabilities(providerType);
    return isProviderTitleProductName(providerType) ? cap.label : t(cap.label);
  };

  const openEditor: (kind: TwilioMessageKind) => void = (
    kind: TwilioMessageKind,
  ): void => {
    const currentProvider: CallAndSmsProviderType =
      kind === TwilioMessageKind.SMS ? activeSmsProvider : activeCallProvider;
    const rawConfig: unknown =
      kind === TwilioMessageKind.SMS
        ? globalConfig?.smsProviderConfig
        : globalConfig?.callProviderConfig;
    const bucket: JSONObject = extractProviderBucket(
      rawConfig,
      currentProvider,
    );

    setEditingChannel(kind);
    setSelectedProvider(currentProvider);
    setFormValues(extractInitialProviderFormValues(currentProvider, bucket));
    setModalError("");
  };

  const handleProviderChange: (nextProvider: CallAndSmsProviderType) => void = (
    nextProvider: CallAndSmsProviderType,
  ): void => {
    setSelectedProvider(nextProvider);
    const rawConfig: unknown =
      editingChannel === TwilioMessageKind.SMS
        ? globalConfig?.smsProviderConfig
        : globalConfig?.callProviderConfig;
    const bucket: JSONObject = extractProviderBucket(rawConfig, nextProvider);
    setFormValues(extractInitialProviderFormValues(nextProvider, bucket));
    setModalError("");
  };

  const handleSave: () => Promise<void> = async (): Promise<void> => {
    if (!editingChannel) {
      return;
    }

    setModalError("");

    const split: { providerConfig: JSONObject; providerSecrets: JSONObject } =
      splitProviderFormValues(selectedProvider, formValues);

    if (selectedProvider !== CallAndSmsProviderType.Twilio) {
      const validationError: string | null = validateProviderConfiguration({
        providerType: selectedProvider,
        config: split.providerConfig,
        secrets: split.providerSecrets,
        scope: "global",
        kind: editingChannel,
        requireCredentials: false,
      });

      if (validationError) {
        setModalError(validationError);
        return;
      }
    }

    setIsSaving(true);

    try {
      const updateData: JSONObject = {};

      if (editingChannel === TwilioMessageKind.SMS) {
        updateData["smsProvider"] = selectedProvider;
        if (selectedProvider !== CallAndSmsProviderType.Twilio) {
          updateData["smsProviderConfig"] = {
            [selectedProvider]: split.providerConfig,
          };
          if (Object.keys(split.providerSecrets).length > 0) {
            updateData["smsProviderSecrets"] = JSON.stringify({
              [selectedProvider]: split.providerSecrets,
            });
          }
        }
      } else {
        updateData["callProvider"] = selectedProvider;
        if (selectedProvider !== CallAndSmsProviderType.Twilio) {
          updateData["callProviderConfig"] = {
            [selectedProvider]: split.providerConfig,
          };
          if (Object.keys(split.providerSecrets).length > 0) {
            updateData["callProviderSecrets"] = JSON.stringify({
              [selectedProvider]: split.providerSecrets,
            });
          }
        }
      }

      await ModelAPI.updateById<GlobalConfig>({
        modelType: GlobalConfig,
        id: ObjectID.getZeroObjectID(),
        data: updateData,
      });

      setEditingChannel(null);
      await loadConfig();
      props.onSaveSuccess?.();
    } catch (err: unknown) {
      setModalError(API.getFriendlyMessage(err));
    } finally {
      setIsSaving(false);
    }
  };

  const smsSummary: string = getProviderSummaryText(
    activeSmsProvider,
    smsBucket,
  );
  const callSummary: string = getProviderSummaryText(
    activeCallProvider,
    callBucket,
  );

  return (
    <div data-testid={CHANNEL_PROVIDERS_CARD_TEST_ID}>
      <Card
        title={t("pages.settings.callSms.channelProvidersTitle")}
        description={t("pages.settings.callSms.channelProvidersDescription")}
      >
        <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
          <div
            className="flex flex-col justify-between rounded-lg border border-gray-200 p-4"
            data-testid="admin-sms-provider-panel"
          >
            <div>
              <div className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                {t("pages.settings.callSms.smsProviderLabel")}
              </div>
              <div
                className="mt-1 text-base font-semibold text-gray-900"
                data-testid="admin-sms-provider-name"
              >
                {formatProviderName(activeSmsProvider)}
              </div>
              {smsSummary ? (
                <div className="mt-1 truncate text-xs text-gray-500">
                  {smsSummary}
                </div>
              ) : (
                <></>
              )}
            </div>
            <div className="mt-4">
              <Button
                title={t("pages.settings.callSms.configureSmsProvider")}
                isTitleTranslated={true}
                buttonStyle={ButtonStyleType.OUTLINE}
                icon={IconProp.SMS}
                dataTestId="configure-sms-provider-btn"
                onClick={() => {
                  openEditor(TwilioMessageKind.SMS);
                }}
              />
            </div>
          </div>

          <div
            className="flex flex-col justify-between rounded-lg border border-gray-200 p-4"
            data-testid="admin-call-provider-panel"
          >
            <div>
              <div className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                {t("pages.settings.callSms.callProviderLabel")}
              </div>
              <div
                className="mt-1 text-base font-semibold text-gray-900"
                data-testid="admin-call-provider-name"
              >
                {formatProviderName(activeCallProvider)}
              </div>
              {callSummary ? (
                <div className="mt-1 truncate text-xs text-gray-500">
                  {callSummary}
                </div>
              ) : (
                <></>
              )}
            </div>
            <div className="mt-4">
              <Button
                title={t("pages.settings.callSms.configureCallProvider")}
                isTitleTranslated={true}
                buttonStyle={ButtonStyleType.OUTLINE}
                icon={IconProp.Call}
                dataTestId="configure-call-provider-btn"
                onClick={() => {
                  openEditor(TwilioMessageKind.Call);
                }}
              />
            </div>
          </div>
        </div>
      </Card>

      {editingChannel ? (
        <Modal
          title={
            editingChannel === TwilioMessageKind.SMS
              ? t("pages.settings.callSms.configureSmsProvider")
              : t("pages.settings.callSms.configureCallProvider")
          }
          isTitleTranslated={true}
          isLoading={isSaving}
          error={modalError}
          submitButtonText={t("common.save")}
          onClose={() => {
            setEditingChannel(null);
            setModalError("");
          }}
          onSubmit={() => {
            void handleSave();
          }}
        >
          <CallAndSmsProviderConfigEditor
            channel={editingChannel}
            isEditing={true}
            providerType={selectedProvider}
            values={formValues}
            onProviderTypeChange={handleProviderChange}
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
