import IconProp from "../../Icon/IconProp";
import ComponentID from "../ComponentID";
import ComponentMetadata, {
  ComponentInputType,
  ComponentType,
} from "../Component";
import { translationKey } from "../../Translator";

const components: Array<ComponentMetadata> = [
  {
    id: ComponentID.RunbookRun,
    title: translationKey("Run Runbook"),
    category: translationKey("Utils"),
    description: translationKey(
      "Start a runbook in the same project with optional inputs and record links.",
    ),
    iconProp: IconProp.Play,
    componentType: ComponentType.Component,
    arguments: [
      {
        id: "runbookId",
        name: translationKey("Runbook"),
        description: translationKey(
          "Pick the runbook to start. The runbook must belong to this project, be enabled, and have at least one step.",
        ),
        type: ComponentInputType.RunbookSelect,
        required: true,
        placeholder: translationKey("Select a runbook"),
      },
      {
        id: "inputs",
        name: translationKey("Runbook Inputs"),
        description: translationKey(
          "Optional JSON object of input values passed to the runbook's steps.",
        ),
        type: ComponentInputType.JSON,
        required: false,
        placeholder: '{ "host": "web-01" }',
      },
      {
        id: "incidentId",
        name: translationKey("Incident ID"),
        description: translationKey(
          "Optional incident to link this runbook execution to.",
        ),
        type: ComponentInputType.Text,
        required: false,
        isAdvanced: true,
        linkedTable: "Incident",
        placeholder: "{{local.components.incident-on-create.returnValues._id}}",
      },
      {
        id: "alertId",
        name: translationKey("Alert ID"),
        description: translationKey(
          "Optional alert to link this runbook execution to.",
        ),
        type: ComponentInputType.Text,
        required: false,
        isAdvanced: true,
        linkedTable: "Alert",
        placeholder: "{{local.components.alert-on-create.returnValues._id}}",
      },
    ],
    returnValues: [
      {
        id: "runbookExecutionId",
        name: translationKey("Runbook Execution ID"),
        description: translationKey(
          "The ID of the runbook execution that was started.",
        ),
        type: ComponentInputType.Text,
        required: false,
      },
      {
        id: "status",
        name: translationKey("Status"),
        description: translationKey("The initial status of the runbook run."),
        type: ComponentInputType.Text,
        required: false,
      },
      {
        id: "error",
        name: translationKey("Error"),
        description: translationKey("Error, if there is any."),
        type: ComponentInputType.Text,
        required: false,
      },
    ],
    inPorts: [
      {
        title: translationKey("In"),
        description: translationKey(
          "Please connect components to this port for this component to work.",
        ),
        id: "in",
      },
    ],
    outPorts: [
      {
        title: translationKey("Out"),
        description: translationKey(
          "Executed once the runbook execution has been queued.",
        ),
        id: "out",
      },
      {
        title: translationKey("Error"),
        description: translationKey(
          "Executed if the runbook could not be started (for example, disabled, not found, or Runbooks is switched off).",
        ),
        id: "error",
      },
    ],
  },
];

export default components;
