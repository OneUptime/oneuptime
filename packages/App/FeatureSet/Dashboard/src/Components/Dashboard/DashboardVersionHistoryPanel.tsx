import React, { FunctionComponent, ReactElement, useState } from "react";
import SideOver from "Common/UI/Components/SideOver/SideOver";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Modal from "Common/UI/Components/Modal/Modal";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Icon from "Common/UI/Components/Icon/Icon";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import {
  FeedClock,
  formatFeedFullTime,
  formatFeedTimeAgo,
  getFeedClock,
} from "Common/UI/Components/Feed/FeedTime";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import DashboardViewConfig, {
  DashboardVersionSnapshot,
} from "Common/Types/Dashboard/DashboardViewConfig";
import StoredDashboardViewConfig from "Common/Utils/Dashboard/StoredDashboardViewConfig";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  DashboardConfigChange,
  describeDashboardConfigChanges,
  formatDashboardConfigChange,
} from "./Utils/DashboardEditHistory";

export const DASHBOARD_VERSION_HISTORY_TEST_ID: string =
  "dashboard-version-history";

export interface ComponentProps {
  currentConfig: DashboardViewConfig;
  canEditDashboard: boolean;
  onRestoreSnapshot: (snapshot: DashboardVersionSnapshot) => void;
  onClose: () => void;
}

const MAX_DIFF_LINES_IN_PREVIEW: number = 6;

const DashboardVersionHistoryPanel: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [previewSnapshot, setPreviewSnapshot] =
    useState<DashboardVersionSnapshot | null>(null);

  const snapshots: Array<DashboardVersionSnapshot> = Array.isArray(
    props.currentConfig.versionHistory,
  )
    ? props.currentConfig.versionHistory
    : [];

  const clock: FeedClock = getFeedClock({
    language: translator.language,
  });

  const renderSnapshotTime: (savedAt: string) => ReactElement = (
    savedAt: string,
  ): ReactElement => {
    const parsedDate: Date | null = savedAt
      ? OneUptimeDate.fromString(savedAt)
      : null;

    if (!parsedDate || Number.isNaN(parsedDate.getTime())) {
      return <></>;
    }

    return (
      <time
        dateTime={parsedDate.toISOString()}
        title={formatFeedFullTime(parsedDate, clock)}
        className="text-xs text-gray-500"
      >
        {formatFeedTimeAgo(parsedDate, clock)}
      </time>
    );
  };

  const renderPreviewDetails: (
    snapshot: DashboardVersionSnapshot,
  ) => ReactElement = (snapshot: DashboardVersionSnapshot): ReactElement => {
    const snapshotConfig: DashboardViewConfig = StoredDashboardViewConfig.read(
      snapshot.config,
    );
    const diffChanges: Array<DashboardConfigChange> =
      describeDashboardConfigChanges(props.currentConfig, snapshotConfig);
    const diffLines: Array<string> = diffChanges
      .slice(0, MAX_DIFF_LINES_IN_PREVIEW)
      .map((change: DashboardConfigChange): string => {
        return formatDashboardConfigChange(change, translator);
      });
    const extraCount: number = Math.max(
      0,
      diffChanges.length - diffLines.length,
    );

    return (
      <div className="space-y-4" data-testid="dashboard-version-preview">
        <div className="rounded-lg border border-gray-200 bg-gray-50 p-3 text-sm text-gray-700 space-y-1">
          <div className="flex items-center justify-between gap-2">
            <span className="font-semibold text-gray-900">
              {translator.translateTemplate("Version {{number}}", {
                number: translator.formatNumber(snapshot.versionNumber),
              })}
            </span>
            {renderSnapshotTime(snapshot.savedAt)}
          </div>
          <div className="text-xs text-gray-600">
            {translator.translateTemplate("{{count}} widgets", {
              count: translator.formatNumber(snapshot.widgetCount),
            })}
          </div>
          {snapshot.summary ? (
            <p className="text-xs text-gray-600">{snapshot.summary}</p>
          ) : (
            <></>
          )}
        </div>

        <div>
          <h4 className="text-sm font-medium text-gray-900">
            {translator.translateText("Changes from your current board:")}
          </h4>
          {diffLines.length > 0 ? (
            <ul className="mt-2 list-disc space-y-1 ps-5 text-sm text-gray-700">
              {diffLines.map((line: string, index: number) => {
                return (
                  <li key={index} dir="auto" className="break-words">
                    {line}
                  </li>
                );
              })}
              {extraCount > 0 ? (
                <li className="text-gray-500">
                  {translator.translateTemplate("+{{count}} more changes", {
                    count: translator.formatNumber(extraCount),
                  })}
                </li>
              ) : (
                <></>
              )}
            </ul>
          ) : (
            <p className="mt-2 text-sm text-gray-500">
              {translator.translateText(
                "This snapshot matches your current dashboard layout and widgets.",
              )}
            </p>
          )}
        </div>

        {props.canEditDashboard ? (
          <p className="text-xs text-gray-500">
            {translator.translateText(
              "Restoring loads this snapshot into edit mode so you can review it or undo before saving.",
            )}
          </p>
        ) : (
          <></>
        )}
      </div>
    );
  };

  return (
    <>
      <SideOver
        title="Version History"
        description="Review recent saved snapshots of this dashboard and restore an earlier version."
        onClose={props.onClose}
      >
        <div
          className="space-y-3"
          data-testid={DASHBOARD_VERSION_HISTORY_TEST_ID}
        >
          {snapshots.length === 0 ? (
            <div
              className="rounded-xl border border-dashed border-gray-200 bg-gray-50 p-6 text-center"
              data-testid="dashboard-version-history-empty"
            >
              <div className="mx-auto mb-2 flex h-10 w-10 items-center justify-center rounded-full bg-white border border-gray-200">
                <Icon icon={IconProp.Clock} className="h-5 w-5 text-gray-500" />
              </div>
              <p className="text-sm font-medium text-gray-800">
                {translator.translateText("No saved versions yet")}
              </p>
              <p className="mt-1 text-xs text-gray-500">
                {translator.translateText(
                  "A snapshot is recorded automatically each time you save changes to this dashboard.",
                )}
              </p>
            </div>
          ) : (
            snapshots.map(
              (snapshot: DashboardVersionSnapshot, index: number) => {
                const isLatest: boolean = index === 0;
                return (
                  <div
                    key={snapshot.id}
                    className="rounded-xl border border-gray-200 bg-white p-3.5 shadow-sm transition-colors hover:border-gray-300"
                    data-testid={`dashboard-version-row-${snapshot.versionNumber}`}
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-sm font-semibold text-gray-900">
                            {translator.translateTemplate(
                              "Version {{number}}",
                              {
                                number: translator.formatNumber(
                                  snapshot.versionNumber,
                                ),
                              },
                            )}
                          </span>
                          {isLatest ? (
                            <Pill
                              text="Latest"
                              size={PillSize.Small}
                              tone={PillTone.Info}
                            />
                          ) : (
                            <></>
                          )}
                        </div>
                        <div className="mt-0.5 flex flex-wrap items-center gap-2 text-xs text-gray-500">
                          {renderSnapshotTime(snapshot.savedAt)}
                          <InlineSeparator />
                          <span>
                            {translator.translateTemplate("{{count}} widgets", {
                              count: translator.formatNumber(
                                snapshot.widgetCount,
                              ),
                            })}
                          </span>
                        </div>
                        {snapshot.summary ? (
                          <p className="mt-1.5 text-xs text-gray-600 break-words">
                            {snapshot.summary}
                          </p>
                        ) : (
                          <></>
                        )}
                      </div>

                      <div className="shrink-0">
                        <Button
                          title={props.canEditDashboard ? "Preview" : "Details"}
                          buttonStyle={ButtonStyleType.NORMAL}
                          buttonSize={ButtonSize.Small}
                          dataTestId={`dashboard-version-preview-button-${snapshot.versionNumber}`}
                          onClick={() => {
                            setPreviewSnapshot(snapshot);
                          }}
                        />
                      </div>
                    </div>
                  </div>
                );
              },
            )
          )}
        </div>
      </SideOver>

      {previewSnapshot && props.canEditDashboard ? (
        <ConfirmModal
          title="Restore this version?"
          description="Your current board will be replaced in edit mode with this saved snapshot."
          submitButtonText="Restore Version"
          submitButtonType={ButtonStyleType.PRIMARY}
          closeButtonText="Cancel"
          onClose={() => {
            setPreviewSnapshot(null);
          }}
          onSubmit={() => {
            props.onRestoreSnapshot(previewSnapshot);
            setPreviewSnapshot(null);
            props.onClose();
          }}
        >
          {renderPreviewDetails(previewSnapshot)}
        </ConfirmModal>
      ) : (
        <></>
      )}

      {previewSnapshot && !props.canEditDashboard ? (
        <Modal
          title="Version details"
          closeButtonText="Close"
          onClose={() => {
            setPreviewSnapshot(null);
          }}
        >
          {renderPreviewDetails(previewSnapshot)}
        </Modal>
      ) : (
        <></>
      )}
    </>
  );
};

export default DashboardVersionHistoryPanel;
