import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Label from "Common/Models/DatabaseModels/Label";
import PermissionScope from "Common/Types/Database/AccessControl/PermissionScope";
import PermissionScopeNarrowing from "Common/Types/Database/AccessControl/PermissionScopeNarrowing";
import Permission, {
  isLimitedToLabels,
  isScopeApplicable,
} from "Common/Types/Permission";
import { PermissionHelper } from "Common/Types/PermissionHelper";
import type { ModelField } from "Common/UI/Components/Forms/ModelForm";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import type { RadioButton } from "Common/UI/Components/RadioButtons/GroupRadioButtons";
import SelectFormFields from "Common/UI/Types/SelectEntityField";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * HOW FAR A PERMISSION REACHES: THREE PLAIN ANSWERS.
 *
 * "Shouldnt this be two buttons ... to make it easier for people to
 * understand whats going on." (the maintainer, on a switch whose
 * description explained both of its modes)
 *
 * A team's permission and a custom role's permission are each given a
 * scope. The Scope field was a dropdown whose one description listed all
 * three answers ("all (recommended), the ones this team owns, or the ones
 * with certain labels"), so a reader had to open the list and match the
 * names back to the sentence - and two of the names were off: "Owned by
 * this team or its members", and "Restrict by labels (advanced)", an
 * answer that called itself advanced. The answers are now on screen, each
 * with one line under it, All first: what most teams want.
 *
 * WHOSE RESOURCES. The server reads an Owned permission as reaching what
 * the person acting owns, and what the team the permission is given to
 * owns - never what the person's other teams own (Server/Types/Database/
 * Permissions/OwnedScopePermission, getOwningTeamIds): a member of a team
 * that may change what it owns and of a team that may only view what it
 * owns changes the first team's incidents and only views the second's. A
 * custom role's Owned permission reaches what each team given the role
 * owns. The line under the answer says so.
 *
 * Only the words changed. The stored values are the PermissionScope values
 * they always were (All, Owned, Labels), so the API, Terraform and every
 * permission already given read and behave as before. Picking "Only
 * resources with certain labels" now asks for at least one label, as a
 * custom role's form already did: with none, the permission reached every
 * resource while its row said it was narrowed.
 *
 * One list for both forms and for both tables' Scope column, so an answer
 * reads the same wherever it is picked or shown. React-free, so App's
 * tests read it without rendering a page.
 *
 * FOLDED UNDER MORE FIELDS. All resources in the project is what most
 * teams want - its own line says "Recommended for most teams." - so the
 * Scope waits folded under the form's More fields line, as every rarely
 * changed setting does, and the Add a Role and Add a Permission dialogs
 * ask for the role or the permission alone ("it gives a lot of
 * information to the user", the maintainer, on Add a Role). Folded, the
 * line names Scope - and a row narrowed to owned resources or to labels
 * says so on the same line ("Scope: Only resources they own"), so Edit
 * never hides it. A labels answer left without a label opens the fold by
 * itself.
 *
 * ONE PERMISSION IS OFFERED THE ANSWERS THAT NARROW IT. A role reaches
 * records of many kinds, and each answer narrows some of them, so a role
 * is offered all three. One permission reaches one kind, and an answer
 * that narrows nothing of it would save a row that says "Only resources
 * they own" and reaches every resource. So Add Permission offers a Scope
 * for a permission a scope narrows (PermissionScopeNarrowing, held to the
 * server's rules) - Create Workflow as much as Read Workflow (issue
 * #5602) - with Owned where owners narrow it and labels where labels do,
 * and none for one no scope narrows (Create Team).
 *
 * A BLOCK IS NEVER OWNED. A block takes a permission away: everywhere, or
 * on the records carrying its labels (HeldPermissionsUtil, the server's
 * labelled blocks). The server reads no owners on a block, so a block
 * saved as "Only resources they own" took the permission away everywhere.
 * A block is offered All and, where labels narrow it, Labels.
 */

export const PERMISSION_SCOPE_FIELD_TITLE: string = translationKey("Scope");

export const PERMISSION_SCOPE_FIELD_DESCRIPTION: string = translationKey(
  "Which resources it reaches.",
);

/*
 * The answers' titles. All keeps the words it always had; the other two
 * say what they reach in plain words.
 */
export const PERMISSION_SCOPE_TITLES: Readonly<
  Record<PermissionScope, string>
> = {
  [PermissionScope.All]: translationKey("All resources in the project"),
  [PermissionScope.Owned]: translationKey("Only resources they own"),
  [PermissionScope.Labels]: translationKey(
    "Only resources with certain labels",
  ),
};

// One line under each answer: what picking it means.
export const PERMISSION_SCOPE_DESCRIPTIONS: Readonly<
  Record<PermissionScope, string>
> = {
  [PermissionScope.All]: translationKey("Recommended for most teams."),
  [PermissionScope.Owned]: translationKey(
    "Resources the person, or the team given this permission, owns.",
  ),
  [PermissionScope.Labels]: translationKey(
    "Resources that carry one of the labels you pick.",
  ),
};

// In the order the form offers them: the default first, the narrowest last.
export const PERMISSION_SCOPE_ANSWERS: ReadonlyArray<PermissionScope> = [
  PermissionScope.All,
  PermissionScope.Owned,
  PermissionScope.Labels,
];

/*
 * The Scope field's answers, each with its line: every answer, or the ones
 * `scopes` names, in the form's order whatever order they are named in.
 */
export const getPermissionScopeChoices: (
  scopes?: ReadonlyArray<PermissionScope>,
) => Array<RadioButton> = (
  scopes?: ReadonlyArray<PermissionScope>,
): Array<RadioButton> => {
  return PERMISSION_SCOPE_ANSWERS.filter((scope: PermissionScope): boolean => {
    return !scopes || scopes.includes(scope);
  }).map((scope: PermissionScope): RadioButton => {
    return {
      value: scope,
      title: PERMISSION_SCOPE_TITLES[scope],
      description: PERMISSION_SCOPE_DESCRIPTIONS[scope],
    };
  });
};

/*
 * The labels the third answer asks for. No line under it: the answer just
 * above says what they do ("Resources that carry one of the labels you
 * pick."), and the column's own sentence was written for the API.
 */
export const PERMISSION_LABELS_FIELD_TITLE: string = translationKey("Labels");

/*
 * The scope a row holds, as the tables show it. A row stored without one
 * reads as the column's default, All - as the server reads it.
 */
export const readPermissionScope: (value: unknown) => PermissionScope = (
  value: unknown,
): PermissionScope => {
  if (value === PermissionScope.Owned || value === PermissionScope.Labels) {
    return value;
  }

  return PermissionScope.All;
};

/*
 * What a Scope cell says: what the row reaches, as the server reads it. The
 * API and Terraform store what the forms do not offer, so the cell does not
 * follow the stored word:
 *
 *   - labels narrow a permission whatever its scope (isLimitedToLabels), so
 *     labels under All read as "Only resources with certain labels" - where
 *     its records carry labels (PermissionScopeNarrowing). Create Team saved
 *     with a label reaches the whole project. A role for the whole project
 *     is in no list, and is held to its labels unless its scope is All;
 *   - Owned narrows a permission whose records have owners, and then its
 *     owners alone do: its labels are not read, so they are not drawn;
 *   - a block reads its labels and no owners. One with labels takes nothing
 *     away but what carries them.
 */
export interface PermissionScopeCell {
  title: string;
  // The labels that narrow the row, drawn under the title.
  labels: Array<Label>;
}

export interface PermissionScopeRow {
  permission: unknown;
  // Whether the row takes the permission away.
  isBlock?: boolean | undefined;
  // None on an API key's row: a key owns nothing.
  scope?: unknown;
  labels?: Array<Label> | undefined | null;
}

// Whether labels narrow a permission that is given.
const isGivenByLabels: (
  row: PermissionScopeRow,
  labels: Array<Label>,
) => boolean = (row: PermissionScopeRow, labels: Array<Label>): boolean => {
  const permission: Permission = row.permission as Permission;

  return (
    isLimitedToLabels({
      permission: permission,
      labelIds: labels,
      scope: row.scope as PermissionScope | undefined,
    }) &&
    (!isScopeApplicable(permission) ||
      PermissionScopeNarrowing.isNarrowedByLabels(permission))
  );
};

export const getPermissionScopeCell: (
  row: PermissionScopeRow,
) => PermissionScopeCell = (row: PermissionScopeRow): PermissionScopeCell => {
  const labels: Array<Label> = row.labels || [];
  const isOwned: boolean =
    !row.isBlock &&
    readPermissionScope(row.scope) === PermissionScope.Owned &&
    PermissionScopeNarrowing.isNarrowedByOwners(row.permission as Permission);

  if (isOwned) {
    return {
      title: PERMISSION_SCOPE_TITLES[PermissionScope.Owned],
      labels: [],
    };
  }

  if (row.isBlock ? labels.length > 0 : isGivenByLabels(row, labels)) {
    return { title: PERMISSION_SCOPE_TITLES[PermissionScope.Labels], labels };
  }

  return { title: PERMISSION_SCOPE_TITLES[PermissionScope.All], labels: [] };
};

type ValuesRecord = Record<string, unknown>;

const asRecord: (values: unknown) => ValuesRecord = (
  values: unknown,
): ValuesRecord => {
  return values && typeof values === "object" ? (values as ValuesRecord) : {};
};

// Whether the form holds labels: a row stored with some, or labels just picked.
export const holdsPermissionLabels: (values: unknown) => boolean = (
  values: unknown,
): boolean => {
  const labels: unknown = asRecord(values)["labels"];

  return Array.isArray(labels) && labels.length > 0;
};

// Whether the form's answer is the third one: only resources with labels.
export const isLabelsScopePicked: (values: unknown) => boolean = (
  values: unknown,
): boolean => {
  return asRecord(values)["scope"] === PermissionScope.Labels;
};

/*
 * Whether the role (or permission) a form holds takes a scope, so the form
 * shows its Scope, folded under More fields: not before one is picked, and
 * not for the roles that reach the whole project by definition - Project
 * Owner, Project Admin, Settings and Billing (PermissionHelper.
 * isScopeApplicable). A team's and a custom role's Add Role ask this both
 * for the Scope field and for the room the role picker keeps under itself
 * while the Scope is not shown (RolePickerFormField.isMoreFieldsShownFor),
 * so the two always agree.
 */
export const isScopeShownFor: (permission: unknown) => boolean = (
  permission: unknown,
): boolean => {
  return (
    Boolean(permission) &&
    PermissionHelper.isScopeApplicable(permission as Permission)
  );
};

/*
 * Whether one permission a form holds takes a scope: one a scope narrows
 * (PermissionScopeNarrowing), which leaves out the roles that reach the
 * whole project by definition too. Add Permission asks this, a role's
 * isScopeShownFor.
 */
export const isScopeShownForPermission: (
  permission: unknown,
  options?: ScopesOptions,
) => boolean = (permission: unknown, options?: ScopesOptions): boolean => {
  return (
    isScopeShownFor(permission) &&
    PermissionScopeNarrowing.isNarrowedByAnyScope(permission as Permission, {
      isBlockPermission: Boolean(options?.isBlock),
    })
  );
};

export interface ScopesOptions {
  // A block takes a permission away, everywhere or by labels: never owned.
  isBlock?: boolean | undefined;
}

// What a block may be narrowed to, of `scopes`: never what its owners own.
const withoutOwnedOnBlock: (
  scopes: Array<PermissionScope>,
  options?: ScopesOptions,
) => Array<PermissionScope> = (
  scopes: Array<PermissionScope>,
  options?: ScopesOptions,
): Array<PermissionScope> => {
  return options?.isBlock
    ? scopes.filter((scope: PermissionScope): boolean => {
        return scope !== PermissionScope.Owned;
      })
    : scopes;
};

/*
 * The answers a role's Scope offers: all three - a role reaches records of
 * many kinds, and each answer narrows some of them - or, on a block, All
 * and Labels.
 */
export const getRoleScopes: (
  options?: ScopesOptions,
) => Array<PermissionScope> = (
  options?: ScopesOptions,
): Array<PermissionScope> => {
  return withoutOwnedOnBlock([...PERMISSION_SCOPE_ANSWERS], options);
};

/*
 * The answers one permission's Scope offers: All, then Owned where owners
 * narrow it and Labels where labels do (PermissionScopeNarrowing) - on a
 * block, never Owned, while permissions narrowed by labels on a block keep
 * Labels. All alone before a permission is picked.
 */
export const getPermissionScopes: (
  permission: unknown,
  options?: ScopesOptions,
) => Array<PermissionScope> = (
  permission: unknown,
  options?: ScopesOptions,
): Array<PermissionScope> => {
  if (!isScopeShownForPermission(permission, options)) {
    return [PermissionScope.All];
  }

  return PermissionScopeNarrowing.getScopes(permission as Permission, {
    isBlockPermission: Boolean(options?.isBlock),
  });
};

/*
 * The scope a form keeps when its permission changes to `permission`: the
 * one it holds, while that answer is still offered, else All - an answer
 * the new permission does not offer would narrow nothing of it.
 */
export const getScopeKeptOnPermissionChange: (data: {
  permission: unknown;
  heldScope: unknown;
  options?: ScopesOptions | undefined;
}) => PermissionScope = (data: {
  permission: unknown;
  heldScope: unknown;
  options?: ScopesOptions | undefined;
}): PermissionScope => {
  const scope: PermissionScope = readPermissionScope(data.heldScope);

  return getPermissionScopes(data.permission, data.options).includes(scope)
    ? scope
    : PermissionScope.All;
};

export interface PermissionScopeFieldsOptions<TEntity> {
  /*
   * Whether the permission the form holds takes a scope at all: some are
   * project-wide by definition (PermissionHelper.isScopeApplicable), and a
   * scope narrows nothing of some single permissions
   * (isScopeShownForPermission).
   */
  isScopeShown: (values: FormValues<TEntity>) => boolean;
  /*
   * The answers offered for what the form holds (getRoleScopes,
   * getPermissionScopes). Left out, all three.
   */
  getScopes?:
    | ((values: FormValues<TEntity>) => ReadonlyArray<PermissionScope>)
    | undefined;
}

/*
 * The answers the Scope field shows for what the form holds: the ones
 * offered, and the one the row holds when that is not among them - a row an
 * API or Terraform caller saved with it - so Edit never hides what the row
 * says.
 */
export const getOfferedPermissionScopeChoices: (data: {
  scopes: ReadonlyArray<PermissionScope>;
  heldScope: unknown;
}) => Array<RadioButton> = (data: {
  scopes: ReadonlyArray<PermissionScope>;
  heldScope: unknown;
}): Array<RadioButton> => {
  const held: PermissionScope | null =
    data.heldScope === PermissionScope.All ||
    data.heldScope === PermissionScope.Owned ||
    data.heldScope === PermissionScope.Labels
      ? data.heldScope
      : null;

  return getPermissionScopeChoices(
    held && !data.scopes.includes(held) ? [...data.scopes, held] : data.scopes,
  );
};

/**
 * The Scope choice and the labels it may ask for, for a team's permission
 * and a custom role's permission alike, folded under More fields.
 *
 * - Scope: the answers offered (getScopes; all three without it), All
 *   picked to start with. Picking All or "Only resources they own" clears
 *   the labels, which would otherwise be saved with the row and narrow it
 *   while the form hid them.
 * - Labels: asked for, and required, once "Only resources with certain
 *   labels" is picked. A row stored with labels under another scope (an
 *   API or Terraform caller can write one) shows them too, so the form
 *   never hides what narrows the row.
 */
export const getPermissionScopeFields: <TEntity extends BaseModel>(
  options: PermissionScopeFieldsOptions<TEntity>,
) => Array<ModelField<TEntity>> = <TEntity extends BaseModel>(
  options: PermissionScopeFieldsOptions<TEntity>,
): Array<ModelField<TEntity>> => {
  const isLabelsShown: (values: FormValues<TEntity>) => boolean = (
    values: FormValues<TEntity>,
  ): boolean => {
    return (
      options.isScopeShown(values) &&
      (isLabelsScopePicked(values) || holdsPermissionLabels(values))
    );
  };

  // One fold for both: the line names the Scope, and the labels once asked.
  const moreFields: FormFieldCollapsibleSection<TEntity> =
    getAdvancedFormSection<TEntity>();

  return [
    {
      field: { scope: true } as unknown as SelectFormFields<TEntity>,
      title: PERMISSION_SCOPE_FIELD_TITLE,
      description: PERMISSION_SCOPE_FIELD_DESCRIPTION,
      fieldType: FormFieldSchemaType.RadioButton,
      radioButtonOptions: getPermissionScopeChoices(),
      getRadioButtonOptions: options.getScopes
        ? (values: FormValues<TEntity>): Array<RadioButton> => {
            return getOfferedPermissionScopeChoices({
              scopes: options.getScopes!(values),
              heldScope: asRecord(values)["scope"],
            });
          }
        : undefined,
      defaultValue: PermissionScope.All,
      required: true,
      dataTestId: "permission-scope",
      showIf: options.isScopeShown,
      collapsibleSection: moreFields,
      onChange: (
        value: unknown,
        currentValues: FormValues<TEntity>,
        setNewFormValues: (values: FormValues<TEntity>) => void,
      ): void => {
        if (value === PermissionScope.Labels) {
          return;
        }

        if (!holdsPermissionLabels(currentValues)) {
          return;
        }

        setNewFormValues({
          ...(currentValues as ValuesRecord),
          labels: [],
        } as unknown as FormValues<TEntity>);
      },
    },
    {
      field: { labels: true } as unknown as SelectFormFields<TEntity>,
      title: PERMISSION_LABELS_FIELD_TITLE,
      hideColumnDescription: true,
      fieldType: FormFieldSchemaType.MultiSelectDropdown,
      dropdownModal: {
        type: Label,
        labelField: "name",
        valueField: "_id",
      },
      placeholder: "Select labels",
      showIf: isLabelsShown,
      collapsibleSection: moreFields,
      required: (values: FormValues<TEntity>): boolean => {
        return options.isScopeShown(values) && isLabelsScopePicked(values);
      },
    },
  ];
};
