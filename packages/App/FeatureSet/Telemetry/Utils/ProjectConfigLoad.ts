import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";

/*
 * One of a batch's project configurations - its pipelines, drop filters,
 * scrub rules, model prices - or none when it cannot be read: a
 * configuration lookup error never fails ingest.
 *
 * A batch loads each of its configurations on its own, all at once
 * (#12281). They used to be loaded together, so that one that could not
 * be read - the LLM model prices, say - left the batch without its scrub
 * rules and drop filters too; or one after another, three waits in a row.
 */
export async function loadProjectConfigOrNone<T>(data: {
  // Where the batch came in, for the log: "OTLP logs".
  surface: string;
  // What is loaded, for the log: "log scrub rules".
  what: string;
  projectId: ObjectID;
  load: () => Promise<T>;
  none: T;
}): Promise<T> {
  try {
    return await data.load();
  } catch (err) {
    logger.error(
      `${data.surface}: could not load the ${data.what} of project ${data.projectId.toString()}; this batch is ingested without them`,
    );
    logger.error(err);

    return data.none;
  }
}
