/*
 * The status pages' Tailwind config: what their build compiles the
 * stylesheet they link with (Common/UI/esbuild-tailwind.js, #12407). The
 * same config is in views/index.ejs, for the runtime a page loads where
 * nothing was built, or where the page's own custom code is served
 * (App/FeatureSet/Frontend/Index.ts); App/Tests/FeatureSet/
 * FrontendTailwindConfig.test.ts holds the two to each other. Left and
 * right follow the reading direction in both (Common/UI/Styles/
 * TailwindReadingDirection.js).
 *
 * No darkMode: a status page's dark: classes follow the visitor's device,
 * Tailwind's default.
 */
module.exports = {
  theme: {
    extend: {
      fontFamily: {
        display: ["Inter", "sans-serif"],
        body: ["Inter", "sans-serif"],
      },
      // The header and navbar mobile dropdowns' (views/index.ejs says why).
      keyframes: {
        "slide-down": {
          "0%": { opacity: "0", transform: "translateY(-0.5rem)" },
          "100%": { opacity: "1", transform: "translateY(0)" },
        },
      },
      animation: {
        "slide-down": "slide-down 200ms ease-out",
      },
    },
  },
};
