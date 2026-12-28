/*
 * THE PROFILES OVERVIEW'S SERVICE HOT SPOTS, READ AT ONCE (#12259).
 *
 * With several services profiled and none picked, the Profiles overview
 * lists the services first, each with a line saying where its own time goes
 * (the Dashboard's getProfileServiceHotSpot). The line is read from the
 * service's busiest function and its own functions with the most own-code
 * time: what the function list answers for that service alone, limited to
 * one function. POST /telemetry/profiles/service-hot-spots answers it for
 * every service on the card in one read, where the overview used to send
 * one function list read per service.
 *
 * Shared: the server and the Dashboard import it alike.
 */

/*
 * The most services one read answers for: the busiest few on the services
 * card. Each service's stacks are read up to the function list's cut of
 * 10,000, so this bounds what one read returns: 60,000 rows, under the
 * 100,000 an interactive read may return (max_result_rows).
 */
export const PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES: number = 6;
