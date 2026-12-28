/*
 * What became of one ListenToModelEvent (or ListenToProjectUsage) request.
 * The server answers a join with it when the page asks for an answer (#12589),
 * and RealtimeMetrics counts joins by it.
 */
enum ListenToModelEventOutcome {
  Joined = "Joined",
  /*
   * No access token, one that no longer decodes, a blocked user's, or a
   * session that has ended. The client was told.
   */
  AuthenticationRequired = "AuthenticationRequired",
  // The project requires an SSO sign-in the handshake does not carry. The client was told.
  SsoRequired = "SsoRequired",
  // A valid session without access to this tenant or model.
  NotAuthorized = "NotAuthorized",
  // The request itself was malformed.
  InvalidRequest = "InvalidRequest",
  // Something failed while authorizing (for example the permission cache).
  Failed = "Failed",
}

export default ListenToModelEventOutcome;

// The server's answer to a join (socket.io's acknowledgement).
export interface ListenToModelEventAnswer {
  outcome: ListenToModelEventOutcome;
}
