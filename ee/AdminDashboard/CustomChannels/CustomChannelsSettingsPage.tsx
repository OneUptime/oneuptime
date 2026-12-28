import EnterpriseSettingLicenseNotice from "../../Dashboard/EnterpriseSettings/EnterpriseSettingLicenseNotice";
import CustomChannelHealthCell from "./CustomChannelHealthCell";
import {
  EnterpriseLicenseMode,
  LicensedFeature,
  isEnterpriseConfigurationReadOnly,
} from "../../Dashboard/Identity/License/EnterpriseLicenseMode";
import useEnterpriseLicenseMode from "../../Dashboard/Identity/License/UseEnterpriseLicenseMode";
import {
  CUSTOM_CHANNELS_SETTINGS_PAGE_PATH,
  CUSTOM_CHANNELS_SETTINGS_PAGE_TITLE,
} from "./CustomChannelsPaths";
import { getEnterpriseSettingsPageRoute } from "@oneuptime/admin-dashboard/Enterprise/EnterprisePlugins";
import DashboardSideMenu from "@oneuptime/admin-dashboard/Pages/Settings/SideMenu";
import AdminModelAPI from "@oneuptime/admin-dashboard/Utils/ModelAPI";
import PageMap from "@oneuptime/admin-dashboard/Utils/PageMap";
import RouteMap, { RouteUtil } from "@oneuptime/admin-dashboard/Utils/RouteMap";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import CustomChannelHealthUtil from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import {
  CustomChannelTransport,
  DEFAULT_CUSTOM_CHANNEL_TRANSPORT,
  DEFAULT_MQTT_CLIENT_ID_PREFIX,
  DEFAULT_MQTT_QOS,
  DEFAULT_MQTT_TOPIC_TEMPLATE,
  normalizeCustomChannelTransport,
} from "Common/Types/CustomNotificationChannel/CustomChannelTransport";
import OneUptimeDate from "Common/Types/Date";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import Banner from "Common/UI/Components/Banner/Banner";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import { FormStep } from "Common/UI/Components/Forms/Types/FormStep";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  getAdvancedFormSection,
  normalizeFormValue,
} from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Page from "Common/UI/Components/Page/Page";
import FieldType from "Common/UI/Components/Types/FieldType";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import CustomNotificationChannel from "Common/Models/DatabaseModels/CustomNotificationChannel";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { useTranslation } from "react-i18next";

/*
 * SETTINGS > CUSTOM CHANNELS (Enterprise Edition): ways to reach people the
 * server's admin adds (CustomNotificationChannel,
 * EnterpriseFeature.CustomNotificationChannels). A name, a URL and a signing
 * secret; each on-call page goes to the URL as a signed JSON request, and
 * people see the channel by name in their notification methods and on-call
 * rules, with nothing to set up.
 *
 * The form walks two steps (CUSTOM_CHANNEL_FORM_STEPS): the name, the URL,
 * and the secret their service checks requests with - made for them, shown
 * so it can be copied - then whether the channel pages everyone, on by
 * default: an admin adding the company's own app wants everybody paged
 * through it, and one adding a channel only some people use can say so.
 *
 * Each row's Status says how its pages go (#12943, CustomChannelHealthCell):
 * failing since when and why - "HTTP 503", "no answer in time" - working,
 * or untested. Closing a test's dialog reads the table again, so a test
 * that got through shows the channel working at once.
 *
 * Each row's ⋯ menu turns its channel off or on again - Disable or Enable,
 * the shared row switch (ModelTable's rowSwitch) on the form's On switch -
 * saved at once, with no form to open.
 *
 * Its words are looked up by their English text in the Admin Dashboard's
 * locales, as every Admin page's are; the test dialog's title is one
 * sentence with the channel's name in it ("Send test: {{name}}"). On a
 * Persian page a webhook URL is cut at its end, not its start
 * (WebhookUrlCell), and the server's English answer to a test keeps its
 * full stop at its end (IsolatedText).
 *
 * Without a license that includes it, the page says so
 * (EnterpriseSettingLicenseNotice) and is read-only: nothing is sent to the
 * channels then, and a channel can only be deleted - as the server enforces
 * (EditionPermissions, CustomChannelEdition).
 */

const isMqttTransportFormValues: (
  item: FormValues<CustomNotificationChannel>,
) => boolean = (item: FormValues<CustomNotificationChannel>): boolean => {
  return (
    normalizeCustomChannelTransport(normalizeFormValue(item?.transport)) ===
    CustomChannelTransport.Mqtt
  );
};

const isHttpTransportFormValues: (
  item: FormValues<CustomNotificationChannel>,
) => boolean = (item: FormValues<CustomNotificationChannel>): boolean => {
  return !isMqttTransportFormValues(item);
};

export const CUSTOM_CHANNEL_TRANSPORT_OPTIONS: Array<DropdownOption> = [
  {
    value: CustomChannelTransport.Http,
    label: "HTTP Webhook",
  },
  {
    value: CustomChannelTransport.Mqtt,
    label: "MQTT Broker",
  },
];

export const CUSTOM_CHANNEL_MQTT_QOS_OPTIONS: Array<DropdownOption> = [
  {
    value: 0,
    label: "0 — At most once",
  },
  {
    value: 1,
    label: "1 — At least once (Recommended)",
  },
  {
    value: 2,
    label: "2 — Exactly once",
  },
];

/*
 * Two steps for HTTP channels (Channel -> Delivery), and an extra MQTT Broker
 * step when MQTT transport is selected: keeps every step focused and under
 * five fields while tucking QoS, Retain, Client ID prefix and mTLS/CA PEM
 * fields behind More fields.
 */
export const CUSTOM_CHANNEL_FORM_STEPS: Array<
  FormStep<CustomNotificationChannel>
> = [
  { title: "Channel", id: "channel" },
  {
    title: "MQTT Broker",
    id: "mqtt",
    showIf: isMqttTransportFormValues,
  },
  { title: "Delivery", id: "delivery" },
];

const MQTT_MORE_FIELDS_SECTION: FormFieldCollapsibleSection<CustomNotificationChannel> =
  getAdvancedFormSection<CustomNotificationChannel>();

// A new signing secret: 32 random bytes as 64 hex digits, made in the browser.
export const generateSigningSecret: () => string = (): string => {
  const bytes: Uint8Array = new Uint8Array(32);
  globalThis.crypto.getRandomValues(bytes);

  return Array.from(bytes)
    .map((byte: number): string => {
      return byte.toString(16).padStart(2, "0");
    })
    .join("");
};

/*
 * A channel's URL in its column, read and cut short left to right: on a
 * right-to-left page the cell's own direction cut a long URL at its start
 * ("…/oneuptime"), the scheme and host out of sight. In a box of its own
 * direction it keeps its start and ends in an ellipsis, the whole URL
 * under the pointer.
 */
export const WebhookUrlCell: FunctionComponent<{ url: string }> = (props: {
  url: string;
}): ReactElement => {
  return (
    <IsolatedText
      text={props.url}
      title={props.url}
      className="block truncate"
      dataTestId="custom-channel-webhook-url"
    />
  );
};

// Where Send test asks the server to try a channel.
export const CUSTOM_CHANNEL_INSTANCE_TEST_PATH: string =
  "/custom-notification-channel/instance/test";

const CustomChannelsSettingsPage: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const licenseMode: EnterpriseLicenseMode = useEnterpriseLicenseMode(
    LicensedFeature.CustomNotificationChannels,
  );
  const isReadOnly: boolean = isEnterpriseConfigurationReadOnly(licenseMode);

  // One secret per visit, so the form shows the value it will save.
  const [defaultSecret] = useState<string>(generateSigningSecret);
  const [testedChannel, setTestedChannel] =
    useState<CustomNotificationChannel | null>(null);
  const [isTesting, setIsTesting] = useState<boolean>(false);
  const [testMessage, setTestMessage] = useState<string>("");
  const [testError, setTestError] = useState<string>("");
  const [refreshToggle, setRefreshToggle] = useState<string>(
    OneUptimeDate.getCurrentDate().toString(),
  );

  const sendTest: (
    channel: CustomNotificationChannel,
  ) => Promise<void> = async (
    channel: CustomNotificationChannel,
  ): Promise<void> => {
    setTestedChannel(channel);
    setIsTesting(true);
    setTestMessage("");
    setTestError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            CUSTOM_CHANNEL_INSTANCE_TEST_PATH,
          ),
          data: {
            customNotificationChannelId: channel.id?.toString() || "",
          },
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

  return (
    <Page
      title={t("pages.settings.title")}
      isTitleTranslated={true}
      breadcrumbLinks={[
        {
          title: t("breadcrumbs.adminDashboard"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: t("breadcrumbs.settings"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS] as Route,
          ),
        },
        {
          title: CUSTOM_CHANNELS_SETTINGS_PAGE_TITLE,
          to: getEnterpriseSettingsPageRoute(
            CUSTOM_CHANNELS_SETTINGS_PAGE_PATH,
          ),
        },
      ]}
      sideMenu={<DashboardSideMenu />}
    >
      <div data-testid="custom-channels-settings-page">
        <EnterpriseSettingLicenseNotice
          mode={licenseMode}
          feature={LicensedFeature.CustomNotificationChannels}
        />

        <Banner
          openInNewTab={true}
          title="What your service receives"
          description="Each page arrives as a JSON request signed with the channel's secret, with links your service calls to acknowledge, escalate or resolve it."
          link={Route.fromString(
            "/docs/self-hosted/custom-notification-channels",
          )}
          hideOnMobile={true}
        />

        <ModelTable<CustomNotificationChannel>
          userPreferencesKey={"admin-custom-notification-channels-table"}
          modelType={CustomNotificationChannel}
          modelAPI={AdminModelAPI}
          id="custom-notification-channels-table"
          name="Settings > Custom Channels"
          isDeleteable={true}
          isEditable={!isReadOnly}
          isCreateable={!isReadOnly}
          /*
           * Disable on a channel that is on, Enable on one that is off: the
           * form's On switch, offered where the form is - not while the page
           * is read-only, when the server refuses the change.
           */
          rowSwitch={isReadOnly ? undefined : { column: "isEnabled" }}
          createVerb={"Add"}
          refreshToggle={refreshToggle}
          showRefreshButton={true}
          cardProps={{
            title: "Custom Channels",
            description:
              "Reach people through your own service, such as your company's app. Each on-call page goes to the channel's URL, and people see the channel by name in their notification methods and on-call rules.",
          }}
          noItemsMessage={
            "No custom channels yet. Add one to send on-call pages to your own service."
          }
          deleteConfirmationWarning={
            "Everyone's on-call rules that use this channel are deleted with it. To stop sending without changing anyone's rules, turn the channel off instead."
          }
          actionButtons={
            isReadOnly
              ? []
              : [
                  {
                    title: "Send test",
                    buttonStyleType: ButtonStyleType.NORMAL,
                    icon: IconProp.Play,
                    onClick: async (
                      item: CustomNotificationChannel,
                      onCompleteAction: VoidFunction,
                      onError: ErrorFunction,
                    ) => {
                      try {
                        await sendTest(item);
                        onCompleteAction();
                      } catch (err) {
                        onCompleteAction();
                        onError(err as Error);
                      }
                    },
                  },
                ]
          }
          formSteps={CUSTOM_CHANNEL_FORM_STEPS}
          formFields={[
            {
              field: {
                name: true,
              },
              stepId: "channel",
              title: "Name",
              fieldType: FormFieldSchemaType.Text,
              required: true,
              placeholder: "CorpoApp",
              description:
                "What people see in their notification methods and on-call rules.",
              validation: {
                minLength: 1,
              },
            },
            {
              field: {
                transport: true,
              },
              stepId: "channel",
              title: "Transport",
              fieldType: FormFieldSchemaType.Dropdown,
              dropdownOptions: CUSTOM_CHANNEL_TRANSPORT_OPTIONS,
              defaultValue: DEFAULT_CUSTOM_CHANNEL_TRANSPORT,
              required: true,
              description:
                "Send each page as a signed HTTP POST request or publish it directly to an MQTT broker.",
            },
            {
              field: {
                webhookUrl: true,
              },
              stepId: "channel",
              title: "Webhook URL",
              fieldType: FormFieldSchemaType.URL,
              required: isHttpTransportFormValues,
              showIf: isHttpTransportFormValues,
              placeholder: "https://push.example.com/oneuptime",
              description:
                "OneUptime sends each page here as a JSON POST request. It can be on your private network.",
            },
            {
              field: {
                secret: true,
              },
              stepId: "channel",
              title: "Signing Secret",
              fieldType: FormFieldSchemaType.Text,
              required: true,
              defaultValue: defaultSecret,
              description:
                "Your service checks the X-OneUptime-Signature header of each request with this secret. Copy it into your service; editing the channel shows it again.",
            },
            {
              field: {
                mqttBrokerUrl: true,
              },
              stepId: "mqtt",
              title: "Broker URL",
              fieldType: FormFieldSchemaType.Text,
              required: isMqttTransportFormValues,
              showIf: isMqttTransportFormValues,
              readsLeftToRight: true,
              isPlaceholderIdentifier: true,
              placeholder: "mqtts://broker.internal:8883",
              description:
                "MQTT broker address (mqtt://, mqtts://, ws://, or wss://). Can be on your private network.",
            },
            {
              field: {
                mqttTopicTemplate: true,
              },
              stepId: "mqtt",
              title: "Topic Template",
              fieldType: FormFieldSchemaType.Text,
              required: isMqttTransportFormValues,
              showIf: isMqttTransportFormValues,
              readsLeftToRight: true,
              isPlaceholderIdentifier: true,
              defaultValue: DEFAULT_MQTT_TOPIC_TEMPLATE,
              startsOnDefaultWhenEmpty: true,
              placeholder: DEFAULT_MQTT_TOPIC_TEMPLATE,
              description:
                "Supports {{user.email}}, {{user.id}}, {{project.id}}, {{event}}, {{recordType}}, and {{channel.id}}.",
            },
            {
              field: {
                mqttUsername: true,
              },
              stepId: "mqtt",
              title: "Username",
              fieldType: FormFieldSchemaType.Text,
              required: false,
              showIf: isMqttTransportFormValues,
              readsLeftToRight: true,
              isPlaceholderIdentifier: true,
              placeholder: "oneuptime-notifier",
              description:
                "Optional username for authenticating to the MQTT broker.",
            },
            {
              field: {
                mqttPassword: true,
              },
              stepId: "mqtt",
              title: "Password",
              fieldType: FormFieldSchemaType.Password,
              showPasswordToggle: true,
              required: false,
              showIf: isMqttTransportFormValues,
              description:
                "Optional password for authenticating to the MQTT broker. Kept encrypted at rest.",
            },
            {
              field: {
                mqttQos: true,
              },
              stepId: "mqtt",
              title: "QoS Level",
              fieldType: FormFieldSchemaType.Dropdown,
              dropdownOptions: CUSTOM_CHANNEL_MQTT_QOS_OPTIONS,
              defaultValue: DEFAULT_MQTT_QOS,
              required: false,
              showIf: isMqttTransportFormValues,
              collapsibleSection: MQTT_MORE_FIELDS_SECTION,
              description:
                "MQTT delivery guarantee for each published page. Defaults to QoS 1.",
            },
            {
              field: {
                mqttRetain: true,
              },
              stepId: "mqtt",
              title: "Retain Messages",
              fieldType: FormFieldSchemaType.Toggle,
              defaultValue: false,
              required: false,
              showIf: isMqttTransportFormValues,
              collapsibleSection: MQTT_MORE_FIELDS_SECTION,
              description:
                "Keep the last published message retained on the broker topic.",
            },
            {
              field: {
                mqttClientIdPrefix: true,
              },
              stepId: "mqtt",
              title: "Client ID Prefix",
              fieldType: FormFieldSchemaType.Text,
              required: false,
              showIf: isMqttTransportFormValues,
              readsLeftToRight: true,
              isPlaceholderIdentifier: true,
              placeholder: DEFAULT_MQTT_CLIENT_ID_PREFIX,
              collapsibleSection: MQTT_MORE_FIELDS_SECTION,
              description:
                "Optional prefix for generated MQTT client identifiers.",
            },
            {
              field: {
                mqttClientCertPem: true,
              },
              stepId: "mqtt",
              title: "Client Certificate (PEM)",
              fieldType: FormFieldSchemaType.LongText,
              required: false,
              showIf: isMqttTransportFormValues,
              readsLeftToRight: true,
              isPlaceholderIdentifier: true,
              placeholder: "-----BEGIN CERTIFICATE-----",
              collapsibleSection: MQTT_MORE_FIELDS_SECTION,
              description:
                "Optional client certificate for mutual TLS (mTLS) with the broker.",
            },
            {
              field: {
                mqttClientKeyPem: true,
              },
              stepId: "mqtt",
              title: "Client Private Key (PEM)",
              fieldType: FormFieldSchemaType.LongText,
              required: false,
              showIf: isMqttTransportFormValues,
              readsLeftToRight: true,
              /*
               * No placeholder: ee/ is copied whole into the public
               * Enterprise image, so not even a placeholder private key
               * marker belongs here (NoCommittedPrivateKeys). The title
               * says the key is PEM.
               */
              collapsibleSection: MQTT_MORE_FIELDS_SECTION,
              description:
                "Optional private key matching the mTLS client certificate. Kept encrypted at rest.",
            },
            {
              field: {
                mqttCaCertPem: true,
              },
              stepId: "mqtt",
              title: "CA Certificate (PEM)",
              fieldType: FormFieldSchemaType.LongText,
              required: false,
              showIf: isMqttTransportFormValues,
              readsLeftToRight: true,
              isPlaceholderIdentifier: true,
              placeholder: "-----BEGIN CERTIFICATE-----",
              collapsibleSection: MQTT_MORE_FIELDS_SECTION,
              description:
                "Optional CA certificate trusted for this broker in addition to the cluster trusted CA bundle.",
            },
            {
              field: {
                isEnabled: true,
              },
              stepId: "delivery",
              title: "On",
              fieldType: FormFieldSchemaType.Toggle,
              required: false,
              doNotShowWhenCreating: true,
              description:
                "Turn off to stop sending pages to this channel without removing it from anyone's on-call rules.",
            },
            {
              field: {
                pageEveryoneByDefault: true,
              },
              stepId: "delivery",
              title: "Page everyone through this channel",
              fieldType: FormFieldSchemaType.Toggle,
              required: false,
              defaultValue: true,
              description:
                "OneUptime adds this channel to everyone's on-call rules, including people who join later. Turn this off to let people add it to their own rules.",
            },
          ]}
          selectMoreFields={{
            secret: true,
            transport: true,
            mqttBrokerUrl: true,
            mqttTopicTemplate: true,
            mqttQos: true,
            mqttRetain: true,
            mqttClientIdPrefix: true,
            mqttUsername: true,
            mqttPassword: true,
            mqttClientCertPem: true,
            mqttClientKeyPem: true,
            mqttCaCertPem: true,
          }}
          filters={[
            {
              field: {
                name: true,
              },
              title: "Name",
              type: FieldType.Text,
            },
          ]}
          columns={[
            {
              field: {
                name: true,
              },
              title: "Name",
              type: FieldType.Text,
            },
            {
              /*
               * How its pages go (#12943): failing since when and why
               * ("HTTP 503"), working, or untested - what the admin needs
               * before anything else here.
               */
              field: {
                deliveryHealth: true,
              },
              title: "Status",
              type: FieldType.Element,
              getElement: (item: CustomNotificationChannel): ReactElement => {
                return (
                  <CustomChannelHealthCell
                    deliveryHealth={item.deliveryHealth}
                  />
                );
              },
              getExportValue: (item: CustomNotificationChannel): string => {
                return CustomChannelHealthUtil.getState(
                  CustomChannelHealthUtil.readEntry(item.deliveryHealth),
                );
              },
            },
            {
              field: {
                webhookUrl: true,
              },
              title: "Destination",
              type: FieldType.Text,
              hideOnMobile: true,
              getElement: (item: CustomNotificationChannel): ReactElement => {
                const isMqtt: boolean =
                  normalizeCustomChannelTransport(item.transport) ===
                  CustomChannelTransport.Mqtt;
                const endpoint: string = isMqtt
                  ? item.mqttBrokerUrl?.toString() || ""
                  : item.webhookUrl?.toString() || "";

                return endpoint ? <WebhookUrlCell url={endpoint} /> : <></>;
              },
            },
            {
              field: {
                isEnabled: true,
              },
              title: "On",
              type: FieldType.Boolean,
            },
            {
              field: {
                pageEveryoneByDefault: true,
              },
              title: "Pages Everyone",
              type: FieldType.Boolean,
              hideOnMobile: true,
            },
          ]}
        />
      </div>

      {testedChannel ? (
        <ConfirmModal
          title={t("Send test: {{name}}", {
            name: testedChannel.name || t("Custom channel"),
          })}
          isTitleTranslated={true}
          error={testError}
          description={
            isTesting ? (
              "Sending a test request…"
            ) : testMessage ? (
              /*
               * The server's answer, in English: on a Persian page its
               * full stop stays at its end.
               */
              <IsolatedText
                text={testMessage}
                dataTestId="custom-channel-test-message"
              />
            ) : testError ? (
              ""
            ) : (
              "Sending a test request to the channel."
            )
          }
          submitButtonText={"Close"}
          isLoading={isTesting}
          onSubmit={() => {
            setTestedChannel(null);
            setTestMessage("");
            setTestError("");
            setRefreshToggle(OneUptimeDate.getCurrentDate().toString());
          }}
        />
      ) : (
        <></>
      )}
    </Page>
  );
};

export default CustomChannelsSettingsPage;
