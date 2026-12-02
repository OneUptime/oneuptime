import BaseModel, {
  DatabaseBaseModelType,
} from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Fields from "../Forms/Types/Fields";
import FormFieldSchemaType from "../Forms/Types/FormFieldSchemaType";
import FormValues from "../Forms/Types/FormValues";
import SelectFormFields from "../../Types/SelectEntityField";

/*
 * Configuration for creating a new related record inline from an entity
 * dropdown without abandoning the outer form.
 */
export interface EntityQuickCreateConfig {
  /*
   * Dialog title (in English, translated when drawn). Defaults to
   * "Create <singularName>".
   */
  title?: string | undefined;
  /*
   * Label for the inline "+ Create new ..." button and modal submit button.
   * Defaults to "Create new <singularName>" in the dropdown footer and
   * "Create <singularName>" on the dialog's primary button.
   */
  buttonText?: string | undefined;
  /*
   * Fields drawn inside the compact quick-create dialog. Left out, a
   * minimal 1-3 field form (Name, optional Color, optional Description) is
   * built from the model's columns.
   */
  fields?: Fields<BaseModel> | undefined;
  /*
   * Initial values prefilled in the quick-create dialog. Any search text the
   * user typed into the dropdown before clicking "+ Create new..." is merged
   * into the label field on top of these defaults.
   */
  initialValues?: FormValues<BaseModel> | undefined;
}

/*
 * High-frequency related entities where discovering a missing record mid-form
 * is common and creating one inline takes only a name (and color for labels).
 * Checked by tableName so FormField and QuickCreateConfig never pull those
 * model modules into the first-load bundle (FormEntityDropdownFirstLoadBuild).
 */
export const DEFAULT_QUICK_CREATE_TABLE_NAMES: ReadonlySet<string> =
  new Set<string>(["Label", "Team", "MonitorGroup", "OnCallDutyPolicy"]);

export const shouldAutoEnableQuickCreate: (data: {
  modelType?: DatabaseBaseModelType | undefined;
  valueField?: string | undefined;
  query?: Record<string, unknown> | undefined;
}) => boolean = (data: {
  modelType?: DatabaseBaseModelType | undefined;
  valueField?: string | undefined;
  query?: Record<string, unknown> | undefined;
}): boolean => {
  if (!data.modelType) {
    return false;
  }

  if (data.valueField && data.valueField !== "_id") {
    return false;
  }

  if (data.query) {
    const hasNarrowingFilter: boolean = Object.entries(data.query).some(
      ([key, value]: [string, unknown]): boolean => {
        if (value === undefined) {
          return false;
        }

        // Tenant scoping and hiding archived records both match newly created records.
        if (key === "projectId") {
          return false;
        }

        if (key === "isArchived" && value === false) {
          return false;
        }

        return true;
      },
    );

    if (hasNarrowingFilter) {
      return false;
    }
  }

  try {
    const instance: BaseModel = new data.modelType();

    return DEFAULT_QUICK_CREATE_TABLE_NAMES.has(instance.tableName || "");
  } catch {
    return false;
  }
};

/*
 * Builds a compact single-page form (<= 3 fields, never stepped) for creating
 * a related record inline from an EntityDropdown.
 */
export const buildQuickCreateFields: (
  model: BaseModel,
  labelField: string,
) => Fields<BaseModel> = (
  model: BaseModel,
  labelField: string,
): Fields<BaseModel> => {
  const fields: Fields<BaseModel> = [];
  const nameKey: string = labelField || "name";
  const nameTitle: string = model.getDisplayColumnTitleAs(nameKey) || "Name";

  fields.push({
    field: {
      [nameKey]: true,
    } as unknown as SelectFormFields<BaseModel>,
    title: nameTitle,
    fieldType: FormFieldSchemaType.Text,
    required: true,
    placeholder: nameTitle,
    hideColumnDescription: true,
  });

  const colorColumnName: string | null = model.getFirstColorColumn();

  if (colorColumnName && colorColumnName !== nameKey) {
    fields.push({
      field: {
        [colorColumnName]: true,
      } as unknown as SelectFormFields<BaseModel>,
      title: model.getDisplayColumnTitleAs(colorColumnName) || "Color",
      fieldType: FormFieldSchemaType.Color,
      required: true,
      hideColumnDescription: true,
    });
  }

  if (model.hasColumn("description") && nameKey !== "description") {
    fields.push({
      field: {
        description: true,
      } as unknown as SelectFormFields<BaseModel>,
      title: "Description",
      fieldType: FormFieldSchemaType.LongText,
      required: false,
      placeholder: "Description",
      hideColumnDescription: true,
    });
  }

  return fields;
};
