/*
 * WHERE A WRITE CAME FROM, when it was not made by the person's own hand
 * (DatabaseCommonInteractionProps.writeSource). For attribution only: no
 * permission check reads it, and the write is the person's - made with
 * their permissions, under their name.
 *
 * A workflow's version history keeps Ask AI's changes apart from the
 * person's own (issue #6258): each one is a version of its own, which says
 * Ask AI made it for them (WorkflowVersionPolicy).
 */
enum WriteSource {
  // Ask AI, acting for the person in userId: a change they asked for and approved.
  AskAi = "AskAi",
  /*
   * The postmortem editor writing back what people wrote together (#12071):
   * the edits of an editing session, last made by the person in userId.
   * The incident's feed says the postmortem was updated once the session
   * closes, not at each write-back (IncidentPostmortemDocumentService).
   */
  PostmortemEditor = "PostmortemEditor",
}

export const WRITE_SOURCES: ReadonlyArray<WriteSource> = [
  WriteSource.AskAi,
  WriteSource.PostmortemEditor,
];

export const isWriteSource: (value: unknown) => value is WriteSource = (
  value: unknown,
): value is WriteSource => {
  return (
    typeof value === "string" &&
    (WRITE_SOURCES as ReadonlyArray<string>).includes(value)
  );
};

export default WriteSource;
