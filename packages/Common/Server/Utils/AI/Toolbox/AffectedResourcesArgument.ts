import {
  AI_AFFECTED_RESOURCE_KINDS,
  AiAffectedResourceKindInfo,
  MAX_AI_AFFECTED_RESOURCES,
} from "../../../../Types/AI/AiAffectedResources";
import { JSONObject } from "../../../../Types/JSON";

/*
 * THE ARGUMENT EVERY TOOL THAT LINKS AFFECTED RESOURCES TAKES (#5293): its
 * name, and its schema.
 *
 * In a file of its own that imports nothing of the server, and that is
 * load-bearing: the incident and alert tools write both into their
 * definitions as their modules load, and AffectedResourceLinks, where they
 * were declared, reads the services. A tool's module loaded while
 * AffectedResourceLinks was still loading - with AffectedResourceLinks
 * loaded first - took both as undefined, and the tools offered the model no
 * such argument for the life of the process (#11566). Read from here, they
 * are whole in any load order. AffectedResourceLinks still exports them.
 */

// The argument's name in every tool that links.
export const AFFECTED_RESOURCES_ARGUMENT_NAME: string = "affectedResources";

/*
 * The argument's JSON schema. Its resourceType is one of the kinds, its
 * resourceId the OneUptime ID query_telemetry_resources (or, for a
 * service, lookup_context) returned.
 */
export const AFFECTED_RESOURCES_ARGUMENT_SCHEMA: JSONObject = {
  type: "array",
  description: `The infrastructure and services this is about, at most ${MAX_AI_AFFECTED_RESOURCES}: each { resourceType, resourceId } with the resource's OneUptime ID from query_telemetry_resources (or lookup_context for a service). OneUptime AI investigates and fixes what an incident or alert is linked to.`,
  items: {
    type: "object",
    properties: {
      resourceType: {
        type: "string",
        enum: AI_AFFECTED_RESOURCE_KINDS.map(
          (info: AiAffectedResourceKindInfo): string => {
            return info.kind;
          },
        ),
      },
      resourceId: {
        type: "string",
        description: "The resource's OneUptime ID (a UUID).",
      },
    },
    required: ["resourceType", "resourceId"],
  },
};
