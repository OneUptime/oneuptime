import SelectFormFields from "../../../Types/SelectEntityField";
import {
  CategoryCheckboxOption,
  CheckboxCategory,
} from "../../CategoryCheckbox/CategoryCheckboxTypes";
import {
  CardSelectCatalog,
  CardSelectOption,
  CardSelectOptionGroup,
} from "../../CardSelect/CardSelect";
import { DropdownOption, DropdownOptionGroup } from "../../Dropdown/Dropdown";
import type { DropdownChange } from "../../Dropdown/DropdownChange";
import { BulkAddedLabel } from "../../EntityDropdown/EntityDropdown";
import type { EntityQuickCreateConfig } from "../../EntityDropdown/QuickCreateConfig";
import { RadioButton } from "../../RadioButtons/GroupRadioButtons";
import FormFieldSchemaType from "./FormFieldSchemaType";
import type { FilePickerHint } from "../../FilePicker/FilePickerLayout";
import FormValues from "./FormValues";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../../../Types/API/Route";
import URL from "../../../../Types/API/URL";
import MimeType from "../../../../Types/File/MimeType";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import type { CodeEditorActions } from "../../CodeEditor/CodeEditor";
import type { PeoplePickerFieldConfig } from "../../PeoplePicker/PeoplePickerTypes";
import type { TemplateVariableGroups } from "../../../../Types/Template/TemplateVariable";
import type { FoldedSectionVariant } from "../../FoldedSection/FoldedSectionVariant";
import type IconProp from "../../../../Types/Icon/IconProp";
import type GlossaryTerm from "../../../../Types/Docs/GlossaryTerm";
import type {
  PluralTemplate,
  Translator,
} from "../../../Utils/TranslateTemplate";
import { ReactElement, ReactNode } from "react";

export enum FormFieldStyleType {
  Default = "Default",
  Heading = "Heading",
  DividerBelow = "DividerBelow",
}

export interface FormFieldSideLink {
  text: string;
  url: Route | URL;
  openLinkInNewTab?: boolean;
}

export interface CustomElementProps {
  error?: string | undefined;
  tabIndex?: number | undefined;
  onChange?: ((value: any) => void) | undefined;
  onBlur?: () => void;
  initialValue?: any;
  /*
   * The field's placeholder as written, in English: looked up where it is
   * drawn, once. Input, TextArea, Dropdown and the other controls do that
   * for a placeholder they are given.
   */
  placeholder?: string | undefined;
  /*
   * The field's placeholder is in the reader's words already (Field's
   * isPlaceholderTranslated): a control handed it draws it as given.
   */
  isPlaceholderTranslated?: boolean | undefined;
  /*
   * The id of the field's label, so a custom control can be named by it the
   * way a native input is by <label for>.
   */
  ariaLabelledby?: string | undefined;
  /*
   * The id of the field's help under its label, when it has one, so a
   * custom control can be described by it (aria-describedby) as the
   * product's own controls are.
   */
  ariaDescribedby?: string | undefined;
  /*
   * Submits the form, as Enter in one of the form's text boxes does: for a
   * custom control drawn as a text box (an invitation's email box, which
   * suggests people as it is typed in), so Enter there still invites.
   */
  onEnterPress?: (() => void) | undefined;
}

export interface CategoryCheckboxProps {
  categories: Array<CheckboxCategory>;
  options: Array<CategoryCheckboxOption>;
}

/*
 * What a field's footer (getFooterElement) can do to the field it is drawn
 * under.
 */
export interface FieldFooterProps {
  /*
   * Sets the field's value the way picking it in the field would: the
   * field's onChange is called first - for a dropdown, with what the pick
   * changed as the field's options name it (DropdownChange) - then the value
   * is stored, and the form counts it as the user's own edit. For a footer
   * that offers one-click picks, such as the status pages that show a
   * maintenance event's monitors, suggested under its status page picker.
   * Nothing is set until the footer calls it.
   */
  setValue: (value: any) => void;
}

/*
 * What an edit form hands a write-only field that draws itself there
 * (Field.drawWriteOnlyOnEdit).
 */
export interface WriteOnlyFieldOnEdit<TEntity> {
  // The field as a new record asks for it, and as the edit draws it.
  asked: Field<TEntity>;
  field: Field<TEntity>;
  // Whether blank keeps what is stored, or nothing is (hasNothingStoredWhenEditing).
  keepsStoredValue: boolean;
  // What the record holds, as the edit read it.
  getStoredValues: () => FormValues<TEntity>;
  translator: Translator;
}

/*
 * A folded group of fields inside a form (or inside one step of it): a
 * header the user opens to reach them. Every field that should be in the
 * group carries the same section (same id), and the fields must be next to
 * each other in the list - BasicForm folds consecutive fields that share an
 * id into one section. For the usual case, rarely needed options under
 * "Advanced", use getAdvancedFormSection (Forms/Utils/AdvancedFormSection)
 * rather than writing one.
 *
 * A folded section says "Configured" on its header while anything in it is
 * set, and opens by itself when a field in it fails validation.
 */
export interface FormFieldCollapsibleSection<TEntity> {
  id: string;
  title: string;
  description?: string | undefined;
  /*
   * Whether anything in the section is set. Left out, the section works it
   * out from its own fields: one of them holding a value other than empty
   * or its default (isFormSectionConfigured).
   */
  isConfigured?: ((values: FormValues<TEntity>) => boolean) | undefined;
  /*
   * Whether the section starts open when it is configured as the form
   * opens - an edit form, or a default that fills a field in. True when left
   * out: a section of details someone wrote opens to show them. A More
   * fields section (getAdvancedFormSection) sets it to false: it always
   * starts folded, and its header shows what is set instead.
   */
  openWhenConfigured?: boolean | undefined;
  /*
   * Folded, the header lists the fields the section holds by name, the set
   * ones with what they are set to - "More fields · Declared At, Initial
   * State: Identified, Labels: 2". For a section whose title does not say
   * what is in it: More fields. Left out, a folded header shows only the
   * fields that are set (FoldedSection).
   */
  listFieldsWhileFolded?: boolean | undefined;
  /*
   * How the fold is drawn (FoldedSection): "card" when left out - a framed
   * block with its title, for a section named for what it holds - or "line",
   * one quiet line that opens the fields in place, for More fields
   * (getAdvancedFormSection).
   */
  variant?: FoldedSectionVariant | undefined;
  /*
   * A card's icon, in a tile before its title (the status page's
   * Preferences: IconProp.Bell). A line has none.
   */
  icon?: IconProp | undefined;
  /*
   * What the folded fields are set to, in plain words, shown under the
   * title while the section is folded - so the form says what will happen
   * without being opened, and a section whose defaults are right for most
   * people can stay folded ("Subscribers of the event's status pages are
   * notified when it is scheduled, when it starts and when it ends.").
   * Worked out from the form's values as they are now, so it follows what
   * is ticked. Whole English sentences: each is looked up in the
   * translations on its own (keep them in translationKey() so the string
   * extractor finds them). Drawn under what the section lists; a section
   * that does not list its fields shows it in place of the chips of what is
   * set, since the sentences already say it.
   */
  getSummary?:
    | ((values: FormValues<TEntity>) => Array<string> | undefined)
    | undefined;
  /*
   * The line drawn in place of the summary sentences - on the folded header
   * and on the review step - when what is true depends on more than the
   * form's values: what the server says of the status pages picked, say,
   * which a component asks for (Create Announcement's Schedule &
   * Notifications, #9775). getSummary still decides whether the section has
   * a line at all, and is what the element says until it knows better: the
   * element is drawn only where those sentences would be.
   */
  getSummaryElement?:
    | ((values: FormValues<TEntity>) => ReactElement | undefined)
    | undefined;
}

export default interface Field<TEntity> {
  name?: string; // form field name, should be unique in thr form. If not provided, the field will be auto generated.
  title?: string;
  description?: string | ReactElement;
  field?: SelectFormFields<TEntity> | undefined;
  /*
   * In English. FormField hands it over as written, and the control that
   * draws it looks it up in the reader's language, once (#7663). A
   * placeholder handed to a control anywhere else - a page's own Input,
   * Dropdown or picker - is English for the same reason.
   *
   * Some placeholders cannot be handed over in English: a sentence the page
   * builds around a value ("Select {{axis}}", with translateTemplate or
   * translatePlural), or a front end's own keyed text (t("pages.…") in the
   * Admin Dashboard, Accounts and the status pages). The page puts those in
   * the reader's words and says so, isPlaceholderTranslated, and the control
   * draws them as given. Looked up a second time, a translation that is
   * itself an English key read as another word: Spanish says "Red" for
   * "Network", and "Rojo" for "Red" (#7682).
   */
  placeholder?: string;
  /*
   * The placeholder is in the reader's words already (see placeholder): the
   * control draws it as given. Every control FormField draws honours it.
   */
  isPlaceholderTranslated?: boolean | undefined;
  showEvenIfPermissionDoesNotExist?: boolean; // show this field even if user does not have permissions to view.
  disabled?: boolean;
  stepId?: string | undefined;
  required?: boolean | ((item: FormValues<TEntity>) => boolean) | undefined;
  dropdownOptions?: Array<DropdownOption | DropdownOptionGroup> | undefined;
  cardSelectOptions?:
    | Array<CardSelectOption | CardSelectOptionGroup>
    | undefined;
  cardSelectSingleColumn?: boolean | undefined;
  /*
   * At most this many cards side by side (CardSelect maxColumns); three
   * when left out. A choice whose cards carry a line each reads better two
   * to a row in a dialog, where three columns squeeze every line to a few
   * words.
   */
  cardSelectMaxColumns?: 2 | 3 | undefined;
  /*
   * "list" draws the choices as ruled rows of one panel (CardSelect
   * layout): for a short choice in a dialog's column, where cards side by
   * side squeeze each line and leave rows of uneven height.
   */
  cardSelectLayout?: "grid" | "list" | undefined;
  /*
   * Give the card picker a search box, and lay a big catalog out as compact
   * rows with its common choices first and the rest behind a More button,
   * shrinking to the choice made with a Change button (CardSelectCatalog).
   * Both are opt in: a picker with a handful of cards reads fine as a plain
   * grid, and turning them on there would only add chrome.
   */
  cardSelectSearchable?: boolean | undefined;
  cardSelectSearchPlaceholder?: string | undefined;
  /*
   * The line under the search box while nothing is typed (CardSelect
   * searchHint): worded for monitor types unless the field says otherwise.
   */
  cardSelectSearchHint?: PluralTemplate | undefined;
  cardSelectCatalog?: CardSelectCatalog | undefined;
  fetchDropdownOptions?:
    | ((
        item: FormValues<TEntity>,
      ) => Promise<Array<DropdownOption | DropdownOptionGroup>>)
    | undefined;
  /*
   * What a dropdown's open list says when it has nothing to pick at all, in
   * English (a translationKey), looked up where it is drawn: what is missing
   * and how to add one - an auto import rule's Monitor Template says which
   * templates it lists and where to create one (issue #9510). Left out, the
   * list says "No options available". A search that matches nothing still
   * says "No matches found".
   */
  noOptionsText?: string | undefined;
  showHorizontalRuleBelow?: boolean | undefined;
  showHorizontalRuleAbove?: boolean | undefined;
  /*
   * The model a dropdown lists. ModelForm fetches it with its colour column,
   * so a state, severity or monitor status shows its colour before its name
   * (Field.fetchDropdownOptions, when a field has one, keeps those colours).
   */
  dropdownModal?: {
    type: DatabaseBaseModelType;
    labelField: string;
    valueField: string;
    /*
     * The order to list the options in, by columns of the dropdown's model -
     * `{ order: SortOrder.Ascending }` lists states in the order an incident
     * moves through them. Unset, the list comes in the server's default
     * order (newest first).
     */
    sort?: { [columnName: string]: SortOrder } | undefined;
    /*
     * Only the rows of the dropdown's model that match this, by its columns
     * - `{ isVerified: true }` lists only the domains a project has verified.
     * Both the list the form fetches and the dropdown's own search are
     * narrowed by it. Unset, every row the reader may see is listed.
     */
    query?: Record<string, unknown> | undefined;
    /*
     * What the open list says when the project has none to pick: a
     * translation key naming what is missing, such as "No MCP servers are
     * added yet." Unset, "Nothing to pick yet." (EntityDropdownEmptyList).
     */
    emptyListText?: string | undefined;
    /*
     * What a value the field holds reads as once reading it by its id found
     * no such record - a monitor a form's settings name, deleted since: a
     * translation key, drawn as a muted chip that can be removed
     * (EntityDropdown's notFoundLabel). Unset, such a value shows its id, as
     * before: a field whose values the database keeps whole has none.
     */
    notFoundLabel?: string | undefined;
    /*
     * For a field that holds another column than the record's id
     * (valueField): what else names one record by it, and the columns the
     * search looks in, and one drawn beside each option's name
     * (EntityDropdown's heldValueQuery, searchFields and descriptionField).
     * Unset, as before.
     */
    heldValueQuery?: Record<string, unknown> | undefined;
    searchFields?: Array<string> | undefined;
    descriptionField?: string | undefined;
    extraSelect?: Record<string, unknown> | undefined;
    formatOption?:
      | ((option: DropdownOption, record: BaseModel) => DropdownOption)
      | undefined;
    /*
     * Which of the listed records are offered, by what the form holds so
     * far: a state that is only for some labels is, once the form's Labels
     * include one of them (issue #13775). The record the field holds stays
     * in its list whatever this says of it. For a list short enough to come
     * whole, as a project's states do: what it leaves out of a page is not
     * made up for from the next. Unset, every record listed is offered.
     */
    isOptionOffered?:
      | ((option: DropdownOption, values: FormValues<TEntity>) => boolean)
      | undefined;
    /*
     * Allow creating a new related record inline from the dropdown menu
     * without abandoning the form. Enabled automatically on high-frequency
     * models (Label, Team, MonitorGroup, OnCallDutyPolicy) when the user has
     * create permission and no query narrows the list; pass false to opt out
     * or true / EntityQuickCreateConfig to enable or customize it on any model.
     */
    allowQuickCreate?: boolean | EntityQuickCreateConfig | undefined;
  };
  /*
   * Entity dropdowns can bulk-add every entry carrying a label. That is a
   * one-time expansion and the label is not part of the field's value, so a
   * form that needs to know which label a selection came from asks for it
   * here.
   */
  onLabelsBulkAdded?: ((labels: Array<BulkAddedLabel>) => void) | undefined;
  selectByAccessControlProps?: {
    categoryCheckboxProps: CategoryCheckboxProps;
    accessControlColumnTitle: string;
  };
  /*
   * The same "Select items by {{column}}" link, its list read when it is
   * pressed (#12413): every record under its labels, as the form used to
   * read before it drew. ModelForm sets it on a multi-select of records
   * that carry labels; its dialog draws the list's skeleton until the list
   * is read. A failure to read it throws an Error whose message is said.
   */
  selectByAccessControlLoader?:
    | {
        accessControlColumnTitle: string;
        loadCategoryCheckboxProps: () => Promise<CategoryCheckboxProps>;
      }
    | undefined;
  fileTypes?: Array<MimeType> | undefined;
  /*
   * File and ImageFile fields: the largest file the field takes, in bytes,
   * when it is less than the 10 MB every upload is held to. The picker says
   * so, and refuses a larger file before uploading it.
   */
  maxFileSizeInBytes?: number | undefined;
  /*
   * MultipleFiles fields: the most files the field holds. The picker says
   * so, and takes no more.
   */
  maxFiles?: number | undefined;
  /*
   * File and MultipleFiles fields: what the picker says it takes, in place
   * of its list of types, for a field that takes many kinds of file - for
   * a MultipleFiles field, a plural whose {{count}} is its maxFiles.
   */
  fileHint?: FilePickerHint | undefined;
  /*
   * File and MultipleFiles fields: keep the files in the browser rather than
   * uploading them, so the field's value is the files themselves, bytes and
   * all - for a page with nobody signed in to upload as (a public form, which
   * sends them with its answers).
   */
  keepFilesInBrowser?: boolean | undefined;
  sideLink?: FormFieldSideLink | undefined;
  /*
   * The Glossary term the field's title names ("Criteria", "Probes"): the
   * title is drawn as a defined term (Glossary/DefinedTerm), and hovering,
   * focusing or tapping it shows what the word means, from the docs'
   * Glossary in the reader's language. For the field where a page first
   * uses a word people trip on - at most three marked words on a page, each
   * once (the Dashboard's GlossaryTermsPerPage guard).
   */
  glossaryTerm?: GlossaryTerm | undefined;
  validation?: {
    minLength?: number | undefined;
    maxLength?: number | undefined;
    toMatchField?: keyof TEntity | undefined;
    noSpaces?: boolean | undefined;
    noSpecialCharacters?: boolean;
    noNumbers?: boolean | undefined;
    minValue?: number | undefined;
    maxValue?: number | undefined;
    dateShouldBeInTheFuture?: boolean | undefined;
  };
  customValidation?:
    | ((values: FormValues<TEntity>) => string | null)
    | undefined;
  styleType?: FormFieldStyleType | undefined;
  showIf?: ((item: FormValues<TEntity>) => boolean) | undefined;
  /**
   * For a JSON field: judge its contents by JSON5's rules rather than JSON's.
   * Set it where the code that eventually reads this value uses
   * JSONFunctions.parse, so validation cannot reject a value that would have
   * been read back perfectly well.
   */
  allowJSON5?: boolean | undefined;
  /*
   * For a JSON, HTML, CSS or JavaScript field: more buttons for its code
   * editor's toolbar, such as the workflow builder's "Insert value".
   */
  codeEditorToolbarActions?:
    | ((editor: CodeEditorActions) => ReactNode)
    | undefined;
  /*
   * Called with the new value before the form stores it. currentFormValues
   * are the values as they were; setNewFormValues replaces them all (spread
   * currentFormValues into what you hand it), and the new value is stored
   * on top. For a Dropdown or MultiSelectDropdown field, change says what
   * the pick was as the list showed it - the options picked now and before,
   * with their labels - so a field can fill in a name after what was picked
   * without a request of its own (a status page resource's display name
   * follows its monitor: StatusPageResourceFormFields). A PeoplePicker field
   * says the same of its people and teams, each labelled with its name (an
   * owner rule is named after its owners: Dashboard Utils/Form/
   * ResourceRuleForm).
   */
  onChange?:
    | ((
        value: any,
        currentFormValues: FormValues<TEntity>,
        setNewFormValues: (currentFormValues: FormValues<TEntity>) => void,
        change?: DropdownChange | undefined,
      ) => void)
    | undefined;
  fieldType?: FormFieldSchemaType;
  overrideFieldKey?: string;
  defaultValue?: boolean | string | Date | number | undefined;
  /*
   * An edit form starts this field on its defaultValue when the record
   * holds nothing for it (null, or text of only spaces), not only when it
   * holds no key at all: the server's one settings row, whose SMTP port is
   * empty on a fresh server, starts on 587 rather than an empty box that
   * looks filled in by its placeholder (#6875), and its From Name, "" on a
   * fresh server, on the product's name (#8183). A value the record holds
   * is kept.
   */
  startsOnDefaultWhenEmpty?: boolean | undefined;
  getDefaultValue?:
    | ((item: FormValues<TEntity>) => boolean | string | Date | number)
    | undefined;
  /*
   * For a field whose default follows other fields - an OIDC discovery URL
   * made from the issuer, a description made from the provider's name -
   * whether the value it holds now is that default. Such a value is not
   * one the user chose, so a folded section does not show it as set, and a
   * review step does not list it (isFormFieldValueSet).
   */
  isAtDefault?: ((values: FormValues<TEntity>) => boolean) | undefined;
  /*
   * For a custom element that keeps what it edits in other form values - a
   * switch and its minutes in two of a rule's columns, a line about an old
   * setting the record still holds - what it is set to, worked out from
   * those values: the element's own form value says nothing of it. Null
   * while it holds nothing of the user's; otherwise what its chip on a
   * folded section's header says after its name, already in the reader's
   * language ("30 minutes"), or "" for the name alone. A folded section and
   * a review step read it in place of the field's own value and default:
   * whether the field is set and what its chip says (isFormFieldValueSet,
   * getFoldedFieldValue), and what its review row shows (FormSummary, which
   * reads "" as Configured). isAtDefault is not asked.
   */
  getFoldedValue?: ((values: FormValues<TEntity>) => string | null) | undefined;
  /*
   * Whether a folded section's header names this field now. Left out, it is
   * always named, set or not. For a field whose title reads as a statement -
   * "Run them every time" - and would read as in force when named unset
   * beside the set ones (getFoldedFormFieldItems).
   */
  isListedWhileFolded?: ((values: FormValues<TEntity>) => boolean) | undefined;
  /*
   * The default of the column the field writes, as its model declares it -
   * filled in by ModelForm, on Create and Edit alike, for a field that names
   * no default of its own (Utils/CreateFormDefaults). Not a value the field
   * starts with: an Edit form shows the record as it is. It is what a folded
   * section compares with, so a switch that is on because its column starts
   * on is not shown as set, and one turned off is (isFormFieldValueSet).
   */
  columnDefaultValue?: boolean | string | number | undefined;
  radioButtonOptions?: Array<RadioButton>;
  /*
   * The answers a radio field offers for the values the form holds, when
   * they depend on another field: a permission's Scope offers only the
   * answers that narrow the permission picked. Each is one of
   * radioButtonOptions, which stays the field's whole list - its defaults
   * are checked against it, and a folded section names the answer from it.
   */
  getRadioButtonOptions?:
    | ((values: FormValues<TEntity>) => Array<RadioButton>)
    | undefined;
  footerElement?: ReactElement | undefined;
  /*
   * Drawn under the field, from the form's values as they are now. error is
   * the field's validation error once it has been touched. footer lets it
   * set the field's value (FieldFooterProps); BasicForm always hands it in.
   */
  getFooterElement?: (
    values: FormValues<TEntity>,
    error?: string,
    footer?: FieldFooterProps,
  ) => ReactElement | undefined;
  // For Input fields: render errors in the footer linked by ariaDescribedby.
  errorMessageInFooter?: boolean | undefined;
  id?: string | undefined;
  getCustomElement?: (
    values: FormValues<TEntity>,
    props: CustomElementProps,
  ) => ReactElement | undefined; // custom element to render instead of the elements in the form.
  /*
   * The custom element draws the field's title and help itself, the way a
   * switch field does - beside its control rather than above it. FormField
   * leaves out the label it would draw over the element, and the gap under
   * that label, and hands the element no ariaLabelledby to a label that is
   * not there.
   */
  customElementDrawsOwnLabel?: boolean | undefined;
  categoryCheckboxProps?: CategoryCheckboxProps | undefined; // props for the category checkbox component. If fieldType is CategoryCheckbox, this prop is required.
  /*
   * For a PeoplePicker field: the kinds of record it offers (people, teams),
   * in the order its search list shows them, and the form value each kind's
   * picks are kept in. One picker can so stand in for an "owner users" and an
   * "owner teams" dropdown and save exactly what they saved: ModelForm saves
   * a value that is a column of its model as that column, and sends any
   * other as misc data. The field's own key names it in the form only (use
   * formOnly). OwnersFormField.ts builds the owners one.
   */
  peoplePicker?: PeoplePickerFieldConfig | undefined;
  dataTestId?: string | undefined;
  autoComplete?: string | undefined;
  /*
   * A Password field that holds the person's own password, on a page where
   * they sign in, sign up or change it. Set it together with the matching
   * autoComplete ("current-password" to sign in, "new-password" to set one)
   * so password managers fill and save it. Every other Password and
   * EncryptedText field holds a secret the product stores for something else,
   * and is kept away from password managers (see Input).
   */
  isOwnCredential?: boolean | undefined;
  ariaDescribedby?: string | undefined;

  /*
   * Whether an error the server refused the form with is about this field,
   * handed the server's message as it came: a promo code that does not
   * apply, a name another project already has. The form shows the message
   * under the field instead of above the form - the folded section the
   * field is in opens, the form moves to the field's step and brings the
   * field into view - until the field is changed (BasicForm). Read the
   * message with indexOf or a linear pattern: it is the server's words.
   */
  ownsServerError?: ((message: string) => boolean) | undefined;

  // set this to true if you want to show this field in the form even when the form is in edit mode.
  doNotShowWhenEditing?: boolean | undefined;
  doNotShowWhenCreating?: boolean | undefined;

  /*
   * `required` applies to a Create form only: on an Edit form the field is
   * optional. For what a new record must have but an older one may lack - a
   * label or owner rule must add something when it is made, yet a rule saved
   * before the form asked can still be renamed or switched off
   * (Dashboard Utils/Form/ResourceRuleForm). Read by ModelForm, which knows
   * whether it creates or edits; a BasicForm used on its own ignores it.
   */
  doNotRequireWhenEditing?: boolean | undefined;

  /*
   * A write-only column with nothing stored to keep on this edit: an OpenStack cloud moving
   * from its agent to a probe has no credential saved. An edit normally leaves such a field
   * optional, because blank keeps what is stored. With nothing stored blank would keep
   * nothing, so it is asked for as on a new record (ModelForm). Its value is still never read
   * back.
   *
   * Or a function of what the record holds, as the edit read it, for a column only some
   * records keep a value in: a custom domain's private key is stored only once the domain
   * serves its own certificate, so one on the free certificate is asked for the key when it
   * is switched to its own (CustomDomainCertificateFields), and one that serves it already
   * keeps the stored key when the field is left blank. ModelForm decides before the form is
   * drawn, from the record it read; a form that reads no record hands it its initialValues.
   */
  hasNothingStoredWhenEditing?:
    | boolean
    | ((storedValues: FormValues<TEntity>) => boolean)
    | undefined;

  /*
   * The fields an edit draws in place of a write-only one: a saved credential
   * is asked for again once the address it was entered for changes
   * (Forms/Utils/SavedCredentialField). ModelForm asks it, which reads the
   * record. A method, so that a page can still share the fields of one model
   * with another's form.
   */
  drawWriteOnlyOnEdit?(
    data: WriteOnlyFieldOnEdit<TEntity>,
  ): Array<Field<TEntity>>;

  /*
   * Whether a write-only field left blank removes what is stored rather than
   * keeps it, by the form's values as they are saved. Where several fields
   * are drawn for one column, each has to say so.
   */
  doesBlankRemoveStoredValue?:
    | ((values: FormValues<TEntity>) => boolean)
    | undefined;

  /*
   * The field only drives the form: it fills in, or edits a part of,
   * fields that are saved, and its own value is never sent. ModelForm
   * leaves it out of the request's misc data, where the value of a field
   * with an overrideFieldKey otherwise goes. Examples: the identity
   * provider picker that fills in an OAuth 2.0 variable's token URL, and
   * the Destination step that edits a part of a workspace notification
   * rule.
   */
  formOnly?: boolean | undefined;

  //
  jsonKeysForDictionary?: Array<string> | undefined;
  isLoadingDictionaryKeys?: boolean | undefined;
  dictionaryValueSuggestions?: Record<string, Array<string>> | undefined;
  loadingDictionaryValueKeys?: Array<string> | undefined;
  onDictionaryKeySelected?: ((key: string) => void) | undefined;
  dictionaryEnableOperators?: boolean | undefined;

  hideOptionalLabel?: boolean | undefined;

  /*
   * Draw no line under the field's title in place of its column's
   * description. A field with no description of its own shows its column's
   * (BasicModelForm), which is written for the API and, on a choice whose
   * answers each say what they mean, says it all again: a reminder rule's
   * "Stop Reminders When" had a sentence about both answers above the
   * answers' own lines. Also for a form-only field, whose column only
   * stands in for its permissions, and for a column whose description only
   * says its title again ("Title of this incident" under Title).
   */
  hideColumnDescription?: boolean | undefined;

  /*
   * Spell check configuration (primarily for Markdown and text fields)
   * Default: false (spell check enabled). Set to true to disable spell check.
   */
  disableSpellCheck?: boolean | undefined;

  /*
   * For a Text or LongText field whose value reads left to right in every
   * language - a list of phone numbers, an email address or a phone number:
   * the box reads left to right on a page read right to left too, as a
   * Phone or URL field does (Input), its example with it. A list's example
   * "+14155550123, +447700900123", drawn the page's way, put each "+" after
   * its digits on a Persian or Arabic page (#7180).
   */
  readsLeftToRight?: boolean | undefined;

  /*
   * The placeholder is an identifier a program reads, not words: an OIDC
   * claim's name ("email", "name"), the scopes sign-in asks for ("openid
   * email profile"), an OpenStack domain's name or ID ("Default",
   * "default"). Drawn as given, never looked up, as a product's name
   * is (isTitleProductName): the identity provider sends the claim under
   * exactly that name, and a name that is interface text too would
   * otherwise be shown as that text's translation - "email" read "E-Mail"
   * in German, and an admin who typed what the placeholder showed broke
   * sign-in (#7625). For a field Input draws (Text, URL, Email and the
   * like).
   */
  isPlaceholderIdentifier?: boolean | undefined;

  /*
   * For a LongText field: start a few lines tall and grow with what is typed,
   * up to a limit where it scrolls, rather than sitting at a fixed six lines.
   * Suits values that are usually a line or two but sometimes run to
   * paragraphs, such as a workflow step's message or prompt.
   */
  autoGrow?: boolean | undefined;

  /*
   * For a Markdown field: whether its editor uploads pasted, dropped and
   * picked images. Default: true. Uploading needs a signed-in user, so a
   * form that people without a OneUptime account fill in sets this to false
   * -- the Image button is hidden and image files are ignored.
   */
  allowImageUpload?: boolean | undefined;

  /*
   * The {{variables}} this field's value can use, when the value is a
   * template: a note template, an SLA reminder, a subscriber notification.
   * The field then shows them collapsed under its input, as cards that each
   * add their variable where the cursor is, and typing "{{" in the field
   * opens them under the cursor. A Markdown field's toolbar, and a code
   * field's, also get an Insert variable button.
   *
   * Works for Markdown, Text, LongText and the code fields (HTML, CSS,
   * JavaScript, JSON). A function is given the form's values, for variables
   * that depend on another field (a subscriber template's event type).
   * Don't also list the variables in the description: this is where they go.
   */
  templateVariables?:
    | TemplateVariableGroups
    | ((values: FormValues<TEntity>) => TemplateVariableGroups)
    | undefined;
  // What the variables are filled with: the first line of the open list.
  templateVariablesDescription?: string | ReactElement | undefined;
  // More for the open variables list, after the variables (a panel of its own).
  getTemplateVariablesFooter?:
    | ((values: FormValues<TEntity>) => ReactElement | undefined)
    | undefined;

  /*
   * The field's row on the review step (FormSummary). Like a footer, it is
   * handed what it can do to its field (FieldFooterProps): a review that
   * warns about the value can offer its one-click fix right there - "This
   * event will not appear on any status page", with the pages that list its
   * monitors to add. Drawn outside a form, it is handed nothing.
   */
  getSummaryElement?: (
    item: FormValues<TEntity>,
    footer?: FieldFooterProps,
  ) => ReactElement | undefined;

  /*
   * Listed on the review step (FormSummary) whatever it holds, even while it
   * is folded into a collapsible section. A folded field is reviewed only
   * when it holds something of the user's (isListedInFormSummary), which
   * suits the options nobody touched; a default whose consequence should be
   * read before saving says so here. Declare Incident's Notify Status Page
   * Subscribers starts ticked under More fields, and its review row says who
   * will be emailed and previews what they will be sent. A field its showIf
   * hides is still left out, and a section reviewed by its own summary line
   * (FormFieldCollapsibleSection.getSummary) still stands in for its fields.
   */
  alwaysInSummary?: boolean | undefined;

  // If true, this field will span the full row in multi-column layouts.
  spanFullRow?: boolean | undefined;

  /*
   * Optional section header rendered above this field. Use to group related
   * fields together within a single form step. Renders a small heading and
   * an optional description, separated from the previous fields by a divider.
   */
  sectionTitle?: string | undefined;
  sectionDescription?: string | ReactElement | undefined;

  // If true, a password field renders an accessible show/hide visibility toggle.
  showPasswordToggle?: boolean | undefined;

  /*
   * Explicit focus control for a field. When omitted, FormField autofocuses
   * the first field unless disableAutofocus is set on the form.
   */
  autoFocus?: boolean | undefined;

  // Consecutive visible fields with the same id share one collapsible section.
  collapsibleSection?: FormFieldCollapsibleSection<TEntity> | undefined;
}
