export const EVERY_MINUTE: string = "* * * * *";
export const EVERY_DAY: string = "0 8 * * *";
/*
 * At minute 0, which leaves the minute to the workers: each job that runs
 * hourly starts at a second of the hour of its own (staggerCronSchedule),
 * so they do not all start together. A job that must run at a set minute
 * writes it ("15 * * * *").
 */
export const EVERY_HOUR: string = "0 * * * *";
export const EVERY_TWO_MINUTES: string = "*/2 * * * *";
export const EVERY_FIVE_MINUTE: string = "*/5 * * * *";
export const EVERY_FIVE_SECONDS: string = "*/5 * * * * *";
export const EVERY_WEEK: string = "0 0 * * 0";
// Mondays at 08:00 UTC: a week's digest, read at the start of the next.
export const EVERY_MONDAY_MORNING: string = "0 8 * * 1";
export const EVERY_FIFTEEN_MINUTE: string = "*/15 * * * *";
export const EVERY_THIRTY_SECONDS: string = "*/30 * * * * *";
export const EVERY_THIRTY_MINUTES: string = "*/30 * * * *";
export const EVERY_THREE_HOURS: string = "0 */3 * * *";
export const EVERY_TEN_SECONDS: string = "*/10 * * * * *";
