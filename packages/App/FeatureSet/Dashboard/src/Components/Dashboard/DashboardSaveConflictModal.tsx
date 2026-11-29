import React, { FunctionComponent, ReactElement, useMemo } from "react";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  DashboardConfigChange,
  DashboardSaveConflict,
  describeDashboardConfigChanges,
  formatDashboardConfigChange,
} from "./Utils/DashboardEditHistory";

export const DASHBOARD_SAVE_CONFLICT_TEST_ID: string =
  "dashboard-save-conflict";
export const DASHBOARD_SAVE_CONFLICT_OVERWRITE_TEST_ID: string =
  "dashboard-save-conflict-overwrite";

const MAX_CONFLICT_LINES_SHOWN: number = 5;

export interface ComponentProps {
  conflict: DashboardSaveConflict;
  onReloadLatest: () => void;
  onOverwriteWithMine: () => void;
  onClose: () => void;
}

const DashboardSaveConflictModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const changeLines: { lines: Array<string>; moreCount: number } =
    useMemo(() => {
      const changes: Array<DashboardConfigChange> =
        describeDashboardConfigChanges(
          props.conflict.base,
          props.conflict.theirs,
        );
      const formatted: Array<string> = changes
        .slice(0, MAX_CONFLICT_LINES_SHOWN)
        .map((change: DashboardConfigChange): string => {
          return formatDashboardConfigChange(change, translator);
        });

      return {
        lines: formatted,
        moreCount: Math.max(0, changes.length - formatted.length),
      };
    }, [props.conflict, translator]);

  return (
    <ConfirmModal
      title="Someone else changed this dashboard"
      description="This dashboard was saved by someone else after you started editing it, so your changes have not been saved yet."
      submitButtonText="Reload Latest"
      submitButtonType={ButtonStyleType.PRIMARY}
      onSubmit={props.onReloadLatest}
      closeButtonText="Keep Editing"
      onClose={props.onClose}
      secondaryButton={{
        title: "Overwrite with Mine",
        onClick: props.onOverwriteWithMine,
        dataTestId: DASHBOARD_SAVE_CONFLICT_OVERWRITE_TEST_ID,
      }}
    >
      <div className="space-y-4" data-testid={DASHBOARD_SAVE_CONFLICT_TEST_ID}>
        <div>
          <h3 className="text-sm font-medium text-gray-900">
            {translator.translateText("What changed since you opened it:")}
          </h3>
          <ul
            className="mt-2 list-disc space-y-1 ps-5 text-sm text-gray-700"
            data-testid="dashboard-save-conflict-changes"
          >
            {changeLines.lines.length > 0 ? (
              changeLines.lines.map((line: string, index: number) => {
                return (
                  <li key={index} dir="auto" className="break-words">
                    {line}
                  </li>
                );
              })
            ) : (
              <li>
                {translator.translateText(
                  "The saved dashboard configuration was updated.",
                )}
              </li>
            )}
            {changeLines.moreCount > 0 ? (
              <li className="text-gray-500">
                {translator.translateTemplate("+{{count}} more changes", {
                  count: translator.formatNumber(changeLines.moreCount),
                })}
              </li>
            ) : (
              <></>
            )}
          </ul>
        </div>
        <p className="text-sm text-gray-600">
          {translator.translateText(
            "Reload Latest loads the newest version onto your board (you can use Undo to step back to your edits). Overwrite with Mine saves your version and keeps theirs in Version History.",
          )}
        </p>
      </div>
    </ConfirmModal>
  );
};

export default DashboardSaveConflictModal;
