/*
 * WHY A VERSION OF A POSTMORTEM WAS KEPT (IncidentPostmortemVersion, #12076).
 *
 *   - Saved: someone saved it, with a name ("Sent to the customer").
 *   - EditingSession: OneUptime kept it as an editing session that changed
 *     the postmortem closed: what the postmortem said once people stopped.
 *   - BeforeReplace: OneUptime kept it before a template, a draft by
 *     OneUptime AI or a restore replaced what was written, so it can come
 *     back.
 */
enum PostmortemVersionKind {
  Saved = "Saved",
  EditingSession = "EditingSession",
  BeforeReplace = "BeforeReplace",
}

export default PostmortemVersionKind;
