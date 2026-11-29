import DatabaseService from "./DatabaseService";
import IncidentService from "./IncidentService";
import IncidentTemplateService from "./IncidentTemplateService";
import Model from "../../Models/DatabaseModels/IncidentCustomField";
import BadDataException from "../../Types/Exception/BadDataException";
import NameTakenException from "../../Types/Exception/NameTakenException";
import { INCIDENT_CUSTOM_FIELD_TABLE_VIEW_IDS } from "../../Types/CustomField/CustomFieldSavedViews";
import { generateCustomFieldVariableKey } from "../../Types/CustomField/CustomFieldVariableKey";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import Dictionary from "../../Types/Dictionary";
import ObjectID from "../../Types/ObjectID";
import CreateBy from "../Types/Database/CreateBy";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnUpdate } from "../Types/Database/Hooks";
import { backfillMappedCustomFieldValues } from "../Utils/CustomField/CustomFieldDefinitionMappingHooks";
import {
  validateCustomFieldMappingOnCreate,
  validateCustomFieldMappingOnUpdate,
} from "../Utils/CustomField/CustomFieldMappingValidator";
import { renameCustomField } from "../Utils/CustomField/CustomFieldRename";
import NameTakenBy from "../Utils/Database/NameTakenBy";
import {
  applyCustomFieldOptionEdit,
  CustomFieldOptionEditCarryForward,
  prepareCustomFieldOptionEdit,
} from "../Utils/CustomField/CustomFieldOptionEditHooks";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";

/*
 * An incident custom field can take its value from the same field on the
 * incident's monitors instead of being typed in again
 * (OneUptime/oneuptime#3549). These hooks are the two halves of that
 * configuration being saved: refusing a mapping that could never resolve, and
 * filling in the incidents that already exist once one is saved.
 *
 * They also look after the two things an incident field is known by besides
 * its settings:
 *
 *   - its template key (variableKey), made from the name on create and never
 *     changed afterwards, so templates that use
 *     {{incident.customFields.<key>}} keep working whatever the field is
 *     renamed to;
 *   - its name, which is what incidents store its values under. Renaming a
 *     field moves those values, and the saved views that name it, to the new
 *     name (see onUpdateSuccess).
 *
 * And, as every custom field definition service does, a dropdown field's
 * options: renaming one moves the values that held it
 * (CustomFieldOptionEditHooks, issue #4564).
 */

/*
 * What onBeforeUpdate hands to onUpdateSuccess: for a write that renames a
 * field, the name each field had before it, by field id.
 */
type RenameCarryForward = Dictionary<{
  oldName: string;
  projectId: ObjectID;
}> | null;

/*
 * What onBeforeUpdate hands to onUpdateSuccess: the fields a write renames,
 * and the option edit it makes (prepareCustomFieldOptionEdit). Null when
 * there is neither.
 */
interface IncidentCustomFieldCarryForward {
  renamedFields: RenameCarryForward;
  optionEdit: CustomFieldOptionEditCarryForward | null;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await validateCustomFieldMappingOnCreate({
      definitionModelType: Model,
      createBy: createBy,
    });

    createBy.data.variableKey = await this.generateVariableKey(createBy);

    return { createBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    /*
     * The template key never changes after create. Dropped rather than
     * refused, so a client that saves back the whole record it read (key
     * included) is not rejected for it.
     */
    delete (updateBy.data as Dictionary<unknown>)["variableKey"];

    await validateCustomFieldMappingOnUpdate({
      definitionModelType: Model,
      definitionService: this,
      updateBy: updateBy,
    });

    const renamedFields: RenameCarryForward =
      await this.prepareRename(updateBy);

    const optionEdit: CustomFieldOptionEditCarryForward | null =
      await prepareCustomFieldOptionEdit({
        definitionModelType: Model,
        definitionService: this,
        updateBy: updateBy,
      });

    const carryForward: IncidentCustomFieldCarryForward | null =
      renamedFields || optionEdit
        ? { renamedFields: renamedFields, optionEdit: optionEdit }
        : null;

    return { updateBy, carryForward: carryForward };
  }

  /*
   * A rename onto another field's name is refused by prepareRename, in its
   * own words, before the values move: the generic check of an update
   * leaves the name out (#10318).
   */
  protected override getUniqueColumnsCheckedOnUpdate(): ReadonlyArray<string> {
    return ["name"];
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    _onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    backfillMappedCustomFieldValues({
      definitionModelType: Model,
      projectId: createdItem.projectId,
      definitionName: "incident custom field",
    });

    return createdItem;
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    const carryForward: IncidentCustomFieldCarryForward | null =
      (onUpdate.carryForward as IncidentCustomFieldCarryForward | null) || null;

    /*
     * Before the mapping backfill below, which writes mapped values under the
     * field's name: by then the values already stored have to be under the
     * new name too.
     */
    await this.moveValuesOfRenamedFields({
      carryForward: carryForward?.renamedFields || null,
      updatedItemIds: updatedItemIds,
    });

    /*
     * After the field's own rename, so renamed options are moved under the
     * name the values are kept under now.
     */
    await applyCustomFieldOptionEdit({
      definitionModelType: Model,
      definitionService: this,
      carryForward: carryForward?.optionEdit || null,
      updatedItemIds: updatedItemIds,
    });

    if (updatedItemIds.length > 0) {
      backfillMappedCustomFieldValues({
        definitionModelType: Model,
        projectId: await this.getProjectIdForBackfill(onUpdate, updatedItemIds),
        definitionName: "incident custom field",
      });
    }

    return onUpdate;
  }

  /*
   * The key for a new field: made from its name, and not one another field of
   * the project already has. Whatever the client sent is replaced, like the
   * other columns this service owns.
   *
   * Two fields created at the same moment could both be handed the same key;
   * the unique (projectId, variableKey) index then refuses the second create,
   * which can simply be retried, rather than letting two fields share a key.
   */
  private async generateVariableKey(
    createBy: CreateBy<Model>,
  ): Promise<string> {
    const projectId: ObjectID | undefined =
      (createBy.props.tenantId as ObjectID | undefined) ||
      createBy.data.projectId;

    const existing: Array<Model> = projectId
      ? await this.findBy({
          query: {
            projectId: projectId,
          },
          select: {
            variableKey: true,
          },
          limit: LIMIT_MAX,
          skip: 0,
          props: {
            isRoot: true,
          },
        })
      : [];

    return generateCustomFieldVariableKey({
      name: createBy.data.name || "",
      existingKeys: existing.map((field: Model) => {
        return field.variableKey;
      }),
    });
  }

  /*
   * For a write that sets a name: the fields it renames, with the names they
   * had, and a refusal when the rename cannot be done safely.
   *
   * The store is read as root, like IncidentService reads incidents for its
   * update hooks, from the fields the update writes
   * (findRowsAndHoldUpdateToThem): for a teammate, only the ones they may
   * write, with the update held to them, so a refusal never tells them
   * about a field they cannot reach.
   */
  private async prepareRename(
    updateBy: UpdateBy<Model>,
  ): Promise<RenameCarryForward> {
    const newName: unknown = updateBy.data.name;

    if (typeof newName !== "string") {
      return null;
    }

    const fields: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        name: true,
        projectId: true,
      },
    );

    const renamed: Array<Model> = fields.filter((field: Model) => {
      return Boolean(field.id && field.projectId) && field.name !== newName;
    });

    if (renamed.length === 0) {
      return null;
    }

    /*
     * One name for several fields would leave them all storing their values
     * under the same key, merged beyond repair.
     */
    if (fields.length > 1) {
      throw new BadDataException(
        "Incident custom fields can only be renamed one at a time. Update a single field to change its name.",
      );
    }

    const field: Model = renamed[0]!;

    /*
     * Creating a field already refuses a name another field has
     * (UniqueColumnBy, case-insensitively). An update leaves the name to
     * this check (getUniqueColumnsCheckedOnUpdate, #10318): it runs before
     * anything else of the rename, since a rename onto another field's name
     * would move this field's values over that field's.
     */
    const sameName: Query<Model> = {
      projectId: field.projectId!,
      name: QueryHelper.findWithSameText(newName),
      _id: QueryHelper.notEquals(field.id!.toString()),
    };

    const clashes: number = (
      await this.countBy({
        query: sameName,
        props: {
          isRoot: true,
        },
      })
    ).toNumber();

    /*
     * With the code a program tells a taken name by (#10065), and the field
     * that has it, by its id, where the caller may read it (NameTakenBy,
     * #11397).
     */
    if (clashes > 0) {
      throw new NameTakenException(
        "Another incident custom field already has this name. Choose a different name.",
        await NameTakenBy.find({
          service: this,
          query: sameName,
          props: updateBy.props,
        }),
      );
    }

    return {
      [field.id!.toString()]: {
        oldName: field.name || "",
        projectId: field.projectId!,
      },
    };
  }

  /*
   * Incidents store a field's values under its name, and incident templates
   * store the values they fill in the same way, so a renamed field's values
   * are moved to the new name in both, together with the saved views of the
   * incidents table that name it. Values a record held under the new name
   * without holding the old one - a deleted field's, which deleting leaves
   * behind - are cleared, so the renamed field never shows (or sends to
   * subscribers) answers that were never its own.
   *
   * With raw SQL (CustomFieldRename), not an update through this or any
   * other service: that would start the "On Update Incident" workflow for
   * every incident holding a value, and a rename changes no incident's
   * answers.
   *
   * The name is read back from the store rather than taken from the request,
   * so the values move to exactly the name that was saved. Awaited, so the
   * card reloading after the save already finds them under the new name.
   */
  private async moveValuesOfRenamedFields(data: {
    carryForward: RenameCarryForward;
    updatedItemIds: Array<ObjectID>;
  }): Promise<void> {
    if (!data.carryForward || data.updatedItemIds.length === 0) {
      return;
    }

    const renamedIds: Array<ObjectID> = data.updatedItemIds.filter(
      (id: ObjectID) => {
        return Boolean(data.carryForward![id.toString()]);
      },
    );

    if (renamedIds.length === 0) {
      return;
    }

    const fields: Array<Model> = await this.findBy({
      query: {
        _id: QueryHelper.any(
          renamedIds.map((id: ObjectID) => {
            return id.toString();
          }),
        ),
      },
      select: {
        _id: true,
        name: true,
      },
      limit: renamedIds.length,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    for (const field of fields) {
      const before: { oldName: string; projectId: ObjectID } | undefined =
        data.carryForward[field.id!.toString()];

      if (!before || !field.name || field.name === before.oldName) {
        continue;
      }

      const newName: string = field.name;

      await renameCustomField({
        projectId: before.projectId,
        oldName: before.oldName,
        newName: newName,
        valueServices: [IncidentService, IncidentTemplateService],
        tableViewIds: INCIDENT_CUSTOM_FIELD_TABLE_VIEW_IDS,
        definitionName: "incident custom field",
        /*
         * The values are all still under the old name: so is the field,
         * again, and the save fails. Left renamed, the field would show
         * none of its values, and renaming it back would clear them (the
         * move clears stale values under the name it moves to). Hook-free,
         * so the rename is not attempted again, and only if nobody has
         * renamed the field since.
         */
        onValuesNotMoved: async (): Promise<void> => {
          await this.updateColumnsByIdWithoutHooks({
            id: field.id!,
            data: { name: before.oldName },
            expectedData: { name: newName },
          });
        },
      });
    }
  }

  /*
   * `props.tenantId` is set on every dashboard write but not on internal
   * root-scoped ones, so fall back to the row itself rather than skipping the
   * backfill for a mapping that was changed by a script.
   */
  private async getProjectIdForBackfill(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<ObjectID | undefined> {
    const tenantId: ObjectID | undefined = onUpdate.updateBy.props.tenantId as
      | ObjectID
      | undefined;

    if (tenantId) {
      return tenantId;
    }

    const item: Model | null = await this.findOneById({
      id: updatedItemIds[0]!,
      select: { projectId: true },
      props: { isRoot: true },
    });

    return item?.projectId;
  }
}
export default new Service();
