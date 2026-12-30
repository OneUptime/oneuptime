import PageComponentProps from "../../PageComponentProps";
import Route from "Common/Types/API/Route";
import { STATE_SETTINGS_COPY } from "../../../Components/StateSettings/StateSettingsCopy";
import { getStateSettingsDeleteLockedReason } from "../../../Components/StateSettings/StateSettingsRows";
import {
  getStateOnlyForLabelsFormFields,
  getStateSettingsColumns,
  getStateSettingsFormFields,
} from "../../../Components/StateSettings/StateSettingsTable";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { BUILT_IN_STATE_FLAGS } from "Common/Utils/StateLabels";
import {
  STATE_LISTS,
  StateListDefinition,
  StateListType,
} from "Common/Utils/StateOrder";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import ModelListCache from "Common/UI/Utils/ModelListCache";
import Navigation from "Common/UI/Utils/Navigation";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentDeclaredByHandStartCard from "../../../Components/Incident/IncidentDeclaredByHandStartCard";
import useArchivableValues, {
  ArchivableValues,
} from "../../../Components/ArchivableValue/UseArchivableValues";
import { ArchivableValueType } from "Common/Utils/ArchivableValues";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";

const DEFINITION: StateListDefinition =
  STATE_LISTS[StateListType.IncidentState];

/*
 * The project's incident states, in the order an incident moves through
 * them: dragged into order, created and edited from the usual form, and each
 * one saying what an incident in it counts as. The created, acknowledged and
 * resolved states are built in - renamed, never deleted - and keep their
 * order (the server refuses a move that would break it, and says why).
 *
 * Under them, the one switch that says which of them an incident someone
 * declares by hand starts in (#11137, IncidentDeclaredByHandStartCopy): off
 * for every project, saving the moment it is flipped, locked and saying why
 * for anyone but a project owner or admin.
 */
const IncidentStatesPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  // Archive and Unarchive, and the folded Archived section. See the hook.
  const archive: ArchivableValues<IncidentState> =
    useArchivableValues<IncidentState>({
      modelType: IncidentState,
      type: ArchivableValueType.IncidentState,
    });

  // The rows on the page, which "Counts as" is worked out from.
  const [rows, setRows] = useState<Array<IncidentState>>([]);

  return (
    <Fragment>
      <ModelTable<IncidentState>
        modelType={IncidentState}
        query={archive.query}
        actionButtons={archive.actionButtons}
        getDeleteConfirmation={archive.getDeleteConfirmation}
        bulkActions={archive.bulkActions}
        refreshToggle={archive.refreshToggle}
        id="incident-state-table"
        userPreferencesKey="incident-state-table"
        name="Settings > Incident State"
        isDeleteable={true}
        isEditable={true}
        isCreateable={true}
        showViewIdButton={true}
        enableDragAndDrop={true}
        dragDropIndexField="order"
        sortBy="order"
        sortOrder={SortOrder.Ascending}
        /* The docs page for this list (#6822): what each state does, and why their order matters. */
        documentationLink={Route.fromString(
          "/docs/incidents/states-and-severities",
        )}
        cardProps={{
          title: STATE_SETTINGS_COPY[StateListType.IncidentState].title,
          description:
            STATE_SETTINGS_COPY[StateListType.IncidentState].description,
        }}
        getDeleteDisabledReason={(item: IncidentState): string | undefined => {
          return getStateSettingsDeleteLockedReason({
            definition: DEFINITION,
            copy: STATE_SETTINGS_COPY[StateListType.IncidentState],
            item: item,
          });
        }}
        onFetchSuccess={(data: Array<IncidentState>) => {
          setRows(data);
          // Every incident state picker reads the new list, not a cached one.
          ModelListCache.invalidate(IncidentState);
        }}
        selectMoreFields={{
          color: true,
          isCreatedState: true,
          isAcknowledgedState: true,
          isResolvedState: true,
          onlyForLabels: {
            _id: true,
            name: true,
            color: true,
          },
        }}
        /* A built-in state is for every record: its form asks for no labels. */
        editFormAlsoReads={BUILT_IN_STATE_FLAGS}
        filters={[]}
        columns={getStateSettingsColumns<IncidentState>({
          definition: DEFINITION,
          copy: STATE_SETTINGS_COPY[StateListType.IncidentState],
          rows: rows,
        })}
        viewPageRoute={Navigation.getCurrentRoute()}
        formFields={[
          ...getStateSettingsFormFields<IncidentState>(
            STATE_SETTINGS_COPY[StateListType.IncidentState],
          ),
          ...getStateOnlyForLabelsFormFields<IncidentState>(
            STATE_SETTINGS_COPY[StateListType.IncidentState],
          ),
        ]}
        showRefreshButton={true}
      />
      {archive.element}
      <IncidentDeclaredByHandStartCard />
    </Fragment>
  );
};

export default IncidentStatesPage;
