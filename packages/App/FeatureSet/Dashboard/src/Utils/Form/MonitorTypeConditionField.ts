import MonitorType from "Common/Types/Monitor/MonitorType";
import type { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import type Field from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import type SelectFormFields from "Common/UI/Types/SelectEntityField";

/*
 * The "Monitor Type" condition of a rule: it is for the monitors of one type,
 * or for the incidents or alerts of such monitors. Every rule form that asks
 * it asks it with this field, after the monitor's labels.
 */
const getMonitorTypeConditionField: <TEntity>() => Field<TEntity> = <
  TEntity,
>(): Field<TEntity> => {
  return {
    field: { monitorType: true } as unknown as SelectFormFields<TEntity>,
    title: "Monitor Type",
    stepId: "match-criteria",
    fieldType: FormFieldSchemaType.Dropdown,
    dropdownOptions: Object.values(MonitorType).map(
      (monitorType: MonitorType): DropdownOption => {
        return { label: monitorType, value: monitorType };
      },
    ),
    required: false,
    placeholder: "Select Monitor Type",
  };
};

export default getMonitorTypeConditionField;
