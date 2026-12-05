import AIHistoryRetentionCopy, {
  AI_HISTORY_RETENTION_CARD_TEST_ID,
} from "./AIHistoryRetentionCopy";
import LogRetentionCopy, {
  getLogRetentionOptions,
  getLogRetentionText,
} from "./LogRetentionCopy";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import ObjectID from "Common/Types/ObjectID";
import { AI_HISTORY_RETENTION } from "Common/Types/Retention/LogRetention";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import { BILLING_ENABLED } from "Common/UI/Config";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Settings > Data Retention's "AI History" (issue #12205): how long this
 * server keeps OneUptime AI's Code tasks, investigations and chats
 * (GlobalConfig.aiHistoryRetentionInDays), one of the choices or Forever. A
 * server starts at 90 days; every day the purge by age deletes the older
 * history (OlderRowsPurge). See AIHistoryRetentionCopy for the words.
 *
 * Not drawn on OneUptime Cloud, which keeps AI history for 90 days whatever
 * this says.
 */
const AIHistoryRetentionCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();

  if (BILLING_ENABLED) {
    return <></>;
  }

  return (
    <div data-testid={AI_HISTORY_RETENTION_CARD_TEST_ID}>
      <CardModelDetail<GlobalConfig>
        name="AI History Retention"
        cardProps={{
          title: AIHistoryRetentionCopy.title,
          description: AIHistoryRetentionCopy.description,
        }}
        isEditable={true}
        editButtonText={AIHistoryRetentionCopy.editButton}
        // Titled like the button that opens it, not "Edit Global Config".
        editModalTitle={AIHistoryRetentionCopy.editButton}
        formFields={[
          {
            field: {
              aiHistoryRetentionInDays: true,
            },
            title: AIHistoryRetentionCopy.aiHistoryTitle,
            description: AIHistoryRetentionCopy.aiHistoryDescription,
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: getLogRetentionOptions(
              AI_HISTORY_RETENTION,
              translator,
            ),
            required: false,
            // An empty field keeps all of OneUptime AI's history, as Forever does.
            placeholder: LogRetentionCopy.forever,
          },
        ]}
        modelDetailProps={{
          modelType: GlobalConfig,
          id: "model-detail-global-config-ai-history-retention",
          fields: [
            {
              field: {
                aiHistoryRetentionInDays: true,
              },
              title: AIHistoryRetentionCopy.aiHistoryTitle,
              description: AIHistoryRetentionCopy.aiHistoryDescription,
              fieldType: FieldType.Element,
              getElement: (item: GlobalConfig): ReactElement => {
                return (
                  <span className="text-sm text-gray-900">
                    {getLogRetentionText(
                      AI_HISTORY_RETENTION,
                      item.aiHistoryRetentionInDays,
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

export default AIHistoryRetentionCard;
