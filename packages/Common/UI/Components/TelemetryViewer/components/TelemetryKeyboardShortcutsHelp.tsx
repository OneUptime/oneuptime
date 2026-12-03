import React, { FunctionComponent, ReactElement, RefObject } from "react";
import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import TranslatedSentence from "../../TranslatedSentence/TranslatedSentence";
import KeyboardShortcut, {
  KeyboardShortcutSize,
} from "../../KeyboardShortcut/KeyboardShortcut";
import KeyboardKey, {
  KeyboardShortcutKey,
} from "../../KeyboardShortcut/KeyboardKey";
import LayeredPopover from "../../Tooltip/LayeredPopover";
import Icon from "../../Icon/Icon";
import IconProp from "../../../../Types/Icon/IconProp";

export interface TelemetryKeyboardShortcutsHelpProps {
  anchorRef: RefObject<HTMLElement | null>;
  onClose: () => void;
  hasRefresh?: boolean | undefined;
}

interface ShortcutRow {
  keys: Array<KeyboardShortcutKey>;
  description: string;
}

export const TELEMETRY_SHORTCUTS_HELP_TEST_ID: string =
  "telemetry-keyboard-shortcuts-help";

const TelemetryKeyboardShortcutsHelp: FunctionComponent<
  TelemetryKeyboardShortcutsHelpProps
> = (props: TelemetryKeyboardShortcutsHelpProps): ReactElement => {
  const translator: Translator = useTranslator();

  const rows: Array<ShortcutRow> = [
    { keys: ["/"], description: "Focus search bar" },
    {
      keys: [KeyboardKey.Mod, KeyboardKey.Enter],
      description: "Apply search filters",
    },
    { keys: ["j"], description: "Focus next row" },
    { keys: ["k"], description: "Focus previous row" },
    ...(props.hasRefresh
      ? [{ keys: ["r"] as Array<KeyboardShortcutKey>, description: "Refresh" }]
      : []),
    { keys: [KeyboardKey.Escape], description: "Clear row focus" },
    { keys: ["?"], description: "Toggle this help" },
  ];

  return (
    <LayeredPopover
      anchorRef={props.anchorRef}
      align="end"
      onClose={props.onClose}
    >
      <div
        className="w-72 max-w-[calc(100vw-1rem)] overflow-hidden rounded-lg border border-gray-200 bg-white shadow-lg"
        data-testid={TELEMETRY_SHORTCUTS_HELP_TEST_ID}
      >
        <div className="flex items-center justify-between border-b border-gray-100 px-3 py-2">
          <span className="text-[11px] font-semibold uppercase tracking-wider text-gray-500">
            {translator.translateText("Keyboard shortcuts")}
          </span>
          <button
            type="button"
            className="text-gray-400 transition-colors hover:text-gray-600"
            aria-label={translator.translateText("Close")}
            onClick={props.onClose}
          >
            <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
          </button>
        </div>

        <div className="py-1">
          {rows.map((row: ShortcutRow) => {
            return (
              <div
                key={row.description}
                className="flex items-center justify-between px-3 py-1.5"
              >
                <span className="text-xs text-gray-600">
                  {translator.translateText(row.description)}
                </span>
                <KeyboardShortcut
                  keys={row.keys}
                  size={KeyboardShortcutSize.Small}
                />
              </div>
            );
          })}
        </div>

        <div className="border-t border-gray-100 px-3 py-1.5">
          <span className="text-xs text-gray-500">
            <TranslatedSentence
              template="Press {{key}} to toggle this panel"
              slots={{
                key: (
                  <kbd className="rounded border border-gray-200 bg-gray-50 px-1 py-0.5 font-mono text-[11px] text-gray-600">
                    ?
                  </kbd>
                ),
              }}
            />
          </span>
        </div>
      </div>
    </LayeredPopover>
  );
};

export default TelemetryKeyboardShortcutsHelp;
