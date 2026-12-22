import { DropdownOption } from "../Dropdown/Dropdown";
import Field from "../Forms/Types/Field";
import FormFieldSchemaType from "../Forms/Types/FormFieldSchemaType";
import FormValues from "../Forms/Types/FormValues";
import { translateValidationMessage } from "../Forms/Validation";
import Color from "../../../Types/Color";
import { isFormFieldVisible } from "../../../Types/Form/FormField";
import {
  FORM_SUBMISSION_FILES_TOO_LARGE_MESSAGE,
  FORM_SUBMISSION_TOO_MANY_FILES_MESSAGE,
  getPublicFormForTemplate,
  isBlankFormAnswer,
  isPublicFormFileField,
  isWholeEmailAddress,
  PUBLIC_FORM_MULTI_LINE_FIELD_TYPES,
  PublicForm,
  PublicFormField,
  PublicFormFieldOption,
  PublicFormFieldType,
  PublicFormTemplate,
} from "../../../Types/Form/FormPublic";
import {
  encodeBase64,
  FORM_SUBMISSION_FILES_MAX_TOTAL_SIZE_IN_BYTES,
  FORM_SUBMISSION_MAX_FILES,
  FormFileAnswer,
} from "../../../Types/Form/FormFileAnswer";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import { setCustomFieldFilePicker } from "../CustomFields/CustomFieldFormFields";

/*
 * A form's questions as inputs: what the public page anyone with a form's
 * link opens draws (Accounts, Pages/Form), and what the dashboard's form
 * builder previews - one builder, so the preview is the page.
 *
 * Every answer is held under its own key (getPublicFormFieldKey), never
 * under the question's label: two questions may share a label, and the
 * submit request keys answers by question id.
 *
 * The browser asks what it can of the server's own rules (FormPublic) before
 * anything is sent - a required answer of nothing but spaces, an email that
 * is not one whole address, a required checkbox left unticked - so the
 * submitter is told in their own language, before a captcha answer is spent.
 * The server checks everything again, and has the last word.
 *
 * A form starts from the option a question chooses to begin with (the
 * form's own severity) and, when one is chosen, a template's answers
 * (getPublicFormInitialValues): the same answers a submission sends, put
 * where the inputs hold them (getPublicFormValuesFromAnswers), so a
 * template's answers go back to the server exactly as they came.
 *
 * The questions drawn are the ones handed in: a host that fills the form in
 * from a template hands in the form as that template asks it
 * (getPublicFormForTemplate), so a question the template hides is not drawn
 * and one it requires is required here as on the server.
 */

const FORM_KEY_PREFIX: string = "answer_";

export type GetPublicFormFieldKeyFunction = (fieldId: string) => string;

// Where the form holds a question's answer.
export const getPublicFormFieldKey: GetPublicFormFieldKeyFunction = (
  fieldId: string,
): string => {
  return `${FORM_KEY_PREFIX}${fieldId}`;
};

type ReadChoiceFunction = (value: unknown) => string;

// A choice can be held as the option it was picked as, or its value.
const readChoice: ReadChoiceFunction = (value: unknown): string => {
  const picked: unknown =
    value && typeof value === "object" && !Array.isArray(value)
      ? (value as Record<string, unknown>)["value"]
      : value;

  if (typeof picked === "string") {
    return picked.trim();
  }

  if (typeof picked === "number" && Number.isFinite(picked)) {
    return String(picked);
  }

  return "";
};

const extractVisibilityAnswers: (
  form: PublicForm,
  values: FormValues<JSONObject> | JSONObject | null | undefined,
) => Record<string, unknown> = (
  form: PublicForm,
  values: FormValues<JSONObject> | JSONObject | null | undefined,
): Record<string, unknown> => {
  const source: JSONObject = (values as JSONObject) || {};
  const map: Record<string, unknown> = {};

  for (const question of form.fields || []) {
    const raw: unknown = source[getPublicFormFieldKey(question.id)];

    if (raw === undefined || raw === null) {
      continue;
    }

    if (question.type === PublicFormFieldType.Dropdown) {
      map[question.id] = readChoice(raw);
    } else if (question.type === PublicFormFieldType.MultiSelectDropdown) {
      const entries: Array<unknown> = Array.isArray(raw) ? raw : [raw];
      map[question.id] = entries
        .map((entry: unknown): string => {
          return readChoice(entry);
        })
        .filter((choice: string): boolean => {
          return choice.length > 0;
        });
    } else if (question.type === PublicFormFieldType.Boolean) {
      if (raw === true || raw === "true") {
        map[question.id] = true;
      } else if (raw === false || raw === "false") {
        map[question.id] = false;
      }
    } else {
      map[question.id] = raw;
    }
  }

  return map;
};

type ToSchemaTypeFunction = (type: PublicFormFieldType) => FormFieldSchemaType;

/*
 * A question's type as the form library's: the values are shared, apart
 * from a yes/no question, which is a toggle there.
 */
const toSchemaType: ToSchemaTypeFunction = (
  type: PublicFormFieldType,
): FormFieldSchemaType => {
  switch (type) {
    case PublicFormFieldType.Boolean:
      return FormFieldSchemaType.Toggle;
    case PublicFormFieldType.LongText:
      return FormFieldSchemaType.LongText;
    case PublicFormFieldType.Markdown:
      return FormFieldSchemaType.Markdown;
    case PublicFormFieldType.Number:
      return FormFieldSchemaType.Number;
    case PublicFormFieldType.Date:
      return FormFieldSchemaType.Date;
    case PublicFormFieldType.DateTime:
      return FormFieldSchemaType.DateTime;
    case PublicFormFieldType.Dropdown:
      return FormFieldSchemaType.Dropdown;
    case PublicFormFieldType.MultiSelectDropdown:
      return FormFieldSchemaType.MultiSelectDropdown;
    case PublicFormFieldType.Email:
      return FormFieldSchemaType.Email;
    case PublicFormFieldType.File:
      return FormFieldSchemaType.File;
    case PublicFormFieldType.MultipleFiles:
      return FormFieldSchemaType.MultipleFiles;
    default:
      return FormFieldSchemaType.Text;
  }
};

type ToDropdownOptionsFunction = (
  options: Array<PublicFormFieldOption> | undefined,
) => Array<DropdownOption>;

const toDropdownOptions: ToDropdownOptionsFunction = (
  options: Array<PublicFormFieldOption> | undefined,
): Array<DropdownOption> => {
  return (options || []).map(
    (option: PublicFormFieldOption): DropdownOption => {
      const dropdownOption: DropdownOption = {
        label: option.label || option.value,
        value: option.value,
      };

      if (option.color) {
        try {
          dropdownOption.color = new Color(option.color);
        } catch {
          // A color this page cannot draw is simply not drawn.
        }
      }

      return dropdownOption;
    },
  );
};

export interface BuildPublicFormFieldsOptions {
  // Prefixed to each input's test id.
  dataTestIdPrefix?: string | undefined;
}

export type BuildPublicFormFieldsFunction = (
  form: PublicForm,
  options?: BuildPublicFormFieldsOptions,
) => Array<Field<JSONObject>>;

/** One input per question, in the order the form asks them. */
export const buildPublicFormFields: BuildPublicFormFieldsFunction = (
  form: PublicForm,
  options?: BuildPublicFormFieldsOptions,
): Array<Field<JSONObject>> => {
  const prefix: string = options?.dataTestIdPrefix || "form-field";

  return (form.fields || []).map(
    (question: PublicFormField): Field<JSONObject> => {
      const key: string = getPublicFormFieldKey(question.id);
      const label: string = question.label;

      const field: Field<JSONObject> = {
        field: { [key]: true },
        title: label,
        fieldType: toSchemaType(question.type),
        required: question.isRequired,
        spanFullRow: true,
        dataTestId: `${prefix}-${question.id}`,
        ...(question.visibleWhen
          ? {
              showIf: (values: FormValues<JSONObject>): boolean => {
                return isFormFieldVisible(
                  question,
                  extractVisibilityAnswers(form, values),
                );
              },
            }
          : {}),
      };

      if (question.helpText) {
        field.description = question.helpText;
      }

      if (
        question.type === PublicFormFieldType.Dropdown ||
        question.type === PublicFormFieldType.MultiSelectDropdown
      ) {
        field.dropdownOptions = toDropdownOptions(question.options);
      }

      if (question.maxLength) {
        field.validation = { maxLength: question.maxLength };
      }

      // Uploading an image needs a signed-in user; a submitter may be none.
      if (question.type === PublicFormFieldType.Markdown) {
        field.allowImageUpload = false;
      }

      if (question.type === PublicFormFieldType.Email) {
        field.disableSpellCheck = true;
      }

      /*
       * A file question keeps its files in the browser until the form is
       * submitted: there may be nobody signed in to upload them as. It
       * takes what the server takes (FormFileAnswer), and says so.
       */
      if (isPublicFormFileField(question)) {
        field.keepFilesInBrowser = true;

        setCustomFieldFilePicker({
          field: field,
          isMultiple: question.type === PublicFormFieldType.MultipleFiles,
          maxFiles: question.maxFiles,
        });

        if (question.maxFileSizeInBytes) {
          field.maxFileSizeInBytes = question.maxFileSizeInBytes;
        }
      }

      field.customValidation = (
        values: FormValues<JSONObject>,
      ): string | null => {
        if (
          question.visibleWhen &&
          !isFormFieldVisible(question, extractVisibilityAnswers(form, values))
        ) {
          return null;
        }

        const value: unknown = (values as JSONObject)[key];

        /*
         * A required yes/no question is an acknowledgement: only a tick
         * answers it. `required` alone cannot say that - the form turns an
         * unticked box into "false" before its own required check.
         */
        if (question.type === PublicFormFieldType.Boolean) {
          if (question.isRequired && value !== true && value !== "true") {
            return translateValidationMessage("{{field}} must be checked.", {
              field: label,
            });
          }

          return null;
        }

        if (typeof value !== "string") {
          return null;
        }

        /*
         * The form's own required check passes an answer of nothing but
         * spaces, which the server then refuses.
         */
        if (
          question.isRequired &&
          (question.type === PublicFormFieldType.Text ||
            question.type === PublicFormFieldType.LongText ||
            question.type === PublicFormFieldType.Markdown ||
            question.type === PublicFormFieldType.Email) &&
          isBlankFormAnswer(
            value,
            PUBLIC_FORM_MULTI_LINE_FIELD_TYPES.includes(question.type),
          )
        ) {
          return translateValidationMessage("{{field}} is required.", {
            field: label,
          });
        }

        /*
         * The form's own email check finds an address anywhere in the text;
         * the server wants the whole answer to be one, so "Ada
         * <ada@example.com>" is refused here, in the submitter's language.
         */
        if (
          question.type === PublicFormFieldType.Email &&
          value.trim().length > 0 &&
          !isWholeEmailAddress(value)
        ) {
          return translateValidationMessage("Email is not valid.");
        }

        return null;
      };

      return field;
    },
  );
};

export type GetPublicFormValuesFromAnswersFunction = (data: {
  fields: Array<PublicFormField>;
  // Keyed by question id, as a submission sends them (and a template holds).
  answers: JSONObject | null | undefined;
}) => JSONObject;

/**
 * Answers keyed by question id - a template's - as the form's inputs hold
 * them, keyed by getPublicFormFieldKey: a yes/no as true or false, a choice
 * as its value, a multi-select as a list of values, everything else as
 * text (a number as the number). Only the questions listed are read, and
 * an answer of a shape its input cannot hold is left out:
 * packPublicFormAnswers sends each back as it came.
 */
export const getPublicFormValuesFromAnswers: GetPublicFormValuesFromAnswersFunction =
  (data: {
    fields: Array<PublicFormField>;
    answers: JSONObject | null | undefined;
  }): JSONObject => {
    const values: JSONObject = {};
    const answers: JSONObject = data.answers || {};

    for (const question of data.fields || []) {
      if (!Object.prototype.hasOwnProperty.call(answers, question.id)) {
        continue;
      }

      const answer: JSONValue = answers[question.id] as JSONValue;
      let value: JSONValue | undefined = undefined;

      switch (question.type) {
        case PublicFormFieldType.Boolean:
          if (typeof answer === "boolean") {
            value = answer;
          }
          break;

        case PublicFormFieldType.MultiSelectDropdown: {
          const entries: Array<JSONValue> = Array.isArray(answer)
            ? answer
            : [answer];
          const choices: Array<string> = entries.filter(
            (entry: JSONValue): entry is string => {
              return typeof entry === "string" && entry.length > 0;
            },
          );

          if (choices.length > 0) {
            value = choices;
          }
          break;
        }

        case PublicFormFieldType.Number:
          if (
            (typeof answer === "number" && Number.isFinite(answer)) ||
            (typeof answer === "string" && answer.trim())
          ) {
            value = answer;
          }
          break;

        // A template holds no file: whoever fills the form in chooses them.
        case PublicFormFieldType.File:
        case PublicFormFieldType.MultipleFiles:
          break;

        default:
          if (typeof answer === "string" && answer.length > 0) {
            value = answer;
          }
          break;
      }

      if (value !== undefined) {
        Object.defineProperty(values, getPublicFormFieldKey(question.id), {
          value: value,
          enumerable: true,
          writable: true,
          configurable: true,
        });
      }
    }

    return values;
  };

export type GetPublicFormInitialValuesFunction = (
  form: PublicForm,
  template?: PublicFormTemplate | null | undefined,
) => JSONObject;

/*
 * What the form starts with, for the questions it asks as the template (if
 * any) asks them: the option a question chooses to begin with (the form's
 * own severity), and - when the submitter starts from a template - that
 * template's answers, which win over it. Nothing is filled in for a question
 * the template does not ask.
 */
export const getPublicFormInitialValues: GetPublicFormInitialValuesFunction = (
  form: PublicForm,
  template?: PublicFormTemplate | null | undefined,
): JSONObject => {
  const values: JSONObject = {};
  const asked: Array<PublicFormField> = getPublicFormForTemplate({
    form: form,
    template: template,
  }).fields;

  for (const question of asked) {
    if (question.defaultValue) {
      values[getPublicFormFieldKey(question.id)] = question.defaultValue;
    }
  }

  if (template) {
    Object.assign(
      values,
      getPublicFormValuesFromAnswers({
        fields: asked,
        answers: template.answers,
      }),
    );
  }

  return values;
};

type ToFormFileAnswersFunction = (value: unknown) => Array<FormFileAnswer>;

/*
 * What a file picker that keeps its files in the browser holds - a File
 * model with its bytes, or a list of them - as the answers a submission
 * sends. An entry with no bytes is left out.
 */
const toFormFileAnswers: ToFormFileAnswersFunction = (
  value: unknown,
): Array<FormFileAnswer> => {
  const entries: Array<unknown> = Array.isArray(value)
    ? value
    : value === undefined || value === null
      ? []
      : [value];
  const files: Array<FormFileAnswer> = [];

  for (const entry of entries) {
    if (!entry || typeof entry !== "object") {
      continue;
    }

    const record: Record<string, unknown> = entry as Record<string, unknown>;
    const bytes: unknown = record["file"];

    if (!ArrayBuffer.isView(bytes) || typeof record["name"] !== "string") {
      continue;
    }

    files.push({
      name: record["name"],
      fileType:
        typeof record["fileType"] === "string" ? record["fileType"] : "",
      data: encodeBase64(
        new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength),
      ),
    });
  }

  return files;
};

export type GetPublicFormFilesProblemFunction = (data: {
  form: PublicForm;
  // Everything the page's form holds, keyed as getPublicFormFieldKey.
  values: JSONObject;
}) => string | null;

/**
 * What is wrong with the files a submission would carry, all its questions
 * together, before anything is sent: more files than a response carries, or
 * more bytes - the server's own sentence for each, for the page to show in
 * the submitter's language. Null when they fit.
 */
export const getPublicFormFilesProblem: GetPublicFormFilesProblemFunction =
  (data: { form: PublicForm; values: JSONObject }): string | null => {
    let count: number = 0;
    let bytes: number = 0;
    const visibilityAnswers: Record<string, unknown> = extractVisibilityAnswers(
      data.form,
      data.values,
    );

    for (const question of data.form.fields || []) {
      if (
        !isPublicFormFileField(question) ||
        !isFormFieldVisible(question, visibilityAnswers)
      ) {
        continue;
      }

      const raw: unknown = (data.values || {})[
        getPublicFormFieldKey(question.id)
      ];
      const entries: Array<unknown> = Array.isArray(raw)
        ? raw
        : raw === undefined || raw === null
          ? []
          : [raw];

      for (const entry of entries) {
        const file: unknown =
          entry && typeof entry === "object"
            ? (entry as Record<string, unknown>)["file"]
            : undefined;

        if (ArrayBuffer.isView(file)) {
          count++;
          bytes += file.byteLength;
        }
      }
    }

    if (count > FORM_SUBMISSION_MAX_FILES) {
      return FORM_SUBMISSION_TOO_MANY_FILES_MESSAGE;
    }

    if (bytes > FORM_SUBMISSION_FILES_MAX_TOTAL_SIZE_IN_BYTES) {
      return FORM_SUBMISSION_FILES_TOO_LARGE_MESSAGE;
    }

    return null;
  };

export type PackPublicFormAnswersFunction = (data: {
  form: PublicForm;
  // Everything the page's form submitted, keyed as getPublicFormFieldKey.
  values: JSONObject;
}) => JSONObject;

/**
 * The answers the submit request sends, keyed by question id: only the
 * questions the form asks, each as the server reads it (a choice as its
 * value, a multi-select as a list of values, a checkbox as true or false).
 * An answer left empty is left out. The server cleans every answer again.
 */
export const packPublicFormAnswers: PackPublicFormAnswersFunction = (data: {
  form: PublicForm;
  values: JSONObject;
}): JSONObject => {
  const answers: JSONObject = {};
  const values: JSONObject = data.values || {};
  const visibilityAnswers: Record<string, unknown> = extractVisibilityAnswers(
    data.form,
    values,
  );

  for (const question of data.form.fields || []) {
    if (!isFormFieldVisible(question, visibilityAnswers)) {
      continue;
    }

    const raw: unknown = values[getPublicFormFieldKey(question.id)];
    let answer: JSONValue | undefined = undefined;

    switch (question.type) {
      case PublicFormFieldType.Boolean:
        if (raw === true || raw === "true") {
          answer = true;
        } else if (raw === false || raw === "false") {
          answer = false;
        }
        break;

      case PublicFormFieldType.Dropdown: {
        const choice: string = readChoice(raw);

        if (choice) {
          answer = choice;
        }
        break;
      }

      case PublicFormFieldType.MultiSelectDropdown: {
        const entries: Array<unknown> = Array.isArray(raw)
          ? raw
          : raw === undefined || raw === null || raw === ""
            ? []
            : [raw];

        const choices: Array<string> = [];

        for (const entry of entries) {
          const choice: string = readChoice(entry);

          if (choice && !choices.includes(choice)) {
            choices.push(choice);
          }
        }

        if (choices.length > 0) {
          answer = choices;
        }
        break;
      }

      case PublicFormFieldType.Number:
        if (typeof raw === "number" && Number.isFinite(raw)) {
          answer = raw;
        } else if (typeof raw === "string" && raw.trim()) {
          answer = raw.trim();
        }
        break;

      /*
       * The files the picker kept, each as its name, its type and its bytes
       * in base64: one for a File question, a list for a Multiple files one.
       */
      case PublicFormFieldType.File:
      case PublicFormFieldType.MultipleFiles: {
        const files: Array<FormFileAnswer> = toFormFileAnswers(raw);

        if (files.length > 0) {
          answer = (question.type === PublicFormFieldType.File
            ? files[0]
            : files) as unknown as JSONValue;
        }
        break;
      }

      default:
        if (raw instanceof Date && !isNaN(raw.getTime())) {
          answer = raw.toISOString();
        } else if (typeof raw === "string" && raw.trim()) {
          answer = raw;
        }
        break;
    }

    if (answer !== undefined) {
      Object.defineProperty(answers, question.id, {
        value: answer,
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }
  }

  return answers;
};
