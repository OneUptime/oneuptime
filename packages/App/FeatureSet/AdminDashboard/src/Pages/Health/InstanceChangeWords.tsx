import { formatHistoryMoment } from "./FindingsHistoryData";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import {
  InstanceChange,
  InstanceChangeField,
  InstanceChangeKind,
} from "Common/Types/InstallationHealth/InstanceChanges";
import { translationKey } from "Common/Types/Translator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * WHAT CHANGED ON THIS SERVER, IN THE READER'S WORDS (#12800): on the
 * History page's timeline, and under a finding that began within 2 hours
 * after a version change, a settings change or a migration run.
 *
 * A setting is named by its title, never by its value: the server keeps
 * none.
 */

export const INSTANCE_CHANGE_COPY: {
  processStarted: string;
  versionChanged: string;
  settingsChanged: string;
  settingsChangedBy: string;
  settingsChangedThrough: string;
  migrationsRan: { one: string; other: string };
  unknownVersion: string;
  changedShortlyBefore: string;
  changeAt: string;
  moreChanges: { one: string; other: string };
  changes: string;
} = {
  processStarted: translationKey(
    "Process started on {{hostname}} ({{role}}), running {{version}}.",
  ),
  versionChanged: translationKey("Version changed from {{from}} to {{to}}."),
  settingsChanged: translationKey("Server settings changed: {{fields}}."),
  settingsChangedBy: translationKey(
    "{{actor}} changed server settings: {{fields}}.",
  ),
  settingsChangedThrough: translationKey(
    "{{actor}} changed server settings through the {{credential}}: {{fields}}.",
  ),
  migrationsRan: {
    one: "A schema migration ran: {{names}}.",
    other: "{{count}} schema migrations ran: {{names}}.",
  },
  unknownVersion: translationKey("an unknown version"),
  changedShortlyBefore: translationKey("Changed shortly before"),
  changeAt: translationKey("{{time}}: {{change}}"),
  moreChanges: {
    one: "And 1 more change.",
    other: "And {{count}} more changes.",
  },
  changes: translationKey("Changes"),
};

// The most migrations a sentence names; the count says the rest.
const MIGRATIONS_NAMED: number = 3;

// The most changes said under a finding; the rest are counted.
export const CHANGES_SHOWN_WITH_A_FINDING: number = 3;

// A change in a sentence, in the reader's language.
export const getInstanceChangeSentence: (data: {
  change: InstanceChange;
  translator: Translator;
}) => string = (data: {
  change: InstanceChange;
  translator: Translator;
}): string => {
  const change: InstanceChange = data.change;
  const translator: Translator = data.translator;
  const version: (value: string | null) => string = (
    value: string | null,
  ): string => {
    return (
      value || translator.translateTemplate(INSTANCE_CHANGE_COPY.unknownVersion)
    );
  };

  switch (change.kind) {
    case InstanceChangeKind.ProcessStarted:
      return translator.translateTemplate(INSTANCE_CHANGE_COPY.processStarted, {
        hostname: change.hostname || EMPTY_VALUE_MARK,
        role: change.role || EMPTY_VALUE_MARK,
        version: version(change.appVersion),
      });
    case InstanceChangeKind.VersionChanged:
      return translator.translateTemplate(INSTANCE_CHANGE_COPY.versionChanged, {
        from: version(change.fromVersion),
        to: version(change.appVersion),
      });
    case InstanceChangeKind.SettingsChanged: {
      const fields: string = change.fields
        .map((field: InstanceChangeField): string => {
          return translator.translateText(field.title) || field.title;
        })
        .join(", ");

      if (!change.actorName) {
        return translator.translateTemplate(
          INSTANCE_CHANGE_COPY.settingsChanged,
          { fields: fields },
        );
      }

      return change.credential
        ? translator.translateTemplate(
            INSTANCE_CHANGE_COPY.settingsChangedThrough,
            {
              actor: change.actorName,
              credential:
                translator.translateText(change.credential) ||
                change.credential,
              fields: fields,
            },
          )
        : translator.translateTemplate(INSTANCE_CHANGE_COPY.settingsChangedBy, {
            actor: change.actorName,
            fields: fields,
          });
    }
    case InstanceChangeKind.MigrationsRan: {
      const count: number = Math.max(
        change.migrationCount,
        change.migrations.length,
      );
      const names: string = `${change.migrations
        .slice(0, MIGRATIONS_NAMED)
        .join(", ")}${count > MIGRATIONS_NAMED ? ", …" : ""}`;

      return translator.translatePlural(
        INSTANCE_CHANGE_COPY.migrationsRan,
        count,
        { names: names },
      );
    }
  }
};

/*
 * Under a finding: what changed in the 2 hours before it began
 * (getInstanceChangesShortlyBefore), newest first, each with when.
 */
export const ChangedShortlyBefore: FunctionComponent<{
  changes: Array<InstanceChange>;
}> = (props: { changes: Array<InstanceChange> }): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.changes.length === 0) {
    return <></>;
  }

  const shown: Array<InstanceChange> = props.changes.slice(
    0,
    CHANGES_SHOWN_WITH_A_FINDING,
  );
  const more: number = props.changes.length - shown.length;

  return (
    <div
      className="rounded-md border-s-2 border-indigo-300 bg-indigo-50 px-3 py-2 text-xs text-gray-700"
      data-testid="changed-shortly-before"
    >
      <p className="font-medium text-indigo-900">
        {translator.translateTemplate(
          INSTANCE_CHANGE_COPY.changedShortlyBefore,
        )}
      </p>
      <ul className="mt-1 space-y-0.5">
        {shown.map((change: InstanceChange): ReactElement => {
          return (
            <li
              key={change.id}
              data-testid="changed-shortly-before-change"
              data-kind={change.kind}
            >
              {translator.translateTemplate(INSTANCE_CHANGE_COPY.changeAt, {
                time: formatHistoryMoment(change.at),
                change: getInstanceChangeSentence({
                  change: change,
                  translator: translator,
                }),
              })}
            </li>
          );
        })}
      </ul>
      {more > 0 ? (
        <p className="mt-1 text-gray-500">
          {translator.translatePlural(INSTANCE_CHANGE_COPY.moreChanges, more)}
        </p>
      ) : (
        <></>
      )}
    </div>
  );
};
