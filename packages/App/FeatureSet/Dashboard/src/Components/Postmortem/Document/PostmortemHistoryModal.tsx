import {
  countDiffChanges,
  DiffLine,
  DiffLineKind,
  diffLines,
} from "./PostmortemVersionDiff";
import IncidentPostmortemVersion from "Common/Models/DatabaseModels/IncidentPostmortemVersion";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import PostmortemVersionKind from "Common/Types/Incident/PostmortemVersionKind";
import ObjectID from "Common/Types/ObjectID";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import EmptyState, {
  EmptyStateSize,
} from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import Input from "Common/UI/Components/Input/Input";
import LazyMarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Pill from "Common/UI/Components/Pill/Pill";
import CardListSkeleton from "Common/UI/Components/Skeleton/CardListSkeleton";
import ViewSwitch from "Common/UI/Components/ViewSwitch/ViewSwitch";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * EVERY EARLIER VERSION OF A POSTMORTEM (#12076).
 *
 * The versions, newest first - each by its name, or by when it was kept and
 * who had been writing - and the one picked: what changed between it and the
 * postmortem as it reads now (lines added and removed), or the version as it
 * read. Restore makes the postmortem read as it did, for everyone writing it,
 * as one more edit, after keeping what it said just before as a version of
 * its own; Save Version keeps the postmortem as it reads now, by a name.
 */

export const VERSION_HISTORY: string = translationKey("Version History");
export const VERSION_HISTORY_HELP: string = translationKey(
  "Every version of this postmortem: after each editing session, before a template or a draft replaced it, and the ones saved by name.",
);
export const NO_VERSIONS_YET: string = translationKey("No versions yet");
export const NO_VERSIONS_HELP: string = translationKey(
  "A version is kept each time people stop editing the postmortem. Save one by name to find it again.",
);
export const RESTORE_VERSION: string = translationKey("Restore This Version");
export const SAVE_VERSION: string = translationKey("Save Version");
export const VERSION_NAME: string = translationKey("Version name");
export const VERSION_NAME_PLACEHOLDER: string = translationKey(
  "Sent to the customer",
);
export const CHANGES_SINCE: string = translationKey("Changes since then");
export const AS_IT_READ: string = translationKey("As it read");
export const SHOW_THE_VERSION_AS: string = translationKey(
  "Show the version as",
);

type VersionView = "changes" | "version";
export const NO_CHANGES: string = translationKey(
  "The postmortem reads the same now.",
);
// Each count said whole, in the reader's plural: "1 line added", "3 lines removed".
export const LINES_ADDED: { one: string; other: string } = {
  one: translationKey("{{count}} line added"),
  other: translationKey("{{count}} lines added"),
};
export const LINES_REMOVED: { one: string; other: string } = {
  one: translationKey("{{count}} line removed"),
  other: translationKey("{{count}} lines removed"),
};
export const EDITED_BY: string = translationKey("Edited by {{names}}");
export const BEFORE_REPLACE: string = translationKey("Before it was replaced");
export const VERSIONS_DID_NOT_LOAD: string = translationKey(
  "The versions did not load.",
);
export const VERSION_WAS_NOT_SAVED: string = translationKey(
  "The version was not saved.",
);

export interface ComponentProps {
  projectId: ObjectID;
  incidentId: ObjectID;
  // The postmortem as it reads now, edits not saved yet included.
  getCurrentMarkdown: () => string;
  canSave: boolean;
  canRestore: boolean;
  onRestore: (version: IncidentPostmortemVersion) => Promise<void>;
  onClose: () => void;
}

const idOf: (version: IncidentPostmortemVersion) => string = (
  version: IncidentPostmortemVersion,
): string => {
  return String(version._id || version.id?.toString() || "");
};

const PostmortemHistoryModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [versions, setVersions] = useState<Array<IncidentPostmortemVersion>>(
    [],
  );
  const [hasLoaded, setHasLoaded] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [view, setView] = useState<VersionView>("changes");
  const [versionName, setVersionName] = useState<string>("");
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [isRestoring, setIsRestoring] = useState<boolean>(false);
  const [saveError, setSaveError] = useState<string>("");

  const load: () => Promise<void> = async (): Promise<void> => {
    try {
      const result: ListResult<IncidentPostmortemVersion> =
        await ModelAPI.getList<IncidentPostmortemVersion>({
          modelType: IncidentPostmortemVersion,
          query: { incidentId: props.incidentId },
          select: {
            _id: true,
            name: true,
            kind: true,
            markdown: true,
            createdAt: true,
            createdByUser: { _id: true, name: true, email: true },
          },
          sort: { createdAt: SortOrder.Descending },
          skip: 0,
          limit: 100,
        });

      setVersions(result.data);
      setError("");
      setSelectedId((current: string | null): string | null => {
        return current || (result.data[0] ? idOf(result.data[0]) : null);
      });
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setHasLoaded(true);
    }
  };

  useEffect(() => {
    void load();
  }, [props.incidentId.toString()]);

  const saveVersion: () => Promise<void> = async (): Promise<void> => {
    setIsSaving(true);
    setSaveError("");

    try {
      const version: IncidentPostmortemVersion =
        new IncidentPostmortemVersion();
      version.projectId = props.projectId;
      version.incidentId = props.incidentId;
      version.kind = PostmortemVersionKind.Saved;

      if (versionName.trim()) {
        version.name = versionName.trim();
      }

      await ModelAPI.create({
        model: version,
        modelType: IncidentPostmortemVersion,
      });

      setVersionName("");
      setSelectedId(null);
      await load();
    } catch (err) {
      setSaveError(API.getFriendlyMessage(err));
    } finally {
      setIsSaving(false);
    }
  };

  const selected: IncidentPostmortemVersion | undefined = versions.find(
    (version: IncidentPostmortemVersion): boolean => {
      return idOf(version) === selectedId;
    },
  );

  const titleOf: (version: IncidentPostmortemVersion) => string = (
    version: IncidentPostmortemVersion,
  ): string => {
    if (version.name) {
      return version.name;
    }

    return OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
      version.createdAt!,
    );
  };

  const subtitleOf: (version: IncidentPostmortemVersion) => string = (
    version: IncidentPostmortemVersion,
  ): string => {
    const who: string =
      version.createdByUser?.name?.toString() ||
      version.createdByUser?.email?.toString() ||
      "";

    if (version.kind === PostmortemVersionKind.BeforeReplace) {
      return translator.translateText(BEFORE_REPLACE) || BEFORE_REPLACE;
    }

    if (version.name) {
      return OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
        version.createdAt!,
      );
    }

    return who ? translator.translateTemplate(EDITED_BY, { names: who }) : "";
  };

  const renderChanges: (version: IncidentPostmortemVersion) => ReactElement = (
    version: IncidentPostmortemVersion,
  ): ReactElement => {
    const lines: Array<DiffLine> = diffLines(
      version.markdown || "",
      props.getCurrentMarkdown(),
    );
    const changes: { added: number; removed: number } = countDiffChanges(lines);

    if (changes.added === 0 && changes.removed === 0) {
      return (
        <p
          className="text-sm text-gray-600"
          data-testid="postmortem-version-same"
        >
          {translator.translateText(NO_CHANGES)}
        </p>
      );
    }

    return (
      <div data-testid="postmortem-version-changes">
        <p
          className="mb-2 flex flex-wrap gap-x-3 text-xs"
          data-testid="postmortem-version-counts"
        >
          <span className="text-green-700">
            {translator.translatePlural(LINES_ADDED, changes.added)}
          </span>
          <span className="text-red-700">
            {translator.translatePlural(LINES_REMOVED, changes.removed)}
          </span>
        </p>
        <pre className="max-h-[50vh] overflow-auto rounded-md border border-gray-200 bg-gray-50 p-3 text-xs leading-5">
          {lines.map((line: DiffLine, index: number): ReactElement => {
            const look: string =
              line.kind === DiffLineKind.Added
                ? "bg-green-50 text-green-800"
                : line.kind === DiffLineKind.Removed
                  ? "bg-red-50 text-red-800 line-through decoration-red-300"
                  : "text-gray-600";
            /*
             * Marked by an icon, and said in words to a screen reader: a
             * line kept is plain.
             */
            const isChanged: boolean = line.kind !== DiffLineKind.Same;

            return (
              <div
                key={index}
                className={`flex gap-2 ${look}`}
                data-testid="postmortem-version-line"
                data-kind={line.kind}
              >
                <span className="flex w-3 shrink-0 justify-center pt-1">
                  {isChanged ? (
                    <Icon
                      icon={
                        line.kind === DiffLineKind.Added
                          ? IconProp.Add
                          : IconProp.Minus
                      }
                      className="h-3 w-3"
                    />
                  ) : (
                    <></>
                  )}
                </span>
                {isChanged ? (
                  <span className="sr-only">
                    {translator.translateText(
                      line.kind === DiffLineKind.Added ? "Added" : "Removed",
                    )}
                  </span>
                ) : (
                  <></>
                )}
                <span className="min-w-0 whitespace-pre-wrap">{line.text}</span>
              </div>
            );
          })}
        </pre>
      </div>
    );
  };

  return (
    <Modal
      title={VERSION_HISTORY}
      description={VERSION_HISTORY_HELP}
      modalWidth={ModalWidth.Large}
      onClose={props.onClose}
      closeButtonText="Close"
    >
      <div
        className="grid gap-6 md:grid-cols-[16rem_minmax(0,1fr)]"
        data-testid="postmortem-history"
      >
        <div className="min-w-0 space-y-4">
          {props.canSave ? (
            <div className="space-y-2" data-testid="postmortem-save-version">
              <Input
                ariaLabel={translator.translateText(VERSION_NAME)}
                placeholder={VERSION_NAME_PLACEHOLDER}
                value={versionName}
                onChange={(value: string): void => {
                  setVersionName(value);
                }}
                onEnterPress={(): void => {
                  void saveVersion();
                }}
                dataTestId="postmortem-version-name"
              />
              <Button
                title={SAVE_VERSION}
                icon={IconProp.Bookmark}
                buttonStyle={ButtonStyleType.NORMAL}
                isLoading={isSaving}
                onClick={(): void => {
                  void saveVersion();
                }}
                dataTestId="postmortem-save-version-button"
              />
              {saveError ? (
                <ErrorMessage
                  message={saveError}
                  whatFailed={VERSION_WAS_NOT_SAVED}
                />
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}
          {!hasLoaded ? (
            <CardListSkeleton />
          ) : error ? (
            <ErrorMessage message={error} whatFailed={VERSIONS_DID_NOT_LOAD} />
          ) : versions.length === 0 ? (
            <EmptyState
              id="postmortem-versions-empty"
              icon={IconProp.Clock}
              title={NO_VERSIONS_YET}
              description={NO_VERSIONS_HELP}
              size={EmptyStateSize.Inline}
            />
          ) : (
            <ol
              className="max-h-[55vh] space-y-1 overflow-y-auto"
              data-testid="postmortem-versions"
            >
              {versions.map(
                (version: IncidentPostmortemVersion): ReactElement => {
                  const isSelected: boolean = idOf(version) === selectedId;

                  return (
                    <li key={idOf(version)}>
                      <button
                        type="button"
                        onClick={(): void => {
                          setSelectedId(idOf(version));
                        }}
                        aria-current={isSelected}
                        className={`w-full rounded-md px-3 py-2 text-left focus:outline-none focus:ring-2 focus:ring-indigo-500 ${
                          isSelected
                            ? "bg-indigo-50 text-indigo-900"
                            : "text-gray-700 hover:bg-gray-50"
                        }`}
                        data-testid="postmortem-version"
                      >
                        <span className="block truncate text-sm font-medium">
                          {titleOf(version)}
                        </span>
                        <span className="block truncate text-xs text-gray-500">
                          {subtitleOf(version)}
                        </span>
                      </button>
                    </li>
                  );
                },
              )}
            </ol>
          )}
        </div>
        <div className="min-w-0">
          {selected ? (
            <div className="space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-2">
                  <ViewSwitch<VersionView>
                    options={[
                      {
                        value: "changes",
                        label: CHANGES_SINCE,
                        icon: IconProp.ArrowUpDown,
                      },
                      {
                        value: "version",
                        label: AS_IT_READ,
                        icon: IconProp.DocumentText,
                      },
                    ]}
                    value={view}
                    onChange={(value: VersionView): void => {
                      setView(value);
                    }}
                    ariaLabel={SHOW_THE_VERSION_AS}
                    dataTestId="postmortem-version-view"
                  />
                  {selected.name ? (
                    <Pill text={selected.name} isUserContent={true} />
                  ) : (
                    <></>
                  )}
                </div>
                {props.canRestore ? (
                  <Button
                    title={RESTORE_VERSION}
                    icon={IconProp.ArrowUturnLeft}
                    buttonStyle={ButtonStyleType.PRIMARY}
                    isLoading={isRestoring}
                    onClick={(): void => {
                      setIsRestoring(true);
                      props
                        .onRestore(selected)
                        .catch((err: unknown): void => {
                          setSaveError(API.getFriendlyMessage(err));
                        })
                        .finally((): void => {
                          setIsRestoring(false);
                        });
                    }}
                    dataTestId="postmortem-version-restore"
                  />
                ) : (
                  <></>
                )}
              </div>
              {view === "changes" ? (
                renderChanges(selected)
              ) : (
                <div className="max-h-[55vh] overflow-auto rounded-md border border-gray-200 p-4">
                  <LazyMarkdownViewer text={selected.markdown || ""} />
                </div>
              )}
            </div>
          ) : (
            <></>
          )}
        </div>
      </div>
    </Modal>
  );
};

export default PostmortemHistoryModal;
