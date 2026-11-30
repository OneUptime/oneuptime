import DisabledWarning from "../../../Components/Monitor/DisabledWarning";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import IncomingEmailAddressSettings from "../../../Components/Monitor/IncomingEmailMonitor/IncomingEmailAddressSettings";
import MonitoringCard from "../../../Components/Monitor/MonitoringCard";
import KeepMonitoringDuringIncidentsCard from "../../../Components/Monitor/KeepMonitoringDuringIncidentsCard";
import ResponseContentCard from "../../../Components/Monitor/ResponseContentCard";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageComponentProps from "../../PageComponentProps";
import Route from "Common/Types/API/Route";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import DuplicateModel from "Common/UI/Components/DuplicateModel/DuplicateModel";
import ExportModelCard from "Common/UI/Components/ImportExport/ExportModelCard";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import InlineCode from "Common/UI/Components/InlineCode/InlineCode";
import ResetObjectID from "Common/UI/Components/ResetObjectID/ResetObjectID";
import { GetReactElementFunction } from "Common/UI/Types/FunctionTypes";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ArchiveResourceCard from "../../../Components/TelemetryResource/ArchiveResourceCard";
import { MONITOR_ARCHIVE_COPY } from "../../../Components/Archive/ResourceArchiveCopy";
import { UsedByImpactForRecord } from "../../../Components/UsedBy/UsedByImpact";
import { UsedByRecordKind } from "Common/Types/UsedBy/UsedBy";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import ExceptionMessages from "Common/Types/Exception/ExceptionMessages";
import useAsyncEffect from "use-async-effect";
import {
  canSeeMonitorCredential,
  getReadableMonitorSecretKeySelect,
  MONITOR_SECRET_KEY_HIDDEN,
} from "../../../Utils/MonitorSecretKeySelect";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";

const MonitorCriteria: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);
  const translator: Translator = useTranslator();

  const [isLoading, setIsLoading] = useState<boolean>(true);

  const [error, setError] = useState<string>("");

  const [monitor, setMonitor] = useState<Monitor | null>(null);

  const fetchItem: PromiseVoidFunction = async (): Promise<void> => {
    // get item.
    setIsLoading(true);

    setError("");
    try {
      const monitor: Monitor | null = await ModelAPI.getItem<Monitor>({
        modelType: Monitor,
        id: modelId,
        select: {
          monitorType: true,
          /*
           * Its labels' ids, which tell a key the reader may not see on this
           * monitor from one it does not have (canSeeMonitorCredential).
           */
          labels: { _id: true },
          ...getReadableMonitorSecretKeySelect(),
        },
        requestOptions: {},
      });

      if (!monitor) {
        setError(ExceptionMessages.MonitorNotFound);

        return;
      }

      setMonitor(monitor);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  useAsyncEffect(async () => {
    // fetch the model
    await fetchItem();
  }, []);

  const getPageContent: GetReactElementFunction = (): ReactElement => {
    /*
     * The error first: a monitor that could not be read has no type, and
     * waiting for one kept the loader up for good.
     */
    if (error) {
      return <ErrorMessage message={error} />;
    }

    if (!monitor?.monitorType || isLoading) {
      return <PageSkeleton />;
    }

    return (
      <div>
        {/*
         * Whether the monitor is checked: one switch that saves when it is
         * flipped. The banner above the page follows it (and its own "Turn
         * monitoring on" button moves it) through ModelSwitchEvents. A
         * manual monitor runs no checks, so it has no switch.
         */}
        {monitor?.monitorType !== MonitorType.Manual && (
          <MonitoringCard monitorId={modelId} />
        )}

        {/*
         * Whether an incident someone declares pauses those checks: right
         * under the switch that turns them off (issue #11141).
         */}
        <div className="mt-5 empty:hidden">
          <KeepMonitoringDuringIncidentsCard
            monitorId={modelId}
            monitorType={monitor.monitorType}
          />
        </div>

        {/*
         * What this monitor's incidents and alerts keep of the check that
         * opened them: Website, API and Incoming Request monitors only, whose
         * checks carry a body.
         */}
        <div className="mt-5 empty:hidden">
          <ResponseContentCard
            monitorId={modelId}
            monitorType={monitor.monitorType}
          />
        </div>

        {/*
         * How many probes must agree before the status changes is on the
         * Probes & Interval page now, under the probes it counts.
         */}

        {/*
         * A Cron Job pings the same heartbeat URL as an Incoming Request
         * monitor, with the same key, so it is reset the same way.
         */}
        {MonitorTypeHelper.getIncomingRequestKeyMonitorTypes().includes(
          monitor.monitorType,
        ) ? (
          <div className="mt-5">
            <ResetObjectID<Monitor>
              modelType={Monitor}
              onUpdateComplete={async () => {
                await fetchItem();
              }}
              fieldName={"incomingRequestSecretKey"}
              title={"Reset Incoming Request Secret Key"}
              description={
                canSeeMonitorCredential(monitor, "incomingRequestSecretKey") ? (
                  <span>
                    <TranslatedSentence
                      template="The key in this monitor's URL is {{key}}. Reset it if the URL leaks: the old URL stops working, so update every sender."
                      slots={{
                        key: (
                          <InlineCode
                            text={
                              monitor.incomingRequestSecretKey?.toString() ||
                              "No key generated"
                            }
                          />
                        ),
                      }}
                    />
                  </span>
                ) : (
                  <span>
                    {translator.translateText(MONITOR_SECRET_KEY_HIDDEN)}
                  </span>
                )
              }
              modelId={modelId}
            />
          </div>
        ) : (
          <></>
        )}

        {monitor?.monitorType === MonitorType.IncomingEmail ? (
          <div className="mt-5">
            <IncomingEmailAddressSettings
              monitorId={modelId}
              secretKey={monitor.incomingEmailSecretKey}
              customLocalPart={monitor.incomingEmailCustomLocalPart}
              onAddressChanged={async () => {
                await fetchItem();
              }}
            />
          </div>
        ) : (
          <></>
        )}

        {monitor?.monitorType === MonitorType.Server ? (
          <div className="mt-5">
            <ResetObjectID<Monitor>
              modelType={Monitor}
              onUpdateComplete={async () => {
                await fetchItem();
              }}
              fieldName={"serverMonitorSecretKey"}
              title={"Reset Server Monitor Secret Key"}
              description={
                canSeeMonitorCredential(monitor, "serverMonitorSecretKey") ? (
                  <span>
                    <TranslatedSentence
                      template="The agent on your server signs in with {{key}}. After a reset it stops reporting until you give it the new key."
                      slots={{
                        key: (
                          <InlineCode
                            text={
                              monitor.serverMonitorSecretKey?.toString() ||
                              "No key generated"
                            }
                          />
                        ),
                      }}
                    />
                  </span>
                ) : (
                  <span>
                    {translator.translateText(MONITOR_SECRET_KEY_HIDDEN)}
                  </span>
                )
              }
              modelId={modelId}
            />
          </div>
        ) : (
          <></>
        )}

        <div className="mt-5">
          <DuplicateModel
            modelId={modelId}
            modelType={Monitor}
            fieldsToDuplicate={{
              description: true,
              monitorType: true,
              monitorSteps: true,
              monitoringInterval: true,
              labels: true,
              customFields: true,
              // A copy keeps what its incidents keep of a check.
              keepResponseContent: true,
            }}
            navigateToOnSuccess={RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS] as Route,
            )}
            fieldsToChange={[
              {
                field: {
                  name: true,
                },
                title: "New Monitor Name",
                fieldType: FormFieldSchemaType.Text,
                required: true,
                placeholder: "New Monitor Name",
                hideColumnDescription: true,
                validation: {
                  minLength: 2,
                },
              },
              {
                field: {
                  disableActiveMonitoring: true,
                },
                /*
                 * On by default: a copy checks what the original checks,
                 * so it would otherwise alert on the same problem twice.
                 * Named for what "on" does, so it reads right either way
                 * (it was "Disable Monitor", explained as if always on).
                 */
                title: "Start with monitoring off",
                description:
                  "So the copy does not alert twice for the same problem. Turn monitoring on later from its Settings.",
                fieldType: FormFieldSchemaType.Toggle,
                defaultValue: true,
                required: false,
              },
            ]}
          />
        </div>

        <div className="mt-5">
          <ExportModelCard modelId={modelId} modelType={Monitor} />
        </div>

        <div className="mt-5">
          <ArchiveResourceCard<Monitor>
            modelType={Monitor}
            modelId={modelId}
            singularName={MONITOR_ARCHIVE_COPY.singularName}
            listRoute={RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS] as Route,
            )}
            archiveCardDescription={MONITOR_ARCHIVE_COPY.archiveCardDescription}
            unarchiveCardDescription={
              MONITOR_ARCHIVE_COPY.unarchiveCardDescription
            }
            archiveConfirmMessage={MONITOR_ARCHIVE_COPY.archiveConfirmMessage}
            unarchiveConfirmMessage={
              MONITOR_ARCHIVE_COPY.unarchiveConfirmMessage
            }
            archiveConfirmationContent={
              <UsedByImpactForRecord
                recordKind={UsedByRecordKind.Monitor}
                recordId={modelId}
              />
            }
          />
        </div>
      </div>
    );
  };

  return (
    <Fragment>
      <DisabledWarning monitorId={modelId} />
      {getPageContent()}
    </Fragment>
  );
};

export default MonitorCriteria;
