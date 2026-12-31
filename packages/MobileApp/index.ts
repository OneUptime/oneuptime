import { registerRootComponent } from "expo";

import App from "./App";
import { forgetPreviousInstallSecrets } from "./src/storage/secureStore";

// Before anything else writes to the phone's storage, which it reads.
void forgetPreviousInstallSecrets();

/*
 * registerRootComponent calls AppRegistry.registerComponent('main', () => App);
 * It also ensures that whether you load the app in Expo Go or in a native build,
 * the environment is set up appropriately
 */
registerRootComponent(App);
