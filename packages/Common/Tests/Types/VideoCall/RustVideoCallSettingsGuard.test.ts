import {
  VideoCallConnectionField,
  VideoCallConnectionFieldOption,
  VideoCallProviderCatalog,
  VideoCallProviderDefinition,
} from "../../../Types/VideoCall/VideoCallProviderCatalog";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE SETTINGS OF A VIDEO CALL CONNECTION THE RUST SERVER TAKES ARE THE FIELDS OF THE FORM (#17037).
 *
 * The Dashboard's form shows the fields of VideoCallProviderCatalog, and the
 * server refuses a setting that is not in its own table of them
 * (rust/crates/ou-notifications/src/video_calls/connection_settings.rs). The
 * fields are kept in a file the Rust tests compare that table with: a field
 * added to the form alone fails this test, and once the file has it
 * (UPDATE_RUST_VIDEO_CALL_SETTINGS=1) the Rust one. The file's other half,
 * what Node's server said to many settings, stays as it is.
 */

const FIXTURE_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-notifications/tests/fixtures/video_call_settings.json",
);

function fieldsOf(fields: Array<VideoCallConnectionField>): Array<JSONObject> {
  return fields.map((field: VideoCallConnectionField): JSONObject => {
    return {
      key: field.key,
      title: field.title,
      type: field.type,
      required: field.required,
      ...(field.options
        ? {
            options: field.options.map(
              (option: VideoCallConnectionFieldOption): string => {
                return option.value;
              },
            ),
            defaultValue: field.defaultValue as string,
          }
        : {}),
    };
  });
}

describe("The Rust server's settings of a video call connection", () => {
  test("are the fields of the Dashboard's form", () => {
    const fixture: JSONObject = JSON.parse(
      fs.readFileSync(FIXTURE_FILE, "utf8"),
    );
    const providers: Array<JSONObject> = VideoCallProviderCatalog.map(
      (definition: VideoCallProviderDefinition): JSONObject => {
        return {
          provider: definition.provider,
          title: definition.title,
          config: fieldsOf(definition.configFields),
          secrets: fieldsOf(definition.secretFields),
          afterSignIn: definition.oauth
            ? fieldsOf(definition.oauth.configFields)
            : null,
        };
      },
    );

    if (process.env["UPDATE_RUST_VIDEO_CALL_SETTINGS"]) {
      fs.writeFileSync(
        FIXTURE_FILE,
        `${JSON.stringify({ ...fixture, providers }, null, 1)}\n`,
      );
      return;
    }

    expect(fixture["providers"]).toEqual(providers);
  });
});
