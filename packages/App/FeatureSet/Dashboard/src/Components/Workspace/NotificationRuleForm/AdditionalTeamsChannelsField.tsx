import IconProp from "Common/Types/Icon/IconProp";
import { ExistingTeamChannels } from "Common/Types/Workspace/NotificationRules/BaseNotificationRule";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import Input from "Common/UI/Components/Input/Input";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import {
  ADD_ANOTHER_TEAM_BUTTON_TEXT,
  EXISTING_CHANNEL_NAMES_TITLE,
  REMOVE_TEAM_BUTTON_TEXT,
  TEAM_PLACEHOLDER,
  TEAM_TITLE,
} from "./NotificationRuleCopy";

export interface ComponentProps {
  value: Array<ExistingTeamChannels> | undefined;
  teamOptions: Array<DropdownOption>;
  onChange: (value: Array<ExistingTeamChannels>) => void;
}

/*
 * Lets a single Microsoft Teams notification rule post to existing channels
 * across more than one team without duplicating the rule for each team.
 */
const AdditionalTeamsChannelsField: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const rows: Array<ExistingTeamChannels> = Array.isArray(props.value)
    ? props.value
    : [];

  const updateRow: (
    index: number,
    patch: Partial<ExistingTeamChannels>,
  ) => void = (index: number, patch: Partial<ExistingTeamChannels>): void => {
    const next: Array<ExistingTeamChannels> = rows.map(
      (row: ExistingTeamChannels, rowIndex: number): ExistingTeamChannels => {
        if (rowIndex !== index) {
          return row;
        }

        return {
          teamId: patch.teamId !== undefined ? patch.teamId : row.teamId,
          channelNames:
            patch.channelNames !== undefined
              ? patch.channelNames
              : row.channelNames,
        };
      },
    );

    props.onChange(next);
  };

  const removeRow: (index: number) => void = (index: number): void => {
    props.onChange(
      rows.filter((_row: ExistingTeamChannels, rowIndex: number): boolean => {
        return rowIndex !== index;
      }),
    );
  };

  const addRow: () => void = (): void => {
    props.onChange([...rows, { teamId: "", channelNames: "" }]);
  };

  return (
    <div data-testid="additional-teams-channels" className="space-y-3">
      {rows.map((row: ExistingTeamChannels, index: number): ReactElement => {
        const selectedTeam: DropdownOption | undefined = props.teamOptions.find(
          (option: DropdownOption): boolean => {
            return option.value.toString() === row.teamId;
          },
        );

        return (
          <div
            key={index}
            data-testid={`additional-team-row-${index}`}
            className="rounded-md border border-gray-200 bg-gray-50 p-3 space-y-2"
          >
            <div className="flex items-start justify-between gap-2">
              <div className="grid flex-1 grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label className="mb-1 block text-xs font-medium text-gray-700">
                    {translator.translateText(TEAM_TITLE)}
                  </label>
                  <Dropdown
                    dataTestId={`additional-team-select-${index}`}
                    options={props.teamOptions}
                    value={selectedTeam}
                    placeholder={TEAM_PLACEHOLDER}
                    onChange={(
                      selected: DropdownValue | Array<DropdownValue> | null,
                    ) => {
                      const nextTeamId: string =
                        typeof selected === "string" ? selected : "";
                      updateRow(index, { teamId: nextTeamId });
                    }}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs font-medium text-gray-700">
                    {translator.translateText(EXISTING_CHANNEL_NAMES_TITLE)}
                  </label>
                  <Input
                    dataTestId={`additional-team-channels-${index}`}
                    value={row.channelNames}
                    placeholder="Incidents, General"
                    onChange={(value: string) => {
                      updateRow(index, { channelNames: value });
                    }}
                  />
                </div>
              </div>
              <div className="pt-5">
                <Button
                  dataTestId={`remove-additional-team-${index}`}
                  icon={IconProp.Trash}
                  buttonStyle={ButtonStyleType.ICON}
                  buttonSize={ButtonSize.Small}
                  ariaLabel={REMOVE_TEAM_BUTTON_TEXT}
                  onClick={() => {
                    removeRow(index);
                  }}
                />
              </div>
            </div>
          </div>
        );
      })}
      <div>
        <Button
          dataTestId="add-additional-team-button"
          title={ADD_ANOTHER_TEAM_BUTTON_TEXT}
          icon={IconProp.Add}
          buttonStyle={ButtonStyleType.OUTLINE}
          buttonSize={ButtonSize.Small}
          onClick={addRow}
        />
      </div>
    </div>
  );
};

export default AdditionalTeamsChannelsField;
