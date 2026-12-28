import { ModelField } from "../Forms/ModelForm";
import { FormStep } from "../Forms/Types/FormStep";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";

/*
 * The Edit form of a row of which only a part is changed here, because
 * something else decides the rest: the server's environment sets the name of
 * a global probe, say, and the probe's logo is still the admin's.
 */
export default interface PartialEditForm {
  // The columns the form leaves out, and a save does not send.
  columnsLeftOut: Array<string>;
  // Why, over the fields, in the reader's words already.
  description: string;
}

/*
 * The fields of that form: those of the columns it leaves out are not shown
 * on Edit, and the others are all there is to it, so none waits under More
 * fields.
 */
export function getPartialEditFormFields<TBaseModel extends BaseModel>(
  formFields: Array<ModelField<TBaseModel>>,
  columnsLeftOut: Array<string>,
): Array<ModelField<TBaseModel>> {
  return formFields.map((field: ModelField<TBaseModel>) => {
    const column: string = Object.keys(field.field || {})[0] || "";

    return columnsLeftOut.includes(column)
      ? { ...field, doNotShowWhenEditing: true }
      : { ...field, collapsibleSection: undefined };
  });
}

// Its steps: those with a field left on them.
export function getStepsWithFields<TBaseModel extends BaseModel>(
  formSteps: Array<FormStep<TBaseModel>>,
  fields: Array<ModelField<TBaseModel>>,
): Array<FormStep<TBaseModel>> {
  return formSteps.filter((step: FormStep<TBaseModel>): boolean => {
    return fields.some((field: ModelField<TBaseModel>): boolean => {
      return field.stepId === step.id;
    });
  });
}
