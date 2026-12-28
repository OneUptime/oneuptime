import FullCheckRetentionCopy, {
  FULL_CHECK_RETENTION_CARD_TEST_ID,
} from "./FullCheckRetentionCopy";
import LogRetentionCopy, {
  getLogRetentionOptions,
  getLogRetentionText,
} from "./LogRetentionCopy";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import ObjectID from "Common/Types/ObjectID";
import { FULL_CHECK_RETENTION } from "Common/Types/Retention/StoredCheckRetention";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import { BILLING_ENABLED } from "Common/UI/Config";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Settings > Data Retention's "Checks Kept with Incidents and Alerts" (issue
 * #12203): how long this server's incidents, alerts and monitor status
 * changes keep the check behind them in full
 * (GlobalConfig.fullCheckRetentionInDays), one of the choices or Forever. A
 * server starts at 90 days; every hour the checks older than that are
 * trimmed to their summary (AgedStoredChecks). See FullCheckRetentionCopy
 * for the words.
 *
 * Not drawn on OneUptime Cloud, which keeps checks in full for 90 days
 * whatever this says.
 */
const FullCheckRetentionCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();

  if (BILLING_ENABLED) {
    return <></>;
  }

  return (
    <div data-testid={FULL_CHECK_RETENTION_CARD_TEST_ID}>
      <CardModelDetail<GlobalConfig>
        name="Full Check Retention"
        cardProps={{
          title: FullCheckRetentionCopy.title,
          description: FullCheckRetentionCopy.description,
        }}
        isEditable={true}
        editButtonText={FullCheckRetentionCopy.editButton}
        // Titled like the button that opens it, not "Edit Global Config".
        editModalTitle={FullCheckRetentionCopy.editButton}
        formFields={[
          {
            field: {
              fullCheckRetentionInDays: true,
            },
            title: FullCheckRetentionCopy.fullChecksTitle,
            description: FullCheckRetentionCopy.fullChecksDescription,
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: getLogRetentionOptions(
              FULL_CHECK_RETENTION,
              translator,
            ),
            required: false,
            // An empty field keeps every check in full, as Forever does.
            placeholder: LogRetentionCopy.forever,
          },
        ]}
        modelDetailProps={{
          modelType: GlobalConfig,
          id: "model-detail-global-config-full-check-retention",
          fields: [
            {
              field: {
                fullCheckRetentionInDays: true,
              },
              title: FullCheckRetentionCopy.fullChecksTitle,
              description: FullCheckRetentionCopy.fullChecksDescription,
              fieldType: FieldType.Element,
              getElement: (item: GlobalConfig): ReactElement => {
                return (
                  <span className="text-sm text-gray-900">
                    {getLogRetentionText(
                      FULL_CHECK_RETENTION,
                      item.fullCheckRetentionInDays,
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

export default FullCheckRetentionCard;
