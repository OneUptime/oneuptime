import ProjectUtil from "Common/UI/Utils/Project";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import { PermissionHelper } from "Common/Types/PermissionHelper";
import PermissionScopeNarrowing from "Common/Types/Database/AccessControl/PermissionScopeNarrowing";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { CardButtonSchema } from "Common/UI/Components/Card/Card";
import { FormProps } from "Common/UI/Components/Forms/BasicForm";
import PermissionPicker from "Common/UI/Components/Forms/Fields/PermissionPicker";
import { ModelField } from "Common/UI/Components/Forms/ModelForm";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import { ModalType } from "Common/UI/Components/ModelTable/BaseModelTable";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import ApiKeyPermission from "Common/Models/DatabaseModels/ApiKeyPermission";
import Label from "Common/Models/DatabaseModels/Label";
import Project from "Common/Models/DatabaseModels/Project";
import { getApiKeyPermissionsEmptyMessage } from "../CustomRole/CustomRolesFold";
import { getRolePickerFormField } from "../Permission/RolePickerFormField";
import PermissionScopeCell from "../Permission/PermissionScopeCell";
import { holdsPermissionLabels } from "../Permission/PermissionScopeChoice";
import {
  ADD_PERMISSION_DIALOG_WORDS,
  AddPermissionDialogKind,
  AddPermissionDialogWords,
} from "../Permission/AddPermissionDialogWords";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useState,
} from "react";

/*
 * An API key's permissions: what it may do, and - under the page's folded
 * More settings - what it may never do.
 *
 * What it may do is added the way a team's is (Components/Team/
 * TeamPermissionTable): Add Role picks a ready-made set of permissions - a
 * role for the whole project, or for one area of it - from the role picker
 * (Permission/RolePicker), Add Permission picks one permission from the
 * full list. A new key created with Choose permissions later lands here
 * with nothing, so the empty table repeats Add Role as the way forward.
 *
 * Block permissions keep the one-permission form they always had.
 *
 * A key owns nothing, so its permission has no Scope: it reaches every
 * resource, or - picked under Labels - the ones carrying one of them. Labels
 * are asked for wherever they narrow the permission picked
 * (PermissionScopeNarrowing): Create Workflow as much as Read Workflow, and
 * not Create Team, which labels narrow nothing of.
 *
 * Only the key's own permissions are listed: what comes with a custom role
 * given to the key is the role's, listed by role under More settings
 * (ApiKeyCustomRoleTable) and changed on the role's page.
 */

export enum ApiKeyPermissionType {
  AllowPermissions = "AllowPermissions",
  BlockPermissions = "BlockPermissions",
}

enum CreatePermissionType {
  RoleBased = "RoleBased",
  Granular = "Granular",
}

export interface ComponentProps {
  apiKeyId: ObjectID;
  permissionType: ApiKeyPermissionType;
  currentProject: Project | null;
  // How many rows the table holds after each load.
  onPermissionCountChange?: ((count: number) => void) | undefined;
  // Changes whenever Product Access saves a level: read again.
  refreshToggle?: string | undefined;
  /*
   * How many custom roles the key has (folded under More settings): with
   * one, the empty allow card says the roles give the key its access
   * rather than that it can do nothing.
   */
  customRoleCount?: number | undefined;
}

const ApiKeyPermissionTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { apiKeyId, permissionType, currentProject } = props;
  const isBlock: boolean =
    permissionType === ApiKeyPermissionType.BlockPermissions;

  const formRef: MutableRefObject<FormProps<FormValues<ApiKeyPermission>>> =
    React.useRef<FormProps<FormValues<ApiKeyPermission>>>() as MutableRefObject<
      FormProps<FormValues<ApiKeyPermission>>
    >;

  const [createPermissionType, setCreatePermissionType] =
    useState<CreatePermissionType>(CreatePermissionType.RoleBased);

  const [showCreateForm, setShowCreateForm] = useState<boolean>(false);
  const [isEditingRow, setIsEditingRow] = useState<boolean>(false);
  const selectedMultiPermissionsRef: MutableRefObject<Array<Permission>> =
    React.useRef<Array<Permission>>([]);

  // What the Add dialog is called: what the button that opened it said.
  const createDialogWords: AddPermissionDialogWords =
    ADD_PERMISSION_DIALOG_WORDS[
      createPermissionType === CreatePermissionType.RoleBased
        ? AddPermissionDialogKind.Role
        : AddPermissionDialogKind.SinglePermission
    ];

  type OpenCreateFormFunction = (type: CreatePermissionType) => void;

  // Flipped off and on, so the same button opens the form a second time.
  const openCreateForm: OpenCreateFormFunction = (
    type: CreatePermissionType,
  ): void => {
    setIsEditingRow(false);
    selectedMultiPermissionsRef.current = [];
    setCreatePermissionType(type);
    setShowCreateForm(false);
    setTimeout(() => {
      setShowCreateForm(true);
    }, 0);
  };

  /*
   * Locked, with the missing permission as the tooltip, for someone who may
   * not change what a key can do - as ModelTable does its own Create.
   */
  const gate: (button: CardButtonSchema) => Array<CardButtonSchema> = (
    button: CardButtonSchema,
  ): Array<CardButtonSchema> => {
    const gated: CardButtonSchema | null = PermissionGate.gateCardButton(
      button,
      new ApiKeyPermission(),
      ModelAction.Create,
    );

    return gated ? [gated] : [];
  };

  const allowButtons: Array<CardButtonSchema> = [
    ...gate({
      title: "Add Role",
      /*
       * Its whole title on a phone too: the ⋯ beside it offers Add
       * Permission, and "Add" alone could be either.
       */
      // NORMAL with the Add icon: the empty table repeats it as its way on.
      icon: IconProp.Add,
      buttonStyle: ButtonStyleType.NORMAL,
      onClick: () => {
        openCreateForm(CreatePermissionType.RoleBased);
      },
    }),
    ...gate({
      title: "Add Permission",
      icon: IconProp.Lock,
      buttonStyle: ButtonStyleType.OUTLINE,
      onClick: () => {
        openCreateForm(CreatePermissionType.Granular);
      },
    }),
  ];

  const granularFormFields: Array<ModelField<ApiKeyPermission>> = [
    {
      field: {
        permission: true,
      },
      onChange: async (_value: unknown) => {
        await formRef.current.setFieldValue("labels", [], true);
      },
      title: "Permission",
      description: "One permission, for exactly what the key needs.",
      fieldType: FormFieldSchemaType.CustomComponent,
      required: true,
      placeholder: "Search permissions...",
      getCustomElement: (
        _values: FormValues<ApiKeyPermission>,
        customElementProps: CustomElementProps,
      ) => {
        return (
          <PermissionPicker
            isMultiSelect={!isEditingRow}
            onMultiChange={(values: Array<Permission>) => {
              selectedMultiPermissionsRef.current = values;
            }}
            onChange={(value: Permission | null) => {
              customElementProps.onChange?.(value);
            }}
            onBlur={customElementProps.onBlur}
            tabIndex={customElementProps.tabIndex}
            initialValue={
              customElementProps.initialValue as Permission | undefined
            }
            placeholder={customElementProps.placeholder}
            error={customElementProps.error}
          />
        );
      },
    },
    {
      field: {
        labels: true,
      },
      title: "Labels",
      description:
        "Leave empty to reach every resource, or pick labels to reach only resources that carry one.",
      fieldType: FormFieldSchemaType.MultiSelectDropdown,
      dropdownModal: {
        type: Label,
        labelField: "name",
        valueField: "_id",
      },
      showIf: (values: FormValues<ApiKeyPermission>): boolean => {
        if (!values["permission"]) {
          return false;
        }

        /*
         * A row stored with labels shows them, so Edit never hides them.
         * Create and Edit Runbook Execution are offered labels only on a
         * block: given, a run carries none, so they would narrow nothing.
         */
        return (
          (isBlock
            ? PermissionScopeNarrowing.isNarrowedByLabelsOnBlock(
                values["permission"] as Permission,
              )
            : PermissionScopeNarrowing.isNarrowedByLabels(
                values["permission"] as Permission,
              )) || holdsPermissionLabels(values)
        );
      },
      required: false,
      placeholder: "Labels",
    },
  ];

  /*
   * Add Role: the role picker. A row is edited with the one-permission form
   * whichever way it was added - its list holds the roles too - so the role
   * picker is for adding only, and the one-permission list for editing.
   */
  const roleFormFields: Array<ModelField<ApiKeyPermission>> = [
    getRolePickerFormField<ApiKeyPermission>({
      doNotShowWhenEditing: true,
    }),
    ...granularFormFields.map(
      (field: ModelField<ApiKeyPermission>): ModelField<ApiKeyPermission> => {
        return {
          ...field,
          doNotShowWhenCreating: true,
        };
      },
    ),
  ];

  return (
    <ModelTable<ApiKeyPermission>
      modelType={ApiKeyPermission}
      refreshToggle={props.refreshToggle}
      id={
        isBlock ? "api-key-block-permission-table" : "api-key-permission-table"
      }
      userPreferencesKey={
        isBlock ? "api-key-block-permission-table" : "api-key-permission-table"
      }
      name={
        isBlock
          ? "Settings > API Key > Block Permissions"
          : "Settings > API Key > Permissions"
      }
      singularName={isBlock ? "Block Permission" : "Permission"}
      pluralName={isBlock ? "Block Permissions" : "Permissions"}
      createVerb="Add"
      isDeleteable={true}
      isEditable={true}
      /*
       * Allow permissions are added from the card's two buttons, a role or
       * one permission; a block is always one permission, from the table's
       * own Add button.
       */
      isCreateable={isBlock}
      showCreateForm={isBlock ? undefined : showCreateForm}
      /*
       * Named after the button that opened it - "Add a Role" behind Add
       * Role - where it read "Add New Permission" behind either. A block
       * keeps the table's own words, from its own Add button.
       */
      createFormTitle={isBlock ? undefined : createDialogWords.title}
      createFormSubmitButtonText={
        isBlock ? undefined : createDialogWords.submitButtonText
      }
      isViewable={false}
      /*
       * The role picker reads best in a dialog of its own size; the full
       * list of permissions, which Edit and a block use, keeps the wide one.
       */
      createEditModalWidth={
        !isBlock && createPermissionType === CreatePermissionType.RoleBased
          ? ModalWidth.Medium
          : ModalWidth.Large
      }
      onBeforeEdit={(item: ApiKeyPermission): Promise<ApiKeyPermission> => {
        // Edit is the one-permission list, whichever way the row was added.
        setIsEditingRow(true);
        selectedMultiPermissionsRef.current = [];
        setCreatePermissionType(CreatePermissionType.Granular);
        return Promise.resolve(item);
      }}
      onCreateEditModalClose={() => {
        setIsEditingRow(false);
        selectedMultiPermissionsRef.current = [];
      }}
      onCreateSuccess={async (
        createdItem: ApiKeyPermission,
        modalType?: ModalType,
      ): Promise<ApiKeyPermission> => {
        const extras: Array<Permission> =
          modalType === ModalType.Create &&
          (isBlock || createPermissionType === CreatePermissionType.Granular)
            ? selectedMultiPermissionsRef.current.filter(
                (perm: Permission): boolean => {
                  return perm !== createdItem.permission;
                },
              )
            : [];

        selectedMultiPermissionsRef.current = [];

        if (extras.length > 0 && currentProject && currentProject._id) {
          const projectId: ObjectID = new ObjectID(currentProject._id);

          for (const extraPermission of extras) {
            const extraRow: ApiKeyPermission = new ApiKeyPermission();
            extraRow.apiKeyId = apiKeyId;
            extraRow.projectId = projectId;
            extraRow.permission = extraPermission;
            extraRow.isBlockPermission = isBlock;

            if (
              PermissionScopeNarrowing.isNarrowedByLabels(extraPermission) &&
              createdItem.labels &&
              createdItem.labels.length > 0
            ) {
              extraRow.labels = createdItem.labels;
            }

            await ModelAPI.create({
              model: extraRow,
              modelType: ApiKeyPermission,
            });
          }
        }

        return createdItem;
      }}
      createEditFromRef={formRef}
      query={{
        apiKeyId: apiKeyId,
        projectId: ProjectUtil.getCurrentProjectId()!,
        isBlockPermission: isBlock,
        // A custom role's copies are the role's, listed by role under More settings.
        apiKeyCustomRoleId: new IsNull(),
      }}
      onBeforeCreate={(item: ApiKeyPermission): Promise<ApiKeyPermission> => {
        if (!currentProject || !currentProject._id) {
          throw new BadDataException("Project ID cannot be null");
        }

        item.apiKeyId = apiKeyId;
        item.projectId = new ObjectID(currentProject._id);
        item.isBlockPermission = isBlock;
        return Promise.resolve(item);
      }}
      onFetchSuccess={(_data: Array<ApiKeyPermission>, totalCount: number) => {
        props.onPermissionCountChange?.(totalCount);
      }}
      cardProps={
        isBlock
          ? {
              title: "Block Permissions",
              description:
                "Blocks win over this key's roles and permissions. A block with labels applies only to resources that carry one of them.",
            }
          : {
              title: "Permissions",
              description:
                "What this API key can do. Add a role for a ready-made set of permissions, or a single permission for exactly what you need.",
              buttons: allowButtons,
            }
      }
      noItemsMessage={
        isBlock
          ? "Nothing is blocked for this API key."
          : getApiKeyPermissionsEmptyMessage(props.customRoleCount || 0)
      }
      formFields={
        !isBlock && createPermissionType === CreatePermissionType.RoleBased
          ? roleFormFields
          : granularFormFields
      }
      showRefreshButton={true}
      viewPageRoute={Navigation.getCurrentRoute()}
      filters={[
        {
          field: {
            permission: true,
          },
          title: "Permission",
          type: FieldType.Text,
        },
        {
          field: {
            labels: {
              name: true,
            },
          },
          title: "Labels",
          type: FieldType.EntityArray,
          filterEntityType: Label,
          filterQuery: {
            projectId: ProjectUtil.getCurrentProjectId()!,
          },
          filterDropdownField: {
            label: "name",
            value: "_id",
          },
        },
      ]}
      columns={[
        {
          field: {
            permission: true,
          },
          title: "Permission",
          type: FieldType.Text,

          getElement: (item: ApiKeyPermission): ReactElement => {
            return (
              <p>
                {translator.translateText(
                  PermissionHelper.getTitle(item["permission"] as Permission),
                )}
              </p>
            );
          },
        },
        {
          field: {
            labels: {
              name: true,
              color: true,
            },
          },
          /*
           * What the row reaches, in the words a team's Scope uses: a key
           * has no Owned scope, so it reaches the whole project, or the
           * resources carrying one of its labels.
           */
          title: "Scope",
          type: FieldType.EntityArray,

          getElement: (item: ApiKeyPermission): ReactElement => {
            return (
              <PermissionScopeCell
                labels={(item["labels"] || []) as Array<Label>}
                permission={item["permission"]}
                isBlock={isBlock}
              />
            );
          },
        },
      ]}
    />
  );
};

export default ApiKeyPermissionTable;
