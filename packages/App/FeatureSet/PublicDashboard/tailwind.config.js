/*
 * The public dashboard's Tailwind config: what its build compiles the
 * stylesheet its pages link with (Common/UI/esbuild-tailwind.js, #12407).
 * The same config is in views/index.ejs, for the runtime a page loads where
 * nothing was built; App/Tests/FeatureSet/FrontendTailwindConfig.test.ts
 * holds the two to each other. Left and right follow the reading direction
 * in both (Common/UI/Styles/TailwindReadingDirection.js).
 */
module.exports = {
  darkMode: "class",
  theme: {
    extend: {
      fontFamily: {
        display: ["Inter", "sans-serif"],
        body: ["Inter", "sans-serif"],
      },
    },
  },
};
