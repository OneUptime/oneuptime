import Dropdown, { DropdownOption, DropdownValue } from "../Dropdown/Dropdown";
import Icon from "../Icon/Icon";
import ValueTextField from "./ValuePicker/ValueTextField";
import { containsTemplateExpression } from "./ValuePicker/TemplateText";
import { WorkflowViewOnlyContext } from "./WorkflowViewOnly";
import { APP_API_URL } from "../../Config";
import API from "../../Utils/API/API";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import { Translator, translationKey } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import IconProp from "../../../Types/Icon/IconProp";
import { JSONObject } from "../../../Types/JSON";
import React, {
  FunctionComponent,
  ReactElement,
  useContext,
  useEffect,
  useMemo,
  useState,
} from "react";

export enum WorkspacePickerKind {
  SlackChannel = "slack-channel",
  MicrosoftTeamsTeam = "teams-team",
  MicrosoftTeamsChannel = "teams-channel",
}

export interface ComponentProps {
  kind: WorkspacePickerKind;
  value: unknown;
  teamId?: string | undefined;
  onChange: (value: string) => void;
  placeholder?: string | undefined;
  ariaLabelledby?: string | undefined;
  error?: string | undefined;
  autoFocus?: boolean | undefined;
  tabIndex?: number | undefined;
  dataTestId?: string | undefined;
  onBlur?: (() => void) | undefined;
}

const USE_TEXT_INPUT_LABEL: string = translationKey(
  "Enter value or expression",
);
const PICK_FROM_WORKSPACE_LABEL: string = translationKey(
  "Pick from connected workspace",
);
const SELECT_SLACK_CHANNEL_PLACEHOLDER: string = translationKey(
  "Select a Slack channel",
);
const SELECT_TEAMS_TEAM_PLACEHOLDER: string = translationKey(
  "Select a Microsoft Teams team",
);
const SELECT_TEAMS_CHANNEL_PLACEHOLDER: string = translationKey(
  "Select a Microsoft Teams channel",
);

const WorkspaceChannelPicker: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isViewOnly: boolean = useContext(WorkflowViewOnlyContext);
  const currentValue: string =
    typeof props.value === "string" ? props.value : "";

  const [options, setOptions] = useState<Array<DropdownOption>>([]);
  const [isLoaded, setIsLoaded] = useState<boolean>(false);
  const [useTextInput, setUseTextInput] = useState<boolean>(() => {
    return containsTemplateExpression(currentValue);
  });

  const normalizedTeamId: string = (props.teamId || "").trim();

  useEffect(() => {
    if (isViewOnly) {
      return;
    }

    if (
      props.kind === WorkspacePickerKind.MicrosoftTeamsChannel &&
      (!normalizedTeamId || containsTemplateExpression(normalizedTeamId))
    ) {
      setOptions([]);
      setIsLoaded(false);
      return;
    }

    let cancelled: boolean = false;

    const load: () => Promise<void> = async (): Promise<void> => {
      try {
        let route: string = "/slack/channels";

        if (props.kind === WorkspacePickerKind.MicrosoftTeamsTeam) {
          route = "/microsoft-teams/teams";
        } else if (props.kind === WorkspacePickerKind.MicrosoftTeamsChannel) {
          route = `/microsoft-teams/channels?teamId=${encodeURIComponent(normalizedTeamId)}`;
        }

        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.get<JSONObject>({
            url: URL.fromURL(APP_API_URL).addRoute(route),
            headers: ModelAPI.getCommonHeaders(),
          });

        if (cancelled || response instanceof HTTPErrorResponse) {
          if (!cancelled) {
            setOptions([]);
            setIsLoaded(false);
          }
          return;
        }

        const data: JSONObject = (response.data as JSONObject) || {};
        const rawItems: Array<JSONObject> =
          props.kind === WorkspacePickerKind.MicrosoftTeamsTeam
            ? (data["teams"] as Array<JSONObject>) || []
            : (data["channels"] as Array<JSONObject>) || [];

        const mapped: Array<DropdownOption> = rawItems
          .map((item: JSONObject): DropdownOption | null => {
            const id: string =
              typeof item["id"] === "string" ? item["id"].trim() : "";
            const name: string =
              typeof item["name"] === "string" ? item["name"].trim() : "";

            if (!id && !name) {
              return null;
            }

            if (props.kind === WorkspacePickerKind.SlackChannel) {
              const workspaceName: string =
                typeof item["workspaceName"] === "string"
                  ? item["workspaceName"].trim()
                  : "";
              const label: string = workspaceName
                ? `#${name} (${workspaceName})`
                : `#${name}`;

              return {
                label: label,
                value: name || id,
                isUserContent: true,
              };
            }

            if (props.kind === WorkspacePickerKind.MicrosoftTeamsTeam) {
              return {
                label: name || id,
                value: id,
                isUserContent: true,
              };
            }

            return {
              label: name || id,
              value: name || id,
              isUserContent: true,
            };
          })
          .filter((item: DropdownOption | null): item is DropdownOption => {
            return item !== null;
          });

        if (!cancelled) {
          setOptions(mapped);
          setIsLoaded(mapped.length > 0);
        }
      } catch {
        if (!cancelled) {
          setOptions([]);
          setIsLoaded(false);
        }
      }
    };

    void load();

    return () => {
      cancelled = true;
    };
  }, [props.kind, normalizedTeamId, isViewOnly]);

  const selectedOption: DropdownOption | undefined = useMemo(() => {
    if (!currentValue) {
      return undefined;
    }

    const stripped: string = currentValue.replace(/^#/, "").trim();

    return options.find((opt: DropdownOption): boolean => {
      return (
        opt.value === currentValue ||
        opt.value === stripped ||
        opt.label === currentValue
      );
    });
  }, [options, currentValue]);

  const dropdownPlaceholder: string =
    props.kind === WorkspacePickerKind.SlackChannel
      ? SELECT_SLACK_CHANNEL_PLACEHOLDER
      : props.kind === WorkspacePickerKind.MicrosoftTeamsTeam
        ? SELECT_TEAMS_TEAM_PLACEHOLDER
        : SELECT_TEAMS_CHANNEL_PLACEHOLDER;

  // In view-only mode, or when no connected workspace options loaded, show the standard value field.
  if (isViewOnly || !isLoaded) {
    return (
      <ValueTextField
        value={props.value}
        onChange={props.onChange}
        multiline={false}
        placeholder={props.placeholder}
        ariaLabelledby={props.ariaLabelledby}
        error={props.error}
        autoFocus={props.autoFocus}
        tabIndex={props.tabIndex}
        dataTestId={props.dataTestId}
        onBlur={props.onBlur}
      />
    );
  }

  const showDropdown: boolean =
    !useTextInput &&
    (!currentValue ||
      Boolean(selectedOption) ||
      !containsTemplateExpression(currentValue));

  return (
    <div className="space-y-1.5">
      <div className="flex justify-end">
        <button
          type="button"
          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-xs font-medium text-gray-600 hover:bg-gray-100 hover:text-gray-900"
          data-testid={
            props.dataTestId ? `${props.dataTestId}-toggle-mode` : undefined
          }
          onClick={() => {
            setUseTextInput(!showDropdown);
          }}
        >
          <Icon
            icon={showDropdown ? IconProp.Code : IconProp.ListBullet}
            className="h-3.5 w-3.5 text-gray-500"
          />
          {translator.translateText(
            showDropdown ? USE_TEXT_INPUT_LABEL : PICK_FROM_WORKSPACE_LABEL,
          )}
        </button>
      </div>

      {showDropdown ? (
        <Dropdown
          options={
            currentValue && !selectedOption
              ? [
                  {
                    label: currentValue,
                    value: currentValue,
                    isUserContent: true,
                  },
                  ...options,
                ]
              : options
          }
          value={
            selectedOption ||
            (currentValue
              ? {
                  label: currentValue,
                  value: currentValue,
                  isUserContent: true,
                }
              : undefined)
          }
          placeholder={dropdownPlaceholder}
          ariaLabelledby={props.ariaLabelledby}
          tabIndex={props.tabIndex}
          error={props.error}
          isClearable={true}
          dataTestId={props.dataTestId}
          onChange={(
            selected: DropdownValue | Array<DropdownValue> | null,
          ): void => {
            if (Array.isArray(selected)) {
              props.onChange(selected[0]?.toString() || "");
            } else {
              props.onChange(selected ? selected.toString() : "");
            }
          }}
          onBlur={props.onBlur}
        />
      ) : (
        <ValueTextField
          value={props.value}
          onChange={props.onChange}
          multiline={false}
          placeholder={props.placeholder}
          ariaLabelledby={props.ariaLabelledby}
          error={props.error}
          autoFocus={props.autoFocus}
          tabIndex={props.tabIndex}
          dataTestId={props.dataTestId}
          onBlur={props.onBlur}
        />
      )}
    </div>
  );
};

export default WorkspaceChannelPicker;
