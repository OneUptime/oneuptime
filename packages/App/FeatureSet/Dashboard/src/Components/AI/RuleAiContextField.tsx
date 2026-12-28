import {
  AI_CONTEXT_TEST_IDS,
  AI_RULE_AI_CONTEXT_FIELD_COPY,
  getAiContextFieldError,
  getAiRuleAiContextFoldedValue,
} from "../AISettings/AiContextCopy";
import AiContextLengthFooter from "../AISettings/AiContextLengthFooter";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { AiContextOwner } from "Common/Types/AI/AiContext";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { ModelField } from "Common/UI/Components/Forms/ModelForm";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import React, { ReactElement } from "react";

/*
 * An AI rule's "AI context" field, under its More fields after the LLM
 * provider: notes for OneUptime AI about what the rule matches (issue
 * #5198), read after the project's AI context by whatever OneUptime AI does
 * because the rule matched. Every AI rule's form whose work asks a model
 * adds it with this, so they draw, check and fold it alike. A rule for
 * savings has none: OneUptime AI asks no model about a saving, and the
 * server refuses the notes.
 */
export function getRuleAiContextFormField<TBaseModel extends BaseModel>(data: {
  stepId: string;
  collapsibleSection: FormFieldCollapsibleSection<TBaseModel>;
  translator: Translator;
  showIf?: ((values: FormValues<TBaseModel>) => boolean) | undefined;
}): ModelField<TBaseModel> {
  type ReadNotesFunction = (values: FormValues<TBaseModel>) => unknown;

  const readNotes: ReadNotesFunction = (
    values: FormValues<TBaseModel>,
  ): unknown => {
    return (values as { aiContext?: unknown }).aiContext;
  };

  const field: ModelField<TBaseModel> = {
    field: {
      aiContext: true,
    } as unknown as ModelField<TBaseModel>["field"],
    title: AI_RULE_AI_CONTEXT_FIELD_COPY.title,
    description: AI_RULE_AI_CONTEXT_FIELD_COPY.description,
    stepId: data.stepId,
    collapsibleSection: data.collapsibleSection,
    fieldType: FormFieldSchemaType.Markdown,
    required: false,
    // Empty is an answer of its own - the project's notes alone.
    hideOptionalLabel: true,
    placeholder: AI_RULE_AI_CONTEXT_FIELD_COPY.placeholder,
    // Notes are text: a model is never given an image's bytes.
    allowImageUpload: false,
    dataTestId: AI_CONTEXT_TEST_IDS.ruleField,
    customValidation: (values: FormValues<TBaseModel>): string | null => {
      return getAiContextFieldError({
        value: readNotes(values),
        owner: AiContextOwner.AiRule,
        translator: data.translator,
      });
    },
    // "AI context: about 310 tokens" on the folded line, once written.
    getFoldedValue: (values: FormValues<TBaseModel>): string | null => {
      return data.showIf && !data.showIf(values)
        ? null
        : getAiRuleAiContextFoldedValue(readNotes(values), data.translator);
    },
    getFooterElement: (values: FormValues<TBaseModel>): ReactElement => {
      return (
        <AiContextLengthFooter
          value={readNotes(values)}
          owner={AiContextOwner.AiRule}
        />
      );
    },
  };

  if (data.showIf) {
    field.showIf = data.showIf;
  }

  return field;
}
