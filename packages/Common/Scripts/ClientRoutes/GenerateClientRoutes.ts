import fs from "fs";
import path from "path";
import {
  CLIENT_ROUTES_FILE,
  ClientRoutes,
  clientRoutesText,
  readClientRoutes,
} from "./ClientRoutes";

/*
 * npm run generate-client-routes (from the repository's root): writes the
 * routes the clients in this repository call to CLIENT_ROUTES_FILE, which
 * ou-app's client_routes test requests from the composed server (#14411).
 * Running it twice changes nothing.
 *
 * npm run generate-client-routes -- --check writes nothing, and exits 1 when
 * the file is not what the clients call now. With --explain, it also prints
 * each URL whose path cannot be read from the sources, where it is built.
 */
const root: string = path.resolve(__dirname, "..", "..", "..", "..");
const file: string = path.join(root, CLIENT_ROUTES_FILE);
const routes: ClientRoutes = readClientRoutes(root);
const text: string = clientRoutesText(routes);
let current: string | null = null;

try {
  current = fs.readFileSync(file, "utf8");
} catch {
  current = null;
}

if (process.argv.includes("--explain")) {
  // eslint-disable-next-line no-console
  console.log(routes.unresolved.join("\n"));
}

if (process.argv.includes("--check")) {
  // eslint-disable-next-line no-console
  console.log(
    current === text
      ? `${CLIENT_ROUTES_FILE} names every route the clients call.`
      : `${CLIENT_ROUTES_FILE} is not what the clients call now - run npm run generate-client-routes.`,
  );
  process.exitCode = current === text ? 0 : 1;
} else {
  if (current !== text) {
    fs.writeFileSync(file, text);
  }

  // eslint-disable-next-line no-console
  console.log(
    `${CLIENT_ROUTES_FILE}: ${routes.routes.length} routes; ${routes.unresolved.length} URLs whose path cannot be read (--explain lists them).`,
  );
}
