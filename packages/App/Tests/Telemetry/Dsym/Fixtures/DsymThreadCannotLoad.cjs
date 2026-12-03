"use strict";

/*
 * A dSYM upload's thread that cannot load what it reads with, as an image
 * missing a module would leave it: it fails before it answers.
 */

throw new Error("Cannot find module './DsymUploadReader'");
