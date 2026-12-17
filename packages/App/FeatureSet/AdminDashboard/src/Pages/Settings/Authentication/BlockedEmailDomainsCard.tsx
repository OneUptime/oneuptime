import {
  BLOCKED_EMAIL_DOMAINS_CARD_TEST_ID,
  BlockedEmailDomainsCopy,
} from "./BlockedEmailDomainsCopy";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import ObjectID from "Common/Types/ObjectID";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Settings > Authentication's "Blocked Email Domains": the email domains
 * this server keeps from signing up (GlobalConfig.blockedEmailDomains), as
 * the admin types them, one a line. The server reads the list at each
 * sign-up (Common/Server/Utils/EmailDomainBlocklist), so a change applies at
 * once. See BlockedEmailDomainsCopy for the words.
 */
const BlockedEmailDomainsCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div data-testid={BLOCKED_EMAIL_DOMAINS_CARD_TEST_ID}>
      <CardModelDetail<GlobalConfig>
        name="Blocked Email Domains"
        cardProps={{
          title: BlockedEmailDomainsCopy.title,
          description: BlockedEmailDomainsCopy.description,
        }}
        isEditable={true}
        editButtonText={BlockedEmailDomainsCopy.editButton}
        // Titled like the button that opens it, not "Edit Global Config".
        editModalTitle={BlockedEmailDomainsCopy.editButton}
        formFields={[
          {
            field: {
              blockedEmailDomains: true,
            },
            title: BlockedEmailDomainsCopy.fieldTitle,
            description: BlockedEmailDomainsCopy.fieldDescription,
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "example.com",
          },
        ]}
        modelDetailProps={{
          modelType: GlobalConfig,
          id: "model-detail-global-config-blocked-email-domains",
          showDetailsInNumberOfColumns: 1,
          fields: [
            {
              field: {
                blockedEmailDomains: true,
              },
              title: BlockedEmailDomainsCopy.fieldTitle,
              fieldType: FieldType.Element,
              getElement: (item: GlobalConfig): ReactElement => {
                const list: string = (item.blockedEmailDomains || "").trim();

                if (!list) {
                  return (
                    <span className="text-sm text-gray-500">
                      {translator.translateText(
                        BlockedEmailDomainsCopy.noneBlocked,
                      ) || BlockedEmailDomainsCopy.noneBlocked}
                    </span>
                  );
                }

                return (
                  <span className="whitespace-pre-line break-all font-mono text-sm text-gray-900">
                    {list}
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

export default BlockedEmailDomainsCard;
