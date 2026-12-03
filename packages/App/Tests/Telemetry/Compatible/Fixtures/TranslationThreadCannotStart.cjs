"use strict";

/*
 * A translation thread that cannot load what it runs, as an image missing
 * a module would leave it: it fails before it says it is ready.
 */

throw new Error("Cannot find module './CompatibleTranslation'");
