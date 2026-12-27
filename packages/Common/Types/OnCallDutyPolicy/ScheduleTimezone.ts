import Timezone from "../Timezone";
import WorkingHours from "./WorkingHours";

/*
 * THE ZONE A SCHEDULE PAGES IN: its own, or UTC while it has none, or has
 * one that OneUptime does not know - the zone the server reads the times of
 * its layers in (parse_timezone in rust/crates/ou-domain-incidents).
 *
 * Whatever works out a schedule's shifts, or shows and takes a time of its
 * layers, asks for the zone here. It is never the zone of the person who
 * looks: that one ("View as") only says how a shift is written.
 */
export const getPagedTimezone: (
  timezone: string | null | undefined,
) => string = (timezone: string | null | undefined): string => {
  return WorkingHours.isKnownTimezone(timezone)
    ? timezone!.trim()
    : Timezone.UTC;
};
