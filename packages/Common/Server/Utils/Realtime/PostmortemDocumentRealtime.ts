import { RealtimeReadAccess } from "./RealtimeReadAccess";
import { RealtimeReaderIdentity } from "./RealtimeReaders";
import { AwarenessPerson } from "./PostmortemAwareness";
import BadDataException from "../../../Types/Exception/BadDataException";
import {
  PostmortemDocumentEventKind,
  PostmortemDocumentRefusal,
} from "../../../Types/Realtime/PostmortemDocumentMessages";

/*
 * WHAT REALTIME ASKS OF THE POSTMORTEMS WRITTEN TOGETHER (#12071).
 *
 * Realtime holds the sockets; PostmortemCollaboration decides who may join a
 * postmortem's document and edit it, and keeps what they write. Realtime is
 * loaded by DatabaseService, and PostmortemCollaboration loads the services
 * (every one of which extends DatabaseService), so Realtime cannot import
 * it: PostmortemCollaboration hands itself to Realtime as it loads
 * (Realtime.setPostmortemDocuments), as this interface, and Realtime asks
 * it through that. Only types and plain values live here.
 */

// One page's place in one postmortem's room.
export interface PostmortemDocumentMembership {
  tenantId: string;
  incidentId: string;
  roomId: string;
  canEdit: boolean;
  person: AwarenessPerson;
  // The awareness clients the page speaks for, with the last clock of each.
  awarenessClients: Map<number, number>;
  /*
   * What the server held of the document when the page joined, until the
   * page's first edit since is kept: the edit a page that joins sends back.
   */
  known?: PostmortemDocumentKnownState | undefined;
}

/*
 * What the server is known to hold of a postmortem's document: all of it,
 * as it was read for a page that joined (#12174). A page that joins sends
 * back what it holds that the server's state vector did not cover, with
 * every deletion it knows. The document only ever grows, so when that
 * brings nothing beyond this it is no edit, told without reading the
 * stored document. When it may bring something - edits of others that
 * reached the page as it joined, after the document was read for it - the
 * document as it is now is asked, once. A page's later edits are what it
 * made: each is kept as it comes.
 */
export interface PostmortemDocumentKnownState {
  // The document's state vector, encoded.
  stateVector: Uint8Array;
  // Each writer's deleted ranges, merged and in order: start, end, start, end...
  deleted: Map<number, Array<number>>;
}

export interface PostmortemDocumentAccess {
  canRead: boolean;
  canEdit: boolean;
}

// What a page opening a postmortem is told.
export interface PostmortemDocumentOpening {
  // What the page is missing of the document.
  update: Uint8Array;
  // The server's state vector, so the page sends what the server is missing.
  stateVector: Uint8Array;
  // What a note written elsewhere changed as the document was opened.
  mergedUpdate: Uint8Array | null;
  // What the server held of the document, for the page's edits.
  known: PostmortemDocumentKnownState;
}

// An event on its way to a room's pages.
export interface PostmortemDocumentOutgoingEvent {
  kind: PostmortemDocumentEventKind;
  update: Uint8Array;
  // The socket the event came from, which does not hear it again.
  exceptSocketId: string | null;
}

export interface PostmortemDocumentDelivery {
  tenantId: string;
  incidentId: string;
  roomId: string;
  events: Array<PostmortemDocumentOutgoingEvent>;
}

// A socket as the postmortem documents read it: its id.
export interface PostmortemDocumentSocket {
  id: string;
}

// An edit the document does not keep, and why: said to the page that sent it.
export class PostmortemDocumentRefusedException extends BadDataException {
  public readonly refusal: PostmortemDocumentRefusal;

  public constructor(refusal: PostmortemDocumentRefusal, message: string) {
    super(message);
    this.refusal = refusal;
  }
}

// What Realtime asks of the postmortems written together.
export interface PostmortemDocumentRealtimeHandler {
  getIncidentReadAccess(): RealtimeReadAccess;
  decideAccess(data: {
    identity: RealtimeReaderIdentity;
    tenantId: string;
    incidentId: string;
  }): Promise<PostmortemDocumentAccess>;
  canEditPostmortem(data: {
    identity: RealtimeReaderIdentity;
    tenantId: string;
    incidentId: string;
  }): Promise<boolean>;
  describePerson(userId: string): Promise<AwarenessPerson>;
  openForPage(data: {
    incidentId: string;
    stateVector: Uint8Array;
  }): Promise<PostmortemDocumentOpening | null>;
  getMembership(
    socket: PostmortemDocumentSocket,
    roomId: string,
  ): PostmortemDocumentMembership | null;
  getMemberships(
    socket: PostmortemDocumentSocket,
  ): Array<PostmortemDocumentMembership>;
  addMembership(
    socket: PostmortemDocumentSocket,
    membership: PostmortemDocumentMembership,
  ): void;
  removeMembership(
    socket: PostmortemDocumentSocket,
    roomId: string,
  ): PostmortemDocumentMembership | null;
  applyEdit(data: {
    socketId: string;
    membership: PostmortemDocumentMembership;
    update: Uint8Array;
    userId: string;
  }): Promise<void>;
  applyAwareness(data: {
    socketId: string;
    membership: PostmortemDocumentMembership;
    update: Uint8Array;
  }): Promise<boolean>;
  queueEvent(data: {
    tenantId: string;
    incidentId: string;
    event: PostmortemDocumentOutgoingEvent;
  }): void;
}
