import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * The wiring half of issue #3377.
 *
 * DiscoveryScanFormValidation.test.ts (in App/Tests) proves the validators
 * themselves are right, and BasicFormStepValidation.test.tsx proves a wizard
 * step refuses to turn while its own field has an error. Neither proves the
 * Discovery page actually HANGS those validators off the right fields, on the
 * right steps — and that is the part a refactor drops silently: removing
 * `customValidation` from a field object is type-safe, render-safe, and puts
 * the form straight back to accepting a phone number as a scan target.
 *
 * The page is one big ModelTable call and its fields are configuration passed
 * as props, so the table is mocked to capture them and the captured functions
 * are then exercised directly — the same approach
 * SecurityEventsDetectionRulesPage.test.tsx uses.
 */

type CapturedFormField = {
  field: Record<string, boolean>;
  title: string;
  stepId?: string | undefined;
  required?: boolean | undefined;
  placeholder?: string | undefined;
  /*
   * Captured for BOTH changes, which is why it is typed as the enum rather
   * than as a string.
   *
   * Issue #3458: the SNMP step's single field is a CustomComponent rather than
   * an input — see the SNMP describe blocks below. A field that keeps the key
   * but loses the schema type renders as a text box over a jsonb column, which
   * types cleanly and saves a string.
   *
   * Issue #3445: the scan's METHOD is asked as a Toggle, and the same
   * assertion has to be able to tell the two apart.
   */
  fieldType?: FormFieldSchemaType | undefined;
  getCustomElement?: unknown;
  validation?:
    | {
        maxLength?: number | undefined;
        minValue?: number | undefined;
        maxValue?: number | undefined;
      }
    | undefined;
  customValidation?:
    | ((values: Record<string, unknown>) => string | null)
    | undefined;
  showIf?: ((values: Record<string, unknown>) => boolean) | undefined;
  /*
   * The rest of a field's configuration, captured for issue #3445. A scan's
   * METHOD is asked as a toggle whose defaultValue decides what an untouched
   * wizard creates, whose onChange clears the credentials the operator has
   * just said they do not want sent, and whose copy is the only place the
   * product explains what an ICMP-only scan can and cannot find. None of that
   * is reachable by rendering, because the table this configuration is handed
   * to is mocked away — so it is read off the props, like everything above.
   *
   * `fieldType` belongs to this group too, and is declared once above.
   */
  defaultValue?: boolean | string | number | Date | undefined;
  description?: string | undefined;
  sectionTitle?: string | undefined;
  sectionDescription?: string | undefined;
  hideOptionalLabel?: boolean | undefined;
  /*
   * The fold a field sits in: the new-scan form's More fields (the name,
   * the naming switches and the schedule), so the form asks three things.
   */
  collapsibleSection?:
    | { id: string; title: string; listFieldsWhileFolded?: boolean | undefined }
    | undefined;
  onChange?:
    | ((
        value: boolean,
        currentFormValues: Record<string, unknown>,
        setNewFormValues: (values: Record<string, unknown>) => void,
      ) => void)
    | undefined;
  getFooterElement?:
    | ((values: Record<string, unknown>) => React.ReactElement | undefined)
    | undefined;
};

type CapturedFormStep = {
  id: string;
  title: string;
  /*
   * A step can remove itself, which is how "SNMP Version is required" stopped
   * blocking a scan that sends no SNMP (issue #3445): BasicForm validates only
   * the fields of the step being submitted, and a step that filtered itself
   * out can never be that step.
   */
  showIf?: ((values: Record<string, unknown>) => boolean) | undefined;
};

/*
 * The list half of the table's configuration, captured for the same reason the
 * form half is: the Scan column, the filters and the row actions are all plain
 * props, so a refactor can drop one without breaking a type or a render.
 */
type CapturedColumn = {
  field?: Record<string, unknown> | undefined;
  title?: string | undefined;
  /*
   * The layout flags are captured too, because "which columns does this table
   * show by default, and which can the viewer switch on" is configuration in
   * exactly the same way the form fields are — and it is decided entirely by
   * these four properties. See the Scan Target describe block at the bottom.
   */
  id?: string | undefined;
  type?: FieldType | undefined;
  isHiddenByDefault?: boolean | undefined;
  isNotCustomizable?: boolean | undefined;
  isRemovable?: boolean | undefined;
  disableSort?: boolean | undefined;
  noValueMessage?: string | undefined;
  /*
   * The three properties that decide whether a cell's text may occupy more
   * than one line, captured for issue #3585. They are configuration in
   * exactly the same way the layout flags above are — a column declares them
   * and TableRow renders through them — so the only place they can be
   * asserted is here, off the props the page handed the table. See the
   * "long status messages wrap inside their own column" block at the bottom.
   */
  contentClassName?: string | undefined;
  wrapContent?: boolean | undefined;
  wrapMaxWidthClassName?: string | undefined;
  getElement?:
    | ((item: NetworkDeviceDiscoveryScan) => React.ReactElement)
    | undefined;
};

type CapturedFilter = {
  field?: Record<string, unknown> | undefined;
  title?: string | undefined;
};

type CapturedActionButton = {
  title?: string | undefined;
  isVisible?: ((item: NetworkDeviceDiscoveryScan) => boolean) | undefined;
};

type CapturedTableProps = {
  formFields?: Array<CapturedFormField>;
  formSteps?: Array<CapturedFormStep>;
  columns?: Array<CapturedColumn>;
  filters?: Array<CapturedFilter>;
  actionButtons?: Array<CapturedActionButton>;
  selectMoreFields?: Record<string, boolean>;
  isEditable?: boolean | undefined;
  /*
   * BaseModelTable gates the entire "Customize Columns" picker on this pair
   * (isColumnCustomizationEnabled). Nothing else in the repo reads this key,
   * so dropping the prop would make every hidden-by-default column on this
   * table permanently unreachable, with no other symptom.
   */
  userPreferencesKey?: string | undefined;
  disableColumnCustomization?: boolean | undefined;
  /*
   * What Start New Scan opens with: the scan method a new scan starts on
   * (ICMP), there from the form's first render.
   */
  createInitialValues?: Record<string, unknown> | undefined;
};

let capturedTableProps: CapturedTableProps | null = null;

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: CapturedTableProps) => {
      capturedTableProps = props;
      return null;
    },
  };
});

import DiscoveryPage from "../../../../App/FeatureSet/Dashboard/src/Pages/NetworkDevice/Discovery";
import {
  DISCOVERY_SCAN_METHOD_FIELD_DESCRIPTION,
  DISCOVERY_SCAN_METHOD_FIELD_TITLE,
  DISCOVERY_SCAN_METHOD_OPTIONS,
  DiscoveryScanMethod,
  NEW_DISCOVERY_SCAN_FORM_VALUES,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/NetworkDevice/DiscoveryScanMethod";
import { CardSelectOption } from "../../../UI/Components/CardSelect/CardSelect";
/*
 * The reveal chain the SNMP step used to declare as showIf callbacks on nine
 * flat fields now lives inside SnmpConfigListEditor, which builds it out of
 * exactly these predicates so it cannot drift from the NetworkDevice forms
 * (issue #3458). They are imported here for the same reason the page itself
 * is: the guarantee moved, so the assertion moves with it rather than being
 * quietly dropped. See "the v3 reveal chain still gates a credential card"
 * below.
 *
 * DEFAULT_SNMP_VERSION is the constant the method toggle RESTORES snmpVersion
 * to when SNMP is switched off. The wizard no longer declares an SNMP Version
 * field to read a defaultValue off, so the expectation is pinned to the shared
 * constant the page itself writes from.
 */
import {
  DEFAULT_SNMP_VERSION,
  isSnmpV3,
  isSnmpV3WithAuth,
  isSnmpV3WithPriv,
  SnmpV3RevealSource,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/NetworkDevice/SnmpConfigFormFields";
import ProbeUtil from "../../../../App/FeatureSet/Dashboard/src/Utils/Probe";
import Project from "../../../Models/DatabaseModels/Project";
import Probe from "../../../Models/DatabaseModels/Probe";
import ProjectUtil from "../../../UI/Utils/Project";
import PermissionUtil from "../../../UI/Utils/Permission";
import Permission from "../../../Types/Permission";
import ScanTargetUtil from "../../../Utils/NetworkDiscovery/ScanTargetUtil";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import SnmpSecurityLevel from "../../../Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import ScanNameUtil from "../../../Utils/NetworkDiscovery/ScanNameUtil";
import {
  installTextClampLayout,
  TextClampLayout,
} from "./TextClampLayoutHarness";
import SnmpScanConfigUtil, {
  DiscoveryScanSnmpConfig,
  MAX_SNMP_CONFIGS_PER_SCAN,
} from "../../../Utils/NetworkDiscovery/SnmpScanConfigUtil";
import NetworkDeviceDiscoveryScan from "../../../Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import ObjectID from "../../../Types/ObjectID";
import Route from "../../../Types/API/Route";
import FieldType from "../../../UI/Components/Types/FieldType";
/*
 * The renderer's own cell-class helpers (issue #3585). The page declares
 * `wrapContent` on a column; these two functions are what TableRow turns that
 * declaration into, so running the page's real column objects through them
 * asserts the flag has the effect it is being set for — rather than asserting
 * that a property the page sets is a property the page sets.
 */
import TableColumn from "../../../UI/Components/Table/Types/Column";
import {
  getTableCellClassName,
  getTableCellContentClassName,
} from "../../../UI/Components/Table/CellClassName";
/*
 * The Recurrence cell hangs the fully formatted date off a `title`, so the
 * expectation is computed with the same utility the cell formats with.
 */
import OneUptimeDate from "../../../Types/Date";
import ModelTableColumn from "../../../UI/Components/ModelTable/Column";
import ModelTableColumns from "../../../UI/Components/ModelTable/Columns";
import {
  ColumnPreference,
  applyColumnPreference,
  getColumnIds,
} from "../../../UI/Components/ModelTable/ColumnPreference";
import { getSelectFromColumns } from "../../../UI/Components/ModelTable/SelectFromColumns";
import Select from "../../../Types/BaseDatabase/Select";
/*
 * The real validator BasicForm runs on every step change, so "a hidden field's
 * rules do not fire" is asserted against the code that decides it rather than
 * against a restatement of it here.
 */
import Validation from "../../../UI/Components/Forms/Validation";
import Fields from "../../../UI/Components/Forms/Types/Fields";
import FormValues from "../../../UI/Components/Forms/Types/FormValues";
import Dictionary from "../../../Types/Dictionary";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";

/*
 * Reads the page makes that these tests leave unanswered: refused at
 * once, as the network refused them, and taken as reads it could not
 * make (Tests/Helpers/RealNetworkRequests.ts).
 */
refuseRequestsTo(["/network-device-discovery-import/active"]);

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

const STEP_SCAN_TARGET: string = "scan-target";
const STEP_SNMP: string = "snmp";
const STEP_SCHEDULE: string = "schedule";

function fieldKeyOf(field: CapturedFormField): string {
  return Object.keys(field.field || {})[0] as string;
}

function fieldNamed(key: string): CapturedFormField {
  const field: CapturedFormField | undefined =
    capturedTableProps?.formFields?.find(
      (formField: CapturedFormField): boolean => {
        return fieldKeyOf(formField) === key;
      },
    );

  if (!field) {
    throw new Error(`Discovery scan form field "${key}" not found`);
  }

  return field;
}

function columnNamed(key: string): CapturedColumn {
  const column: CapturedColumn | undefined = capturedTableProps?.columns?.find(
    (tableColumn: CapturedColumn): boolean => {
      return Object.keys(tableColumn.field || {})[0] === key;
    },
  );

  if (!column) {
    throw new Error(`Discovery scans table column "${key}" not found`);
  }

  return column;
}

function columnByTitle(title: string): CapturedColumn {
  const column: CapturedColumn | undefined = capturedTableProps?.columns?.find(
    (tableColumn: CapturedColumn): boolean => {
      return tableColumn.title === title;
    },
  );

  if (!column) {
    throw new Error(`Discovery scans table column titled "${title}" not found`);
  }

  return column;
}

/*
 * The captured columns handed to the real ColumnPreference helpers. The mock
 * stores them as the loose CapturedColumn shape; they are the very objects the
 * page declared, so the layout functions can be run over them directly rather
 * than over a replica that could drift from the page.
 */
function declaredColumns(): ModelTableColumns<NetworkDeviceDiscoveryScan> {
  return (capturedTableProps?.columns ||
    []) as unknown as ModelTableColumns<NetworkDeviceDiscoveryScan>;
}

/*
 * The titles a viewer sees, in order, for a given stored layout — computed by
 * the same function BaseModelTable renders through, so these tests move when
 * the real rule moves.
 */
function visibleColumnTitles(
  preference: ColumnPreference | null,
): Array<string> {
  return applyColumnPreference<NetworkDeviceDiscoveryScan>({
    columns: declaredColumns(),
    preference: preference,
  }).map((column: ModelTableColumn<NetworkDeviceDiscoveryScan>): string => {
    return column.title || "";
  });
}

/*
 * What the Scan column actually puts on screen for a given row. Rendered
 * rather than inspected: the fallback that matters here is a rendering
 * decision (name on the first line, target underneath, target ALONE when there
 * is no name), and reading it off the element tree would pin the markup rather
 * than what an operator sees.
 */
function renderScanCell(scan: Partial<NetworkDeviceDiscoveryScan>): string {
  const column: CapturedColumn = columnNamed("name");

  if (!column.getElement) {
    throw new Error("The Scan column renders no element");
  }

  const { container } = render(
    <MemoryRouter>
      {column.getElement(scan as NetworkDeviceDiscoveryScan)}
    </MemoryRouter>,
  );

  return container.textContent || "";
}

/*
 * What the Recurrence column puts on screen. Rendered rather than inspected,
 * for the same reason the Scan cell is: the thing under test is a sentence an
 * operator reads, not a shape in the element tree.
 */
function renderRecurrenceCell(
  scan: Partial<NetworkDeviceDiscoveryScan>,
): string {
  const column: CapturedColumn = columnNamed("isRecurring");

  if (!column.getElement) {
    throw new Error("The Recurrence column renders no element");
  }

  const { container } = render(
    <MemoryRouter>
      {column.getElement(scan as NetworkDeviceDiscoveryScan)}
    </MemoryRouter>,
  );

  return container.textContent || "";
}

/*
 * The same cells as element trees rather than as strings, for issue #3585.
 *
 * The helpers above return textContent, which is the right shape for the
 * questions they answer ("what does an operator read on this row") and the
 * wrong one for #3585, where both the defect and the fix are carried by
 * classes and attributes rather than by words.
 *
 * jsdom performs NO layout: there is no getBoundingClientRect, no computed
 * `white-space`, no column width, so the overlap the issue reports cannot be
 * observed here at all. What CAN be observed is the markup pairing that
 * produced it — a width-capped box nested inside an inherited nowrap line —
 * and the configuration that now tells the renderer to unset that nowrap.
 * Every assertion in that block is therefore a class, attribute, DOM-shape or
 * text assertion, deliberately, and never a visual one.
 */
function renderCellContainer(
  columnKey: string,
  scan: Partial<NetworkDeviceDiscoveryScan>,
): HTMLElement {
  const column: CapturedColumn = columnNamed(columnKey);

  if (!column.getElement) {
    throw new Error(`The "${columnKey}" column renders no element`);
  }

  const { container } = render(
    <MemoryRouter>
      {column.getElement(scan as NetworkDeviceDiscoveryScan)}
    </MemoryRouter>,
  );

  return container;
}

function renderRespondedHostsCell(
  scan: Partial<NetworkDeviceDiscoveryScan>,
): HTMLElement {
  return renderCellContainer("respondedHostCount", scan);
}

function renderRecurrenceCellElement(
  scan: Partial<NetworkDeviceDiscoveryScan>,
): HTMLElement {
  return renderCellContainer("isRecurring", scan);
}

/*
 * A credential list of one, carrying whatever the operator typed into that
 * card's port box.
 *
 * The port is deliberately `unknown` rather than `number | undefined`: form
 * values are JSONValues, a Number input posts its contents as TEXT, and the
 * whole reason SnmpScanConfigUtil checks the raw value is that "161.5" would
 * otherwise parseInt to 161, clear both bounds, and fail against a port the
 * probe cannot dial. A helper typed to the stored interface could not express
 * the very case under test.
 */
function oneSnmpConfigWithPort(port: unknown): Array<Record<string, unknown>> {
  return [
    {
      id: "config-1",
      name: "Access switches",
      snmpVersion: "V2c",
      snmpCommunityString: "public",
      snmpPort: port,
    },
  ];
}

/*
 * The shape this whole feature exists for: one subnet, three credential sets,
 * tried in order until one answers. Typed as the stored interface so that a
 * change to it that this list no longer satisfies is a compile error here
 * rather than a runtime surprise on somebody's scan.
 */
const MIXED_SUBNET_SNMP_CONFIGS: Array<DiscoveryScanSnmpConfig> = [
  {
    id: "11111111-1111-4111-8111-aaaaaaaaaaaa",
    name: "Access switches",
    snmpVersion: "V2c",
    snmpCommunityString: "public",
    snmpPort: 161,
  },
  {
    id: "22222222-2222-4222-8222-bbbbbbbbbbbb",
    name: "Core - v3",
    snmpVersion: "V3",
    snmpV3SecurityLevel: "authPriv",
    snmpV3Username: "discovery",
    snmpV3AuthProtocol: "SHA",
    snmpV3AuthKey: "authentication-key",
    snmpV3PrivProtocol: "AES",
    snmpV3PrivKey: "privacy-key",
  },
  {
    // No community string at all: the sweep falls back to "public".
    id: "33333333-3333-4333-8333-cccccccccccc",
    name: "Printers",
    snmpVersion: "V1",
  },
];

function validate(key: string, values: Record<string, unknown>): string | null {
  const field: CapturedFormField = fieldNamed(key);

  if (!field.customValidation) {
    throw new Error(`Field "${key}" has no customValidation`);
  }

  return field.customValidation(values);
}

/*
 * The questions the SNMP Credentials step asks, in the order it asks them —
 * ONE of them, since issue #3458 replaced the nine flat fields of
 * getSnmpConfigFormFields with a single CustomComponent bound to the
 * `snmpConfigs` column.
 *
 * Listed by hand rather than derived from the captured props: a list read back
 * out of the thing under test would agree with it by construction, and the
 * claim being made is that EVERY field on this step is gated on the scan's
 * method — including one a later change adds and forgets to route through the
 * gate (issue #3445). "the SNMP step holds exactly the fields gated below" is
 * what fails until a new field is named here, which is what forces it through
 * the gating assertions rather than past them.
 */
const GATED_SNMP_STEP_FIELD_KEYS: Array<string> = ["snmpConfigs"];

/*
 * The nine flattened SNMP columns the list replaced as QUESTIONS but did not
 * remove from the model: the server mirrors the first credential set onto them
 * so a probe a version behind keeps working (issue #3458). The wizard asks for
 * none of them any more — "the nine flat SNMP fields the list replaced are gone
 * from the wizard" pins that — but the method toggle still clears every one on
 * its way past, so a value that reached the form some other way cannot ride
 * along on a scan that will never send SNMP.
 */
const FLATTENED_SNMP_COLUMN_KEYS: Array<string> = [
  "snmpVersion",
  "snmpCommunityString",
  "snmpV3SecurityLevel",
  "snmpV3Username",
  "snmpV3AuthProtocol",
  "snmpV3AuthKey",
  "snmpV3PrivProtocol",
  "snmpV3PrivKey",
  "snmpPort",
];

/*
 * Everything the method toggle has to unsay when an operator turns SNMP off:
 * the credential list the scan really carries, and the nine columns derived
 * from it.
 */
const SNMP_KEYS_THE_TOGGLE_MUST_CLEAR: Array<string> = [
  ...GATED_SNMP_STEP_FIELD_KEYS,
  ...FLATTENED_SNMP_COLUMN_KEYS,
];

/*
 * The form states that have to mean "this scan sends SNMP", listed once and
 * asserted twice — at step level, where an operator sees the effect, and at
 * field level, where it holds even in a form that declares no steps.
 *
 * The first group is the invariant this whole change rests on: ABSENT means
 * SNMP. An untouched form has no value until the toggle's default is applied,
 * a row written before the column existed has none, and a partially-selected
 * row returns null.
 */
const VALUES_THAT_MEAN_THE_SCAN_SENDS_SNMP: Array<
  [string, Record<string, unknown>]
> = [
  ["an untouched form", {}],
  ["an explicit yes", { isSnmpEnabled: true }],
  ["an absent flag", { isSnmpEnabled: undefined }],
  [
    "a null flag, as a partially-selected row returns it",
    {
      isSnmpEnabled: null,
    },
  ],
];

/*
 * ...and the read is `!== false` rather than `Boolean(value)` on purpose, so
 * only a real boolean off-switch turns SNMP off. Everything here is a value
 * this form never wrote, and for those the safe reading is the one the product
 * has always had: ask about SNMP. Falling back the other way would let a
 * string "false" out of a JSON body, or a 0 out of a driver that maps booleans
 * to integers, disable SNMP discovery wholesale.
 */
const VALUES_THAT_ARE_NOT_A_BOOLEAN_FALSE: Array<
  [string, Record<string, unknown>]
> = [
  ['the string "false"', { isSnmpEnabled: "false" }],
  ["a zero", { isSnmpEnabled: 0 }],
  ["an empty string", { isSnmpEnabled: "" }],
];

/*
 * The keys of the fields rendered under one heading on one step: from the field
 * that carries `sectionTitle` down to (not including) the next field on that
 * step that carries one, or the end of the step. That is how BasicForm lays a
 * step out — it draws the heading above the field declaring it, and every
 * field after reads as part of it until another heading is drawn.
 */
function sectionKeys(args: {
  stepId: string;
  sectionTitle: string;
}): Array<string> {
  const onTheStep: Array<CapturedFormField> = (
    capturedTableProps?.formFields || []
  ).filter((field: CapturedFormField): boolean => {
    return field.stepId === args.stepId;
  });

  const start: number = onTheStep.findIndex(
    (field: CapturedFormField): boolean => {
      return field.sectionTitle === args.sectionTitle;
    },
  );

  if (start === -1) {
    throw new Error(
      `No field on step "${args.stepId}" opens the "${args.sectionTitle}" section`,
    );
  }

  const keys: Array<string> = [fieldKeyOf(onTheStep[start]!)];

  for (const field of onTheStep.slice(start + 1)) {
    if (field.sectionTitle) {
      break;
    }

    keys.push(fieldKeyOf(field));
  }

  return keys;
}

function stepNamed(id: string): CapturedFormStep {
  const step: CapturedFormStep | undefined =
    capturedTableProps?.formSteps?.find(
      (formStep: CapturedFormStep): boolean => {
        return formStep.id === id;
      },
    );

  if (!step) {
    throw new Error(`Discovery scan wizard step "${id}" not found`);
  }

  return step;
}

/*
 * Whether the wizard would render `key` for a form in this state. Throws
 * rather than defaulting to `true` when the field carries no showIf at all:
 * every field on the SNMP step must carry one — that rule IS the method gate
 * (issue #3445) — and a field that lost it is the regression, not a passing
 * test.
 */
function isFieldShown(key: string, values: Record<string, unknown>): boolean {
  const field: CapturedFormField = fieldNamed(key);

  if (!field.showIf) {
    throw new Error(`Field "${key}" declares no showIf, so nothing hides it`);
  }

  return field.showIf(values);
}

/*
 * The errors BasicForm would raise for a form in this state, sitting on this
 * step — computed by the very function it validates through
 * (Common/UI/Components/Forms/Validation), over the very fields the page
 * declared.
 *
 * The only thing added to those fields is `name`, derived exactly as
 * BasicForm's own getFieldName derives it: the first key of the field
 * selector. ModelForm hands BasicForm ModelFields and BasicForm stamps the
 * name on before Validation ever sees them, so a captured field without one
 * would fail Validation's "Field name is required." guard for a reason that
 * has nothing to do with this page.
 *
 * Used to assert the half of issue #3445 that no assertion about `required`
 * can reach on its own: a required field's rules DO NOT FIRE while the field
 * is hidden, which is what lets an ICMP-only scan be submitted at all.
 */
function validationErrorsOnStep(args: {
  stepId: string;
  values: Record<string, unknown>;
}): Dictionary<string> {
  const declared: Array<CapturedFormField> =
    capturedTableProps?.formFields || [];

  const named: Array<Record<string, unknown>> = declared.map(
    (field: CapturedFormField): Record<string, unknown> => {
      return { name: fieldKeyOf(field), ...field };
    },
  );

  return Validation.validate<NetworkDeviceDiscoveryScan>({
    formFields: named as unknown as Fields<NetworkDeviceDiscoveryScan>,
    values: args.values as unknown as FormValues<NetworkDeviceDiscoveryScan>,
    onValidate: undefined,
    currentFormStepId: args.stepId,
  });
}

/*
 * Drives the method toggle's onChange the way FormField does — with the new
 * value, the values as they stand, and the setter it is expected to call — and
 * hands back the setter so a test can assert it was NOT called just as easily
 * as it can read what it was called with.
 */
// What the toggle's onChange is handed to write the form's values with.
type SetFormValues = (values: Record<string, unknown>) => void;

function toggleScanMethodTo(
  value: boolean,
  currentFormValues: Record<string, unknown>,
): jest.Mock<SetFormValues> {
  const field: CapturedFormField = fieldNamed("isSnmpEnabled");

  if (!field.onChange) {
    throw new Error(
      "The scan method toggle rewrites nothing when it is switched",
    );
  }

  const setNewFormValues: jest.Mock<SetFormValues> = jest.fn<SetFormValues>();

  field.onChange(value, currentFormValues, setNewFormValues);

  return setNewFormValues;
}

function valuesAfterTurningSnmpOff(
  currentFormValues: Record<string, unknown>,
): Record<string, unknown> {
  const setNewFormValues: jest.Mock<SetFormValues> = toggleScanMethodTo(
    false,
    currentFormValues,
  );

  expect(setNewFormValues).toHaveBeenCalledTimes(1);

  return setNewFormValues.mock.calls[0]![0];
}

/*
 * What the Scan Target field says underneath itself for a given target, or
 * undefined when it says nothing. Rendered rather than inspected for the same
 * reason renderScanCell is: the thousands separator and the singular "1
 * address" are the product here, and reading them off the element tree would
 * pin the markup instead of the sentence.
 */
function renderTargetSizeHint(target: unknown): string | undefined {
  const field: CapturedFormField = fieldNamed("cidr");

  if (!field.getFooterElement) {
    throw new Error("The Scan Target field renders no footer");
  }

  const element: React.ReactElement | undefined = field.getFooterElement({
    cidr: target,
  });

  if (!element) {
    return undefined;
  }

  const { container } = render(element);

  return container.textContent || "";
}

async function renderPage(): Promise<void> {
  const project: Project = new Project();
  project.id = PROJECT_ID;

  render(
    <MemoryRouter>
      <DiscoveryPage
        pageRoute={new Route("/dashboard/network-devices/discovery")}
        currentProject={project}
        hasPaymentMethod={true}
      />
    </MemoryRouter>,
  );

  /*
   * The page renders a loader until its probe fetch settles, so the table (and
   * with it the form config) does not exist on the first paint.
   */
  await waitFor(() => {
    expect(capturedTableProps).not.toBeNull();
  });
}

describe("Create Network Device Discovery Scan wizard", () => {
  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);

    const probe: Probe = new Probe();
    probe.id = new ObjectID("22222222-2222-4222-8222-222222222222");
    probe.name = "Datacenter Probe";

    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([probe] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  /*
   * Two steps, and one for a ping sweep: what to scan (with its More fields
   * fold - the name, the naming switches and the schedule), then the
   * credentials, only when the scan reads SNMP. The schedule used to be a
   * third step every scan walked through to reach the button.
   */
  test("is a two-step wizard: what to scan, then the credentials", async () => {
    await renderPage();

    expect(
      capturedTableProps?.formSteps?.map((step: CapturedFormStep): string => {
        return step.id;
      }),
    ).toEqual([STEP_SCAN_TARGET, STEP_SNMP]);
  });

  test("has no Schedule step any more", async () => {
    await renderPage();

    expect(
      capturedTableProps?.formSteps?.map((step: CapturedFormStep): string => {
        return step.id;
      }),
    ).not.toContain(STEP_SCHEDULE);
  });

  /*
   * The three questions a scan is defined by are the only things on the
   * first step that are not folded: what to sweep, from which probe, and
   * whether to read what answers over SNMP.
   */
  test("asks three things on the first step, and folds the rest", async () => {
    await renderPage();

    const onFirstStep: Array<CapturedFormField> = (
      capturedTableProps?.formFields || []
    ).filter((field: CapturedFormField): boolean => {
      return field.stepId === STEP_SCAN_TARGET;
    });

    expect(
      onFirstStep
        .filter((field: CapturedFormField): boolean => {
          return !field.collapsibleSection;
        })
        .map(fieldKeyOf),
    ).toEqual(["cidr", "probe", "isSnmpEnabled"]);

    expect(
      onFirstStep
        .filter((field: CapturedFormField): boolean => {
          return Boolean(field.collapsibleSection);
        })
        .map(fieldKeyOf),
    ).toEqual([
      "name",
      "isNetbiosLookupEnabled",
      "useShortDeviceNames",
      "isRecurring",
      "rescanIntervalInMinutes",
    ]);
  });

  test("folds them under one More fields section, at the end of the step", async () => {
    await renderPage();

    const onFirstStep: Array<CapturedFormField> = (
      capturedTableProps?.formFields || []
    ).filter((field: CapturedFormField): boolean => {
      return field.stepId === STEP_SCAN_TARGET;
    });
    const folded: Array<CapturedFormField> = onFirstStep.filter(
      (field: CapturedFormField): boolean => {
        return Boolean(field.collapsibleSection);
      },
    );

    // One section object: BasicForm joins consecutive fields by its id.
    expect(
      new Set(
        folded.map((field: CapturedFormField): unknown => {
          return field.collapsibleSection;
        }),
      ).size,
    ).toBe(1);
    expect(folded[0]!.collapsibleSection!.title).toBe("More fields");
    expect(folded[0]!.collapsibleSection!.listFieldsWhileFolded).toBe(true);

    // Consecutive, and last: nothing on the step after the fold.
    const firstFolded: number = onFirstStep.indexOf(folded[0]!);
    expect(onFirstStep.slice(firstFolded)).toEqual(folded);
  });

  /*
   * The project's one custom probe, when it has exactly one: a question with
   * one possible answer is not a question.
   */
  test("starts on the project's only custom probe", async () => {
    await renderPage();

    expect(fieldNamed("probe").defaultValue).toBe(
      "22222222-2222-4222-8222-222222222222",
    );
  });

  test("every field names a step that the wizard actually declares", async () => {
    await renderPage();

    const declared: Array<string> =
      capturedTableProps?.formSteps?.map((step: CapturedFormStep): string => {
        return step.id;
      }) || [];

    const fields: Array<CapturedFormField> =
      capturedTableProps?.formFields || [];

    expect(fields.length).toBeGreaterThan(0);

    for (const field of fields) {
      /*
       * A field with no stepId is validated on no step and rendered on no
       * step — the exact failure this wizard's validators are meant to close.
       */
      expect(declared).toContain(field.stepId);
    }
  });
});

describe("Scan Target is validated on the Scan Target step", () => {
  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  test("the field carries a validator, on the first step, and is required", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed("cidr");

    expect(field.stepId).toBe(STEP_SCAN_TARGET);
    expect(field.required).toBe(true);
    expect(typeof field.customValidation).toBe("function");
  });

  test("the reported input is rejected right there", async () => {
    await renderPage();

    expect(validate("cidr", { cidr: "9876543210" })).toContain(
      "is not a valid scan target",
    );
  });

  test.each([
    ["free text", "not-a-target"],
    ["a bad prefix", "10.0.0.0/33"],
    ["an out-of-range octet", "10.0.0.256"],
    ["a reversed range", "10.22-16.0.1"],
    ["a target over the address ceiling", "10.0.0.0/8"],
  ])("%s is rejected", async (_label: string, target: string) => {
    await renderPage();

    expect(validate("cidr", { cidr: target })).toBe(
      ScanTargetUtil.getValidationError(target),
    );
  });

  test.each([
    ["CIDR", "192.168.1.0/24"],
    ["an octet range", "10.16-22.0-255.51-66"],
    ["a single address", "10.0.0.5"],
  ])("%s is accepted", async (_label: string, target: string) => {
    await renderPage();

    expect(validate("cidr", { cidr: target })).toBeNull();
  });

  test("an empty target is left to the field's own required rule", async () => {
    await renderPage();

    for (const value of [undefined, null, ""]) {
      expect(validate("cidr", { cidr: value })).toBeNull();
    }
  });

  test("a BLANK target is not left to anything — nothing else would catch it", async () => {
    await renderPage();

    /*
     * Validation.validateRequired measures the untrimmed string, so a lone
     * space satisfies it. If the validator read a blank box as an empty one,
     * "   " would clear step 1 and fail on the server two steps later — the
     * reported bug, reproduced through the fix meant to close it.
     */
    for (const value of [" ", "   ", "\t"]) {
      expect(validate("cidr", { cidr: value })).not.toBeNull();
    }
  });

  test("a target past the parser's length cap is refused on this step", async () => {
    await renderPage();

    const tooLong: string = "1".repeat(ScanTargetUtil.MAX_TARGET_LENGTH + 1);

    expect(validate("cidr", { cidr: tooLong })).toContain(
      `longer than ${ScanTargetUtil.MAX_TARGET_LENGTH} characters`,
    );
  });

  test("the field declares no maxLength of its own", async () => {
    /*
     * ModelForm infers one from the ShortText column (100) and validateLength
     * runs before customValidation, which then overwrites its message with the
     * parser's — so a declared cap would be inert. The rule that actually
     * bites is the parser's own 64, asserted above.
     */
    await renderPage();

    expect(fieldNamed("cidr").validation?.maxLength).toBeUndefined();
  });
});

describe("Rescan Interval is validated where it is asked, under More fields", () => {
  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  /*
   * On the first step, folded with the repeat switch it belongs to: a
   * fold opens by itself when a field in it fails validation, so a bad
   * interval is never hidden behind its header.
   */
  test("the field carries a validator and lives on the first step, folded", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed("rescanIntervalInMinutes");

    expect(field.stepId).toBe(STEP_SCAN_TARGET);
    expect(field.collapsibleSection?.title).toBe("More fields");
    expect(field.collapsibleSection).toBe(
      fieldNamed("isRecurring").collapsibleSection,
    );
    expect(typeof field.customValidation).toBe("function");
  });

  test("follows the repeat switch, under its own Schedule heading", async () => {
    await renderPage();

    const declared: Array<string> = (capturedTableProps?.formFields || []).map(
      fieldKeyOf,
    );

    expect(fieldNamed("isRecurring").sectionTitle).toBe("Schedule");
    expect(declared.indexOf("rescanIntervalInMinutes")).toBe(
      declared.indexOf("isRecurring") + 1,
    );
  });

  test("it only reveals itself once the scan is set to repeat", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed("rescanIntervalInMinutes");

    expect(field.showIf?.({ isRecurring: true })).toBe(true);
    expect(field.showIf?.({ isRecurring: false })).toBe(false);
    expect(field.showIf?.({})).toBe(false);
  });

  test("an interval under the floor is rejected", async () => {
    await renderPage();

    expect(
      validate("rescanIntervalInMinutes", {
        isRecurring: true,
        rescanIntervalInMinutes: 5,
      }),
    ).toContain("at least 15\u00A0minutes");
  });

  test("a fractional interval is rejected even though it clears the floor", async () => {
    await renderPage();

    expect(
      validate("rescanIntervalInMinutes", {
        isRecurring: true,
        rescanIntervalInMinutes: 20.5,
      }),
    ).toContain("whole number");
  });

  test("a sensible interval is accepted", async () => {
    await renderPage();

    expect(
      validate("rescanIntervalInMinutes", {
        isRecurring: true,
        rescanIntervalInMinutes: 60,
      }),
    ).toBeNull();
  });

  test("nothing is demanded of a scan that does not repeat", async () => {
    await renderPage();

    expect(
      validate("rescanIntervalInMinutes", {
        isRecurring: false,
        rescanIntervalInMinutes: 1,
      }),
    ).toBeNull();
  });
});

/*
 * The SNMP step (OneUptime issue #3458).
 *
 * It used to spread the nine flat fields of getSnmpConfigFormFields, which
 * gave a scan exactly ONE credential set. Real subnets are not shaped that
 * way — access switches on v2c with one community, the core on v3, printers on
 * the factory default — so such a scan silently missed every device speaking
 * anything else, and the only workaround was one scan per credential.
 *
 * A repeated block cannot be expressed as Fields (a Field is one value at one
 * key), so those nine became ONE CustomComponent field bound to the
 * `snmpConfigs` column, rendering SnmpConfigListEditor. That is a lot of
 * configuration to get subtly wrong in ways nothing else would notice:
 *
 *   - keep the key but lose `fieldType`, and the operator gets a plain text
 *     box over a jsonb column, which types cleanly and saves a string;
 *   - keep both but lose `required`, and a scan can be created carrying no
 *     credentials at all;
 *   - keep all three but move the field off the snmp step, and the editor's
 *     own error message renders under the Schedule step, two clicks away from
 *     the cards that caused it — the exact failure shape of issue #3377, which
 *     this file exists to keep closed.
 */
describe("SNMP credentials are collected as one list, on the SNMP Credentials step", () => {
  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  test("the step asks exactly one question, and it is the credential list", async () => {
    await renderPage();

    const onTheSnmpStep: Array<string> = (capturedTableProps?.formFields || [])
      .filter((field: CapturedFormField): boolean => {
        return field.stepId === STEP_SNMP;
      })
      .map(fieldKeyOf);

    expect(onTheSnmpStep).toEqual(["snmpConfigs"]);
  });

  test("it is a repeated editor rather than an input, bound to the scan's own column", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed("snmpConfigs");

    expect(field.fieldType).toBe(FormFieldSchemaType.CustomComponent);
    expect(typeof field.getCustomElement).toBe("function");

    /*
     * And the key is a real column on the model, not a name invented for the
     * form. A CustomComponent field writes its value straight into the model
     * payload under this key, so a typo here posts a property the API drops on
     * the floor — the cards are edited, the form saves, and the scan sweeps
     * with the credentials it had before.
     */
    expect(Object.keys(field.field || {})).toEqual(["snmpConfigs"]);
    expect(new NetworkDeviceDiscoveryScan().hasColumn("snmpConfigs")).toBe(
      true,
    );
  });

  /*
   * Required is not belt-and-braces here. The editor seeds one card and
   * refuses to delete the last, so the only way to an empty list is a value
   * that reaches the form some other way — but an empty list is a scan with no
   * credentials to try, which runs to completion and reports a confident zero.
   */
  test("the list is required, so a scan cannot be created with nothing to try", async () => {
    await renderPage();

    expect(fieldNamed("snmpConfigs").required).toBe(true);
  });

  /*
   * The nine flat fields are not merely unused, they are ABSENT. They still
   * exist as columns — the server mirrors the first config onto them so a
   * probe a version behind keeps working — but they are derived now. A leftover
   * `snmpCommunityString` box beside the list would be a box whose value the
   * very next save overwrites from the list, silently.
   */
  test("the nine flat SNMP fields the list replaced are gone from the wizard", async () => {
    await renderPage();

    const keys: Array<string> = (capturedTableProps?.formFields || []).map(
      fieldKeyOf,
    );

    for (const key of [
      "snmpVersion",
      "snmpCommunityString",
      "snmpPort",
      "snmpV3SecurityLevel",
      "snmpV3Username",
      "snmpV3AuthProtocol",
      "snmpV3AuthKey",
      "snmpV3PrivProtocol",
      "snmpV3PrivKey",
    ]) {
      expect(keys).not.toContain(key);
    }
  });

  /*
   * The gate itself, written the way this file writes the cidr and interval
   * gates: the rule lives on the field, the field lives on the step, and the
   * rule really fires — which together are what stop "Next".
   *
   * BasicForm validates only the fields belonging to the step being submitted
   * (the currentFormStepId guard in Common/UI/Components/Forms/Validation), so
   * a validator that returns a message from a field on THIS step is exactly
   * what refuses to advance past it. A list that cannot be stored must not be
   * allowed to walk to the Schedule step and fail on the final submit, as one
   * combined banner quoting cards the operator can no longer see.
   */
  test("an unstorable list is refused on this step rather than at the end", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed("snmpConfigs");

    expect(field.stepId).toBe(STEP_SNMP);
    expect(typeof field.customValidation).toBe("function");

    /*
     * Every message is the one SnmpScanConfigUtil returns, not a second
     * sentence written for the form — the server validates the write with that
     * same function, so a list the form accepts is a list the API accepts.
     */
    for (const invalid of [
      // Every card deleted, which the editor prevents but an API caller can do.
      [],
      // More configs than the sweep's time budget allows.
      new Array(MAX_SNMP_CONFIGS_PER_SCAN + 1).fill({ snmpVersion: "V2c" }),
      // v3 with nobody to authenticate as.
      [{ snmpVersion: "V3" }],
      // Two cards that would be indistinguishable to the import path.
      [
        { id: "same", snmpVersion: "V2c" },
        { id: "same", snmpVersion: "V1" },
      ],
    ]) {
      const message: string | null = validate("snmpConfigs", {
        snmpConfigs: invalid,
      });

      expect(message).not.toBeNull();
      expect(message).toBe(SnmpScanConfigUtil.getValidationError(invalid));
    }
  });

  test("a real mixed-subnet list walks straight through", async () => {
    await renderPage();

    expect(
      validate("snmpConfigs", { snmpConfigs: MIXED_SUBNET_SNMP_CONFIGS }),
    ).toBeNull();
  });

  /*
   * An untouched form says nothing. SnmpConfigListEditor reports its seeded
   * card through onChange in a mount effect, so this is the window before that
   * effect runs — and FormField hands a CustomComponent `values[name] || ""`,
   * so the value seen here really can be an empty string rather than a list.
   * `required` owns emptiness, exactly as it does for every other field on
   * this page.
   */
  test("an untouched step is left to the field's own required rule", async () => {
    await renderPage();

    for (const value of [undefined, null, ""]) {
      expect(validate("snmpConfigs", { snmpConfigs: value })).toBeNull();
    }

    expect(validate("snmpConfigs", {})).toBeNull();
  });
});

/*
 * The port rule survived the move to a list — it is now enforced PER CONFIG,
 * by SnmpScanConfigUtil.getPortValidationError, reached through the
 * snmpConfigs field's own validator. These are the same values the old
 * `snmpPort` field's tests asserted, driven through the field that replaced
 * it, because the rule they pin is the one that matters: a port the probe
 * cannot dial must be refused on the step it was typed on, not by the INSERT.
 */
describe("SNMP Port is bounded on the SNMP Credentials step", () => {
  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  test("carries a validator on the SNMP step", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed("snmpConfigs");

    expect(field.stepId).toBe(STEP_SNMP);
    expect(typeof field.customValidation).toBe("function");
  });

  test.each([
    ["zero", 0],
    ["a port past the top of the range", 65536],
    /*
     * As TEXT, which is how it arrives: the port is typed into a Number input
     * and posted as a string, so a value that parseInt would happily round
     * down to 161 has to be caught as written.
     */
    ["a fractional port", "161.5"],
  ])("%s is rejected right there", async (_label: string, value: unknown) => {
    await renderPage();

    const message: string | null = validate("snmpConfigs", {
      snmpConfigs: oneSnmpConfigWithPort(value),
    });

    expect(message).not.toBeNull();
    /*
     * Word for word the server's own sentence, and it names WHICH card is
     * wrong — with several credential sets on screen, "the SNMP port must be
     * between 1 and 65535" on its own is not an actionable message.
     */
    expect(message).toBe(
      SnmpScanConfigUtil.getPortValidationError(value, "SNMP config 1"),
    );
    expect(message).toContain("SNMP config 1");
  });

  test("the SNMP default is accepted, and an empty box says nothing", async () => {
    await renderPage();

    expect(
      validate("snmpConfigs", { snmpConfigs: oneSnmpConfigWithPort(161) }),
    ).toBeNull();
    expect(
      validate("snmpConfigs", { snmpConfigs: oneSnmpConfigWithPort("") }),
    ).toBeNull();
    /*
     * Absent entirely — the card the editor seeds. The column defaults to 161,
     * so a config that never mentions a port is the normal case rather than an
     * incomplete one.
     */
    expect(
      validate("snmpConfigs", {
        snmpConfigs: [{ id: "config-1", snmpVersion: "V2c" }],
      }),
    ).toBeNull();
  });

  /*
   * And the rule reaches past the first card. The list is validated entry by
   * entry, so a bad port on the fourth credential set is refused as loudly as
   * one on the first — and says "SNMP config 4", which is the only way to find
   * it among five identical-looking cards.
   */
  test("a bad port on a later config is named by its position", async () => {
    await renderPage();

    const message: string | null = validate("snmpConfigs", {
      snmpConfigs: [
        { id: "config-1", snmpVersion: "V2c" },
        { id: "config-2", snmpVersion: "V2c" },
        { id: "config-3", snmpVersion: "V2c" },
        { id: "config-4", snmpVersion: "V2c", snmpPort: 70000 },
      ],
    });

    expect(message).toContain("SNMP config 4");
  });
});

/*
 * The name (issue #3391).
 *
 * A discovery scan was identified everywhere by its target alone, so a list of
 * them read as a column of octet ranges with no way to tell the router sweep
 * from the switch range. These tests pin the three places the name has to
 * appear for that to be fixed — the wizard that collects it, the list column
 * that shows it, and the filters that find it — plus the fallback that keeps
 * every scan created before the column existed looking exactly as it did.
 */
describe("Name is collected by the wizard", () => {
  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  /*
   * Asked on the first step, as the first of More fields - not first on the
   * page any more (issue #3391 put it there): someone sweeping one subnet
   * needs no name, and the list shows the scan target when there is none.
   * Someone running many scans opens More fields, where it is the first
   * field.
   */
  test("is the first of More fields, on the first step", async () => {
    await renderPage();

    const folded: Array<CapturedFormField> = (
      capturedTableProps?.formFields || []
    ).filter((field: CapturedFormField): boolean => {
      return (
        field.stepId === STEP_SCAN_TARGET && Boolean(field.collapsibleSection)
      );
    });

    expect(fieldKeyOf(folded[0] as CapturedFormField)).toBe("name");
    expect(fieldNamed("name").stepId).toBe(STEP_SCAN_TARGET);
  });

  test("comes after the three questions that define the scan", async () => {
    await renderPage();

    const declared: Array<string> = (capturedTableProps?.formFields || []).map(
      fieldKeyOf,
    );

    expect(declared.slice(0, 3)).toEqual(["cidr", "probe", "isSnmpEnabled"]);
    expect(declared.indexOf("name")).toBe(3);
  });

  /*
   * Optional on purpose. Requiring it would put a wall in front of the
   * operator sweeping one subnet once, which is the case the page was built
   * for.
   */
  test("is optional", async () => {
    await renderPage();

    expect(fieldNamed("name").required).toBeFalsy();
  });

  test("carries the shared validator, so the form and the server agree", async () => {
    await renderPage();

    expect(typeof fieldNamed("name").customValidation).toBe("function");

    for (const value of [
      "Router Discovery - Region 1100",
      "",
      "   ",
      "a".repeat(ScanNameUtil.MAX_SCAN_NAME_LENGTH + 1),
      1100,
    ]) {
      expect(validate("name", { name: value })).toBe(
        ScanNameUtil.getValidationError(value),
      );
    }
  });

  test("says nothing about an empty box, so Next is never blocked by it", async () => {
    await renderPage();

    expect(validate("name", {})).toBeNull();
    expect(validate("name", { name: "" })).toBeNull();
  });
});

describe("Name identifies the scan in the list", () => {
  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  test("a named scan leads with its name and still shows its target", async () => {
    await renderPage();

    const cell: string = renderScanCell({
      name: "Router Discovery - Region 1100",
      cidr: "10.15.128.0-255",
    });

    expect(cell).toContain("Router Discovery - Region 1100");
    expect(cell).toContain("10.15.128.0-255");
  });

  /*
   * The case that has to keep working: every scan that existed before this
   * column did. It reads exactly as it did before — the target, on the first
   * line, with nothing above it.
   */
  test("an unnamed scan still leads with its target before metadata", async () => {
    await renderPage();

    expect(
      renderScanCell({ cidr: "10.114.167.11-38" }).startsWith(
        "10.114.167.11-38",
      ),
    ).toBe(true);
    expect(
      renderScanCell({ name: "", cidr: "10.114.167.11-38" }).startsWith(
        "10.114.167.11-38",
      ),
    ).toBe(true);
    expect(
      renderScanCell({ name: "   ", cidr: "10.114.167.11-38" }).startsWith(
        "10.114.167.11-38",
      ),
    ).toBe(true);
  });

  test("a blank name never renders as an empty line above the target", async () => {
    await renderPage();

    const cell: string = renderScanCell({
      name: "  ",
      cidr: "192.168.1.0/24",
    });

    expect(cell.trim().startsWith("192.168.1.0/24")).toBe(true);
  });

  test("a stored name is tidied up on the way out, not rendered raw", async () => {
    await renderPage();

    expect(
      renderScanCell({ name: "Router\nDiscovery", cidr: "10.0.0.0/24" }),
    ).toContain("Router Discovery");
  });

  /*
   * The column renders `cidr` while being keyed on `name`, so the target has
   * to be DECLARED on the column — not merely selected alongside it. Declaring
   * it is what fetches it for the second line AND what puts it in the CSV
   * export, which builds its row out of a column's declared fields alone
   * (Common/UI/Components/ModelTable/ExportFromColumns.ts). Reaching the
   * target through selectMoreFields instead exported an empty cell for every
   * scan without a name.
   */
  test("the target is declared on the column, so it is fetched and exported", async () => {
    await renderPage();

    expect(Object.keys(columnNamed("name").field || {})).toEqual([
      "name",
      "cidr",
    ]);
  });

  test("both halves of the identity are searchable", async () => {
    await renderPage();

    const filtered: Array<string> = (capturedTableProps?.filters || []).map(
      (filter: CapturedFilter): string => {
        return Object.keys(filter.field || {})[0] as string;
      },
    );

    expect(filtered).toContain("name");
    expect(filtered).toContain("cidr");
  });

  /*
   * A scan that cannot be corrected is worse than no scan: a name on the wrong
   * range misleads everyone who reads the list afterwards, a typo'd subnet
   * sweeps nothing, and a rejected community string finds nothing — and the
   * only way to fix any of them used to be deleting the scan and its results
   * and starting again (OneUptime issue #3444). One dialog fixes all of them;
   * it replaced a Rename dialog that could only fix the first.
   */
  test("a scan can be edited after it was created", async () => {
    await renderPage();

    const actions: Array<string> = (
      capturedTableProps?.actionButtons || []
    ).map((button: CapturedActionButton): string => {
      return button.title || "";
    });

    expect(actions).toContain("Edit");
    // Superseded: everything it offered is the first field of Edit.
    expect(actions).not.toContain("Rename");
  });

  /*
   * The table is not editable, so this button is the page's only edit
   * affordance and nothing else gates it. Offered to a reader, it would open a
   * dialog whose fields ModelForm has already dropped for want of the update
   * permission — boxes that cannot be saved and do not say why.
   */
  test("editing is offered only to someone who could save it", async () => {
    await renderPage();

    const edit: CapturedActionButton | undefined = (
      capturedTableProps?.actionButtons || []
    ).find((button: CapturedActionButton): boolean => {
      return button.title === "Edit";
    });

    const scan: NetworkDeviceDiscoveryScan = {
      cidr: "10.0.0.0/24",
    } as NetworkDeviceDiscoveryScan;

    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.Viewer]);

    expect(edit?.isVisible?.(scan)).toBe(false);

    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.ProjectAdmin]);

    expect(edit?.isVisible?.(scan)).toBe(true);
  });

  /*
   * A scan that does not repeat runs when it is created and whenever someone
   * presses Run Again (issue #10334): "On demand", where "One-time" said it
   * ran once and never again.
   */
  test("a scan that does not repeat reads as on demand", async () => {
    await renderPage();

    expect(renderRecurrenceCell({ isRecurring: false })).toContain("On demand");
  });

  test("a scheduled recurring scan says when it next runs", async () => {
    await renderPage();

    const cell: string = renderRecurrenceCell({
      isRecurring: true,
      rescanIntervalInMinutes: 60,
      status: "Completed",
      nextScanAt: new Date(Date.now() + 30 * 60000),
    });

    expect(cell).toContain("Every 60\u00A0min");
    expect(cell).toContain("Next scan");
  });

  /*
   * The half-truth this column used to tell. A recurring scan whose
   * nextScanAt is NULL is never re-queued — the worker's predicate is
   * `nextScanAt <= now`, and that is UNKNOWN for NULL — but the cell printed
   * the cadence and simply omitted the second line, so a scan that would never
   * run again was indistinguishable from one due in an hour.
   */
  test("a recurring scan with nothing scheduled says so rather than showing a bare cadence", async () => {
    await renderPage();

    const cell: string = renderRecurrenceCell({
      isRecurring: true,
      rescanIntervalInMinutes: 60,
      status: "Completed",
    });

    expect(cell).toContain("Every 60\u00A0min");
    expect(cell).toContain("No next scan is scheduled");
  });

  /*
   * ...but that is only alarming once the scan has finished. A run that is
   * queued or under way has its next one scheduled when it reports.
   */
  test("a recurring scan mid-run explains that the next one waits for it", async () => {
    await renderPage();

    for (const status of ["Pending", "In Progress"]) {
      const cell: string = renderRecurrenceCell({
        isRecurring: true,
        rescanIntervalInMinutes: 60,
        status: status,
      });

      expect(cell).toContain("when this run finishes");
      expect(cell).not.toContain("No next scan is scheduled");
    }
  });

  /*
   * The complaint in the issue was that a finished scan could not be given a
   * schedule. Nothing may hide Edit behind a status: a Completed scan is the
   * one people most need to change, and an In Progress one abandons its sweep
   * and starts again with the new settings rather than refusing.
   */
  test("editing is offered whatever state the scan is in", async () => {
    await renderPage();

    const edit: CapturedActionButton | undefined = (
      capturedTableProps?.actionButtons || []
    ).find((button: CapturedActionButton): boolean => {
      return button.title === "Edit";
    });

    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.ProjectAdmin]);

    for (const status of ["Pending", "In Progress", "Completed", "Failed"]) {
      const scan: NetworkDeviceDiscoveryScan = {
        cidr: "10.0.0.0/24",
        status: status,
      } as NetworkDeviceDiscoveryScan;

      expect(edit?.isVisible?.(scan)).toBe(true);
    }
  });
});

/*
 * Issue #3446: "Scan Target column missing from the Discovery Scans table, but
 * present as a filter option".
 *
 * THE ACTUAL HISTORY, because it is easy to get wrong and it decides the shape
 * of the fix. Up to 12.0.22 this table had a standalone `{ cidr }` "Scan
 * Target" column and no filters at all. The commit that added scan names
 * (#3391) folded the target into the composite "Scan" cell AND introduced the
 * Name / Scan Target filters, in one change — so the filter for the target
 * appeared in the same release the column for it disappeared. The data was
 * never lost (the Scan cell shows the target on every row, and 12.0.24 is
 * byte-identical to this file's page in that respect); what was lost was the
 * target as a COLUMN: a header saying what the filter says, something to sort
 * on, and its own CSV heading.
 *
 * So the column comes back, switched off. That keeps #3391's default layout
 * exactly as designed — putting it back visible would print the target twice
 * in every named row — while making it one tick away in Customize Columns.
 *
 * WHAT THIS BLOCK GUARDS, in rough order of how expensive the mistake is:
 *
 *   - The column silently widening the default table (a dropped
 *     `isHiddenByDefault`), which is the #3391 regression wearing a new hat.
 *   - The recycled id. `getColumnBaseId` derives a column's identity from its
 *     first declared field, which for `{ cidr: true }` is "cidr" — the exact
 *     id the 12.0.22 column had, on this same userPreferencesKey. Stored
 *     layouts live in localStorage, are sanitized on read but never rewritten,
 *     and an id present in `order` OVERRIDES isHiddenByDefault. Ship the
 *     derived id and every operator who arranged this table a few releases ago
 *     silently gets the column back, on, duplicating the Scan cell. The
 *     explicit `id` is the whole fix for that, and it looks like a redundant
 *     line nobody would miss deleting — hence a test.
 *   - The picker being switched off table-wide, which would make a
 *     hidden-by-default column unreachable forever with no other symptom.
 *
 * These run against the columns the page really declared (captured through the
 * ModelTable mock) and through the real ColumnPreference / SelectFromColumns
 * helpers, so they follow the product rather than restating it.
 */
describe("Scan Target is reachable as a column, not only as a filter", () => {
  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);

    const probe: Probe = new Probe();
    probe.id = new ObjectID("22222222-2222-4222-8222-222222222222");
    probe.name = "Datacenter Probe";

    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([probe] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  test("the table declares a Scan Target column keyed on the target", async () => {
    await renderPage();

    const column: CapturedColumn = columnByTitle("Scan Target");

    expect(Object.keys(column.field || {})).toEqual(["cidr"]);
    expect(column.type).toBe(FieldType.Text);
  });

  /*
   * The title is not decoration here: it is the entire complaint in #3446.
   * The filter dialog says "Scan Target", so the column has to say it too, and
   * both have to mean the same field or the pair is a different lie.
   */
  test("what you can filter by, you can now also show", async () => {
    await renderPage();

    const filter: CapturedFilter | undefined = (
      capturedTableProps?.filters || []
    ).find((tableFilter: CapturedFilter): boolean => {
      return tableFilter.title === "Scan Target";
    });

    expect(Object.keys(filter?.field || {})).toEqual(["cidr"]);
    expect(Object.keys(columnByTitle("Scan Target").field || {})).toEqual(
      Object.keys(filter?.field || {}),
    );
  });

  /*
   * The load-bearing one. #3391 decided this table shows ONE identity column,
   * and a Scan Target column that arrives switched on quietly reverses that
   * for every operator at once — the target rendered twice on every named row.
   * Asserted through applyColumnPreference (what BaseModelTable renders
   * through) rather than by reading the flag, so it fails if the rule that
   * honours the flag changes too.
   */
  test("the target stays optional in the compact default layout", async () => {
    await renderPage();

    expect(columnByTitle("Scan Target").isHiddenByDefault).toBe(true);

    expect(visibleColumnTitles(null)).toEqual([
      "Scan",
      "Status",
      "Responded Hosts",
    ]);
  });

  test("a viewer who switches it on gets it, between Scan and Status", async () => {
    await renderPage();

    const preference: ColumnPreference = {
      order: ["scanTarget"],
      hidden: [],
    };

    expect(visibleColumnTitles(preference)).toEqual([
      "Scan",
      "Scan Target",
      "Status",
      "Responded Hosts",
    ]);
  });

  /*
   * The regression test for the recycled id, written as the upgrade it
   * describes: a layout saved on 12.0.22, when this table's first column was
   * `{ field: { cidr: true }, title: "Scan Target" }` and therefore had the
   * derived id "cidr". That entry is still in the viewer's localStorage today.
   * With an explicit id it stays unknown and keeps being dropped; reuse the
   * derived one and this viewer is upgraded straight into the duplicated
   * layout, without ever asking for it.
   */
  test("a layout saved before 12.0.23 does not switch it back on", async () => {
    await renderPage();

    const staleLayout: ColumnPreference = {
      order: [
        "cidr",
        "probe",
        "status",
        "respondedHostCount",
        "isRecurring",
        "createdAt",
      ],
      hidden: [],
    };

    expect(visibleColumnTitles(staleLayout)).not.toContain("Scan Target");
  });

  test("the column ids are unique, and the target's is not the recycled one", async () => {
    await renderPage();

    const ids: Array<string> =
      getColumnIds<NetworkDeviceDiscoveryScan>(declaredColumns());

    expect(new Set(ids).size).toBe(ids.length);
    expect(ids).not.toContain("cidr");
    expect(ids).toContain("scanTarget");

    /*
     * The Scan column's id has to stay "name". It declares `{ name, cidr }`,
     * and an id derives from the FIRST key — so reordering that pair to
     * `{ cidr, name }` would collide both columns onto "cidr", trigger
     * title-slug disambiguation, and invalidate every stored layout for this
     * table at once.
     */
    expect(ids[0]).toBe("name");
  });

  /*
   * A column can be switched off in two very different ways. isHiddenByDefault
   * means "off, but in the picker"; isNotCustomizable means "not the viewer's
   * to touch" and makes isHiddenByDefault a no-op. Setting both would produce a
   * column that lives in neither the table nor the picker — invisible, with
   * nothing to click.
   */
  test("it is offered in the picker rather than pinned out of it", async () => {
    await renderPage();

    const column: CapturedColumn = columnByTitle("Scan Target");

    expect(column.isNotCustomizable).toBeFalsy();
    // Nothing put it there for the viewer to take away again.
    expect(column.isRemovable).toBeFalsy();
  });

  /*
   * BaseModelTable gates the whole picker on `userPreferencesKey` being set
   * and `disableColumnCustomization` being absent. Neither is referenced
   * anywhere else, so losing one turns every hidden column on this table into
   * dead configuration and no other test would notice.
   */
  test("the picker this column depends on is switched on for the table", async () => {
    await renderPage();

    expect(capturedTableProps?.userPreferencesKey).toBe(
      "network-device-discovery-scans-table",
    );
    expect(capturedTableProps?.disableColumnCustomization).toBeFalsy();
  });

  /*
   * Sorting is the second thing the column buys over the subtitle already on
   * screen, and it is on by default only because `cidr` is a plain text
   * column — BaseModelTable disables sorting for entity columns. It sorts
   * lexicographically, which is what every other address-shaped text column in
   * the product does (Endpoints "IP Address", Assignment Rules "Subnet CIDR").
   */
  test("the target can be sorted on", async () => {
    await renderPage();

    expect(columnByTitle("Scan Target").disableSort).toBeFalsy();
    expect(new NetworkDeviceDiscoveryScan().isEntityColumn("cidr")).toBe(false);
  });

  /*
   * `cidr` is NOT NULL so this is close to hypothetical. An empty value is
   * the quiet dash every empty cell is (TableEmptyValue) with no words set,
   * and a dash written as the column's words is that dash too (#7264), so
   * the column sets none.
   */
  test("an empty target reads like every other empty cell here", async () => {
    await renderPage();

    expect(columnByTitle("Scan Target").noValueMessage).toBeUndefined();
  });

  /*
   * Every field any column declares has to be a real column on the model. A
   * typo here does not blank one cell — getSelectFromColumns throws on an
   * unknown PRIMARY field, which takes down the whole page.
   */
  test("the target is actually requested from the API", async () => {
    await renderPage();

    const select: Select<NetworkDeviceDiscoveryScan> =
      getSelectFromColumns<NetworkDeviceDiscoveryScan>({
        columns: declaredColumns(),
        model: new NetworkDeviceDiscoveryScan(),
      });

    expect(select.cidr).toBe(true);
    expect(select.name).toBe(true);
  });

  /*
   * "Scan" is a strict prefix of "Scan Target", so both surface when someone
   * types "scan" into the picker's search box. Duplicate titles there would
   * leave two identical rows and no way to tell which checkbox does what.
   */
  test("no two columns share a title", async () => {
    await renderPage();

    const titles: Array<string> = (capturedTableProps?.columns || []).map(
      (column: CapturedColumn): string => {
        return column.title || "";
      },
    );

    expect(new Set(titles).size).toBe(titles.length);
  });
});

/*
 * The scan's METHOD (issue #3445).
 *
 * A discovery scan has always been a ping sweep followed by an SNMP probe, and
 * the wizard had no way to say "just tell me what is alive in 10.20.30.0/24".
 * Worse, it had no way to STOP saying it: SNMP Version is a required Dropdown
 * on its own step, so an operator who wanted an ICMP-only sweep could not get
 * past step 2 — "SNMP Version is required" blocked Next on a scan that was
 * never going to send an SNMP packet.
 *
 * The fix does not relax that rule. It removes the QUESTION: the step filters
 * itself out, and BasicForm validates only the fields of the step being
 * submitted. Everything below pins the wiring that makes removing a step safe
 * — where the toggle lives, what an absent flag means, and that each SNMP
 * field is gated on the method as well as on its own reveal rule.
 */
describe("The scan method decides whether the wizard asks about SNMP", () => {
  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  /*
   * The single most important placement in this change.
   *
   * BasicForm navigates the FILTERED step array — the steps whose showIf
   * passed — and locates itself in it with a findIndex on currentFormStepId.
   * Put the toggle on the step it can remove, and switching it off deletes the
   * step the form believes it is standing on: findIndex returns -1, the
   * advance branch is skipped, and Next keeps reading "Next" while doing
   * nothing at all. The wizard deadlocks on the very step whose error message
   * this issue is named after, which is strictly worse than the bug.
   */
  test("the method sits on the scan-target step, never on the step it hides", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed("isSnmpEnabled");

    expect(field.stepId).toBe(STEP_SCAN_TARGET);
    expect(field.stepId).not.toBe(STEP_SNMP);
  });

  /*
   * And nothing may hide the toggle itself. A showIf here — even one that
   * reads as harmless, "only once a probe is picked" — is the same deadlock
   * from the other side: an operator who cannot see the control cannot turn
   * SNMP back on, and the step stays gone.
   */
  test("the method is never hidden by anything", async () => {
    await renderPage();

    expect(fieldNamed("isSnmpEnabled").showIf).toBeUndefined();
  });

  /*
   * What an operator who never touches the method gets. Someone who
   * starts a scan sees two cards, ICMP (ping) and SNMP, with ICMP picked:
   * "ICMP selected by default ... If ICMP takes fewer options because it
   * doesn't take SNMP credentials, we should probably prefer that as the
   * default" (the maintainer). The table's create values say false, so an
   * untouched wizard posts `isSnmpEnabled: false` - the column's own default
   * (true, SNMP) only speaks for a row the form never mentioned the column
   * on, such as an API call.
   *
   * And the FIELD has no default: one would fill the Edit dialog too,
   * wherever a scan arrived without the column, and saving would quietly
   * turn it into a ping sweep (DiscoveryScanMethodEditDialog renders that
   * case).
   */
  test("a new scan starts on ICMP from the create form's values, and the field adds no default of its own", async () => {
    await renderPage();

    expect(capturedTableProps?.createInitialValues).toEqual({
      isSnmpEnabled: false,
    });
    expect(capturedTableProps?.createInitialValues).toBe(
      NEW_DISCOVERY_SCAN_FORM_VALUES,
    );
    expect(fieldNamed("isSnmpEnabled").defaultValue).toBeUndefined();
  });

  /*
   * Two cards rather than a switch, drawn by a CustomComponent so the form
   * value stays the boolean every rule here reads. FieldLabel appends
   * "(Optional)" to every non-required field, and a choice between two cards
   * is always answered.
   */
  test("the method is asked as a choice of two cards that does not read as optional", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed("isSnmpEnabled");

    expect(field.fieldType).toBe(FormFieldSchemaType.CustomComponent);
    expect(field.getCustomElement).toBeDefined();
    expect(field.title).toBe("Scan method");
    expect(field.title).toBe(DISCOVERY_SCAN_METHOD_FIELD_TITLE);
    expect(field.required).toBe(false);
    expect(field.hideOptionalLabel).toBe(true);
    expect(field.sectionTitle).toBeUndefined();
  });

  /*
   * The line under the label says the one thing the cards do not: the choice
   * is not final. Set, too, so the form does not fall back to the column's
   * description - an API reader's sentence about "turning it off".
   */
  test("the line under the label says the choice can be changed, and nothing about a switch", async () => {
    await renderPage();

    const description: string = fieldNamed("isSnmpEnabled").description || "";

    expect(description).toBe("You can change this at any time.");
    expect(description).toBe(DISCOVERY_SCAN_METHOD_FIELD_DESCRIPTION);
    expect(description).not.toMatch(/turn (it|this) (on|off)/i);
  });

  /*
   * Each card says what it does in one line, in the maintainer's terms: ICMP
   * finds what answers and needs nothing else; SNMP also reads each device's
   * name and vendor and needs credentials. Name and vendor, NOT model: the
   * sweep reads the SNMP system group (sysName / sysDescr / sysObjectId), and
   * a device's model arrives later from the ENTITY-MIB poll.
   */
  test("the two cards are ICMP (ping) and SNMP, ICMP first, a line each", async () => {
    await renderPage();

    expect(
      DISCOVERY_SCAN_METHOD_OPTIONS.map((option: CardSelectOption) => {
        return [option.value, option.title];
      }),
    ).toEqual([
      [DiscoveryScanMethod.Icmp, "ICMP (ping)"],
      [DiscoveryScanMethod.Snmp, "SNMP"],
    ]);

    const [icmp, snmp] = DISCOVERY_SCAN_METHOD_OPTIONS as [
      CardSelectOption,
      CardSelectOption,
    ];

    expect(icmp.description).toContain("answer ping");
    expect(icmp.description).toContain("No credentials needed");
    expect(snmp.description).toContain("name and vendor");
    expect(snmp.description).toContain("Needs SNMP credentials");
    expect(snmp.description).not.toContain("model");

    for (const option of DISCOVERY_SCAN_METHOD_OPTIONS) {
      expect({
        card: option.title,
        isOneLine: option.description.length <= 80,
      }).toEqual({ card: option.title, isOneLine: true });
    }
  });

  /*
   * Where the toggle sits in the field list, which decides two separate
   * things.
   *
   * BasicForm renders a step's fields in declaration order and `sectionTitle`
   * draws a header above the field carrying it, so everything from there down
   * reads as part of that section: a toggle declared before Probe would put
   * the probe picker under a "What to check" heading it has nothing to do
   * with. And the question has to be asked before the fields whose existence
   * it decides — an operator filling the form top to bottom answers "do you
   * want SNMP?" and only then is asked for credentials.
   *
   * Scoped to the toggle's SECTION rather than its step. The step used to end
   * at this toggle; since issue #3678 the short-device-names toggle follows it
   * under a heading of its own. Since issue #3677 the NetBIOS lookup follows
   * it INSIDE "What to check", because that one does put a packet on the
   * wire. So the section is pinned as an exact list: the method question
   * first, the NetBIOS lookup second, and nothing else — a field added later
   * without a heading of its own fails here rather than quietly reading as
   * one more thing the probe sends.
   */
  test("the method is the last question on screen, and precedes every field it gates", async () => {
    await renderPage();

    const declared: Array<string> = (capturedTableProps?.formFields || []).map(
      fieldKeyOf,
    );

    // Target, probe, the method - then the More fields fold.
    expect(declared.indexOf("isSnmpEnabled")).toBe(2);
    expect(fieldNamed(declared[3]!).collapsibleSection).toBeDefined();

    const toggleIndex: number = declared.indexOf("isSnmpEnabled");

    for (const key of GATED_SNMP_STEP_FIELD_KEYS) {
      expect({
        field: key,
        isAskedAfterTheToggle: declared.indexOf(key) > toggleIndex,
      }).toEqual({ field: key, isAskedAfterTheToggle: true });
    }
  });

  /*
   * The old switch's five lines of help are gone from the form: what an ICMP
   * scan imports (devices pinged by the scan's probe) and that SNMP
   * credentials can be added later are the Network Device guide's to say,
   * and the field says it in no more than a line.
   */
  test("no description on the scan-target step runs past one line", async () => {
    await renderPage();

    const onScreen: Array<CapturedFormField> = (
      capturedTableProps?.formFields || []
    ).filter((field: CapturedFormField): boolean => {
      return field.stepId === STEP_SCAN_TARGET && !field.collapsibleSection;
    });

    expect(onScreen.map(fieldKeyOf)).toEqual([
      "cidr",
      "probe",
      "isSnmpEnabled",
    ]);

    for (const field of onScreen) {
      expect({
        field: fieldKeyOf(field),
        isOneLine: (field.description || "").length <= 110,
      }).toEqual({ field: fieldKeyOf(field), isOneLine: true });
    }
  });

  test("the SNMP step is removed for a scan that will send no SNMP", async () => {
    await renderPage();

    expect(stepNamed(STEP_SNMP).showIf?.({ isSnmpEnabled: false })).toBe(false);
  });

  /*
   * The invariant this whole change rests on, and the one that fails
   * silently: ABSENT means SNMP. Read an absent flag as "SNMP is off" and the
   * wizard quietly stops collecting credentials for every scan in the project
   * — a regression with no error message anywhere, whose only symptom is
   * discovery finding addresses instead of devices.
   */
  test.each(VALUES_THAT_MEAN_THE_SCAN_SENDS_SNMP)(
    "the SNMP step stands for %s",
    async (_label: string, values: Record<string, unknown>) => {
      await renderPage();

      expect(stepNamed(STEP_SNMP).showIf?.(values)).toBe(true);
    },
  );

  test.each(VALUES_THAT_ARE_NOT_A_BOOLEAN_FALSE)(
    "%s does not remove the SNMP step",
    async (_label: string, values: Record<string, unknown>) => {
      await renderPage();

      expect(stepNamed(STEP_SNMP).showIf?.(values)).toBe(true);
    },
  );

  /*
   * Only the middle one is conditional. A showIf that drifted onto Scan Target
   * or Schedule would put the form's own step back in reach of being filtered
   * out from under it — the deadlock described at the top of this file, moved
   * to a step nobody was thinking about.
   */
  test("only the SNMP step can remove itself", async () => {
    await renderPage();

    expect(typeof stepNamed(STEP_SNMP).showIf).toBe("function");
    expect(stepNamed(STEP_SCAN_TARGET).showIf).toBeUndefined();
  });

  /*
   * Worth its own test, because it is the thing the issue title tempts you to
   * change. #3445 is NOT "the SNMP question should be optional": a scan that
   * does send SNMP needs credentials to dial with, and relaxing the rule would
   * trade a blocked wizard for a scan the probe cannot run. What changed is
   * that the field is no longer on any step the operator is asked to submit.
   *
   * Before issue #3458 the required question on this step was SNMP Version —
   * the Dropdown "SNMP Version is required" names. The nine flat fields are one
   * CustomComponent editor now, so the required SNMP question is the credential
   * list: same rule, same step, one field.
   */
  test("the credential list is still required — it is the step that disappears, not the rule", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed("snmpConfigs");

    expect(field.required).toBe(true);
    expect(field.stepId).toBe(STEP_SNMP);

    /*
     * The other half of the same sentence: what an ICMP-only scan changes is
     * that the FIELD is not there to be answered. Either half on its own is
     * satisfied by a bug — a required field nothing hides is exactly what
     * blocked an ICMP-only scan, and a hidden field that quietly stopped being
     * required would let a real SNMP scan be created with nothing to try.
     */
    expect(isFieldShown("snmpConfigs", { isSnmpEnabled: false })).toBe(false);
  });

  /*
   * ...and hidden is what makes required harmless, asserted through the code
   * that decides it rather than through a restatement of it. Validation checks
   * showIf BEFORE it checks required (Common/UI/Components/Forms/Validation),
   * so an operator who has turned SNMP off is never told "SNMP Configs is
   * required" about an editor that is not on screen — that sentence, about a
   * question they were not asked, IS issue #3445.
   */
  test("a required credential list stops blocking submission once the scan is ICMP-only", async () => {
    await renderPage();

    const icmpOnly: Dictionary<string> = validationErrorsOnStep({
      stepId: STEP_SNMP,
      values: { cidr: "10.20.30.0/24", isSnmpEnabled: false },
    });

    expect(icmpOnly).toEqual({});

    /*
     * The same untouched form with SNMP left on, to show the rule is alive and
     * it really is the method that silences it: the list is demanded, on this
     * step, before the wizard will move off it.
     */
    const withSnmp: Dictionary<string> = validationErrorsOnStep({
      stepId: STEP_SNMP,
      values: { cidr: "10.20.30.0/24", isSnmpEnabled: true },
    });

    expect(withSnmp["snmpConfigs"]).toContain("required");
  });

  /*
   * Belt and braces, deliberately. The step-level showIf is what an operator
   * sees; this is what holds when there is no step at all — BasicForm renders
   * every field when a form declares no steps, which is exactly how the Edit
   * dialog on this same page lays these fields out (issue #3444). A field gated
   * only by its step would come back, required, in any such form.
   *
   * These are the assertions the nine flat fields used to make one by one,
   * asked of the single field that replaced them (issue #3458) — the
   * credentials are all in the list now, so hiding the list is what hides them.
   */
  test("the credential list is hidden when the scan sends no SNMP", async () => {
    await renderPage();

    expect(isFieldShown("snmpConfigs", { isSnmpEnabled: false })).toBe(false);
  });

  /*
   * The other direction, and the one the negative test above cannot stand in
   * for. A gate written as `if (!item.isSnmpEnabled) { return false; }` passes
   * every hidden-when-off assertion and still hides the editor from an
   * untouched form, from a row written before the column existed, and from a
   * partially selected one — the ABSENT-means-SNMP invariant, broken at the
   * only level that survives a form with no steps.
   *
   * The full state table is kept for exactly that reason: the absent case is
   * the whole of #3445. It is also what "a field with no reveal rule of its own
   * is shown whenever the method allows it" used to pin — snmpConfigs has no
   * reveal rule beyond the gate, so the gate's answer IS the field's answer,
   * for every state below.
   */
  test.each(VALUES_THAT_MEAN_THE_SCAN_SENDS_SNMP)(
    "the credential list is asked for given %s",
    async (_label: string, values: Record<string, unknown>) => {
      await renderPage();

      expect(isFieldShown("snmpConfigs", values)).toBe(true);
    },
  );

  test.each(VALUES_THAT_ARE_NOT_A_BOOLEAN_FALSE)(
    "%s does not hide the credential list",
    async (_label: string, values: Record<string, unknown>) => {
      await renderPage();

      expect(isFieldShown("snmpConfigs", values)).toBe(true);
    },
  );

  /*
   * The inventory is the point: a second field added to this step later — a
   * per-scan timeout, a retry count — reaches it without passing through
   * anything above, and this test fails until GATED_SNMP_STEP_FIELD_KEYS names
   * it, which is what forces it through the gating assertions rather than past
   * them. It is one field today, and every claim made about "the SNMP fields"
   * is a claim about that one.
   */
  test("the SNMP step holds exactly the fields gated on the scan's method", async () => {
    await renderPage();

    const onTheSnmpStep: Array<string> = (capturedTableProps?.formFields || [])
      .filter((field: CapturedFormField): boolean => {
        return field.stepId === STEP_SNMP;
      })
      .map(fieldKeyOf);

    expect(onTheSnmpStep).toEqual(GATED_SNMP_STEP_FIELD_KEYS);

    for (const key of GATED_SNMP_STEP_FIELD_KEYS) {
      const field: CapturedFormField = fieldNamed(key);

      /*
       * The repeated editor, required — the shape the gate exists to switch
       * off. (The wiring describe above owns the fuller claim about what this
       * field is bound to and what it renders.)
       */
      expect(field.fieldType).toBe(FormFieldSchemaType.CustomComponent);
      expect(field.required).toBe(true);

      // ...and it really carries a gate of its own, not only a step that hides.
      expect(typeof field.showIf).toBe("function");
      expect(isFieldShown(key, { isSnmpEnabled: false })).toBe(false);
    }
  });

  /*
   * WHERE THE V3 REVEAL RULES WENT, and why they are still asserted here.
   *
   * They used to be showIf callbacks on the nine flat fields of this step, so
   * "the method gate composes with the v3 reveal rules instead of replacing
   * them" was a claim about two rules stacked on one field. Issue #3458 turned
   * those nine fields into one repeated editor, and the reveal chain moved
   * INSIDE it: SnmpConfigListEditor
   * (App/FeatureSet/Dashboard/src/Components/NetworkDevice) asks isSnmpV3 /
   * isSnmpV3WithAuth / isSnmpV3WithPriv per CARD, and imports all three from
   * Pages/NetworkDevice/SnmpConfigFormFields so that it and the NetworkDevice
   * forms cannot answer "when do we ask for a privacy key?" differently.
   *
   * So the composition is pinned where it now lives — against a config object,
   * through the very predicates the editor calls — rather than dropped along
   * with the fields that used to carry it. The guarantee is unchanged: a scan
   * that sends SNMP is asked for exactly the credentials its version and
   * security level need, and a scan that sends none is asked for nothing at
   * all. The two levels compose the same way they always did; only the second
   * one moved.
   *
   * (That the editor really calls these rather than re-deriving them, and that
   * what it reveals matches what the validator demands, is
   * App/Tests/Dashboard/SnmpConfigListEditorWiring.test.ts.)
   */
  test("the v3 reveal chain still gates a credential card, where it moved to", async () => {
    await renderPage();

    const v3AuthPriv: SnmpV3RevealSource = {
      snmpVersion: "V3",
      snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
    };

    expect(isSnmpV3(v3AuthPriv)).toBe(true);
    expect(isSnmpV3WithAuth(v3AuthPriv)).toBe(true);
    expect(isSnmpV3WithPriv(v3AuthPriv)).toBe(true);

    // Same security level, a version that has no v3 credentials at all.
    const v2cAuthPriv: SnmpV3RevealSource = {
      ...v3AuthPriv,
      snmpVersion: "V2c",
    };

    expect(isSnmpV3(v2cAuthPriv)).toBe(false);
    expect(isSnmpV3WithAuth(v2cAuthPriv)).toBe(false);
    expect(isSnmpV3WithPriv(v2cAuthPriv)).toBe(false);

    // Right version, a security level that sends no privacy material.
    const v3AuthNoPriv: SnmpV3RevealSource = {
      ...v3AuthPriv,
      snmpV3SecurityLevel: SnmpSecurityLevel.AuthNoPriv,
    };

    expect(isSnmpV3(v3AuthNoPriv)).toBe(true);
    expect(isSnmpV3WithAuth(v3AuthNoPriv)).toBe(true);
    expect(isSnmpV3WithPriv(v3AuthNoPriv)).toBe(false);
  });

  /*
   * ...and the community string still follows the VERSION, not the method. The
   * editor asks for it on a v1/v2c card and swaps it for the v3 block on a v3
   * card — `!isSnmpV3(config)` is the whole rule, and it is the same one the
   * flat field's showIf used to carry.
   *
   * The method sits one level above that now: an ICMP-only scan has no cards at
   * all, because the editor itself is hidden. That is the "the method still
   * wins over the version when it is off" half of the old test, made at the
   * level the method is now decided on.
   */
  test("the community string still follows the version, and the method still wins over both", async () => {
    await renderPage();

    expect(isSnmpV3({ snmpVersion: "V2c" })).toBe(false);
    expect(isSnmpV3({ snmpVersion: "V3" })).toBe(true);

    /*
     * The card the editor seeds before the operator picks anything. It is a
     * v2c card — never the v3 block — which is why an untouched SNMP step asks
     * for a community string.
     */
    expect(isSnmpV3({})).toBe(false);

    // ...and no card of any version is asked for when the scan sends no SNMP.
    expect(isFieldShown("snmpConfigs", { isSnmpEnabled: false })).toBe(false);
  });

  /*
   * The list has to fetch the method as well as ask for it: the results dialog
   * describes an ICMP-only scan differently ("hosts answered ping", no SNMP
   * filter buttons), and a column that is never selected reads as undefined,
   * which every reader is required to treat as an SNMP scan.
   */
  test("the method is fetched with the list, so the results dialog can read it", async () => {
    await renderPage();

    expect(capturedTableProps?.selectMoreFields?.["isSnmpEnabled"]).toBe(true);
  });
});

/*
 * OneUptime issue #3678: discovered devices imported as
 * "wb-0660-kds01.wbhq.com" when the operator wanted "wb-0660-kds01".
 *
 * The answer is a per-scan choice, asked on the wizard. Everything about it is
 * configuration handed to the (mocked) table — which step it sits on, what it
 * defaults to, what heading it reads under, what its copy promises — so, like
 * the method toggle above, it is asserted off the captured props.
 */
describe("Short device names are asked on the Scan Target step (issue #3678)", () => {
  const KEY: string = "useShortDeviceNames";

  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  /*
   * On the FIRST step, never the SNMP one. An ICMP-only scan removes the SNMP
   * step, and a host with no SNMP is exactly the host named by its reverse-DNS
   * FQDN — so a naming question on that step would vanish for the very scans
   * the issue is about.
   */
  test("the toggle sits on the scan-target step", async () => {
    await renderPage();

    expect(fieldNamed(KEY).stepId).toBe(STEP_SCAN_TARGET);
  });

  test("it is a toggle that does not read as optional", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed(KEY);

    expect(field.fieldType).toBe(FormFieldSchemaType.Toggle);
    expect(field.required).toBe(false);
    expect(field.hideOptionalLabel).toBe(true);
  });

  /*
   * Off unless asked for. The column defaults to false so that a deploy does
   * not rename what existing scans import; the FIELD default is what decides
   * what an untouched wizard submits, and it must agree, or every scan created
   * after the upgrade would quietly start importing short names.
   */
  test("it defaults to off, so an untouched wizard imports full names as before", async () => {
    await renderPage();

    expect(fieldNamed(KEY).defaultValue).toBe(false);
  });

  /*
   * Its own heading, straight after the "What to check" questions. Under
   * "What to check" it would read as one more thing the probe puts on the
   * wire; it sends nothing. Directly after that section's last question (the
   * NetBIOS lookup, since issue #3677) so the step still ends with its yes/no
   * questions, each under the heading that explains it.
   */
  /*
   * Under the Device names heading inside More fields, right after the
   * NetBIOS lookup: both are about what an imported host is called.
   */
  test("it sits under the Device names heading in More fields, after the NetBIOS lookup", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed(KEY);

    expect(field.collapsibleSection?.title).toBe("More fields");
    expect(
      sectionKeys({ stepId: STEP_SCAN_TARGET, sectionTitle: "Device names" }),
    ).toEqual(["isNetbiosLookupEnabled", KEY]);

    const declared: Array<string> = (capturedTableProps?.formFields || []).map(
      fieldKeyOf,
    );

    expect(declared.indexOf(KEY)).toBe(
      declared.indexOf("isNetbiosLookupEnabled") + 1,
    );
  });

  /*
   * Every scan names what it imports, whatever it checks — so nothing may hide
   * the question, and in particular not the scan's method.
   */
  test("nothing hides it, whatever the scan checks", async () => {
    await renderPage();

    expect(fieldNamed(KEY).showIf).toBeUndefined();
  });

  /*
   * A naming choice rewrites nothing else in the form. Contrast the method
   * toggle, whose onChange clears credentials: flipping this must not touch a
   * single value the operator has typed.
   */
  test("switching it rewrites nothing else in the form", async () => {
    await renderPage();

    expect(fieldNamed(KEY).onChange).toBeUndefined();
  });

  test("an unanswered toggle never blocks the first step", async () => {
    await renderPage();

    for (const values of [
      { cidr: "10.20.30.0/24" },
      { cidr: "10.20.30.0/24", [KEY]: false },
      { cidr: "10.20.30.0/24", [KEY]: true },
      { cidr: "10.20.30.0/24", isSnmpEnabled: false },
    ]) {
      expect(
        validationErrorsOnStep({ stepId: STEP_SCAN_TARGET, values })[KEY],
      ).toBeUndefined();
    }
  });

  /*
   * One line: what it does, by example, and that the full name is not lost.
   * The rest - no rescan is needed, devices already imported keep their
   * names, and label or owner rules written against full names stop matching
   * - is in the Network Device guide, under its warning (NetworkScanMethodDocs
   * in App's docs suites holds the guide to it).
   */
  test("the description shows the short form and says the full name is kept as the DNS Name", async () => {
    await renderPage();

    const description: string = fieldNamed(KEY).description || "";

    expect(description).toContain("'core-sw-01'");
    expect(description).toContain("'core-sw-01.corp.example.com'");
    expect(description).toContain("The full name is kept");
    expect(description).toContain("DNS Name");
    expect(description.length).toBeLessThanOrEqual(110);
  });

  /*
   * Selected with the list, so the row a Review dialog starts from carries the
   * scan's naming choice rather than an undefined that reads as "full names".
   * (The dialog's own fresh read selects it too — see
   * DiscoveryReviewInventoryRefresh.test.tsx.)
   */
  test("the naming choice is fetched with the list", async () => {
    await renderPage();

    expect(capturedTableProps?.selectMoreFields?.[KEY]).toBe(true);
  });
});

/*
 * OneUptime issue #3677: hosts with no DNS record and no SNMP were shown only
 * as raw addresses. A scan can now have its probe ask those hosts for their
 * NetBIOS name over UDP 137.
 *
 * It SENDS TRAFFIC, which is what separates it from the naming toggle above:
 * where it sits, what an untouched wizard does with it and what its copy
 * promises are the whole of how an operator learns that. All of that is
 * configuration handed to the (mocked) table, so it is asserted off the
 * captured props like the other toggles on this step.
 */
describe("NetBIOS name lookup is asked on the Scan Target step (issue #3677)", () => {
  const KEY: string = "isNetbiosLookupEnabled";

  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  /*
   * On the FIRST step, never the SNMP one, for the naming toggle's reason and
   * more sharply: an ICMP-only scan removes the SNMP step, and a host that does
   * not answer SNMP is exactly the host with nothing else to be named by.
   */
  test("the toggle sits on the scan-target step, never on the step ICMP-only scans remove", async () => {
    await renderPage();

    expect(fieldNamed(KEY).stepId).toBe(STEP_SCAN_TARGET);
    expect(fieldNamed(KEY).stepId).not.toBe(STEP_SNMP);
  });

  test("it is a toggle that does not read as optional", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed(KEY);

    expect(field.fieldType).toBe(FormFieldSchemaType.Toggle);
    expect(field.required).toBe(false);
    expect(field.hideOptionalLabel).toBe(true);
  });

  /*
   * ON for a scan being created, OFF in the column — deliberately different.
   *
   * The column speaks for every scan that existed before the upgrade, and a
   * recurring scan on a regulated network must not start sending NBSTAT
   * queries because a deploy happened. The field default speaks for a scan
   * being created now, by an operator looking at the toggle and the paragraph
   * that explains it. Pinned together, so that "fixing" either one to match
   * the other has to be done on purpose.
   */
  test("it defaults to on for a new scan, while existing scans stay off", async () => {
    await renderPage();

    expect(fieldNamed(KEY).defaultValue).toBe(true);
    expect(
      new NetworkDeviceDiscoveryScan().getTableColumnMetadata(KEY).defaultValue,
    ).toBe(false);
  });

  /*
   * Under "What to check", with no heading of its own: it is a question about
   * what the probe asks each host, which is what that heading is about. And
   * BEFORE "Device names" — BasicForm draws a heading above the field that
   * declares it, so a NetBIOS toggle declared after useShortDeviceNames would
   * read as a naming preference that sends nothing.
   */
  /*
   * The heading of the naming switches inside More fields: the NetBIOS name
   * is one of the names a host can be given, in the order the heading
   * spells out. Its description still says it puts a packet on the wire.
   */
  test("it opens the Device names heading in More fields, before the short-names switch", async () => {
    await renderPage();

    const field: CapturedFormField = fieldNamed(KEY);

    expect(field.collapsibleSection?.title).toBe("More fields");
    expect(field.sectionTitle).toBe("Device names");

    const declared: Array<string> = (capturedTableProps?.formFields || []).map(
      fieldKeyOf,
    );

    expect(declared.indexOf(KEY)).toBe(declared.indexOf("name") + 1);
    expect(declared.indexOf(KEY)).toBeLessThan(
      declared.indexOf("useShortDeviceNames"),
    );
    expect(field.description || "").toContain("UDP 137");
  });

  /*
   * Nothing may hide it, and in particular not the scan's method: ICMP-only
   * scans are precisely the ones whose hosts have no SNMP name to fall back on.
   */
  test("nothing hides it, whatever the scan checks", async () => {
    await renderPage();

    expect(fieldNamed(KEY).showIf).toBeUndefined();
  });

  // Contrast the method toggle: flipping this must not touch any other value.
  test("switching it rewrites nothing else in the form", async () => {
    await renderPage();

    expect(fieldNamed(KEY).onChange).toBeUndefined();
  });

  test("an unanswered or either-way toggle never blocks the first step", async () => {
    await renderPage();

    for (const values of [
      { cidr: "10.20.30.0/24" },
      { cidr: "10.20.30.0/24", [KEY]: false },
      { cidr: "10.20.30.0/24", [KEY]: true },
      { cidr: "10.20.30.0/24", isSnmpEnabled: false, [KEY]: true },
    ]) {
      expect(
        validationErrorsOnStep({ stepId: STEP_SCAN_TARGET, values })[KEY],
      ).toBeUndefined();
    }
  });

  test("the title says what it looks up: the Windows name, over NetBIOS (issue #4518)", async () => {
    await renderPage();

    expect(fieldNamed(KEY).title).toContain("NetBIOS");
    expect(fieldNamed(KEY).title).toContain("Windows");
    /*
     * It no longer says "for hosts DNS doesn't name": since #4518 the probe
     * asks hosts DNS named too, so the old title would be false.
     */
    expect(fieldNamed(KEY).title).not.toContain("DNS");
  });

  /*
   * One line, and the two things to know before leaving it on: what it puts
   * on the wire (a question to each host SNMP did not name, over UDP 137) and
   * when to turn it off. The limits the probe enforces whatever this says
   * (private addresses only, never from a global probe), the firewall rule it
   * needs and that the name it finds wins over DNS are in the Network Device
   * guide's NetBIOS section and the Device names heading above the switch.
   */
  test("the description says which hosts are asked, on which port, and when to turn it off", async () => {
    await renderPage();

    const description: string = fieldNamed(KEY).description || "";

    expect(description).toContain("hosts with no SNMP name");
    // Hosts reverse DNS named are asked too: the old wording would lie.
    expect(description).not.toContain("no reverse-DNS name");
    expect(description).toContain("Windows name");
    expect(description).toContain("UDP 137");
    expect(description).toContain("Turn it off if your intrusion detection");
    expect(description.length).toBeLessThanOrEqual(120);
  });

  /*
   * The "Device names" heading explains how a host is named, in order — the
   * one naming rule's order (DeviceNameRule): the device's own names first,
   * SNMP then NetBIOS (its Windows name), then the reverse-DNS name, then
   * the address (#4518) - in one sentence.
   */
  test("the Device names section describes the naming order: own names, then DNS, then the address", async () => {
    await renderPage();

    const sectionDescription: string = fieldNamed(KEY).sectionDescription || "";

    const snmp: number = sectionDescription.indexOf("SNMP name");
    const netbios: number = sectionDescription.indexOf(
      "Windows (NetBIOS) name",
    );
    const reverseDns: number = sectionDescription.indexOf("reverse-DNS name");
    const address: number = sectionDescription.indexOf("its address");

    expect(snmp).toBeGreaterThan(-1);
    expect(netbios).toBeGreaterThan(snmp);
    expect(reverseDns).toBeGreaterThan(netbios);
    expect(address).toBeGreaterThan(reverseDns);
    expect(sectionDescription.length).toBeLessThanOrEqual(120);
  });
});

/*
 * Turning the toggle off is not only a visibility change — it has to unsay
 * what the operator already said. ModelForm builds the request body from every
 * DECLARED field without asking whether it was visible, so a v3 passphrase
 * typed before they changed their mind is still posted, stored, and sitting on
 * a scan that will never send it.
 */
describe("Turning SNMP off clears the credentials the scan will never send", () => {
  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  /*
   * A form the operator has filled in and then changed their mind about.
   *
   * `snmpConfigs` is where a scan's community strings and v3 passphrases
   * actually live since issue #3458 — three credential sets, one of them
   * carrying an authPriv key pair — and the nine flat columns beside it are the
   * ones the server mirrors from that list. Both have to be unsaid: the list
   * because it is what would be stored, the columns because a value that
   * reached the form some other way must not ride along either.
   */
  const TYPED_IN_CREDENTIALS: Record<string, unknown> = {
    snmpConfigs: MIXED_SUBNET_SNMP_CONFIGS,
    snmpVersion: "V3",
    snmpCommunityString: "public",
    snmpPort: 1161,
    snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
    snmpV3Username: "netops",
    snmpV3AuthProtocol: "sha",
    snmpV3AuthKey: "auth-passphrase",
    snmpV3PrivProtocol: "aes",
    snmpV3PrivKey: "priv-passphrase",
  };

  test.each([
    /*
     * First, because it is the one that matters now: the credential list is
     * what a scan actually sends, and ModelForm builds the request body from
     * every DECLARED field without asking whether it was visible. A list left
     * in the form is a list stored on a scan that will never dial it.
     */
    "snmpConfigs",
    "snmpCommunityString",
    "snmpPort",
    "snmpV3SecurityLevel",
    "snmpV3Username",
    "snmpV3AuthProtocol",
    "snmpV3AuthKey",
    "snmpV3PrivProtocol",
    "snmpV3PrivKey",
  ])("%s is cleared on the way past", async (key: string) => {
    await renderPage();

    const cleared: Record<string, unknown> = valuesAfterTurningSnmpOff({
      ...TYPED_IN_CREDENTIALS,
    });

    expect(Object.prototype.hasOwnProperty.call(cleared, key)).toBe(true);
    expect(cleared[key]).toBeUndefined();
  });

  /*
   * The one exception, and the reason it is an exception.
   *
   * Clearing snmpVersion would leave the column holding nothing where every
   * other writer of this model — the NetworkDevice forms, the API — expects a
   * version. It was a REQUIRED Dropdown on this very step until issue #3458
   * folded it into the credential list, and emptying it then meant being told
   * "SNMP Version is required" about a control that visibly read V2c the moment
   * SNMP went back on: issue #3445's own symptom, reintroduced by the fix for
   * it. The reset outlived the field, and so does the rule.
   *
   * Pinned to DEFAULT_SNMP_VERSION, the constant SnmpConfigFormFields exports
   * and the page writes from, rather than to a field defaultValue this wizard
   * no longer declares — one constant, so the two cannot drift.
   */
  test("snmpVersion is reset to the shared default rather than emptied", async () => {
    await renderPage();

    const cleared: Record<string, unknown> = valuesAfterTurningSnmpOff({
      ...TYPED_IN_CREDENTIALS,
    });

    expect(cleared["snmpVersion"]).toBe(DEFAULT_SNMP_VERSION);
    expect(cleared["snmpVersion"]).toBe("V2c");
    expect(cleared["snmpVersion"]).not.toBeUndefined();
    expect(cleared["snmpVersion"]).not.toBe("");
    expect(cleared["snmpVersion"]).not.toBeNull();
  });

  /*
   * The sweep across everything the toggle owns rather than key by key:
   * whatever an individual value's treatment is — emptied, or reset to a
   * default — nothing the operator typed may survive the switch. The credential
   * list is in that sweep, because that is where the credentials are (issue
   * #3458), and so are the nine columns derived from it.
   *
   * It does NOT force a new SNMP setting to be handled. Both
   * SNMP_KEYS_THE_TOGGLE_MUST_CLEAR and TYPED_IN_CREDENTIALS are written by
   * hand in this file and are blind to a key nobody listed. The test that fails
   * until a new field is named is "the SNMP step holds exactly the fields gated
   * on the scan's method".
   */
  test("every SNMP value is either cleared or reset, none is left as typed", async () => {
    await renderPage();

    const cleared: Record<string, unknown> = valuesAfterTurningSnmpOff({
      ...TYPED_IN_CREDENTIALS,
    });

    for (const key of SNMP_KEYS_THE_TOGGLE_MUST_CLEAR) {
      expect(Object.prototype.hasOwnProperty.call(cleared, key)).toBe(true);
      expect(cleared[key]).not.toBe(TYPED_IN_CREDENTIALS[key]);
    }
  });

  test("the method itself is recorded as off", async () => {
    await renderPage();

    expect(
      valuesAfterTurningSnmpOff({ ...TYPED_IN_CREDENTIALS })["isSnmpEnabled"],
    ).toBe(false);
  });

  /*
   * FormField calls onChange BEFORE setFieldValue and setFieldValue spreads
   * from the object handed back here, so anything this drops is dropped for
   * good — including the three answers that have nothing to do with SNMP.
   */
  test("everything that is not an SNMP setting is left exactly as it was", async () => {
    await renderPage();

    const cleared: Record<string, unknown> = valuesAfterTurningSnmpOff({
      name: "Router Discovery - Region 1100",
      cidr: "10.16-22.0-255.51-66",
      probe: "22222222-2222-4222-8222-222222222222",
      isRecurring: true,
      rescanIntervalInMinutes: 60,
      ...TYPED_IN_CREDENTIALS,
    });

    expect(cleared["name"]).toBe("Router Discovery - Region 1100");
    expect(cleared["cidr"]).toBe("10.16-22.0-255.51-66");
    expect(cleared["probe"]).toBe("22222222-2222-4222-8222-222222222222");
    expect(cleared["isRecurring"]).toBe(true);
    expect(cleared["rescanIntervalInMinutes"]).toBe(60);
  });

  /*
   * A NEW object, never the caller's. Mutating the values in place and handing
   * the same reference back is the classic React state bug: the object is
   * reference-equal to the one already in state, so nothing re-renders and the
   * credential boxes keep showing what was supposedly cleared.
   */
  test("the operator's values are rewritten into a new object, not mutated", async () => {
    await renderPage();

    const typed: Record<string, unknown> = { ...TYPED_IN_CREDENTIALS };
    const cleared: Record<string, unknown> = valuesAfterTurningSnmpOff(typed);

    expect(cleared).not.toBe(typed);
    expect(typed["snmpV3PrivKey"]).toBe("priv-passphrase");
    expect(typed["snmpCommunityString"]).toBe("public");
    /*
     * The list too, and by reference: the editor holds the same array the form
     * does, so splicing it here instead of dropping the key would empty the
     * cards on screen under a component that never asked to be re-rendered.
     */
    expect(typed["snmpConfigs"]).toBe(MIXED_SUBNET_SNMP_CONFIGS);
    expect(MIXED_SUBNET_SNMP_CONFIGS).toHaveLength(3);
  });

  /*
   * A form where nothing was typed yet still has to come out cleared, and what
   * that buys is FORM state, not wire state. setFieldValue spreads from the
   * object handed back here, so a key this object does not carry leaves
   * whatever the form already held in place — including a value typed on an
   * earlier visit to the step, since the toggle sits BEFORE these fields and
   * they are reachable again the moment SNMP goes back on.
   *
   * On the wire it buys nothing: the values written are `undefined`, and
   * JSON.stringify drops undefined properties, so the create request carries
   * no SNMP keys at all. What stops the column defaults filling them back in
   * is the server hook nulling them, which is asserted in
   * Tests/Server/Services/NetworkDeviceDiscoveryScanService.test.ts.
   */
  test("a form with nothing typed in it still comes out with the SNMP keys cleared", async () => {
    await renderPage();

    const cleared: Record<string, unknown> = valuesAfterTurningSnmpOff({});

    for (const key of SNMP_KEYS_THE_TOGGLE_MUST_CLEAR) {
      expect(Object.prototype.hasOwnProperty.call(cleared, key)).toBe(true);
    }

    expect(cleared["snmpConfigs"]).toBeUndefined();
    expect(cleared["snmpCommunityString"]).toBeUndefined();
    expect(cleared["snmpVersion"]).toBe(DEFAULT_SNMP_VERSION);
  });

  /*
   * Turning it back ON must rewrite nothing. Re-applying a default here would
   * stamp over credentials the operator had already typed on a previous visit
   * to the step — and the toggle is on the step BEFORE those fields, so they
   * are reachable again immediately.
   */
  test("turning SNMP back on rewrites nothing at all", async () => {
    await renderPage();

    expect(
      toggleScanMethodTo(true, { ...TYPED_IN_CREDENTIALS }),
    ).not.toHaveBeenCalled();
  });
});

/*
 * The size of the sweep, said out loud before it is queued (issue #3445's
 * sibling complaint: an ICMP-only scan is the one people run over big ranges).
 *
 * The most surprising thing about octet-range notation is how much of it there
 * is — 10.16-22.0-255.51-66 is 28,672 addresses — and nothing on the form said
 * so until the sweep had already been handed to a probe.
 */
describe("Scan Target says how big the sweep is while it is being typed", () => {
  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  /*
   * 254 rather than 256: the parser drops the network and broadcast addresses
   * of any block bigger than a /31, exactly as the probe's expansion does, so
   * the number on the form is the number of addresses that will actually be
   * pinged.
   */
  test("a CIDR target renders its address count", async () => {
    await renderPage();

    expect(renderTargetSizeHint("192.168.1.0/24")).toBe(
      "This target sweeps 254 addresses.",
    );
  });

  test("an octet range renders the much larger count it expands to, with thousands separators", async () => {
    await renderPage();

    expect(renderTargetSizeHint("10.16-22.0-255.51-66")).toBe(
      "This target sweeps 28,672 addresses.",
    );
  });

  /*
   * "1 addresses" is the kind of detail that makes a product feel unfinished,
   * and a single-address target is a completely ordinary thing to type while
   * checking one host.
   */
  test("a single-address target says 1 address, not 1 addresses", async () => {
    await renderPage();

    expect(renderTargetSizeHint("10.0.0.5")).toBe(
      "This target sweeps 1 address.",
    );
  });

  /*
   * The hint is gated on the COUNT, not on validity — which is what makes it
   * useful in the one case where the size IS the problem. A target over the
   * ceiling states its size right next to the error explaining why that size
   * is refused, and the two have to be the SAME number: the hint counts with
   * ScanTargetUtil.countHosts while the refusal counts inside
   * getValidationError's own parse, so nothing but these literals stops a form
   * from reading "sweeps 16,777,216 addresses" above "expands to 16,777,214
   * addresses, exceeding the 32,768-address scan limit".
   */
  test("a target over the address ceiling states its size, and the refusal quotes the same number", async () => {
    await renderPage();

    expect(renderTargetSizeHint("10.0.0.0/8")).toBe(
      "This target sweeps 16,777,214 addresses.",
    );

    expect(ScanTargetUtil.getValidationError("10.0.0.0/8")).toContain(
      "expands to 16,777,214 addresses, exceeding the 32,768-address scan limit",
    );
  });

  test("a target exactly at the ceiling states the ceiling", async () => {
    await renderPage();

    const atLimit: string = "10.0.0-127.0-255";

    expect(ScanTargetUtil.countHosts(atLimit)).toBe(
      ScanTargetUtil.MAX_SCAN_HOSTS,
    );
    expect(renderTargetSizeHint(atLimit)).toBe(
      "This target sweeps 32,768 addresses.",
    );
  });

  /*
   * countHosts returns 0 for anything it cannot parse, and a half-typed target
   * is unparseable for most of the time it is being typed. Saying nothing is
   * what keeps the hint from talking over the inline validation message.
   */
  test.each([
    ["an empty box", ""],
    ["a blank box", "   "],
    ["an untouched box", undefined],
    ["a cleared box", null],
    ["free text", "not-a-target"],
    ["a half-typed target", "10.0.0."],
    ["a bad prefix", "192.168.1.0/99"],
    ["a reversed range", "10.22-16.0.1"],
    ["an out-of-range octet", "10.0.0.256"],
    /*
     * Over the parser's length cap — and deliberately just another unparseable
     * input here rather than a test OF that cap. The grammar caps a
     * well-formed target at 31 characters
     * ("255-255.255-255.255-255.255-255"), so nothing longer than
     * MAX_TARGET_LENGTH can be well-formed and no assertion about this hint
     * can tell the length gate apart from the syntax rules. The gate is pinned
     * where it is observable — by the message text, in "a target past the
     * parser's length cap is refused on this step" — and its effect on this
     * hint is pinned from below: lower the cap under 20 and the octet-range
     * count above stops rendering.
     */
    [
      "a target longer than the parser will look at",
      "1".repeat(ScanTargetUtil.MAX_TARGET_LENGTH + 1),
    ],
  ])("%s renders nothing", async (_label: string, target: unknown) => {
    await renderPage();

    expect(renderTargetSizeHint(target)).toBeUndefined();
  });

  // The box is trimmed before it is counted, same as it is before it is validated.
  test("surrounding whitespace does not stop the count", async () => {
    await renderPage();

    expect(renderTargetSizeHint("  192.168.1.0/24  ")).toBe(
      "This target sweeps 254 addresses.",
    );
  });
});

/*
 * Long probe messages must remain readable without overlapping adjacent
 * columns (#3585). Discovery now places them beneath the scan identity in a
 * disclosure (#3672), leaving room for live progress and row actions. These
 * assertions preserve the original containment guarantee through that change;
 * the browser suite measures the resulting widths and horizontal overflow.
 */
describe("long status messages wrap inside their own column (issue #3585)", () => {
  /*
   * The sentence the server actually writes, inlined rather than imported:
   * Common/Server/Services/NetworkDeviceDiscoveryScanService.ts is a server
   * module that pulls in the database layer, and this is a UI test. Copying it
   * is deliberate — a reword on the server side surfaces here as a failure,
   * which is the moment to re-check that the reworded sentence still wraps.
   */
  const RETIRE_MESSAGE: string =
    "Settings changed, so this scan is queued to run again. The hosts the previous run found have been cleared - they described settings this scan no longer has.";

  /*
   * The retired row itself: no host counts (the payload nulls them) and the
   * sentence above. This is the row an operator sees straight after pressing
   * Save on the Edit dialog, and the row screenshotted in the issue.
   */
  const RETIRED_SCAN: Partial<NetworkDeviceDiscoveryScan> = {
    respondedHostCount: null,
    statusMessage: RETIRE_MESSAGE,
  } as unknown as Partial<NetworkDeviceDiscoveryScan>;

  /*
   * The captured column as the type TableRow's helpers take. The mock stores
   * the page's own column objects under a looser local type, so this is a cast
   * rather than a copy — the helpers run over the very objects the page
   * declared.
   */
  function tableColumnFor(
    title: string,
  ): TableColumn<NetworkDeviceDiscoveryScan> {
    return columnByTitle(
      title,
    ) as unknown as TableColumn<NetworkDeviceDiscoveryScan>;
  }

  function cellClassNameFor(title: string): string {
    return getTableCellClassName<NetworkDeviceDiscoveryScan>({
      column: tableColumnFor(title),
      isLastRenderedColumn: false,
    });
  }

  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);

    const probe: Probe = new Probe();
    probe.id = new ObjectID("22222222-2222-4222-8222-222222222222");
    probe.name = "Datacenter Probe";

    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([probe] as never);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  test.each(["Scan", "Status", "Responded Hosts", "Probe", "Recurrence"])(
    "%s contains multiline content without inheriting nowrap",
    async (title: string) => {
      await renderPage();
      expect(columnByTitle(title).wrapContent).toBe(true);
      expect(cellClassNameFor(title)).toContain("whitespace-normal");
      expect(cellClassNameFor(title)).toContain("break-words");
      expect(cellClassNameFor(title)).not.toContain("whitespace-nowrap");
    },
  );

  test("the scan explanation has a wider cap than the compact result count", async () => {
    await renderPage();
    /*
     * Each column's own cap, with the floor every wrapping column keeps
     * (min-w-[10rem]) so it is never squeezed to a word or two a line.
     */
    expect(
      getTableCellContentClassName<NetworkDeviceDiscoveryScan>(
        tableColumnFor("Scan"),
      ),
    ).toBe("max-w-sm min-w-[10rem] [&>*]:align-top");
    expect(
      getTableCellContentClassName<NetworkDeviceDiscoveryScan>(
        tableColumnFor("Responded Hosts"),
      ),
    ).toBe("max-w-xs min-w-[10rem] [&>*]:align-top");
  });

  test.each(["Started", "Scan Target"])(
    "the optional %s value stays on one line",
    async (title: string) => {
      await renderPage();
      expect(columnByTitle(title).wrapContent).toBeFalsy();
      expect(cellClassNameFor(title)).toContain("whitespace-nowrap");
    },
  );

  test("the optional target retains the table's ordinary text styling", async () => {
    await renderPage();
    expect(columnByTitle("Scan Target").contentClassName).toBe(
      "text-sm text-gray-900",
    );
  });

  test("column width caps go through the wrapping renderer", async () => {
    await renderPage();
    const columns: Array<CapturedColumn> = capturedTableProps?.columns || [];
    expect(columns.length).toBeGreaterThan(0);
    for (const column of columns) {
      expect(column.contentClassName || "").not.toContain("max-w-");
    }
  });

  /*
   * The whole sentence is in the scan cell, once — clamped to a two-line
   * preview on screen, with "Show details" to open it when the preview cuts
   * it short (issue #3842, covered in its own describe block below).
   */
  test("the entire retired-run explanation remains available in the scan cell", async () => {
    await renderPage();
    const container: HTMLElement = renderCellContainer("name", RETIRED_SCAN);
    const message: HTMLParagraphElement | null =
      container.querySelector("p[id]");

    expect(message).not.toBeNull();
    expect(message?.textContent).toBe(RETIRE_MESSAGE);
    expect(message).toHaveClass("line-clamp-2", "break-words");
    expect(container.textContent?.split(RETIRE_MESSAGE)).toHaveLength(2);
  });

  test("counts and ping-only hosts stay visible with their explanation in the scan column", async () => {
    await renderPage();
    const reportedScan: Partial<NetworkDeviceDiscoveryScan> = {
      status: "Completed",
      respondedHostCount: 0,
      scannedHostCount: 254,
      discoveredDevices: [
        { ipAddress: "10.0.0.4", snmpReachable: false },
        { ipAddress: "10.0.0.9", snmpReachable: false },
      ],
      statusMessage: RETIRE_MESSAGE,
    } as unknown as Partial<NetworkDeviceDiscoveryScan>;
    const results: HTMLElement = renderRespondedHostsCell(reportedScan);
    expect(results.textContent).toContain("0 of 254 hosts");
    expect(results.textContent).toContain("+ 2 alive without SNMP");
    expect(results.textContent).not.toContain(RETIRE_MESSAGE);
    expect(renderCellContainer("name", reportedScan).textContent).toContain(
      RETIRE_MESSAGE,
    );
  });

  test("an unreported row explains that no results have arrived", async () => {
    await renderPage();
    expect(renderRespondedHostsCell({}).textContent).toBe(
      "No discovery results were reported.",
    );
  });

  /*
   * The Recurrence cell in the state RETIRE_RUN_PAYLOAD actually writes:
   * recurring, Pending, nextScanAt NULL. This row is the sibling of the one
   * above — the same save produces both — so the wrap flag added to this
   * column has to leave its wording alone.
   */
  test("a retired recurring scan still says the next run waits for this one", async () => {
    await renderPage();

    expect(
      renderRecurrenceCell({
        isRecurring: true,
        rescanIntervalInMinutes: 60,
        status: "Pending",
        nextScanAt: null,
      } as unknown as Partial<NetworkDeviceDiscoveryScan>),
    ).toContain("Next scan is scheduled when this run finishes");
  });

  /*
   * The warning branch from issue #3444 — a recurring scan that has finished
   * with nothing scheduled will never run again — including the colour that
   * makes it read as a warning rather than as a caption.
   */
  test("the never-again warning keeps its wording and its colour", async () => {
    await renderPage();

    const container: HTMLElement = renderRecurrenceCellElement({
      isRecurring: true,
      rescanIntervalInMinutes: 60,
      status: "Completed",
      nextScanAt: null,
    } as unknown as Partial<NetworkDeviceDiscoveryScan>);

    expect(container.textContent).toContain(
      "No next scan is scheduled. Open Edit and save to schedule one.",
    );
    expect(container.querySelector(".text-yellow-600")).toBeTruthy();
  });

  // The two branches the fix had no business touching at all.
  test("a scan that does not repeat still reads as on demand", async () => {
    await renderPage();

    expect(renderRecurrenceCell({ isRecurring: false })).toBe("On demand");
  });

  test("a scheduled scan still hangs the exact date off a tooltip", async () => {
    await renderPage();

    const nextScanAt: Date = new Date(Date.now() + 30 * 60000);

    const container: HTMLElement = renderRecurrenceCellElement({
      isRecurring: true,
      rescanIntervalInMinutes: 60,
      status: "Completed",
      nextScanAt: nextScanAt,
    });

    expect(container.textContent).toContain("Next scan");
    /*
     * The cell shows a relative time and keeps the absolute one on the title,
     * formatted by the same utility this expectation is built with.
     */
    expect(
      container.querySelector(
        `[title="${OneUptimeDate.getDateAsLocalFormattedString(nextScanAt)}"]`,
      ),
    ).toBeTruthy();
  });
});

/*
 * OneUptime issue #3842: in the Scan cell, "Show details" and "Hide details"
 * displayed the same information. The cell always rendered the toggle, its
 * collapsed state was the status message clamped to two lines and its
 * expanded state was the same message again — so a message that fits in two
 * lines, like the probe's summary of a healthy sweep, looked identical either
 * way.
 *
 * The component's own behaviour is covered in
 * DiscoveryScanStatusMessage.test.tsx. These tests hold the page's use of it:
 * the Scan cell renders the message once, names the scan in the toggle, and
 * offers the toggle only when the preview cuts the message short.
 */
describe("the Scan cell's status message (issue #3842)", () => {
  // The messages in the report's recording, verbatim.
  const REPORTED_SWITCH_MESSAGE: string =
    "Swept 15360 hosts: 2906 answered ICMP ping, 2888 answered SNMP.";
  const REPORTED_ROUTER_MESSAGE: string =
    "Swept 2560 hosts: 917 answered ICMP ping, 460 answered SNMP.";

  const RETIRE_MESSAGE: string =
    "Settings changed, so this scan is queued to run again. The hosts the previous run found have been cleared - they described settings this scan no longer has.";

  // The width of the Scan column in the report's recording.
  const DESKTOP_CHARACTERS_PER_LINE: number = 48;

  const REPORTED_SWITCH_SCAN: Partial<NetworkDeviceDiscoveryScan> = {
    name: "Switch Discovery - WBHQ Unit/Core Switches",
    cidr: "10.240-249.0-255.220-225",
    status: "Completed",
    isRecurring: true,
    rescanIntervalInMinutes: 20,
    scannedHostCount: 15360,
    respondedHostCount: 2888,
    statusMessage: REPORTED_SWITCH_MESSAGE,
  } as unknown as Partial<NetworkDeviceDiscoveryScan>;

  const REPORTED_ROUTER_SCAN: Partial<NetworkDeviceDiscoveryScan> = {
    name: "Router Discovery - WBHQ Unit/Core Routers",
    cidr: "10.240-249.0-255.1",
    status: "Completed",
    isRecurring: true,
    rescanIntervalInMinutes: 20,
    scannedHostCount: 2560,
    respondedHostCount: 460,
    statusMessage: REPORTED_ROUTER_MESSAGE,
  } as unknown as Partial<NetworkDeviceDiscoveryScan>;

  const RETIRED_SCAN: Partial<NetworkDeviceDiscoveryScan> = {
    name: "Core switches",
    cidr: "10.0.0.0/24",
    status: "Pending",
    respondedHostCount: null,
    statusMessage: RETIRE_MESSAGE,
  } as unknown as Partial<NetworkDeviceDiscoveryScan>;

  let layout: TextClampLayout | null = null;

  function installLayout(
    charactersPerLine: number = DESKTOP_CHARACTERS_PER_LINE,
  ): TextClampLayout {
    layout = installTextClampLayout({ charactersPerLine: charactersPerLine });
    return layout;
  }

  function scanCell(
    scan: Partial<NetworkDeviceDiscoveryScan>,
  ): React.ReactElement {
    const column: CapturedColumn = columnNamed("name");

    if (!column.getElement) {
      throw new Error("The Scan column renders no element");
    }

    return (
      <MemoryRouter>
        {column.getElement(scan as NetworkDeviceDiscoveryScan)}
      </MemoryRouter>
    );
  }

  function renderScanCell(
    scan: Partial<NetworkDeviceDiscoveryScan>,
  ): RenderResult {
    return render(scanCell(scan));
  }

  function labelOf(scan: Partial<NetworkDeviceDiscoveryScan>): string {
    return ScanNameUtil.getScanLabel(scan as NetworkDeviceDiscoveryScan);
  }

  function queryDetailsToggles(): Array<HTMLElement> {
    return screen.queryAllByRole("button", { name: /details/i });
  }

  beforeEach(() => {
    capturedTableProps = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);

    const probe: Probe = new Probe();
    probe.id = new ObjectID("22222222-2222-4222-8222-222222222222");
    probe.name = "Datacenter Probe";

    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([probe] as never);
  });

  afterEach(() => {
    cleanup();
    layout?.restore();
    layout = null;
    jest.restoreAllMocks();
    capturedTableProps = null;
  });

  test.each([
    ["switch", REPORTED_SWITCH_SCAN, REPORTED_SWITCH_MESSAGE],
    ["router", REPORTED_ROUTER_SCAN, REPORTED_ROUTER_MESSAGE],
  ])(
    "the reported %s scan shows its summary once, with no Show details or Hide details",
    async (
      _label: string,
      scan: Partial<NetworkDeviceDiscoveryScan>,
      message: string,
    ) => {
      await renderPage();
      installLayout();
      const { container } = renderScanCell(scan);

      expect(screen.getAllByText(message)).toHaveLength(1);
      expect(container.textContent).not.toContain("Show details");
      expect(container.textContent).not.toContain("Hide details");
      expect(queryDetailsToggles()).toHaveLength(0);
      expect(container.querySelector("details")).toBeNull();
    },
  );

  test("with no layout to measure, the cell still shows the message once and offers no toggle", async () => {
    await renderPage();
    const { container } = renderScanCell(RETIRED_SCAN);

    expect(screen.getAllByText(RETIRE_MESSAGE)).toHaveLength(1);
    expect(container.textContent).not.toContain("Show details");
    expect(queryDetailsToggles()).toHaveLength(0);
  });

  test("a message the preview cuts short gets a toggle naming its scan", async () => {
    await renderPage();
    installLayout();
    renderScanCell(RETIRED_SCAN);

    const toggle: HTMLElement = screen.getByRole("button", {
      name: `Show details for ${labelOf(RETIRED_SCAN)}`,
    });

    expect(labelOf(RETIRED_SCAN)).toBe("Core switches (10.0.0.0/24)");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(queryDetailsToggles()).toHaveLength(1);
  });

  test("Show details and Hide details display different amounts of the message", async () => {
    await renderPage();
    const harness: TextClampLayout = installLayout();
    const { container } = renderScanCell(RETIRED_SCAN);
    const message: HTMLParagraphElement = container.querySelector(
      "p[id]",
    ) as HTMLParagraphElement;

    const collapsedHeight: number = message.clientHeight;
    expect(message).toHaveClass("line-clamp-2");
    expect(message.scrollHeight).toBeGreaterThan(collapsedHeight);

    fireEvent.click(screen.getByRole("button", { name: /^Show details for / }));

    const expandedHeight: number = message.clientHeight;
    expect(message).not.toHaveClass("line-clamp-2");
    expect(expandedHeight).toBe(message.scrollHeight);
    expect(expandedHeight).toBeGreaterThan(collapsedHeight);
    expect(
      screen.getByRole("button", {
        name: `Hide details for ${labelOf(RETIRED_SCAN)}`,
      }),
    ).toHaveAttribute("aria-expanded", "true");
    expect(screen.getAllByText(RETIRE_MESSAGE)).toHaveLength(1);

    fireEvent.click(screen.getByRole("button", { name: /^Hide details for / }));

    expect(message).toHaveClass("line-clamp-2");
    expect(message.clientHeight).toBe(collapsedHeight);
    expect(harness.connectedObserverCount()).toBe(1);
  });

  test("the toggle controls the message it sits under", async () => {
    await renderPage();
    installLayout();
    const { container } = renderScanCell(RETIRED_SCAN);
    const message: HTMLParagraphElement = container.querySelector(
      "p[id]",
    ) as HTMLParagraphElement;
    const toggle: HTMLElement = screen.getByRole("button", {
      name: /^Show details for /,
    });

    expect(toggle).toHaveAttribute("aria-controls", message.id);
    expect(
      message.compareDocumentPosition(toggle) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("the reported summary gains a toggle on a column too narrow to fit it", async () => {
    await renderPage();
    const harness: TextClampLayout = installLayout();
    renderScanCell(REPORTED_SWITCH_SCAN);

    expect(queryDetailsToggles()).toHaveLength(0);

    harness.setCharactersPerLine(20);
    harness.resize();

    expect(
      screen.getByRole("button", {
        name: `Show details for ${labelOf(REPORTED_SWITCH_SCAN)}`,
      }),
    ).toBeInTheDocument();
  });

  test("an unnamed scan's toggle is labelled with its target", async () => {
    await renderPage();
    installLayout();
    const unnamed: Partial<NetworkDeviceDiscoveryScan> = {
      ...RETIRED_SCAN,
      name: undefined,
    } as unknown as Partial<NetworkDeviceDiscoveryScan>;

    renderScanCell(unnamed);

    expect(
      screen.getByRole("button", { name: "Show details for 10.0.0.0/24" }),
    ).toBeInTheDocument();
  });

  test("a scan with neither name nor target still gets a readable toggle", async () => {
    await renderPage();
    installLayout();
    const anonymous: Partial<NetworkDeviceDiscoveryScan> = {
      ...RETIRED_SCAN,
      name: undefined,
      cidr: undefined,
    } as unknown as Partial<NetworkDeviceDiscoveryScan>;

    renderScanCell(anonymous);

    expect(
      screen.getByRole("button", { name: "Show details for this scan" }),
    ).toBeInTheDocument();
  });

  test.each([
    ["undefined", undefined],
    ["null", null],
    ["empty", ""],
  ])(
    "a scan whose status message is %s renders no message and no toggle",
    async (_label: string, statusMessage: string | null | undefined) => {
      await renderPage();
      installLayout();
      const { container } = renderScanCell({
        ...RETIRED_SCAN,
        statusMessage: statusMessage,
      } as unknown as Partial<NetworkDeviceDiscoveryScan>);

      expect(container.querySelector("p[id]")).toBeNull();
      expect(queryDetailsToggles()).toHaveLength(0);
      // The identity lines are still there.
      expect(container.textContent).toContain("Core switches");
      expect(container.textContent).toContain("10.0.0.0/24");
    },
  );

  test("the message sits beneath the scan's identity lines", async () => {
    await renderPage();
    installLayout();
    const { container } = renderScanCell(REPORTED_SWITCH_SCAN);
    // The scan's interval holds its figure to its unit (#8302): read as words.
    const text: string = (container.textContent || "")
      .split("\u00A0")
      .join(" ");

    expect(text.indexOf("Switch Discovery - WBHQ Unit/Core Switches")).toBe(0);
    expect(text.indexOf("10.240-249.0-255.220-225")).toBeLessThan(
      text.indexOf("Repeats every 20 min"),
    );
    expect(text.indexOf("Repeats every 20 min")).toBeLessThan(
      text.indexOf(REPORTED_SWITCH_MESSAGE),
    );
    expect(text.endsWith(REPORTED_SWITCH_MESSAGE)).toBe(true);
  });

  test("a live update that shortens an open message removes its toggle", async () => {
    await renderPage();
    installLayout();
    const { rerender } = renderScanCell(RETIRED_SCAN);

    fireEvent.click(screen.getByRole("button", { name: /^Show details for / }));
    expect(
      screen.getByRole("button", { name: /^Hide details for / }),
    ).toBeInTheDocument();

    rerender(
      scanCell({
        ...RETIRED_SCAN,
        status: "Completed",
        statusMessage: REPORTED_SWITCH_MESSAGE,
      } as unknown as Partial<NetworkDeviceDiscoveryScan>),
    );

    expect(screen.getByText(REPORTED_SWITCH_MESSAGE)).toBeInTheDocument();
    expect(queryDetailsToggles()).toHaveLength(0);
  });

  test("a live update that keeps the message long leaves it open", async () => {
    await renderPage();
    installLayout();
    const { rerender } = renderScanCell(RETIRED_SCAN);

    fireEvent.click(screen.getByRole("button", { name: /^Show details for / }));

    const progress: string =
      "Scan in progress: 12,288 of 15,360 addresses swept so far. Checking SNMP credentials (200 of 256). 3 answered ICMP ping, 2 answered SNMP. These results update as the sweep continues.";

    rerender(
      scanCell({
        ...RETIRED_SCAN,
        status: "In Progress",
        statusMessage: progress,
      } as unknown as Partial<NetworkDeviceDiscoveryScan>),
    );

    expect(screen.getByText(progress)).not.toHaveClass("line-clamp-2");
    expect(
      screen.getByRole("button", { name: /^Hide details for / }),
    ).toHaveAttribute("aria-expanded", "true");
  });

  test("each row's toggle opens only its own message", async () => {
    await renderPage();
    installLayout();
    const other: Partial<NetworkDeviceDiscoveryScan> = {
      ...RETIRED_SCAN,
      name: "Edge routers",
      cidr: "10.1.0.0/24",
    } as unknown as Partial<NetworkDeviceDiscoveryScan>;

    render(
      <>
        {scanCell(RETIRED_SCAN)}
        {scanCell(other)}
      </>,
    );

    fireEvent.click(
      screen.getByRole("button", {
        name: `Show details for ${labelOf(other)}`,
      }),
    );

    expect(
      screen.getByRole("button", {
        name: `Hide details for ${labelOf(other)}`,
      }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", {
        name: `Show details for ${labelOf(RETIRED_SCAN)}`,
      }),
    ).toHaveAttribute("aria-expanded", "false");

    const messages: Array<HTMLElement> = screen.getAllByText(RETIRE_MESSAGE);
    expect(messages).toHaveLength(2);
    expect(messages[0]).toHaveClass("line-clamp-2");
    expect(messages[1]).not.toHaveClass("line-clamp-2");
  });
});
