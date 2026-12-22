import type { AxiosRequestConfig } from "axios";

/*
 * How a request of the shared API client reaches its URL.
 *
 * The backend server runs in Rust (which applies OneUptime's outbound proxy
 * rules natively); browser and client-side TypeScript callers pass the axios
 * config straight through.
 */
export default class OutboundRequestRouting {
  public static route<T extends AxiosRequestConfig>(config: T): T {
    return config;
  }
}
