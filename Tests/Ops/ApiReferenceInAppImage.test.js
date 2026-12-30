const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.join(__dirname, "../..");
const REFERENCE = "FeatureSet/APIReference";

/*
 * The server draws the API reference from three folders: its words in each
 * language (ou-frontend-host's api_reference/words.rs, #16979), the files its
 * pages load and its stylesheet. Without the words every page showed the names
 * of its texts in place of them.
 */
describe("the App image has what the API reference is drawn from", () => {
  const dockerfile = fs.readFileSync(
    path.join(REPO_ROOT, "rust/Dockerfile.app"),
    "utf8",
  );

  test.each(["Locales", "Static", "build"])("its %s", (folder) => {
    const files = `/usr/src/app/${REFERENCE}/${folder}`;
    expect(dockerfile.split("\n")).toContain(
      `COPY --from=frontends ${files} ${files}`,
    );
  });

  test("the words of every language the docs have", () => {
    const languagesOf = (site) => {
      return fs
        .readdirSync(
          path.join(REPO_ROOT, "packages/App/FeatureSet", site, "Locales"),
        )
        .sort();
    };
    expect(languagesOf("APIReference")).toEqual(languagesOf("Docs"));
    expect(languagesOf("APIReference")).toHaveLength(17);
  });
});
