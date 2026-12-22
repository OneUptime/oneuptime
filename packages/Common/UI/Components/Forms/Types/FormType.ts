/*
 * Whether a model write is creating a new record or updating an existing one.
 *
 * Lives in its own module so ModelAPI does not have to import ModelForm (and
 * with it BasicForm, FormField, react-select, CardSelect and TimePicker) into
 * pages that only read models and never draw a form - such as a public status
 * page's overview (packages/Common/Scripts/first-load-budgets.js).
 * ModelForm.tsx re-exports FormType so existing imports stay unchanged.
 */
export enum FormType {
  Create,
  Update,
}
