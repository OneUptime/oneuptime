export interface WithheldProfile {
  // The name typed when they were invited, or null for none.
  inviteeName: string | null;
  /*
   * The address they were invited at (#10175), or null (or absent) when no
   * invitation of theirs kept one: then their account's.
   */
  inviteeEmail?: string | null | undefined;
}
