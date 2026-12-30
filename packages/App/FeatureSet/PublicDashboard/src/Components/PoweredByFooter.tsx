import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { getPoweredByLink } from "Common/UI/Utils/ProductBranding";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * The public dashboard's footer: "Powered by" the product - OneUptime,
 * linking to oneuptime.com, or the name the installation goes by
 * (ProductBranding), linking to its website, or to nothing when it has none.
 * One sentence, so each language puts the name where its grammar does
 * ("OneUptime によって提供"), in the words of a status page's footer.
 */
const PoweredByFooter: FunctionComponent = (): ReactElement => {
  const poweredBy: { name: string; url: string | null } = getPoweredByLink();

  return (
    <div className="max-w-7xl mx-auto px-5 py-5">
      <p
        className="text-center text-xs text-gray-500"
        data-testid="public-dashboard-powered-by"
      >
        <TranslatedSentence
          template="Powered by {{product}}"
          slots={{
            product: poweredBy.url ? (
              <a
                href={poweredBy.url}
                target="_blank"
                rel="noopener noreferrer"
                className="text-gray-500 hover:text-gray-700 font-medium"
              >
                {poweredBy.name}
              </a>
            ) : (
              <span className="text-gray-500 font-medium">
                {poweredBy.name}
              </span>
            ),
          }}
        />
      </p>
    </div>
  );
};

export default PoweredByFooter;
