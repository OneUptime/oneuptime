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

export function isDefaultCloudServerUrl(url: string): boolean {
  return normalizeUrl(url).toLowerCase() === DEFAULT_SERVER_URL;
}

export async function getServerUrl(): Promise<string> {
  const stored: string | null = await AsyncStorage.getItem(STORAGE_KEY);
  return stored || DEFAULT_SERVER_URL;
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
