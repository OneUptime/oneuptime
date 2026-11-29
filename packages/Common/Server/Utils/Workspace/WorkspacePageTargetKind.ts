/*
 * The kinds of thing a page names, as a form's choice spells them
 * (WorkspacePage).
 *
 * In a file of its own that imports nothing, as WorkspaceEventType and
 * WorkspacePendingActionKind are. It was declared in WorkspacePage, which
 * imports the on-call services, and through them the chats' cards, whose
 * pages - Microsoft Teams' page form (MicrosoftTeamsPage) and an incident's
 * More actions (IncidentMoreActions) - read it while they load. Loaded
 * while WorkspacePage was still loading them, they read it as undefined and
 * threw ("Cannot read properties of undefined (reading 'Schedule')"), so
 * whether they loaded at all depended on which file a caller imported first
 * (#11566). Read from here, it is whole in any load order
 * (WorkspaceEnumsLoadOrder). WorkspacePage still exports it, taken from
 * here before anything else it imports.
 */
export enum WorkspacePageTargetKind {
  Schedule = "schedule",
  Person = "user",
  Team = "team",
  Policy = "policy",
}
