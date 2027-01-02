import AsyncStorage from "@react-native-async-storage/async-storage";

const STORAGE_KEY: string = "oneuptime_server_url";
export const DEFAULT_SERVER_URL: string = "https://oneuptime.com";

type ServerUrlListener = (url: string) => void;
const listeners: Set<ServerUrlListener> = new Set<ServerUrlListener>();

function notifyListeners(url: string): void {
  listeners.forEach((listener: ServerUrlListener): void => {
    listener(url);
  });
}

export function subscribeServerUrlChange(
  listener: ServerUrlListener,
): () => void {
  listeners.add(listener);
  return (): void => {
    listeners.delete(listener);
  };
}

function normalizeUrl(url: string): string {
  return url.replace(/\/+$/, "");
}

// An address's scheme and host: the part that reads the same in capitals.
const ORIGIN_PATTERN: RegExp = /^(https?):\/\/([^/?#]*)/i;

/*
 * An address as it is compared with another. A passkey sign-in names the
 * server as a browser writes it, and a person types it as they like, so the
 * scheme and the host are read in lower case and without the scheme's own
 * port. Taken apart as text: React Native's URL differs from the browser's.
 */
function toComparable(url: string): string {
  return normalizeUrl(url).replace(
    ORIGIN_PATTERN,
    (_origin: string, scheme: string, host: string): string => {
      const ownPort: RegExp =
        scheme.toLowerCase() === "https" ? /:443$/ : /:80$/;

      return `${scheme}://${host.replace(ownPort, "")}`.toLowerCase();
    },
  );
}

export function isSameServerUrl(first: string, second: string): boolean {
  return toComparable(first) === toComparable(second);
}

// Whether a request's address is a server's: the server's own, or below it.
export function isOnServer(url: string, serverUrl: string): boolean {
  return `${toComparable(url)}/`.startsWith(`${toComparable(serverUrl)}/`);
}

export function isDefaultCloudServerUrl(url: string): boolean {
  return normalizeUrl(url).toLowerCase() === DEFAULT_SERVER_URL;
}

export async function getServerUrl(): Promise<string> {
  const stored: string | null = await AsyncStorage.getItem(STORAGE_KEY);
  return stored || DEFAULT_SERVER_URL;
}

// What a sign-in is told that finishes at a server the app has left.
export const SERVER_CHANGED_MESSAGE: string =
  "Your server changed during sign-in. Please try again on the selected server.";

export async function isConnectedTo(serverUrl: string): Promise<boolean> {
  return isSameServerUrl(serverUrl, await getServerUrl());
}

export async function setServerUrl(url: string): Promise<void> {
  const normalized: string = normalizeUrl(url);
  await AsyncStorage.setItem(STORAGE_KEY, normalized);
  notifyListeners(normalized || DEFAULT_SERVER_URL);
}

export async function hasServerUrl(): Promise<boolean> {
  const stored: string | null = await AsyncStorage.getItem(STORAGE_KEY);
  return stored !== null;
}

export async function clearServerUrl(): Promise<void> {
  await AsyncStorage.removeItem(STORAGE_KEY);
  notifyListeners(DEFAULT_SERVER_URL);
}
