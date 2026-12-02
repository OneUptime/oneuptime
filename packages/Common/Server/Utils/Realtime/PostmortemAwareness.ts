import * as decoding from "lib0/decoding";
import * as encoding from "lib0/encoding";

/*
 * WHO IS IN A POSTMORTEM, AND WHERE THEIR CURSOR IS (#12071).
 *
 * Each editor tells the others, in a Yjs awareness update, its state: the
 * person (a name and a colour for their cursor) and their selection. The
 * server reads every awareness update a page sends before passing it on:
 *
 *   - which awareness clients the page speaks for, so their cursors can be
 *     taken away when the page goes (PostmortemDocumentEventKind.Left);
 *   - the person in each state is set to the person signed in on that page,
 *     whatever the page wrote: nobody can show a cursor under somebody
 *     else's name.
 *
 * The format is y-protocols' (awareness.js): a count, then for each client
 * its id, its clock and its state as JSON (null once it left).
 */

export interface AwarenessEntry {
  clientId: number;
  clock: number;
  // The client's state, or null when it left.
  state: Record<string, unknown> | null;
}

// The person a page's cursors are shown as.
export interface AwarenessPerson {
  id: string;
  name: string;
  color: string;
}

// The most clients one awareness update may speak for.
export const MAX_AWARENESS_CLIENTS_PER_UPDATE: number = 16;

// Reads an awareness update; null when it is not one.
export const readAwarenessUpdate: (
  update: Uint8Array,
) => Array<AwarenessEntry> | null = (
  update: Uint8Array,
): Array<AwarenessEntry> | null => {
  try {
    const decoder: decoding.Decoder = decoding.createDecoder(update);
    const count: number = decoding.readVarUint(decoder);

    if (count > MAX_AWARENESS_CLIENTS_PER_UPDATE) {
      return null;
    }

    const entries: Array<AwarenessEntry> = [];

    for (let index: number = 0; index < count; index++) {
      const clientId: number = decoding.readVarUint(decoder);
      const clock: number = decoding.readVarUint(decoder);
      const state: unknown = JSON.parse(decoding.readVarString(decoder));

      if (
        state !== null &&
        (typeof state !== "object" || Array.isArray(state))
      ) {
        return null;
      }

      entries.push({
        clientId: clientId,
        clock: clock,
        state: state as Record<string, unknown> | null,
      });
    }

    // Nothing after the last client.
    if (decoding.hasContent(decoder)) {
      return null;
    }

    return entries;
  } catch {
    return null;
  }
};

export const writeAwarenessUpdate: (
  entries: Array<AwarenessEntry>,
) => Uint8Array = (entries: Array<AwarenessEntry>): Uint8Array => {
  const encoder: encoding.Encoder = encoding.createEncoder();

  encoding.writeVarUint(encoder, entries.length);

  for (const entry of entries) {
    encoding.writeVarUint(encoder, entry.clientId);
    encoding.writeVarUint(encoder, entry.clock);
    encoding.writeVarString(encoder, JSON.stringify(entry.state));
  }

  return encoding.toUint8Array(encoder);
};

// Each state's person, as the person signed in; a state that left stays left.
export const withAwarenessPerson: (
  entries: Array<AwarenessEntry>,
  person: AwarenessPerson,
) => Array<AwarenessEntry> = (
  entries: Array<AwarenessEntry>,
  person: AwarenessPerson,
): Array<AwarenessEntry> => {
  return entries.map((entry: AwarenessEntry): AwarenessEntry => {
    if (entry.state === null) {
      return entry;
    }

    return {
      ...entry,
      state: {
        ...entry.state,
        user: {
          id: person.id,
          name: person.name,
          color: person.color,
        },
      },
    };
  });
};

// An update saying these clients left: their states are null.
export const writeAwarenessLeft: (
  clients: Array<{ clientId: number; clock: number }>,
) => Uint8Array = (
  clients: Array<{ clientId: number; clock: number }>,
): Uint8Array => {
  return writeAwarenessUpdate(
    clients.map(
      (client: { clientId: number; clock: number }): AwarenessEntry => {
        return {
          clientId: client.clientId,
          clock: client.clock + 1,
          state: null,
        };
      },
    ),
  );
};
