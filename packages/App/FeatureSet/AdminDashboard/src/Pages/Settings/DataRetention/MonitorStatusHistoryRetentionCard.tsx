import LogRetentionCopy, {
  getLogRetentionOptions,
  getLogRetentionText,
} from "./LogRetentionCopy";
import MonitorStatusHistoryRetentionCopy, {
  MONITOR_STATUS_HISTORY_RETENTION_CARD_TEST_ID,
} from "./MonitorStatusHistoryRetentionCopy";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import ObjectID from "Common/Types/ObjectID";
import { MONITOR_STATUS_HISTORY_RETENTION } from "Common/Types/Retention/MonitorStatusHistoryRetention";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Settings > Data Retention's "Monitor Status History" (issue #12211): how
 * long this server keeps every monitor's status changes and feed
 * (GlobalConfig.monitorStatusHistoryRetentionInDays), one of the choices or
 * Forever. Every server starts at Forever; once a length is picked, the
 * daily purge by age deletes what is older (OlderRowsPurge). See
 * MonitorStatusHistoryRetentionCopy for the words.
 *
 * Drawn on OneUptime Cloud too, unlike the log cards: the length applies
 * wherever it is set.
 */
const MonitorStatusHistoryRetentionCard: FunctionComponent =
  (): ReactElement => {
    const translator: Translator = useTranslator();

    return (
      <div data-testid={MONITOR_STATUS_HISTORY_RETENTION_CARD_TEST_ID}>
        <CardModelDetail<GlobalConfig>
          name="Monitor Status History Retention"
          cardProps={{
            title: MonitorStatusHistoryRetentionCopy.title,
            description: MonitorStatusHistoryRetentionCopy.description,
          }}
          isEditable={true}
          editButtonText={MonitorStatusHistoryRetentionCopy.editButton}
          // Titled like the button that opens it, not "Edit Global Config".
          editModalTitle={MonitorStatusHistoryRetentionCopy.editButton}
          formFields={[
            {
              field: {
                monitorStatusHistoryRetentionInDays: true,
              },
              title: MonitorStatusHistoryRetentionCopy.statusChangesTitle,
              description:
                MonitorStatusHistoryRetentionCopy.statusChangesDescription,
              fieldType: FormFieldSchemaType.Dropdown,
              dropdownOptions: getLogRetentionOptions(
                MONITOR_STATUS_HISTORY_RETENTION,
                translator,
              ),
              required: false,
              // An empty field keeps every status change, as Forever does.
              placeholder: LogRetentionCopy.forever,
            },
          ]}
          modelDetailProps={{
            modelType: GlobalConfig,
            id: "model-detail-global-config-monitor-status-history-retention",
            fields: [
              {
                field: {
                  monitorStatusHistoryRetentionInDays: true,
                },
                title: MonitorStatusHistoryRetentionCopy.statusChangesTitle,
                description:
                  MonitorStatusHistoryRetentionCopy.statusChangesDescription,
                fieldType: FieldType.Element,
                getElement: (item: GlobalConfig): ReactElement => {
                  return (
                    <span className="text-sm text-gray-900">
                      {getLogRetentionText(
                        MONITOR_STATUS_HISTORY_RETENTION,
                        item.monitorStatusHistoryRetentionInDays,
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

export default MonitorStatusHistoryRetentionCard;
