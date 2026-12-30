import SelectEntityField from "../../Types/SelectEntityField";
import Query from "../../../Types/BaseDatabase/Query";
import { DropdownOption } from "../Dropdown/Dropdown";
import FilterOperator from "../Filters/Types/FilterOperator";
import FieldType from "../Types/FieldType";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import AnalyticsBaseModel, {
  AnalyticsBaseModelType,
} from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";

export default interface Filter<
  TEntity extends BaseModel | AnalyticsBaseModel,
> {
  title: string;
  type: FieldType;
  field: SelectEntityField<TEntity>;
  filterEntityType?: DatabaseBaseModelType | AnalyticsBaseModelType | undefined;
  filterQuery?: Query<TEntity> | undefined;
  filterDropdownField?:
    | {
        label: string;
        value: string;
        // Drawn small beside the name: a person's email (EntityFilterSearch).
        description?: string | undefined;
      }
    | undefined;
  /*
   * The API the records of filterEntityType are read through, where the
   * list's own reads do not find them: a project's people, who are found
   * through its teams (RecordCreatorsAPI). Unset, the list's own.
   */
  filterModelAPI?: typeof ModelAPI | undefined;
  /*
   * An Entity filter that takes several values, and the operators it offers
   * (the classic Filter's fields of the same names).
   */
  isMultiSelect?: boolean | undefined;
  operators?: Array<FilterOperator> | undefined;
  /*
   * The filter's choices. For a filter whose choices are records of the
   * project's database (filterEntityType), searched on the server: the
   * choices offered beside the records the search finds, always - a value
   * no record holds, such as the "Unknown Service" telemetry that named no
   * service is filed under - each named by itself when the filter holds
   * it, never read by its id (#10764).
   */
  filterDropdownOptions?: Array<DropdownOption> | undefined;
  /*
   * Whether a record of filterEntityType that is archived is marked
   * Archived where the filter offers or holds it: a model whose records can
   * be archived though they are no values - a service, hidden from its list
   * while the rows this list shows still name it (#10764). Unset, every
   * model whose records carry an archive switch the reader may read is
   * (BaseModelTable's isMarkingArchivedRecords, #10921): a monitor, a host,
   * a status page. A value that can be archived always is
   * (ArchivedValuePicker). false leaves them unmarked.
   */
  marksArchivedRecords?: boolean | undefined;
  fetchFilterDropdownOptions?: () => Promise<Array<DropdownOption>> | undefined;
  jsonKeys?: Array<string> | undefined;
  isAdvancedFilter?: boolean | undefined;
}
