import { Argument, ComponentInputType } from "../Component";
import { translationKey } from "../../Translator";

export const RETRY_COUNT_ARGUMENT_ID: string = "retry-count";
export const RETRY_DELAY_MS_ARGUMENT_ID: string = "retry-delay-ms";

export const MAX_STEP_RETRY_COUNT: number = 5;
export const DEFAULT_STEP_RETRY_DELAY_MS: number = 1000;
export const MAX_STEP_RETRY_DELAY_MS: number = 30000;

/**
 * Optional retry and exponential-backoff settings folded under "More fields"
 * on HTTP / Webhook / Messaging steps.
 */
export const RETRY_ARGUMENTS: Array<Argument> = [
  {
    id: RETRY_COUNT_ARGUMENT_ID,
    name: translationKey("Retry Attempts"),
    description: translationKey(
      "Number of retries if the request fails with a transient error (0 to 5). Defaults to 0.",
    ),
    type: ComponentInputType.Number,
    required: false,
    isAdvanced: true,
    placeholder: "0",
  },
  {
    id: RETRY_DELAY_MS_ARGUMENT_ID,
    name: translationKey("Retry Delay (ms)"),
    description: translationKey(
      "Initial delay in milliseconds before the first retry (doubles on each attempt). Defaults to 1000.",
    ),
    type: ComponentInputType.Number,
    required: false,
    isAdvanced: true,
    placeholder: "1000",
  },
];
