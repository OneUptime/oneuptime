import LogRetentionCopy, {
  LOG_RETENTION_CARD_TEST_ID,
  getLogRetentionOptions,
  getLogRetentionText,
} from "./LogRetentionCopy";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import ObjectID from "Common/Types/ObjectID";
import {
  NOTIFICATION_LOG_RETENTION,
  RUN_LOG_RETENTION,
} from "Common/Types/Retention/LogRetention";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import { BILLING_ENABLED } from "Common/UI/Config";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Settings > Data Retention's "Notification and Run Logs" (issue #12202):
 * how long this server keeps its notification logs
 * (GlobalConfig.notificationLogRetentionInDays) and its run logs
 * (runLogRetentionInDays), each one of its kind's lengths or Forever. A
 * server starts at 30 days and 90 days; every day the purge by age deletes
 * the older logs (OlderRowsPurge). See LogRetentionCopy for the words.
 *
 * Not drawn on OneUptime Cloud, where the log tables keep their own windows
 * whatever these say.
 */
const LogRetentionCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();

  if (BILLING_ENABLED) {
    return <></>;
  }

  return (
    <div data-testid={LOG_RETENTION_CARD_TEST_ID}>
      <CardModelDetail<GlobalConfig>
        name="Notification and Run Log Retention"
        cardProps={{
          title: LogRetentionCopy.title,
          description: LogRetentionCopy.description,
        }}
        isEditable={true}
        editButtonText={LogRetentionCopy.editButton}
        // Titled like the button that opens it, not "Edit Global Config".
        editModalTitle={LogRetentionCopy.editButton}
        formFields={[
          {
            field: {
              notificationLogRetentionInDays: true,
            },
            title: LogRetentionCopy.notificationLogsTitle,
            description: LogRetentionCopy.notificationLogsDescription,
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: getLogRetentionOptions(
              NOTIFICATION_LOG_RETENTION,
              translator,
            ),
            required: false,
            // An empty field keeps every notification log, as Forever does.
            placeholder: LogRetentionCopy.forever,
          },
          {
            field: {
              runLogRetentionInDays: true,
            },
            title: LogRetentionCopy.runLogsTitle,
            description: LogRetentionCopy.runLogsDescription,
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: getLogRetentionOptions(
              RUN_LOG_RETENTION,
              translator,
            ),
            required: false,
            // An empty field keeps every run log, as Forever does.
            placeholder: LogRetentionCopy.forever,
          },
        ]}
        modelDetailProps={{
          modelType: GlobalConfig,
          id: "model-detail-global-config-log-retention",
          showDetailsInNumberOfColumns: 2,
          fields: [
            {
              field: {
                notificationLogRetentionInDays: true,
              },
              title: LogRetentionCopy.notificationLogsTitle,
              description: LogRetentionCopy.notificationLogsDescription,
              fieldType: FieldType.Element,
              getElement: (item: GlobalConfig): ReactElement => {
                return (
                  <span className="text-sm text-gray-900">
                    {getLogRetentionText(
                      NOTIFICATION_LOG_RETENTION,
                      item.notificationLogRetentionInDays,
                      translator,
                    )}
                  </span>
                );
              },
            },
            {
              field: {
                runLogRetentionInDays: true,
              },
              title: LogRetentionCopy.runLogsTitle,
              description: LogRetentionCopy.runLogsDescription,
              fieldType: FieldType.Element,
              getElement: (item: GlobalConfig): ReactElement => {
                return (
                  <span className="text-sm text-gray-900">
                    {getLogRetentionText(
                      RUN_LOG_RETENTION,
                      item.runLogRetentionInDays,
                      translator,
                    )}
                  </span>
                );
              },
            },
          ],
          modelId: ObjectID.getZeroObjectID(),
        }}
      />
    </div>
  );
};

export default LogRetentionCard;
