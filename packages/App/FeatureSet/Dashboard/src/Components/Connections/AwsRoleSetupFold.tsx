import IconProp from "Common/Types/Icon/IconProp";
import CodeBlock from "Common/UI/Components/CodeBlock/CodeBlock";
import FoldedSection from "Common/UI/Components/FoldedSection/FoldedSection";
import { FoldedSectionItem } from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import Icon from "Common/UI/Components/Icon/Icon";
import InlineValueSkeleton from "Common/UI/Components/Skeleton/InlineValueSkeleton";
import { DOCS_URL } from "Common/UI/Config";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * WHAT TO MAKE AN IAM ROLE IN AWS WITH, under the Role ARN of a form whose
 * connection signs in to one: an email server's (AmazonSesRoleSetupPanel,
 * #7378) and an AWS Security Hub connection's (AwsSecurityHubSignIn, #14913).
 *
 * The external id and a trust policy written with it, each with a copy
 * button, folded under one quiet line as the rest of a form's extras are.
 * Nothing in it is a secret: a role's trust policy names all of it.
 */

export const AWS_ROLE_SETUP_TITLE: string = translationKey(
  "Set Up the Role in AWS",
);

export const AWS_ROLE_SETUP_ITEMS: Array<FoldedSectionItem> = [
  { key: "externalId", title: translationKey("External ID"), isSet: false },
  { key: "trustPolicy", title: translationKey("Trust Policy"), isSet: false },
];

// What a form says when the server's answer about the role is none.
export const AWS_ROLE_SETUP_UNREADABLE: string = translationKey(
  "OneUptime could not read the role's setup from the server. Open the form again to try again.",
);

export interface AwsRoleSetup {
  externalId: string;
  trustPolicy: string;
}

export interface ComponentProps {
  // What to do with it in AWS: a key of the translations.
  intro: string;
  // Undefined while the server is asked.
  setup: AwsRoleSetup | undefined;
  // The page of the docs that says how to make the role, below /docs.
  docsPath: string;
  // What the test ids of its parts start with: "amazon-ses-role".
  dataTestIdPrefix: string;
}

const AwsRoleSetupFold: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div className="mt-2" data-testid={`${props.dataTestIdPrefix}-setup`}>
      <FoldedSection
        title={AWS_ROLE_SETUP_TITLE}
        variant="line"
        items={AWS_ROLE_SETUP_ITEMS}
        dataTestId={`${props.dataTestIdPrefix}-setup-fold`}
      >
        {props.setup ? (
          <div className="space-y-3">
            <p className="text-sm text-gray-700">
              {translator.translateText(props.intro)}
            </p>

            <div className="space-y-1">
              <p className="text-sm font-medium text-gray-900">
                {translator.translateText("External ID")}
              </p>
              <div data-testid={`${props.dataTestIdPrefix}-external-id`}>
                <CodeBlock
                  code={props.setup.externalId}
                  language="text"
                  wrapLongLines={true}
                />
              </div>
            </div>

            <div className="space-y-1">
              <p className="text-sm font-medium text-gray-900">
                {translator.translateText("Trust Policy")}
              </p>
              <div data-testid={`${props.dataTestIdPrefix}-trust-policy`}>
                <CodeBlock
                  code={props.setup.trustPolicy}
                  language="json"
                  wrapLongLines={true}
                />
              </div>
            </div>

            <a
              href={`${DOCS_URL.toString()}${props.docsPath}`}
              target="_blank"
              rel="noopener noreferrer"
              data-testid={`${props.dataTestIdPrefix}-guide-link`}
              className="inline-flex items-center gap-1 text-sm font-medium text-indigo-600 hover:text-indigo-700"
            >
              <Icon icon={IconProp.Book} className="h-4 w-4" />
              <span>{translator.translateText("Read the guide")}</span>
            </a>
          </div>
        ) : (
          <div data-testid={`${props.dataTestIdPrefix}-setup-loading`}>
            <InlineValueSkeleton />
          </div>
        )}
      </FoldedSection>
    </div>
  );
};

export default AwsRoleSetupFold;
