import SecurityEventConnection from "Common/Models/DatabaseModels/SecurityEventConnection";
import TelemetryIngestionKey from "Common/Models/DatabaseModels/TelemetryIngestionKey";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import {
  SecurityEventConnectorDefinition,
  getSecurityEventConnectorDefinition,
} from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  NEUVECTOR_WEBHOOK_BASIC_AUTH_USERNAME,
  NEUVECTOR_WEBHOOK_NAME,
  NEUVECTOR_WEBHOOK_TYPE,
  getNeuVectorAlertsAddress,
} from "Common/Types/SecurityEvent/NeuVector/NeuVectorNotification";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import AppLink from "../../AppLink/AppLink";
import SetupGuideSteps, {
  SetupGuideStepView,
} from "../../SetupGuide/SetupGuideSteps";
import IngestionKeySelector from "../../Telemetry/IngestionKeySelector";
import {
  CROWDSEC_ALERTS_WATCH_MS,
  CrowdSecAlertsArrival,
  getCrowdSecAlertsArrival,
  getSecurityEventsIngestUrl,
  readLastAlertAt,
} from "../CrowdSec/CrowdSecSendAlertsModal";
import {
  connectionAlertsRoute,
  connectorDocsUrl,
} from "../SecurityEventConnectionDiagnosticsUtil";

/*
 * "How do NeuVector's alerts get here?" (#11811)
 *
 * NeuVector sends its runtime security events and CVE scan reports through
 * its JSON webhook configured under Settings -> Configuration -> Webhooks
 * and triggered by Policy -> Response Rules. This dialog gives the webhook
 * URL, HTTP Basic Auth credentials (keeping the ingestion key out of the
 * URL), the Response Rule steps, and watches until the first alert lands.
 */

export const NEUVECTOR_SEND_ALERTS_TEST_ID: string = "neuvector-send-alerts";

interface NeuVectorWebhookRow {
  label: string;
  value: string;
  copyable?: boolean | undefined;
  masked?: boolean | undefined;
}

export interface ComponentProps {
  connection: SecurityEventConnection;
  onClose: () => void;
}

const NeuVectorSendAlertsModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const say: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };
  const connectionId: string = props.connection.id?.toString() || "";
  const definition: SecurityEventConnectorDefinition | undefined =
    getSecurityEventConnectorDefinition(
      SecurityEventConnectorProvider.NeuVector,
    );
  const [selectedKey, setSelectedKey] = useState<TelemetryIngestionKey | null>(
    null,
  );
  const [lastAlertAtWhenOpened] = useState<Date | null>(() => {
    return readLastAlertAt(props.connection.lastEventIngestedAt);
  });
  const [lastAlertAt, setLastAlertAt] = useState<Date | null>(
    lastAlertAtWhenOpened,
  );

  useEffect(() => {
    if (!props.connection.id) {
      return undefined;
    }

    const id: ObjectID = props.connection.id;
    let isCurrent: boolean = true;

    const interval: ReturnType<typeof setInterval> = setInterval(() => {
      ModelAPI.getItem<SecurityEventConnection>({
        modelType: SecurityEventConnection,
        id,
        select: { lastEventIngestedAt: true },
      })
        .then((read: SecurityEventConnection | null) => {
          if (isCurrent && read) {
            setLastAlertAt(readLastAlertAt(read.lastEventIngestedAt));
          }
        })
        .catch(() => {
          // Asked again at the next tick.
        });
    }, CROWDSEC_ALERTS_WATCH_MS);

    return () => {
      isCurrent = false;
      clearInterval(interval);
    };
  }, [connectionId]);

  const address: string = getNeuVectorAlertsAddress({
    ingestUrl: getSecurityEventsIngestUrl(),
    connectionId,
  });
  const tokenValue: string =
    selectedKey?.secretKey?.toString() || "<YOUR_ONEUPTIME_TOKEN>";
  const arrival: CrowdSecAlertsArrival = getCrowdSecAlertsArrival({
    lastAlertAtWhenOpened,
    lastAlertAt,
  });

  let arrivalElement: ReactElement;

  if (arrival.state === "arrived") {
    arrivalElement = (
      <div
        className="rounded-lg border border-emerald-200 bg-emerald-50 px-4 py-3"
        role="status"
        aria-live="polite"
        data-testid={`${NEUVECTOR_SEND_ALERTS_TEST_ID}-arrival`}
        data-state="arrived"
      >
        <div className="flex items-start gap-3">
          <Icon
            icon={IconProp.CheckCircle}
            className="mt-0.5 h-4 w-4 flex-shrink-0 text-emerald-600"
          />
          <div className="min-w-0 space-y-1 text-sm text-emerald-900">
            <p>
              {translator.translateTemplate(
                "An alert arrived at {{time}}: NeuVector's alerts reach this connection.",
                {
                  time: OneUptimeDate.getDateAsLocalShortDateTimeString(
                    arrival.at,
                  ),
                },
              )}
            </p>
            <AppLink
              className="font-medium text-emerald-800 underline hover:text-emerald-900"
              to={connectionAlertsRoute(connectionId)}
            >
              {say(translationKey("View alerts"))}
            </AppLink>
          </div>
        </div>
      </div>
    );
  } else {
    arrivalElement = (
      <div
        className="flex items-center gap-3 rounded-lg border border-gray-200 bg-gray-50 px-4 py-3"
        role="status"
        aria-live="polite"
        data-testid={`${NEUVECTOR_SEND_ALERTS_TEST_ID}-arrival`}
        data-state="waiting"
      >
        <span className="relative flex h-2.5 w-2.5 flex-shrink-0">
          <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-indigo-500 opacity-75 motion-reduce:animate-none" />
          <span className="relative inline-flex h-2.5 w-2.5 rounded-full bg-indigo-500" />
        </span>
        <p className="text-sm text-gray-700">
          {arrival.lastAt
            ? translator.translateTemplate(
                "Waiting for the next alert. The last one arrived at {{time}}.",
                {
                  time: OneUptimeDate.getDateAsLocalShortDateTimeString(
                    arrival.lastAt,
                  ),
                },
              )
            : say(
                translationKey(
                  "Waiting for the first alert. It arrives within seconds once a NeuVector response rule fires.",
                ),
              )}
        </p>
      </div>
    );
  }

  const webhookRows: Array<NeuVectorWebhookRow> = [
    { label: say(translationKey("Name")), value: NEUVECTOR_WEBHOOK_NAME },
    { label: say(translationKey("Type")), value: NEUVECTOR_WEBHOOK_TYPE },
    {
      label: say(translationKey("URL")),
      value: address,
      copyable: true,
    },
    {
      label: say(translationKey("Basic Auth username")),
      value: NEUVECTOR_WEBHOOK_BASIC_AUTH_USERNAME,
      copyable: true,
    },
    {
      label: say(translationKey("Basic Auth password")),
      value: tokenValue,
      copyable: Boolean(selectedKey?.secretKey),
      masked: Boolean(selectedKey?.secretKey),
    },
  ];

  const steps: Array<SetupGuideStepView> = [
    {
      title: say(translationKey("Pick an ingestion key")),
      description: say(
        translationKey(
          "NeuVector sends it as its HTTP Basic Auth password so the key never sits in the webhook URL.",
        ),
      ),
      content: (
        <IngestionKeySelector
          endpointLabel={translationKey("Webhook URL")}
          endpointValue={address}
          keyTypeFilter={TelemetryIngestionKeyType.Server}
          newKeyName={translationKey("NeuVector key")}
          onSelectedKeyChange={setSelectedKey}
          hideValues={true}
        />
      ),
    },
    {
      title: say(translationKey("Add the JSON webhook in NeuVector")),
      description: say(
        translationKey(
          "In the NeuVector console, open Settings > Configuration > Webhooks, click Add, turn on Use Basic Auth, and enter these values.",
        ),
      ),
      content: (
        <div className="divide-y divide-gray-200 rounded-lg border border-gray-200 bg-gray-50">
          {webhookRows.map((row: NeuVectorWebhookRow): ReactElement => {
            return (
              <div
                key={row.label}
                className="flex items-center justify-between gap-3 px-4 py-2.5 text-sm"
              >
                <div className="min-w-0 flex-1">
                  <div className="text-xs font-medium text-gray-500">
                    {row.label}
                  </div>
                  <div className="mt-0.5 break-all font-mono text-xs text-gray-900">
                    {row.masked
                      ? `${row.value.slice(0, 6)}••••••••`
                      : row.value}
                  </div>
                </div>
                {row.copyable ? (
                  <CopyTextButton
                    textToBeCopied={row.value}
                    label={say(translationKey("Copy"))}
                    size="sm"
                    variant="outline"
                  />
                ) : (
                  <></>
                )}
              </div>
            );
          })}
        </div>
      ),
    },
    {
      title: say(translationKey("Attach it to Response Rules")),
      description: say(
        translationKey(
          "Open Policy > Response Rules and add rules with the webhook action pointing to oneuptime: one for Security Event (threats, incidents, violations) and, optionally, one for CVE Report.",
        ),
      ),
      content: arrivalElement,
    },
  ];

  return (
    <Modal
      title={translator.translateTemplate("Send alerts: {{name}}", {
        name: props.connection.name || definition?.title || "NeuVector",
      })}
      isTitleTranslated={true}
      description="NeuVector's JSON webhook sends runtime security events and CVE scan reports to this connection as they happen."
      modalWidth={ModalWidth.Large}
      onClose={props.onClose}
      closeButtonText={arrival.state === "arrived" ? "Done" : "Close"}
      leftFooterElement={
        definition ? (
          <Link
            className="inline-flex items-center gap-1.5 text-sm font-medium text-indigo-600 hover:text-indigo-700"
            openInNewTab={true}
            to={connectorDocsUrl(definition)}
          >
            <>
              <Icon icon={IconProp.Book} className="h-4 w-4" />
              {say(translationKey("NeuVector setup guide"))}
            </>
          </Link>
        ) : undefined
      }
    >
      <div className="space-y-6" data-testid={NEUVECTOR_SEND_ALERTS_TEST_ID}>
        {props.connection.isEnabled === false ? (
          <div
            className="flex items-start gap-2 rounded-lg border border-gray-200 bg-gray-50 px-4 py-3 text-sm text-gray-700"
            data-testid={`${NEUVECTOR_SEND_ALERTS_TEST_ID}-disabled`}
          >
            <Icon
              icon={IconProp.Info}
              className="mt-0.5 h-4 w-4 flex-shrink-0 text-gray-500"
            />
            <p>
              {say(
                translationKey(
                  "This connection is disabled: the alerts it receives are kept as events, and open no cases.",
                ),
              )}
            </p>
          </div>
        ) : (
          <></>
        )}

        <SetupGuideSteps steps={steps} />
      </div>
    </Modal>
  );
};

export default NeuVectorSendAlertsModal;
