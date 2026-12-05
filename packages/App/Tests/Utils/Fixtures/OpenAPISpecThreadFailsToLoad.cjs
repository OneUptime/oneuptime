"use strict";

/*
 * Stands in for OpenAPISpecWorker.cjs in OpenAPISpecThread's tests: a thread
 * that fails as it loads, before it says it is ready, as one would whose
 * models do not load.
 */

throw new Error("cannot load the models");
