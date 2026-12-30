import PageComponentProps from "../../PageComponentProps";
import {
  AlertPolicyScopeSelection,
  readDropdownIds,
  readScopeSelection,
  summarizeScope,
  toScope,
} from "../../../Components/NetworkDevice/AlertPolicyScopeFormFields";
import PingMonitorSeedIds, {
  SeedIdsPurpose,
} from "../../../Components/NetworkDevice/PingMonitorSeedIds";
import { findOrCreateRecommendedTemplate } from "../../../Components/NetworkDevice/RecommendedMonitorTemplate";
import { getProjectMonitorTemplateChanges } from "../../../Components/Monitor/TemplateChange/MonitorTemplateChangeApi";
import MonitorTemplateChangesNotice from "../../../Components/Monitor/TemplateChange/MonitorTemplateChangesNotice";
import {
  isPointedAtAnotherTemplate,
  readRelationId,
  readTemplateIdOfRecord,
  readTemplateName,
} from "../../../Components/Monitor/TemplateChange/TemplateRepoint";
import useMonitorTemplateMoveConfirmation, {
  MonitorTemplateMoveConfirmation,
} from "../../../Components/Monitor/TemplateChange/useMonitorTemplateMoveConfirmation";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import {
  MonitorTemplateChangeView,
  isMonitorTemplateChangeActive,
} from "Common/Types/Monitor/MonitorTemplateChange";
import FormSubmitCancelled from "Common/UI/Components/Forms/Types/FormSubmitCancelled";
import { ModalType } from "Common/UI/Components/ModelTable/BaseModelTable";
import Label from "Common/Models/DatabaseModels/Label";
import MonitorTemplate from "Common/Models/DatabaseModels/MonitorTemplate";
import NetworkAlertPolicy from "Common/Models/DatabaseModels/NetworkAlertPolicy";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkDeviceRole from "Common/Models/DatabaseModels/NetworkDeviceRole";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Gray500, Green, Red } from "Common/Types/BrandColors";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import MonitorType from "Common/Types/Monitor/MonitorType";
import NetworkAlertPolicyScope from "Common/Types/NetworkDevice/NetworkAlertPolicyScope";
import ObjectID from "Common/Types/ObjectID";
import NetworkAlertPolicyBootstrapUtil from "Common/Utils/NetworkDevice/NetworkAlertPolicyBootstrapUtil";
import { MonitorCriteriaSeedIds } from "Common/Utils/NetworkDiscovery/PingMonitorBuilder";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import EntityDropdown from "Common/UI/Components/EntityDropdown/EntityDropdown";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Column from "Common/UI/Components/ModelTable/Column";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Pill from "Common/UI/Components/Pill/Pill";
import TableEmptyState, {
  TableEmptyStateKind,
} from "Common/UI/Components/Table/TableEmptyState";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useRef,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { formatReaderNumber } from "Common/Types/DateLanguage";

const networkAlertPolicyDocumentation: string = `
An alert policy says once what a whole set of devices is alerted on: which devices, by site, role and label, and what to alert on, with a Network Device monitor template. OneUptime keeps one monitor per matching device as devices are added, moved, relabelled and removed, so the two-hundred-and-first warehouse switch is covered the moment it is discovered.

## Start with the Recommended Policy

With no policies yet, the page offers one: a **Network device alert pack (recommended)** template and an **Alert on every device** policy that applies it to the whole project.

- The template declares an incident when a device stops answering ping and SNMP or an interface goes down, and raises an alert when the SNMP walk fails, or an interface saturates or logs errors.
- It is found again by a marker in its description, so it is never made twice. Narrow the policy's scope afterwards if the whole project is too much.
- On a device with no SNMP credentials only the reachability item can ever fire. Such a device is pinged, not walked: give it credentials, its own or a profile's, and the same monitor checks the rest on its next poll.

## Scope

- A device must match the sites list, the roles list and the labels list.
- Within a list, any one is enough: "site A or site B", "label X or label Y".
- An empty list matches everything: leave sites empty to cover every site, and devices in no site.

A policy with every list empty covers every device in the project, and the table says **All devices** against it. Only devices a probe polls are covered: a device with a monitor of its own keeps it, and an archived device is left alone.

## Monitors and Your Plan

Each matching device gets a monitor, and every one counts towards your plan: an unscoped policy in a large estate is a lot of monitors. Before the recommended policy is created, it says how many devices the project has.

- A monitor is named after its device, and follows its template: edit the template's criteria and every monitor follows. A change made to one of them by hand is overwritten on the next sync.
- Pointing the policy at another template moves its monitors there: each takes the template's criteria, interval and probe agreement, keeps its name, history, labels, owners and incidents, and stays the policy's. The form says so before it saves, and the move runs on the server, its progress shown on this page.
- Disabling a policy stands its monitors down without deleting them. Deleting a policy deletes its monitors.

## Templates

The template must be a **Network Device** monitor template, and backs one policy only: not two, and not a policy and an auto import rule, which would both claim the same monitors. The form says so when you pick one already in use.

If a policy's template is ever deleted, the policy keeps its name and scope, makes no monitors until you pick another, and shows with no template in the table.
`;

/*
 * A monitor template the form can pick: Network Device templates only. The
 * server refuses any other type, and a template already used by another
 * policy or by an auto-import rule, with a sentence — those are surfaced
 * by the form as the save error rather than filtered here, because the
 * list would need every policy and every rule to filter them client-side
 * and would still race a rule saved a second ago.
 */
async function fetchNetworkDeviceMonitorTemplates(): Promise<
  Array<DropdownOption>
> {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  if (!projectId) {
    return [];
  }

  const result: ListResult<MonitorTemplate> =
    await ModelAPI.getList<MonitorTemplate>({
      modelType: MonitorTemplate,
      query: {
        projectId: projectId,
        monitorType: MonitorType.NetworkDevice,
      },
      select: {
        _id: true,
        templateName: true,
      },
      sort: { templateName: SortOrder.Ascending },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
    });

  return result.data.map((template: MonitorTemplate): DropdownOption => {
    return {
      value: template.id?.toString() || "",
      label: template.templateName || "Unnamed Network Device template",
      // Its own name as written; the word for none in the reader's words.
      isUserContent: Boolean(template.templateName),
    };
  });
}

export interface AlertPolicyScopeEditorProps {
  initialValue?: unknown;
  onChange?: ((scope: NetworkAlertPolicyScope) => void) | undefined;
}

/*
 * The three entity pickers behind the one jsonb column.
 *
 * A CustomComponent rather than three MultiSelectDropdown fields, because
 * the column is one object: three separate fields would need an
 * onBeforeCreate to fold them into the scope on create and have nothing
 * equivalent on edit. This edits the object directly, so create and edit
 * are the same code path and the form posts exactly what the table reads.
 */
const AlertPolicyScopeEditor: FunctionComponent<AlertPolicyScopeEditorProps> = (
  props: AlertPolicyScopeEditorProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [selection, setSelection] = useState<AlertPolicyScopeSelection>(
    readScopeSelection(props.initialValue),
  );

  const updateSelection: (next: AlertPolicyScopeSelection) => void = (
    next: AlertPolicyScopeSelection,
  ): void => {
    setSelection(next);
    props.onChange?.(toScope(next));
  };

  return (
    <div className="space-y-5">
      <div>
        <FieldLabelElement
          title="Sites"
          description="Devices in any of these sites. Leave empty to cover every site, including devices in no site."
          required={false}
        />
        <EntityDropdown
          id="alert-policy-scope-sites"
          modelType={NetworkSite}
          labelField="name"
          valueField="_id"
          isMultiSelect={true}
          enableLabelsTab={false}
          value={selection.siteIds}
          placeholder="Any site"
          onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
            updateSelection({
              ...selection,
              siteIds: readDropdownIds(value),
            });
          }}
        />
      </div>
      <div>
        <FieldLabelElement
          title="Device Roles"
          description="Devices with any of these roles. Leave empty to cover every role, including unclassified devices."
          required={false}
        />
        <EntityDropdown
          id="alert-policy-scope-roles"
          modelType={NetworkDeviceRole}
          labelField="name"
          valueField="_id"
          isMultiSelect={true}
          enableLabelsTab={false}
          value={selection.networkDeviceRoleIds}
          placeholder="Any role"
          onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
            updateSelection({
              ...selection,
              networkDeviceRoleIds: readDropdownIds(value),
            });
          }}
        />
      </div>
      <div>
        <FieldLabelElement
          title="Labels"
          description="Devices carrying any of these labels. Leave empty to cover every device regardless of labels."
          required={false}
        />
        <EntityDropdown
          id="alert-policy-scope-labels"
          modelType={Label}
          labelField="name"
          valueField="_id"
          isMultiSelect={true}
          enableLabelsTab={false}
          value={selection.labelIds}
          placeholder="Any label"
          onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
            updateSelection({
              ...selection,
              labelIds: readDropdownIds(value),
            });
          }}
        />
      </div>
      <p className="text-sm text-gray-500">
        <TranslatedSentence
          template="Currently covers: {{scope}}. A device must match every kind that is filled in, and any entry within a kind."
          slots={{
            scope: (
              <strong>
                {translator.translateText(summarizeScope(selection))}
              </strong>
            ),
          }}
        />
      </p>
    </div>
  );
};

/*
 * The recommended policy's words, kept honest about three things an operator
 * must not have to infer (AlertPoliciesPageWiring holds them):
 *
 *   - the bill: one monitor per covered device, each counted towards the
 *     plan, with the device count said as an UPPER bound - the engine skips
 *     monitor-backed devices and devices with no probe, and an exact-looking
 *     number that undershoots teaches people to ignore it;
 *   - the ping-only device: four of the pack's five checks read an SNMP
 *     walk, so a device without credentials can only fire the stops-
 *     answering one;
 *   - the template: the pair adds a monitor template to the project, under a
 *     name the person will meet again among their monitor templates.
 *
 * Plain words and whole sentences: the confirmation used to be glued
 * together from English pieces around the count, so no language could word
 * it. The policy's and the template's names are quoted, as the names they
 * will be found under: unquoted, "an Alert on every device policy" read as
 * a sentence that had lost its grammar.
 */
export const RECOMMENDED_POLICY_EMPTY_STATE: string = translationKey(
  "One policy covers every device, including ones added later. The recommended one opens an incident when a device stops answering or a port goes down.",
);

export const RECOMMENDED_POLICY_CONFIRM: string = translationKey(
  'This adds the "Alert on every device" policy and its monitor template: one monitor per device, each counted towards your plan.',
);

export const RECOMMENDED_POLICY_CONFIRM_COUNTED: PluralTemplate = {
  one: 'This adds the "Alert on every device" policy and its monitor template: up to {{count}} monitor today, one per device, each counted towards your plan.',
  other:
    'This adds the "Alert on every device" policy and its monitor template: up to {{count}} monitors today, one per device, each counted towards your plan.',
};

export interface RecommendedPolicyEmptyStateProps {
  onCreated: () => void;
}

/*
 * What an empty policies table shows: the offer to create the recommended
 * pair. Rendered through the table's noItemsMessage so it disappears the
 * moment a policy exists and never shows against a search that matched
 * nothing (BaseModelTable overrides the message in that case).
 */
export const RecommendedPolicyEmptyState: FunctionComponent<
  RecommendedPolicyEmptyStateProps
> = (props: RecommendedPolicyEmptyStateProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [showConfirm, setShowConfirm] = useState<boolean>(false);
  const [isCreating, setIsCreating] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);
  const [deviceCount, setDeviceCount] = useState<number | null>(null);

  /*
   * Creating the pair is a MonitorTemplate create and a NetworkAlertPolicy
   * create; the policy is the one held to Owner / Admin, so it is the one
   * the button is gated on. A template-create refusal surfaces as the error.
   */
  const createGate: PermissionGateResult = PermissionGate.check(
    new NetworkAlertPolicy(),
    ModelAction.Create,
  );

  const openConfirm: () => Promise<void> = async (): Promise<void> => {
    setError(null);
    setDeviceCount(null);
    setShowConfirm(true);

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return;
    }

    /*
     * Best effort, and an upper bound: the engine skips monitor-backed
     * devices and devices with no probe, but the count is what tells an
     * operator whether "every device" is forty monitors or four thousand.
     */
    try {
      const count: number = await ModelAPI.count<NetworkDevice>({
        modelType: NetworkDevice,
        query: {
          projectId: projectId,
          isArchived: false,
        },
      });

      setDeviceCount(count);
    } catch {
      // The confirmation still reads correctly without a number.
    }
  };

  const createRecommendedPolicy: () => Promise<void> =
    async (): Promise<void> => {
      setIsCreating(true);
      setError(null);

      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

        if (!projectId) {
          throw new BadDataException(
            "No project is selected, so the recommended policy cannot be created.",
          );
        }

        /*
         * A project missing an operational status or a severity throws an
         * operator-facing message that names the fix; nothing is created
         * until all four ids resolve.
         */
        const seedIds: MonitorCriteriaSeedIds =
          await PingMonitorSeedIds.resolve(SeedIdsPurpose.RecommendedTemplate);

        const monitorTemplateId: ObjectID =
          await findOrCreateRecommendedTemplate({
            projectId: projectId,
            seedIds: seedIds,
          });

        await ModelAPI.create<NetworkAlertPolicy>({
          model: NetworkAlertPolicyBootstrapUtil.buildRecommendedPolicy({
            projectId: projectId,
            monitorTemplateId: monitorTemplateId,
          }),
          modelType: NetworkAlertPolicy,
        });

        setShowConfirm(false);
        props.onCreated();
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      }

      setIsCreating(false);
    };

  /*
   * The number is the count of ACTIVE devices, which is an upper bound on the
   * monitors rather than the figure itself — the engine skips monitor-backed
   * devices and devices with no probe. It is said as an upper bound for that
   * reason: this is the sentence somebody reads before turning a four-thousand
   * device estate into four thousand billable monitors, and a number presented
   * as exact and then undershot by a thousand teaches them to ignore it.
   */
  const confirmDescription: string =
    deviceCount !== null
      ? translator.translatePlural(
          RECOMMENDED_POLICY_CONFIRM_COUNTED,
          deviceCount,
        )
      : translator.translateText(RECOMMENDED_POLICY_CONFIRM) || "";

  return (
    <div>
      {/*
       * Drawn the way every empty list in the product is (TableEmptyState),
       * with the recommended policy as the one primary action: this is
       * where the Network first-run path's "Set up alerts" lands.
       */}
      <TableEmptyState
        kind={TableEmptyStateKind.Empty}
        icon={IconProp.Alert}
        title="No alert policies yet"
        description={RECOMMENDED_POLICY_EMPTY_STATE}
        dataTestId="network-alert-policies-empty"
        // The table already frames a page's own empty state with room.
        isCompact={true}
        actionElement={
          createGate.isAllowed ? (
            <Button
              title="Create the recommended policy"
              icon={IconProp.Add}
              buttonStyle={ButtonStyleType.PRIMARY}
              dataTestId="create-recommended-alert-policy"
              onClick={(): void => {
                openConfirm().catch((err: unknown): void => {
                  setError(API.getFriendlyMessage(err));
                });
              }}
            />
          ) : undefined
        }
        /*
         * Say why there is no button, when there is something to say. An
         * empty state that offers nothing and explains nothing reads as a
         * broken page rather than as a permission the reader does not hold.
         * `disabledReason` is undefined while the permission snapshot is
         * still loading, and PermissionGate's contract is to show nothing
         * rather than accuse the user in that window.
         */
        note={
          !createGate.isAllowed && createGate.disabledReason
            ? createGate.disabledReason
            : undefined
        }
      />
      {error && !showConfirm && <ErrorMessage message={error} />}
      {showConfirm && (
        <ConfirmModal
          title="Create the recommended policy?"
          description={confirmDescription}
          submitButtonText="Create policy"
          submitButtonType={ButtonStyleType.PRIMARY}
          isLoading={isCreating}
          error={error || undefined}
          onClose={(): void => {
            setShowConfirm(false);
          }}
          onSubmit={(): void => {
            createRecommendedPolicy().catch((err: unknown): void => {
              setError(API.getFriendlyMessage(err));
              setIsCreating(false);
            });
          }}
        />
      )}
    </div>
  );
};

/*
 * Settings > Network > Alert Policies.
 *
 * The table is what an operator reads to find out why a monitor exists and
 * whether a policy is quietly working or has been failing since Tuesday:
 * hence the engine's stamped columns (covered device count, last sync and
 * its error) beside the scope, rather than a live device query per row.
 */
const NetworkAlertPoliciesPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [refreshToggle, setRefreshToggle] = useState<string>(
    ObjectID.generate().toString(),
  );

  /*
   * Pointing a policy at another template moves its monitors there (#11452):
   * the form says so before it saves (moveConfirmation), the save starts the
   * move on the server, and the page shows it running (the notice), its
   * dialog opened once the save is done.
   */
  const moveConfirmation: MonitorTemplateMoveConfirmation =
    useMonitorTemplateMoveConfirmation();
  // The template each policy the Edit form opened on is on, by policy id.
  const templateOfPolicy: React.MutableRefObject<Map<string, string>> = useRef<
    Map<string, string>
  >(new Map<string, string>());
  // The policy whose monitors the save moves, until the save is done.
  const movingPolicyId: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  const [changesToggle, setChangesToggle] = useState<string>("");
  const [openChangeId, setOpenChangeId] = useState<string | undefined>(
    undefined,
  );

  /*
   * Selecting an unreadable relation fails the whole list request, so the
   * template column is asked for only when the user may read it. Which
   * template a policy uses is read with the policy itself (the model's read
   * list), so every policy reader sees it; the template's name rides along
   * on the relation.
   */
  const canReadMonitorTemplate: boolean = PermissionGate.canReadColumn(
    new NetworkAlertPolicy(),
    "monitorTemplate",
  );

  /*
   * The template field lists the project's Network Device templates, which
   * takes listing templates as well as reading the policy
   * (PermissionGate.canPickRelation, as on the auto-import rules page). The
   * server still requires a template, so a user without the field is told
   * so on save rather than shown a picker whose list it may not load.
   */
  const canPickMonitorTemplate: boolean = PermissionGate.canPickRelation(
    new NetworkAlertPolicy(),
    "monitorTemplate",
    new MonitorTemplate(),
  );

  const monitorTemplateColumn: Column<NetworkAlertPolicy> | null =
    canReadMonitorTemplate
      ? {
          field: { monitorTemplate: { templateName: true } },
          title: "Monitor Template",
          type: FieldType.Entity,
          /*
           * `selectedProperty` is what makes this cell render the template's
           * NAME. The table derives its cell key from the first key of
           * `field` alone, so without it both the cell and the CSV exporter
           * receive the MonitorTemplate object — "[object Object]" in the
           * table and raw JSON in the export. The same reasoning, and the
           * same line, as getReadableMonitorTemplateColumn on the auto-import
           * rules page.
           */
          selectedProperty: "templateName",
          noValueMessage: "Template deleted — pick another",
        }
      : null;

  /*
   * Before a save points a policy at another template: how many monitors
   * it has, and the question. A "Cancel" calls the save back.
   */
  const confirmMoveOfMonitors: (
    policy: NetworkAlertPolicy,
  ) => Promise<void> = async (policy: NetworkAlertPolicy): Promise<void> => {
    // What an earlier save that did not go through asked for is not this one's.
    movingPolicyId.current = null;

    const policyId: string | null = readRelationId(policy._id || policy.id);
    const writtenTemplateId: string | null = readTemplateIdOfRecord(policy);

    if (
      !policyId ||
      !isPointedAtAnotherTemplate({
        storedTemplateId: templateOfPolicy.current.get(policyId),
        writtenTemplateId: writtenTemplateId,
      })
    ) {
      return;
    }

    let count: number | null = null;

    try {
      count = await ModelAPI.count<Monitor>({
        modelType: Monitor,
        query: {
          projectId: ProjectUtil.getCurrentProjectId()!,
          networkAlertPolicyId: new ObjectID(policyId),
        },
      });
    } catch {
      // Asked all the same: the question says it without the number.
    }

    if (count === 0) {
      return;
    }

    const isConfirmed: boolean = await moveConfirmation.confirmPolicyMove({
      templateName:
        (await readTemplateName(writtenTemplateId!)) ||
        (translator.translateText("the template") as string),
      count: count,
    });

    if (!isConfirmed) {
      throw new FormSubmitCancelled();
    }

    movingPolicyId.current = policyId;
  };

  // Once the save is done: the move the save started, its dialog opened.
  const showMoveOfMonitors: () => Promise<void> = async (): Promise<void> => {
    const policyId: string | null = movingPolicyId.current;
    movingPolicyId.current = null;

    if (!policyId) {
      return;
    }

    try {
      const move: MonitorTemplateChangeView | undefined = (
        await getProjectMonitorTemplateChanges()
      ).find((view: MonitorTemplateChangeView): boolean => {
        return (
          view.networkAlertPolicyId?.toLowerCase() === policyId.toLowerCase() &&
          isMonitorTemplateChangeActive(view.status)
        );
      });

      if (move) {
        setOpenChangeId(move.id);
      }
    } catch {
      // The page's notice shows it on its next read.
    }

    setChangesToggle(ObjectID.generate().toString());
  };

  return (
    <Fragment>
      {moveConfirmation.confirmation}
      <div className="mb-5 empty:mb-0">
        <MonitorTemplateChangesNotice
          filter={(view: MonitorTemplateChangeView): boolean => {
            return Boolean(view.networkAlertPolicyId);
          }}
          refreshToggle={changesToggle}
          openChangeId={openChangeId}
          onChanged={(): void => {
            setRefreshToggle(ObjectID.generate().toString());
          }}
        />
      </div>
      <ModelTable<NetworkAlertPolicy>
        modelType={NetworkAlertPolicy}
        // Enable or Disable in each row's ⋯ menu: the one that changes the row.
        rowSwitch={{ column: "isEnabled" }}
        id="network-alert-policies-table"
        name="Settings > Network Alert Policies"
        userPreferencesKey="network-alert-policies-table"
        saveFilterProps={{
          tableId: "network-alert-policies-table",
        }}
        isDeleteable={true}
        isEditable={true}
        isCreateable={true}
        isViewable={false}
        showViewIdButton={true}
        createEditModalWidth={ModalWidth.Large}
        refreshToggle={refreshToggle}
        onEditFormItemFetched={async (
          item: NetworkAlertPolicy,
        ): Promise<NetworkAlertPolicy> => {
          const policyId: string | null = readRelationId(item._id || item.id);

          if (policyId) {
            templateOfPolicy.current.set(
              policyId,
              readTemplateIdOfRecord(item) || "",
            );
          }

          return item;
        }}
        onBeforeUpdate={async (
          item: NetworkAlertPolicy,
        ): Promise<NetworkAlertPolicy> => {
          await confirmMoveOfMonitors(item);
          return item;
        }}
        onCreateSuccess={async (
          item: NetworkAlertPolicy,
          modalType?: ModalType,
        ): Promise<NetworkAlertPolicy> => {
          if (modalType === ModalType.Edit) {
            await showMoveOfMonitors();
          }

          return item;
        }}
        cardProps={{
          title: "Alert Policies",
          /*
           * The delete consequence is said HERE, on the page, and not only in
           * the help drawer: the row's delete confirmation is the table's own
           * ("this action cannot be undone") and cannot be given a policy's
           * particular one, so this is the last place an operator can read
           * that the monitors go with the policy before they click it.
           */
          description:
            "A policy adds one monitor to every device it covers, and each monitor counts towards your plan. Deleting a policy deletes its monitors.",
        }}
        helpContent={{
          title: "How Alert Policies Work",
          description:
            "Scope a set of devices, pick what they are alerted on, and let the engine keep the monitors.",
          markdown: networkAlertPolicyDocumentation,
        }}
        noItemsMessage={
          <RecommendedPolicyEmptyState
            onCreated={(): void => {
              setRefreshToggle(ObjectID.generate().toString());
            }}
          />
        }
        sortBy="name"
        sortOrder={SortOrder.Ascending}
        searchableFields={["name", "description"]}
        selectMoreFields={{ lastSyncError: true }}
        filters={[
          { field: { name: true }, title: "Name", type: FieldType.Text },
          {
            field: { isEnabled: true },
            title: "Enabled",
            type: FieldType.Boolean,
          },
        ]}
        columns={[
          {
            field: { name: true },
            title: "Name",
            type: FieldType.Text,
            isNotCustomizable: true,
          },
          ...(monitorTemplateColumn ? [monitorTemplateColumn] : []),
          {
            field: { scope: true },
            title: "Scope",
            type: FieldType.Element,
            disableSort: true,
            getElement: (item: NetworkAlertPolicy): ReactElement => {
              return (
                <span className="text-sm text-gray-900">
                  {summarizeScope(item.scope)}
                </span>
              );
            },
            getExportValue: (item: NetworkAlertPolicy): string => {
              return summarizeScope(item.scope);
            },
          },
          {
            field: { isEnabled: true },
            title: "Status",
            type: FieldType.Boolean,
            getElement: (item: NetworkAlertPolicy): ReactElement => {
              return item.isEnabled ? (
                <Pill color={Green} text="Enabled" />
              ) : (
                <Pill color={Gray500} text="Disabled" />
              );
            },
          },
          /*
           * The count the engine stamped, and nothing until it has run once.
           * The column defaults to 0 in the database, so a policy created a
           * second ago would otherwise read "0 devices covered" — which is a
           * statement about its scope, and the wrong one. Until the first
           * pass the honest answer is that nobody has counted yet.
           */
          {
            field: { coveredDeviceCount: true },
            title: "Covered Devices",
            type: FieldType.Element,
            hideOnMobile: true,
            getElement: (item: NetworkAlertPolicy): ReactElement => {
              if (!item.lastSyncAt) {
                return (
                  <span className="text-sm text-gray-500">
                    {translator.translateText("Not counted yet")}
                  </span>
                );
              }

              return (
                <span className="text-sm text-gray-900">
                  {formatReaderNumber(item.coveredDeviceCount ?? 0)}
                </span>
              );
            },
            getExportValue: (item: NetworkAlertPolicy): string => {
              return item.lastSyncAt
                ? String(item.coveredDeviceCount ?? 0)
                : "Not counted yet";
            },
          },
          {
            field: { lastSyncAt: true },
            title: "Last Sync",
            type: FieldType.Element,
            hideOnMobile: true,
            getElement: (item: NetworkAlertPolicy): ReactElement => {
              if (item.lastSyncError) {
                return (
                  <div>
                    <Pill color={Red} text="Failed" />
                    <div className="mt-1 text-xs text-gray-500">
                      {item.lastSyncError}
                    </div>
                  </div>
                );
              }

              if (item.lastSyncAt) {
                return (
                  <span className="text-sm text-gray-900">
                    {OneUptimeDate.getDateAsLocalFormattedString(
                      item.lastSyncAt,
                    )}
                  </span>
                );
              }

              return (
                <span className="text-sm text-gray-500">
                  {translator.translateText("Not synced yet")}
                </span>
              );
            },
            getExportValue: (item: NetworkAlertPolicy): string => {
              if (item.lastSyncError) {
                return `Failed: ${item.lastSyncError}`;
              }

              return item.lastSyncAt
                ? OneUptimeDate.getDateAsLocalFormattedString(item.lastSyncAt)
                : "Not synced yet";
            },
          },
          /*
           * The OTHER half of "is this policy up to date". Last Sync is about
           * the device SET — who is covered; this is about the template — what
           * every covered device is watched for. Editing a template's criteria
           * is the change an operator then wants to see land on the fleet, and
           * without this column the only way to ask is to open a provisioned
           * monitor and read its criteria back.
           */
          {
            field: { templateSyncedAt: true },
            title: "Template Synced",
            type: FieldType.Element,
            hideOnMobile: true,
            getElement: (item: NetworkAlertPolicy): ReactElement => {
              return item.templateSyncedAt ? (
                <span className="text-sm text-gray-900">
                  {OneUptimeDate.getDateAsLocalFormattedString(
                    item.templateSyncedAt,
                  )}
                </span>
              ) : (
                <span className="text-sm text-gray-500">
                  {translator.translateText("Never")}
                </span>
              );
            },
            getExportValue: (item: NetworkAlertPolicy): string => {
              return item.templateSyncedAt
                ? OneUptimeDate.getDateAsLocalFormattedString(
                    item.templateSyncedAt,
                  )
                : "Never";
            },
          },
          {
            field: { createdAt: true },
            title: "Created",
            type: FieldType.Date,
            hideOnMobile: true,
          },
        ]}
        formSteps={[
          { title: "Basic Info", id: "basic-info" },
          { title: "Template", id: "template" },
          { title: "Scope", id: "scope" },
        ]}
        formFields={[
          {
            field: { name: true },
            title: "Name",
            stepId: "basic-info",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "Warehouse switches - reachability",
            validation: { minLength: 2 },
            description:
              "What this policy covers and alerts on. Names are unique in the project.",
          },
          {
            field: { description: true },
            title: "Description",
            stepId: "basic-info",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder:
              "Every switch in a warehouse site raises an incident when unreachable.",
          },
          {
            field: { isEnabled: true },
            title: "Enabled",
            stepId: "basic-info",
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            defaultValue: true,
            description:
              "Disable to stand the policy's monitors down without deleting them; enable again to bring the same set back.",
          },
          ...(canPickMonitorTemplate
            ? [
                {
                  field: { monitorTemplate: true },
                  title: "Network Device Monitor Template",
                  stepId: "template",
                  sectionTitle: "What every covered device is alerted on",
                  sectionDescription:
                    "Every device in scope gets a monitor made from this template, kept in step with it.",
                  fieldType: FormFieldSchemaType.Dropdown,
                  fetchDropdownOptions: fetchNetworkDeviceMonitorTemplates,
                  required: true,
                  placeholder: "Select a Network Device template",
                  description:
                    "A template backs one policy and no auto import rule. Pointing the policy at another template moves its monitors there, with their history.",
                },
              ]
            : []),
          {
            field: { scope: true },
            title: "Scope",
            stepId: "scope",
            fieldType: FormFieldSchemaType.CustomComponent,
            required: false,
            description:
              "Leave every picker empty to cover every device in the project.",
            getCustomElement: (
              values: FormValues<NetworkAlertPolicy>,
              elementProps: CustomElementProps,
            ): ReactElement => {
              return (
                <AlertPolicyScopeEditor
                  initialValue={values.scope}
                  onChange={(scope: NetworkAlertPolicyScope): void => {
                    elementProps.onChange?.(scope);
                  }}
                />
              );
            },
          },
        ]}
        showRefreshButton={true}
      />
    </Fragment>
  );
};

export default NetworkAlertPoliciesPage;
