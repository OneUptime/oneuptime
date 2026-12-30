import ProjectProducts from "./ProjectProductsStore";
import ProductKey from "Common/Types/Product/ProductKey";
import { ProductUsage } from "Common/Types/Product/ProductUsage";
import { ProjectProductsAnswer } from "Common/Types/Product/ProjectProductsAnswer";
import ProjectUtil from "Common/UI/Utils/Project";
import { useSyncExternalStore } from "react";

// Whether the project's answer lets a product show inside its resources (ProductsInResources).
export function isProductShownInResources(
  answer: ProjectProductsAnswer,
  product: ProductKey,
): boolean {
  return (
    !(answer.offOnServer || {})[product] &&
    !(answer.hidden || []).includes(product) &&
    (answer.usage || {})[product] === ProductUsage.InUse
  );
}

/*
 * The same rule for one field or column of another product's, whose own
 * permission its page asks: a monitor offers the network site it is at only
 * where the project uses Network (#22009). Drawn again when this changes,
 * and not with every answer of the store: a form a person is filling in
 * reads its pickers again each time it is drawn.
 */
const useIsProductUsed: (product: ProductKey) => boolean = (
  product: ProductKey,
): boolean => {
  const isUsed: () => boolean = (): boolean => {
    return isProductShownInResources(
      ProjectProducts.getState(ProjectUtil.getCurrentProjectId()).answer,
      product,
    );
  };

  return useSyncExternalStore(ProjectProducts.subscribe, isUsed, isUsed);
};

export default useIsProductUsed;
