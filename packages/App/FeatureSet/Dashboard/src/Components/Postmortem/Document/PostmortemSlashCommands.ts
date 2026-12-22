import {
  CollaborativeEditorInstance as Editor,
  SlashCommandItem,
} from "Common/UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import IconProp from "Common/Types/Icon/IconProp";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * THE "/" MENU OF THE POSTMORTEM EDITOR (#12072, #12075): every block the
 * toolbar inserts, by the words the toolbar uses, and the postmortem's own -
 * the incident's timeline as a table, and the standard sections.
 */

export const INCIDENT_TIMELINE: string = translationKey("Incident Timeline");
export const INCIDENT_TIMELINE_HELP: string = translationKey(
  "The incident's state changes and notes, as a table.",
);
export const STANDARD_SECTIONS: string = translationKey("Postmortem Sections");
export const STANDARD_SECTIONS_HELP: string = translationKey(
  "Summary, impact, root cause, action items and the rest, to fill in.",
);

export const getPostmortemSlashCommands: (data: {
  insertTimeline: (editor: Editor) => void;
  insertSections: (editor: Editor) => void;
}) => Array<SlashCommandItem> = (data: {
  insertTimeline: (editor: Editor) => void;
  insertSections: (editor: Editor) => void;
}): Array<SlashCommandItem> => {
  return [
    {
      id: "timeline",
      title: INCIDENT_TIMELINE,
      description: INCIDENT_TIMELINE_HELP,
      icon: IconProp.Clock,
      keywords: ["timeline", "events", "history"],
      run: data.insertTimeline,
    },
    {
      id: "sections",
      title: STANDARD_SECTIONS,
      description: STANDARD_SECTIONS_HELP,
      icon: IconProp.DocumentText,
      keywords: ["template", "sections", "outline"],
      run: data.insertSections,
    },
    {
      id: "heading-1",
      title: "Heading 1",
      description: translationKey("A big section heading."),
      icon: IconProp.Hashtag,
      keywords: ["h1", "title"],
      run: (editor: Editor): void => {
        editor.chain().focus().toggleHeading({ level: 1 }).run();
      },
    },
    {
      id: "heading-2",
      title: "Heading 2",
      description: translationKey("A section heading."),
      icon: IconProp.Hashtag,
      keywords: ["h2", "section"],
      run: (editor: Editor): void => {
        editor.chain().focus().toggleHeading({ level: 2 }).run();
      },
    },
    {
      id: "heading-3",
      title: "Heading 3",
      description: translationKey("A small heading."),
      icon: IconProp.Hashtag,
      keywords: ["h3", "subsection"],
      run: (editor: Editor): void => {
        editor.chain().focus().toggleHeading({ level: 3 }).run();
      },
    },
    {
      id: "bullet-list",
      title: "Bullet List",
      description: translationKey("Points, each on a line of its own."),
      icon: IconProp.ListBullet,
      keywords: ["ul", "unordered", "points"],
      run: (editor: Editor): void => {
        editor.chain().focus().toggleBulletList().run();
      },
    },
    {
      id: "numbered-list",
      title: "Numbered List",
      description: translationKey("Steps in order."),
      icon: IconProp.List,
      keywords: ["ol", "ordered", "steps"],
      run: (editor: Editor): void => {
        editor.chain().focus().toggleOrderedList().run();
      },
    },
    {
      id: "task-list",
      title: "Task List",
      description: translationKey("Things to do, with checkboxes."),
      icon: IconProp.Check,
      keywords: ["todo", "checklist", "checkbox"],
      run: (editor: Editor): void => {
        editor.chain().focus().toggleTaskList().run();
      },
    },
    {
      id: "table",
      title: "Table",
      description: translationKey("Rows and columns."),
      icon: IconProp.TableCells,
      keywords: ["grid"],
      run: (editor: Editor): void => {
        editor
          .chain()
          .focus()
          .insertTable({ rows: 3, cols: 3, withHeaderRow: true })
          .run();
      },
    },
    {
      id: "quote",
      title: "Quote",
      description: translationKey("Words someone said, set apart."),
      icon: IconProp.ChatBubbleLeft,
      keywords: ["blockquote", "callout"],
      run: (editor: Editor): void => {
        editor.chain().focus().toggleBlockquote().run();
      },
    },
    {
      id: "code-block",
      title: "Code Block",
      description: translationKey("Code, a command or a log, as written."),
      icon: IconProp.Code,
      keywords: ["code", "log", "snippet", "pre"],
      run: (editor: Editor): void => {
        editor.chain().focus().toggleCodeBlock().run();
      },
    },
    {
      id: "divider",
      title: "Horizontal Rule",
      description: translationKey("A line between parts."),
      icon: IconProp.Minus,
      keywords: ["divider", "hr", "line"],
      run: (editor: Editor): void => {
        editor.chain().focus().setHorizontalRule().run();
      },
    },
  ];
};
