enum EventName {
  /*
   * Client -> server, answered when the page asks for an answer (an
   * acknowledgement, #12589). The page wants to hear a model's changes in a
   * project. The payload is a ListenToModelEventJSON, and the socket joins
   * the room it names (a record's own, or the model's for the kind) once
   * RealtimeJoinAccess allows it.
   *
   * The answer is a ListenToModelEventAnswer: { outcome }, Joined or why
   * not. A refusal is also told as AuthenticationRequired or
   * SsoAuthorizationRequired. Once a room's join was answered Joined, the
   * page (UI/Utils/Realtime) doesn't ask for that room again on the same
   * connection, however many of its parts listen there. It asks again after
   * any other answer, and for every listener while a server answers nothing
   * (an older release).
   */
  ListenToModalEvent = "ListenToModelEvent",

  /*
   * Client -> server. Nothing on the page listens to a model's room any
   * more (#12410): the payload is the ListenToModelEventJSON the room was
   * joined with, and the socket leaves the room it names, as the join named
   * it - a record's own, or the model's for the kind. Nothing is sent back.
   * The page asks it ROOM_LEAVE_DELAY_IN_MS after the room's last listener
   * stopped (UI/Utils/Realtime), so a page that goes and comes back keeps
   * its room. Left as soon as it arrives: a join asked after it is decided
   * after it, and is never undone by it.
   */
  StopListenToModelEvent = "StopListenToModelEvent",

  /*
   * Client -> server. The page wants to hear that what a project uses
   * changed (#8626): a product's first record, its last one deleted, a
   * telemetry product's first data - made anywhere, by anyone. The payload
   * is { tenantId }. The join is asked as a model's is (RealtimeJoinAccess),
   * and the socket joins the project's usage room
   * (RealtimeUtil.getProjectUsageRoomId), where each change is an event of
   * the room's name with an empty payload: only "ask again". A refused join
   * is answered as a model's is, with the refused { tenantId }, and a page
   * that asks for an answer gets its outcome as a model's join does.
   */
  ListenToProjectUsage = "ListenToProjectUsage",

  /*
   * Client -> server. Nothing on the page listens to a project's usage room
   * any more (#12410): the payload is { tenantId }, and the socket leaves
   * the room, as StopListenToModelEvent leaves a model's.
   */
  StopListenToProjectUsage = "StopListenToProjectUsage",

  /*
   * Server -> client. The socket's session cannot be used for live updates,
   * and a fresh one would fix that:
   *
   *   - a ListenToModelEvent was refused because the socket's handshake
   *     carried no access token, one that no longer decodes, or a blocked
   *     user's (the dashboard's access token lives 15 minutes; the handshake
   *     cookie lives as long as the connection). The payload is the refused
   *     ListenToModelEventJSON.
   *   - the session the socket joined its rooms with has ended: its access
   *     token expired, or the session was signed out or revoked. The socket
   *     has left every room and joins nothing more. The payload is {}.
   *
   * The socket can not be re-authenticated in place: the cookie is read from
   * the handshake, so the client has to refresh its session and reconnect.
   * When the session cannot be refreshed, the refresh sends the person to
   * sign in.
   */
  AuthenticationRequired = "AuthenticationRequired",

  /*
   * Server -> client. The access token this socket joined with expires in
   * about a minute (RealtimeSessions.RENEWAL_NOTICE_IN_MS), and its live
   * updates end then. The socket still hears until that time: the client
   * refreshes its session and reconnects first, so the new handshake carries
   * the new cookie and its live updates carry on without a break. The
   * payload is {}.
   */
  SessionExpiring = "SessionExpiring",

  /*
   * Server -> client. A project requires an SSO sign-in that the socket's
   * handshake does not carry, as an API request of the same session would
   * be refused: a ListenToModelEvent was refused, or the project's sign-in
   * rules changed and the socket has left the project's rooms. The payload
   * names the project in tenantId (a refused join sends the refused
   * ListenToModelEventJSON); signing in with SSO to that project and
   * reconnecting lets the subscriptions through.
   */
  SsoAuthorizationRequired = "SsoAuthorizationRequired",

  /*
   * Server -> client. The socket has left every room of a project because
   * who may open that project changed: its sign-in rules, a block, or the
   * person's access (#12589). The payload is { tenantId }.
   *
   * The page forgets that it is in those rooms. A part that listens there
   * next asks to join again, and the server decides again; it answered
   * Joined before, so the page would not have asked.
   */
  ProjectRoomsLeft = "ProjectRoomsLeft",

  /*
   * Client -> server, answered (an acknowledgement). The page opens an
   * incident's postmortem to write it together (#12071). The payload is
   * PostmortemDocumentJoinRequest: the project, the incident and the
   * document's Yjs state vector the page holds (empty the first time). The
   * join is asked as an API read of the incident is (RealtimeJoinAccess,
   * then the incident's own read), and editing as an update of its
   * postmortem note is; the answer (PostmortemDocumentJoinAnswer) carries
   * what the page is missing and whether it may edit. The socket then
   * hears the document's room (RealtimeUtil.getPostmortemDocumentRoomId),
   * where each event is a PostmortemDocumentEvent.
   */
  JoinPostmortemDocument = "JoinPostmortemDocument",

  /*
   * Client -> server, answered. An edit of a postmortem the socket joined
   * to edit: a Yjs update (PostmortemDocumentUpdateRequest). It is kept,
   * and sent to everyone else in the room who may read the incident.
   */
  PostmortemDocumentUpdate = "PostmortemDocumentUpdate",

  /*
   * Client -> server. Who is in a postmortem and where their cursor is: a
   * Yjs awareness update, sent on to everyone else in the room who may read
   * the incident, and never kept.
   */
  PostmortemDocumentAwareness = "PostmortemDocumentAwareness",

  // Client -> server. The page closed the postmortem: it leaves the room.
  LeavePostmortemDocument = "LeavePostmortemDocument",
}

export default EventName;
