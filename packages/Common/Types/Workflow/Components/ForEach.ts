import IconProp from "../../Icon/IconProp";
import ComponentID from "../ComponentID";
import ComponentMetadata, {
  ComponentInputType,
  ComponentType,
} from "../Component";
import { translationKey } from "../../Translator";

export enum ForEachOperation {
  MapTemplate = "map-template",
  Pluck = "pluck",
  Filter = "filter",
}

const components: Array<ComponentMetadata> = [
  {
    id: ComponentID.ForEach,
    title: translationKey("For Each (Loop)"),
    category: translationKey("Utils"),
    description: translationKey(
      "Iterate over a list of items to format each entry, extract a field, or filter matching entries without writing JavaScript.",
    ),
    iconProp: IconProp.ListBullet,
    componentType: ComponentType.Component,
    arguments: [
      {
        id: "items",
        name: translationKey("Items List"),
        description: translationKey(
          "List of items to iterate over (JSON array, comma-separated text, or newline-separated text).",
        ),
        type: ComponentInputType.AnyValue,
        required: true,
        placeholder: "{{local.components.find-many-1.returnValues.data}}",
      },
      {
        id: "operation",
        name: translationKey("Operation"),
        description: translationKey("What to do for each item in the list."),
        type: ComponentInputType.Choice,
        required: true,
        choices: [
          {
            value: ForEachOperation.MapTemplate,
            label: translationKey("Format Each Item"),
            description: translationKey(
              "Render a template string per item using {{this}}, {{@index}}, or {{fieldName}}.",
            ),
          },
          {
            value: ForEachOperation.Pluck,
            label: translationKey("Extract Field"),
            description: translationKey(
              "Extract a single field path from every object in the list.",
            ),
          },
          {
            value: ForEachOperation.Filter,
            label: translationKey("Filter Items"),
            description: translationKey(
              "Keep only items where a field matches an expected value.",
            ),
          },
        ],
      },
      {
        id: "template",
        name: translationKey("Item Template"),
        description: translationKey(
          "Template rendered once per item. Use {{this}} for the whole item, {{@index}} for the 0-based index, or {{field}} for an object property.",
        ),
        type: ComponentInputType.LongText,
        required: true,
        placeholder: "- {{title}}",
        shownWhen: {
          argumentId: "operation",
          values: [ForEachOperation.MapTemplate],
          includesEmpty: true,
        },
      },
      {
        id: "field-path",
        name: translationKey("Field Path"),
        description: translationKey(
          "Property path to extract from each item, such as name or incident.title.",
        ),
        type: ComponentInputType.Text,
        required: true,
        placeholder: "name",
        shownWhen: {
          argumentId: "operation",
          values: [ForEachOperation.Pluck],
        },
      },
      {
        id: "filter-field",
        name: translationKey("Field Path to Check"),
        description: translationKey(
          "Property path to check on each item. Leave empty to compare the item itself.",
        ),
        type: ComponentInputType.Text,
        required: false,
        placeholder: "status",
        shownWhen: {
          argumentId: "operation",
          values: [ForEachOperation.Filter],
        },
      },
      {
        id: "filter-value",
        name: translationKey("Expected Value"),
        description: translationKey(
          "Items whose field equals this value are kept.",
        ),
        type: ComponentInputType.Text,
        required: true,
        placeholder: "open",
        shownWhen: {
          argumentId: "operation",
          values: [ForEachOperation.Filter],
        },
      },
      {
        id: "delimiter",
        name: translationKey("Join Delimiter"),
        description: translationKey(
          "Separator used when joining mapped results into the Joined Text output. Defaults to a new line.",
        ),
        type: ComponentInputType.Text,
        required: false,
        isAdvanced: true,
        placeholder: "\\n",
      },
      {
        id: "max-items",
        name: translationKey("Maximum Items"),
        description: translationKey(
          "Maximum number of items to process (1 to 1000). Defaults to 100.",
        ),
        type: ComponentInputType.Number,
        required: false,
        isAdvanced: true,
        placeholder: "100",
      },
    ],
    returnValues: [
      {
        id: "results",
        name: translationKey("Results List"),
        description: translationKey("Transformed or filtered list of items."),
        type: ComponentInputType.JSONArray,
        required: false,
      },
      {
        id: "joined",
        name: translationKey("Joined Text"),
        description: translationKey(
          "Results joined together using the Join Delimiter.",
        ),
        type: ComponentInputType.Text,
        required: false,
      },
      {
        id: "count",
        name: translationKey("Item Count"),
        description: translationKey("Number of items in Results List."),
        type: ComponentInputType.Number,
        required: false,
      },
      {
        id: "first",
        name: translationKey("First Item"),
        description: translationKey("The first item in Results List, if any."),
        type: ComponentInputType.AnyValue,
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
        title: translationKey("Success"),
        description: translationKey(
          "Executed when one or more items are produced.",
        ),
        id: "success",
      },
      {
        title: translationKey("Empty"),
        description: translationKey(
          "Executed when the list is empty or no items match.",
        ),
        id: "empty",
      },
      {
        title: translationKey("Error"),
        description: translationKey("Executed when processing fails."),
        id: "error",
      },
    ],
  },
];

export default components;
