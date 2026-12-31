import Field, { FieldFooterProps, WriteOnlyFieldOnEdit } from "../Types/Field";
import FormFieldSchemaType from "../Types/FormFieldSchemaType";
import FormValues from "../Types/FormValues";
import { JSONObject } from "../../../../Types/JSON";
import {
  translatableTerm,
  translationKey,
  Translator,
} from "../../../../Types/Translator";
import SavedCredentials, {
  removeStoredFieldName,
} from "../../../../Utils/SavedCredentials";
import useTranslator from "../../../Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * A SAVED CREDENTIAL IS SENT ONLY TO THE ADDRESS IT WAS ENTERED FOR (#18850).
 *
 * An edit form never shows a stored credential: a field left blank keeps it.
 * At another address it is not kept (Utils/SavedCredentials says what the
 * address is), and the server refuses a save and a test that would keep it.
 * So the form asks for it as soon as the address is another one:
 *
 *   - one the setting cannot do without is required, as on a new record;
 *   - an optional one says to enter it again if one is saved, and has a switch
 *     beside it that removes what is stored, for an address that needs none.
 */

export const ENTER_CREDENTIAL_AGAIN: string = translationKey(
  "Enter it again: a saved credential is only sent to the address it was entered for.",
);

// An optional credential: a form cannot tell whether one is stored.
export const ENTER_CREDENTIAL_AGAIN_IF_SAVED: string = translationKey(
  "If one is saved, enter it again: a saved credential is only sent to the address it was entered for.",
);

export const SAVED_CREDENTIAL_NOTICE_TEST_ID: string =
  "saved-credential-notice";

type ValuesRule<T> = (values: FormValues<T>) => boolean;

function isStoredValueRemoved(values: unknown, fieldName: string): boolean {
  return (values as JSONObject)[removeStoredFieldName(fieldName)] === true;
}

function fieldNameOf<T>(field: Field<T>): string {
  return field.overrideFieldKey || Object.keys(field.field || {})[0] || "";
}

function isBlank(values: unknown, fieldName: string): boolean {
  const value: unknown = (values as JSONObject)[fieldName];

  if (value === undefined || value === null) {
    return true;
  }

  return typeof value === "object"
    ? Object.keys(value).length === 0
    : String(value).trim() === "";
}

export interface SavedCredentialNoticeProps {
  // Whether the setting cannot do without the credential.
  isNeeded?: boolean | undefined;
}

export const SavedCredentialNotice: FunctionComponent<
  SavedCredentialNoticeProps
> = (props: SavedCredentialNoticeProps): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <p
      role="status"
      data-testid={SAVED_CREDENTIAL_NOTICE_TEST_ID}
      className="mt-2 rounded-md border border-amber-200 bg-amber-50 px-3 py-2 text-sm leading-5 text-amber-800"
    >
      {translator.translateText(
        props.isNeeded
          ? ENTER_CREDENTIAL_AGAIN
          : ENTER_CREDENTIAL_AGAIN_IF_SAVED,
      )}
    </p>
  );
};

/*
 * The fields an edit draws for one credential: the one that keeps what is
 * stored while the address is as it was saved, and at another address the one
 * that asks for it, as a new record does. An optional one has a switch beside
 * it then that removes what is stored.
 */
export function credentialOnEdit<T>(data: {
  /*
   * As the edit draws it while blank keeps what is stored. None where another
   * dialog replaces it: the edit asks for it only at another address.
   */
  kept: Field<T> | null;
  // As a new record asks for it.
  asked: Field<T>;
  isMoved: ValuesRule<T>;
  /*
   * What the switch reads. Left out where the setting needs the credential,
   * and where the form has a switch of its own.
   */
  removeTitle?: string | undefined;
  // Whether a switch of the form's own removes it.
  isRemoved?: ValuesRule<T> | undefined;
}): Array<Field<T>> {
  const { kept, asked, isMoved, removeTitle }: typeof data = data;
  const credential: string = fieldNameOf(asked);

  const isNeeded: ValuesRule<T> = (values: FormValues<T>): boolean => {
    return typeof asked.required === "function"
      ? asked.required(values)
      : Boolean(asked.required);
  };

  const isShown: ValuesRule<T> = (values: FormValues<T>): boolean => {
    return !asked.showIf || asked.showIf(values);
  };

  const isRemoved: ValuesRule<T> =
    data.isRemoved ||
    ((values: FormValues<T>): boolean => {
      return isStoredValueRemoved(values, credential);
    });

  const isMissing: ValuesRule<T> = (values: FormValues<T>): boolean => {
    return isBlank(values, credential) && !isRemoved(values);
  };

  /*
   * One that is not asked for at the new address is not used there. A field
   * with a rule of its own is held to it at any address.
   */
  const doesBlankRemoveStoredValue: ValuesRule<T> = (
    values: FormValues<T>,
  ): boolean => {
    return (
      Boolean(asked.doesBlankRemoveStoredValue?.(values)) ||
      (isMoved(values) && (!isShown(values) || isRemoved(values)))
    );
  };

  const fields: Array<Field<T>> = [];

  if (kept) {
    fields.push({
      ...kept,
      showIf: (values: FormValues<T>): boolean => {
        return !isMoved(values) && isShown(values);
      },
      doesBlankRemoveStoredValue,
    });
  }

  fields.push({
    ...asked,
    showIf: (values: FormValues<T>): boolean => {
      return isMoved(values) && isShown(values);
    },
    doesBlankRemoveStoredValue,
    customValidation: (values: FormValues<T>): string | null => {
      return isNeeded(values) && isMissing(values)
        ? ENTER_CREDENTIAL_AGAIN
        : asked.customValidation?.(values) || null;
    },
    getFooterElement: (
      values: FormValues<T>,
      error?: string,
      footer?: FieldFooterProps,
    ): ReactElement => {
      return (
        <>
          {asked.getFooterElement?.(values, error, footer)}
          {!error && isMissing(values) ? (
            <SavedCredentialNotice isNeeded={isNeeded(values)} />
          ) : null}
        </>
      );
    },
  });

  if (removeTitle) {
    fields.push({
      field: {
        [removeStoredFieldName(credential)]: true,
      } as Field<T>["field"],
      formOnly: true,
      title: removeTitle,
      fieldType: FormFieldSchemaType.Toggle,
      required: false,
      stepId: asked.stepId,
      collapsibleSection: asked.collapsibleSection,
      showIf: (values: FormValues<T>): boolean => {
        return (
          isMoved(values) &&
          isShown(values) &&
          !isNeeded(values) &&
          isBlank(values, credential)
        );
      },
    });
  }

  return fields;
}

/*
 * Draws a credential of a model's form on an edit (Field.drawWriteOnlyOnEdit):
 * asked for again once the edit names another address. ModelForm hands it the
 * record as the edit read it.
 */
export function askAgainAtAnotherAddress<T>(
  tableName: string,
  options?: {
    // A dialog of its own replaces the credential at the saved address.
    isOnlyThere?: boolean | undefined;
  },
): (edit: WriteOnlyFieldOnEdit<T>) => Array<Field<T>> {
  return (edit: WriteOnlyFieldOnEdit<T>): Array<Field<T>> => {
    const { asked, field }: WriteOnlyFieldOnEdit<T> = edit;

    const isMoved: ValuesRule<T> = (values: FormValues<T>): boolean => {
      const saved: FormValues<T> = edit.getStoredValues();

      return SavedCredentials.isMoved({
        tableName,
        credential: fieldNameOf(asked),
        saved: saved as JSONObject,
        changed: SavedCredentials.withChanges(saved, values),
      });
    };

    // Nothing the form knows of is stored: asked for as on a new record.
    if (!edit.keepsStoredValue) {
      return [{ ...field, doesBlankRemoveStoredValue: isMoved }];
    }

    return credentialOnEdit<T>({
      kept: options?.isOnlyThere ? null : field,
      asked: {
        ...asked,
        ...(field.validation ? { validation: field.validation } : {}),
      },
      isMoved,
      removeTitle: edit.translator.translateTemplate(
        "Remove the stored {{field}}",
        { field: translatableTerm(asked.title || "") },
      ),
    });
  };
}

/*
 * A credential an edit asks for only at another address: a dialog of its own
 * replaces it otherwise. It is no field of a new record.
 */
export function credentialAtAnotherAddress<
  T,
  TField extends Field<T> = Field<T>,
>(tableName: string, field: TField): TField {
  return {
    ...field,
    doNotShowWhenCreating: true,
    drawWriteOnlyOnEdit: askAgainAtAnotherAddress<T>(tableName, {
      isOnlyThere: true,
    }),
  };
}
