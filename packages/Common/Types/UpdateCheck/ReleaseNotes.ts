/*
 * The breaking changes a release's notes list (#12885), as plain text.
 *
 * Scripts/Release/GenerateReleaseNotes.js writes every release's notes. A
 * change whose title has a `!` (`feat(helm)!: ...`) is listed under
 * "## ⚠️ Breaking changes", grouped by area, and its title says what anyone
 * who upgrades must do (RELEASING.md):
 *
 *   ## ⚠️ Breaking changes
 *
 *   - **Forms:** Require incident create permissions to configure forms (#11833)
 *   - **Security**
 *     - Keep the keys presented to OneUptime encrypted (#9281)
 *     - Webhook addresses are encrypted at rest (#9282)
 *   - A change with no area (#9300)
 *
 * which reads as "Forms: Require incident create permissions to configure
 * forms (#11833)", "Security: Keep the keys presented to OneUptime
 * encrypted (#9281)" and so on: each change once, after its area, with the
 * pull request it came in, and none of the Markdown the notes escape it
 * with. Scripts/Install/BreakingChanges.js reads the same section the same
 * way for the list the chart and `npm run update` ship
 * (HelmChart/Public/oneuptime/files/breaking-changes.json), and a test holds
 * the two readers to one answer.
 *
 * A release without the section has no breaking change. Notes are written by
 * people as much as by the script, so anything else in the section that is
 * not a list item is left out, and what is kept is capped.
 *
 * Pure: the server, the browser and the tests share it.
 */

// A release lists at most this many; past them, the notes are not ours.
export const MAX_BREAKING_CHANGES_PER_RELEASE: number = 50;

// A breaking change's title, at most.
export const MAX_BREAKING_CHANGE_LENGTH: number = 500;

// "## ⚠️ Breaking changes", whatever marks it.
const BREAKING_HEADING: RegExp = /^##\s+(?:\S+\s+)?Breaking changes\s*$/i;

// The next section: another heading, or the folded Maintenance section.
const SECTION_END: RegExp = /^(#{1,2}\s|<details>)/i;

// "- **Area:** text"
const AREA_AND_TEXT: RegExp = /^[-*]\s+\*\*(.+?):\*\*\s+(.+)$/;

// "- **Area**", the changes of an area of more than one under it.
const AREA_ALONE: RegExp = /^[-*]\s+\*\*(.+?)\*\*\s*$/;

// "  - text", under an area.
const NESTED_ITEM: RegExp = /^\s+[-*]\s+(.+)$/;

// "- text", a change with no area.
const TOP_ITEM: RegExp = /^[-*]\s+(.+)$/;

// A commit the notes link to: "[abc1234](https://github.com/...)".
const COMMIT_LINK: RegExp = /\[([0-9a-f]{7,40})\]\([^)]*\)/g;

export default class ReleaseNotesUtil {
  /*
   * The text of a title as a person reads it: the notes' escapes taken off
   * ("\*" is "*"), a code span's backticks too, and a commit link as its
   * short hash.
   */
  public static toPlainText(markdown: string): string {
    return markdown
      .replace(COMMIT_LINK, "$1")
      .replace(/`([^`]*)`/g, "$1")
      .replace(/\\([\\*_~[\]`])/g, "$1")
      .replace(/\s+/g, " ")
      .trim();
  }

  // The breaking changes the notes list, in their order; none without the section.
  public static getBreakingChanges(notes: unknown): Array<string> {
    if (typeof notes !== "string" || !notes) {
      return [];
    }

    const lines: Array<string> = notes.split(/\r?\n/);
    const start: number = lines.findIndex((line: string): boolean => {
      return BREAKING_HEADING.test(line.trim());
    });

    if (start === -1) {
      return [];
    }

    const changes: Array<string> = [];
    let area: string | null = null;

    const add: (text: string) => void = (text: string): void => {
      const plain: string = ReleaseNotesUtil.toPlainText(text);

      if (plain && changes.length < MAX_BREAKING_CHANGES_PER_RELEASE) {
        changes.push(plain.substring(0, MAX_BREAKING_CHANGE_LENGTH));
      }
    };

    for (const line of lines.slice(start + 1)) {
      if (SECTION_END.test(line.trim())) {
        break;
      }

      const areaAndText: RegExpExecArray | null = AREA_AND_TEXT.exec(line);

      if (areaAndText) {
        area = null;
        add(`${areaAndText[1]}: ${areaAndText[2]}`);
        continue;
      }

      const areaAlone: RegExpExecArray | null = AREA_ALONE.exec(line);

      if (areaAlone) {
        area = areaAlone[1] || null;
        continue;
      }

      const nested: RegExpExecArray | null = NESTED_ITEM.exec(line);

      if (nested) {
        add(area ? `${area}: ${nested[1]}` : String(nested[1]));
        continue;
      }

      const top: RegExpExecArray | null = TOP_ITEM.exec(line);

      if (top) {
        area = null;
        add(String(top[1]));
      }
    }

    return changes;
  }
}
