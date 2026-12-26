import { JSONObject } from "../../Types/JSON";
import Field from "../../UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "../../UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "../../UI/Components/Forms/Types/FormValues";
import { Translator } from "../../UI/Utils/TranslateTemplate";

/*
 * The credentials an edit form asks for at another address, where a dialog of
 * their own replaces them otherwise (credentialAtAnotherAddress), by title,
 * and whether the form needs each. A saved credential is sent only to the
 * address it was entered for (#18850).
 */
export function getCredentialsAskedAgain<T>(data: {
  fields: Array<unknown>;
  saved: JSONObject;
  // What the edit changes.
  changed: JSONObject;
}): Record<string, boolean> {
  const saved: FormValues<T> = data.saved as unknown as FormValues<T>;
  const values: FormValues<T> = {
    ...data.saved,
    ...data.changed,
  } as unknown as FormValues<T>;
  const asked: Record<string, boolean> = {};

  for (const field of data.fields as Array<Field<T>>) {
    const drawn: Array<Field<T>> =
      field.drawWriteOnlyOnEdit?.({
        asked: field,
        field,
        keepsStoredValue: true,
        getStoredValues: (): FormValues<T> => {
          return saved;
        },
        translator: {
          translateTemplate: (text: string): string => {
            return text;
          },
        } as unknown as Translator,
      }) || [];

    for (const credential of drawn) {
      // The switch beside an optional one removes it: it asks for nothing.
      if (
        credential.fieldType === FormFieldSchemaType.Toggle ||
        credential.showIf?.(values) === false
      ) {
        continue;
      }

      asked[credential.title || ""] =
        typeof credential.required === "function"
          ? credential.required(values)
          : Boolean(credential.required);
    }
  }

  return asked;
}
