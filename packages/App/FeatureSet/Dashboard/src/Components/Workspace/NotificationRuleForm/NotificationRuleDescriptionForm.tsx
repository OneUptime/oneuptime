import {
  getDescriptionToPost,
  NotificationRuleDescription,
} from "Common/Types/Workspace/NotificationRules/NotificationRuleDescription";
import IncidentNotificationRule from "Common/Types/Workspace/NotificationRules/NotificationRuleTypes/IncidentNotificationRule";
import ChoiceRows, {
  ChoiceRowOption,
} from "Common/UI/Components/ChoiceRows/ChoiceRows";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import Field, {
  CustomElementProps,
} from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import {
  DESCRIPTION_TO_POST_COPY,
  DESCRIPTION_TO_POST_TITLE,
} from "./NotificationRuleDescriptionCopy";

/*
 * HOW MUCH OF A DESCRIPTION THE RULE'S MESSAGES SHOW (issue #14506).
 *
 * Most rules show all of it, so the choice is folded under More fields at the
 * end of the step that says what the rule posts: Updates, or Destination for
 * a rule that has no updates to choose. Folded, its line names a choice other
 * than all of it: "More fields · Description in Messages: First lines".
 */

interface DescriptionValues {
  descriptionToPost: NotificationRuleDescription;
}

const CHOICES: Array<ChoiceRowOption<NotificationRuleDescription>> =
  Object.values(NotificationRuleDescription).map(
    (
      choice: NotificationRuleDescription,
    ): ChoiceRowOption<NotificationRuleDescription> => {
      return {
        value: choice,
        title: DESCRIPTION_TO_POST_COPY[choice].title,
        description: DESCRIPTION_TO_POST_COPY[choice].description,
        dataTestId: `notification-rule-description-${choice}`,
      };
    },
  );

export interface ComponentProps {
  value: IncidentNotificationRule | undefined;
  onChange: (value: IncidentNotificationRule) => void;
}

const NotificationRuleDescriptionForm: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const chosen: DescriptionValues = {
    descriptionToPost: getDescriptionToPost(props.value),
  };

  const fields: Array<Field<DescriptionValues>> = [
    {
      field: {
        descriptionToPost: true,
      },
      title: DESCRIPTION_TO_POST_TITLE,
      fieldType: FormFieldSchemaType.CustomComponent,
      required: true,
      collapsibleSection: getAdvancedFormSection<DescriptionValues>({
        id: "description-in-messages",
      }),
      getFoldedValue: (
        values: FormValues<DescriptionValues>,
      ): string | null => {
        const choice: NotificationRuleDescription =
          getDescriptionToPost(values);

        return choice === NotificationRuleDescription.Full
          ? null
          : translator.translateText(DESCRIPTION_TO_POST_COPY[choice].title) ||
              null;
      },
      getCustomElement: (
        values: FormValues<DescriptionValues>,
        elementProps: CustomElementProps,
      ): ReactElement => {
        return (
          <div className="mt-2 overflow-hidden rounded-lg border border-gray-200">
            <ChoiceRows<NotificationRuleDescription>
              ariaLabel={DESCRIPTION_TO_POST_TITLE}
              dataTestId="notification-rule-description"
              value={getDescriptionToPost(values)}
              onPick={(choice: NotificationRuleDescription) => {
                elementProps.onChange?.(choice);
              }}
              options={CHOICES}
            />
          </div>
        );
      },
    },
  ];

  return (
    <BasicForm<DescriptionValues>
      initialValues={chosen}
      values={chosen}
      onChange={(values: FormValues<DescriptionValues>) => {
        const choice: NotificationRuleDescription =
          getDescriptionToPost(values);

        /*
         * A rule that shows all of it holds no choice, as every rule did
         * before there was one.
         */
        props.onChange({
          ...props.value,
          descriptionToPost:
            choice === NotificationRuleDescription.Full ? undefined : choice,
        } as IncidentNotificationRule);
      }}
      fields={fields}
      hideSubmitButton={true}
    />
  );
};

export default NotificationRuleDescriptionForm;
