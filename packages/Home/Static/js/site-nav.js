/*
 * The header's menus: the Products dialog, the Solutions and Resources
 * dropdowns and the mobile menu. Every page of the marketing site has the
 * header, so this is a file a browser keeps a year instead of reading it
 * again inside every page (#12711).
 *
 * nav.ejs loads it where it was inline, at the end of the header, without
 * `defer`: the header's buttons call these functions from their own
 * onclick and onmouseenter, so they have to be there as soon as the header
 * is, not only once the rest of the page is parsed. head-basic.ejs preloads
 * it, so a first visit has it by the time the header is parsed.
 */

let solutionsMenuTimer = null;
let resourcesMenuTimer = null;

// Closed panels must leave layout so they cannot create invisible overflow.
function closeMobileMenu() {
  document.getElementById("mobile-menu").hidden = true;
  document.getElementById("mobile-menu").style.visibility = "collapse";
}

function openMobileMenu() {
  document.getElementById("mobile-menu").hidden = false;
  document.getElementById("mobile-menu").style.visibility = "visible";
}

// ===== Products search modal (command-palette) =====
var productActiveIndex = 0;

function getVisibleProductCards() {
  return Array.prototype.slice
    .call(document.querySelectorAll("#product-modal .product-card"))
    .filter(function (card) {
      return card.style.display !== "none";
    });
}

function setProductActive(index) {
  var cards = getVisibleProductCards();
  if (cards.length === 0) {
    productActiveIndex = -1;
    return;
  }
  if (index < 0) {
    index = 0;
  }
  if (index > cards.length - 1) {
    index = cards.length - 1;
  }
  productActiveIndex = index;
  cards.forEach(function (card, i) {
    if (i === index) {
      card.classList.add("border-indigo-300", "bg-indigo-50", "shadow-sm");
      card.classList.remove("border-transparent");
      card.scrollIntoView({ block: "nearest" });
    } else {
      card.classList.remove("border-indigo-300", "bg-indigo-50", "shadow-sm");
      card.classList.add("border-transparent");
    }
  });
}

function highlightProductMatches(query) {
  document
    .querySelectorAll("#product-modal .product-card-title")
    .forEach(function (el) {
      var text = el.getAttribute("data-text");
      if (text === null) {
        text = el.textContent;
        el.setAttribute("data-text", text);
      }
      if (!query) {
        el.textContent = text;
        return;
      }
      var idx = text.toLowerCase().indexOf(query);
      if (idx === -1) {
        el.textContent = text;
        return;
      }
      el.textContent = "";
      el.appendChild(document.createTextNode(text.slice(0, idx)));
      var mark = document.createElement("mark");
      mark.className = "rounded-sm bg-yellow-100 px-0.5 text-inherit";
      mark.textContent = text.slice(idx, idx + query.length);
      el.appendChild(mark);
      el.appendChild(document.createTextNode(text.slice(idx + query.length)));
    });
}

function filterProductModal() {
  var input = document.getElementById("product-modal-search");
  var query = (input.value || "").trim().toLowerCase();
  var anyVisible = false;

  document
    .querySelectorAll("#product-modal .product-card")
    .forEach(function (card) {
      var hay = card.getAttribute("data-search") || "";
      var match = !query || hay.indexOf(query) !== -1;
      card.style.display = match ? "" : "none";
      if (match) {
        anyVisible = true;
      }
    });

  document
    .querySelectorAll("#product-modal .product-group")
    .forEach(function (group) {
      var visible =
        group.querySelectorAll(".product-card").length > 0 &&
        Array.prototype.slice
          .call(group.querySelectorAll(".product-card"))
          .some(function (card) {
            return card.style.display !== "none";
          });
      group.style.display = visible ? "" : "none";
    });

  // Featured banner only shows while idle (no search query).
  var featured = document.getElementById("product-modal-featured");
  if (featured) {
    featured.style.display = query ? "none" : "";
  }

  var empty = document.getElementById("product-modal-empty");
  empty.style.display = anyVisible ? "none" : "flex";
  document.getElementById("product-modal-empty-q").textContent = query
    ? "“" + query + "”"
    : "";

  var clear = document.getElementById("product-modal-clear");
  clear.style.display = query ? "inline-flex" : "none";
  document.getElementById("product-modal-kbd").style.display = query
    ? "none"
    : "";

  highlightProductMatches(query);
  setProductActive(0);
}

function clearProductSearch() {
  var input = document.getElementById("product-modal-search");
  input.value = "";
  filterProductModal();
  input.focus();
}

function openProductModal() {
  var modal = document.getElementById("product-modal");
  if (!modal) {
    return;
  }
  var input = document.getElementById("product-modal-search");
  input.value = "";
  filterProductModal();
  modal.classList.remove("hidden");
  document.body.style.overflow = "hidden";
  requestAnimationFrame(function () {
    var backdrop = document.getElementById("product-modal-backdrop");
    backdrop.classList.add("opacity-100");
    backdrop.classList.remove("opacity-0");
    var card = document.getElementById("product-modal-card");
    card.classList.add("opacity-100", "translate-y-0", "scale-100");
    card.classList.remove("opacity-0", "translate-y-2", "scale-[0.98]");
  });
  setTimeout(function () {
    input.focus();
  }, 60);
}

function closeProductModal() {
  var modal = document.getElementById("product-modal");
  if (!modal || modal.classList.contains("hidden")) {
    return;
  }
  var backdrop = document.getElementById("product-modal-backdrop");
  backdrop.classList.add("opacity-0");
  backdrop.classList.remove("opacity-100");
  var card = document.getElementById("product-modal-card");
  card.classList.add("opacity-0", "translate-y-2", "scale-[0.98]");
  card.classList.remove("opacity-100", "translate-y-0", "scale-100");
  document.body.style.overflow = "";
  setTimeout(function () {
    modal.classList.add("hidden");
  }, 200);
}

function moveProductVertical(direction) {
  var cards = getVisibleProductCards();
  if (cards.length === 0) {
    return;
  }
  var active = cards[productActiveIndex] || cards[0];
  var activeRect = active.getBoundingClientRect();
  var activeCenterX = activeRect.left + activeRect.width / 2;

  var targetTop = null;
  cards.forEach(function (card) {
    var top = card.getBoundingClientRect().top;
    if (direction === "down" && top > activeRect.top + 1) {
      if (targetTop === null || top < targetTop) {
        targetTop = top;
      }
    }
    if (direction === "up" && top < activeRect.top - 1) {
      if (targetTop === null || top > targetTop) {
        targetTop = top;
      }
    }
  });
  if (targetTop === null) {
    return;
  }

  var bestIndex = productActiveIndex;
  var bestDistance = Infinity;
  cards.forEach(function (card, i) {
    var rect = card.getBoundingClientRect();
    if (Math.abs(rect.top - targetTop) <= 1) {
      var centerX = rect.left + rect.width / 2;
      var distance = Math.abs(centerX - activeCenterX);
      if (distance < bestDistance) {
        bestDistance = distance;
        bestIndex = i;
      }
    }
  });
  setProductActive(bestIndex);
}

function handleProductKeydown(event) {
  if (event.key === "Escape") {
    event.preventDefault();
    closeProductModal();
    return;
  }
  var cards = getVisibleProductCards();
  if (cards.length === 0) {
    return;
  }
  if (event.key === "ArrowRight") {
    event.preventDefault();
    setProductActive(productActiveIndex + 1);
  } else if (event.key === "ArrowLeft") {
    event.preventDefault();
    setProductActive(productActiveIndex - 1);
  } else if (event.key === "ArrowDown") {
    event.preventDefault();
    moveProductVertical("down");
  } else if (event.key === "ArrowUp") {
    event.preventDefault();
    moveProductVertical("up");
  } else if (event.key === "Enter") {
    event.preventDefault();
    var card = cards[productActiveIndex] || cards[0];
    if (card && card.href) {
      window.location.href = card.href;
    }
  }
}

(function initProductModal() {
  var input = document.getElementById("product-modal-search");
  if (input) {
    input.addEventListener("input", filterProductModal);
    input.addEventListener("keydown", handleProductKeydown);
  }
  document.addEventListener("keydown", function (event) {
    var modal = document.getElementById("product-modal");
    var isOpen = modal && !modal.classList.contains("hidden");
    if ((event.key === "k" || event.key === "K") && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      if (isOpen) {
        closeProductModal();
      } else {
        openProductModal();
      }
    } else if (event.key === "Escape" && isOpen) {
      closeProductModal();
    }
  });
})();

var solutionsOpenedByHover = false;
var resourcesOpenedByHover = false;

function setDropdownState(menuId, buttonId, isOpen) {
  var menu = document.getElementById(menuId);
  var button = document.getElementById(buttonId);
  if (menu) {
    menu.hidden = !isOpen;
    menu.style.visibility = isOpen ? "visible" : "collapse";
    menu.style.opacity = isOpen ? "1" : "0";
  }
  if (button) {
    button.setAttribute("aria-expanded", isOpen ? "true" : "false");
  }
}

function hideSolutionsMenuImmediate() {
  if (solutionsMenuTimer) {
    clearTimeout(solutionsMenuTimer);
    solutionsMenuTimer = null;
  }
  solutionsOpenedByHover = false;
  setDropdownState("solutions-menu", "solutions-menu-button", false);
}

function hideResourcesMenuImmediate() {
  if (resourcesMenuTimer) {
    clearTimeout(resourcesMenuTimer);
    resourcesMenuTimer = null;
  }
  resourcesOpenedByHover = false;
  setDropdownState("resources-menu", "resources-menu-button", false);
}

function showSolutionsMenu(fromHover) {
  if (solutionsMenuTimer) {
    clearTimeout(solutionsMenuTimer);
    solutionsMenuTimer = null;
  }
  var menu = document.getElementById("solutions-menu");
  var wasHidden = !menu || menu.hidden;
  hideResourcesMenuImmediate();
  setDropdownState("solutions-menu", "solutions-menu-button", true);
  if (wasHidden) {
    solutionsOpenedByHover = Boolean(fromHover);
  } else if (!fromHover) {
    solutionsOpenedByHover = false;
  }
}

function hideSolutionsMenu() {
  if (solutionsMenuTimer) {
    clearTimeout(solutionsMenuTimer);
  }
  solutionsMenuTimer = setTimeout(function () {
    hideSolutionsMenuImmediate();
  }, 150);
}

function toggleSolutionsMenu() {
  var menu = document.getElementById("solutions-menu");
  if (menu && !menu.hidden) {
    if (solutionsOpenedByHover) {
      // Moving the pointer onto the button opens the menu on hover; keep it
      // open on the first click and let a second click toggle it closed.
      solutionsOpenedByHover = false;
      return;
    }
    hideSolutionsMenuImmediate();
  } else {
    showSolutionsMenu(false);
  }
}

function showResourcesMenu(fromHover) {
  if (resourcesMenuTimer) {
    clearTimeout(resourcesMenuTimer);
    resourcesMenuTimer = null;
  }
  var menu = document.getElementById("resources-menu");
  var wasHidden = !menu || menu.hidden;
  hideSolutionsMenuImmediate();
  setDropdownState("resources-menu", "resources-menu-button", true);
  if (wasHidden) {
    resourcesOpenedByHover = Boolean(fromHover);
  } else if (!fromHover) {
    resourcesOpenedByHover = false;
  }
}

function hideResourcesMenu() {
  if (resourcesMenuTimer) {
    clearTimeout(resourcesMenuTimer);
  }
  resourcesMenuTimer = setTimeout(function () {
    hideResourcesMenuImmediate();
  }, 150);
}

function toggleResourcesMenu() {
  var menu = document.getElementById("resources-menu");
  if (menu && !menu.hidden) {
    if (resourcesOpenedByHover) {
      // Moving the pointer onto the button opens the menu on hover; keep it
      // open on the first click and let a second click toggle it closed.
      resourcesOpenedByHover = false;
      return;
    }
    hideResourcesMenuImmediate();
  } else {
    showResourcesMenu(false);
  }
}

(function initNavDropdownAccessibility() {
  var dropdowns = [
    {
      containerId: "solutions-dropdown",
      buttonId: "solutions-menu-button",
      menuId: "solutions-menu",
      show: showSolutionsMenu,
      hide: hideSolutionsMenuImmediate,
    },
    {
      containerId: "resources-dropdown",
      buttonId: "resources-menu-button",
      menuId: "resources-menu",
      show: showResourcesMenu,
      hide: hideResourcesMenuImmediate,
    },
  ];

  dropdowns.forEach(function (item) {
    var container = document.getElementById(item.containerId);
    var button = document.getElementById(item.buttonId);
    var menu = document.getElementById(item.menuId);

    if (button) {
      button.addEventListener("keydown", function (event) {
        if (event.key === "ArrowDown") {
          event.preventDefault();
          item.show();
          if (menu) {
            var firstLink = menu.querySelector("a, button");
            if (firstLink) {
              firstLink.focus();
            }
          }
        }
      });
    }

    if (container) {
      container.addEventListener("focusout", function (event) {
        if (event.relatedTarget && !container.contains(event.relatedTarget)) {
          item.hide();
        }
      });
    }
  });

  document.addEventListener("keydown", function (event) {
    if (event.key !== "Escape") {
      return;
    }
    dropdowns.forEach(function (item) {
      var menu = document.getElementById(item.menuId);
      var container = document.getElementById(item.containerId);
      if (menu && !menu.hidden) {
        var focusInside = container && container.contains(document.activeElement);
        item.hide();
        if (focusInside) {
          var button = document.getElementById(item.buttonId);
          if (button) {
            button.focus();
          }
        }
      }
    });
  });

  document.addEventListener("click", function (event) {
    dropdowns.forEach(function (item) {
      var container = document.getElementById(item.containerId);
      var menu = document.getElementById(item.menuId);
      if (container && menu && !menu.hidden && !container.contains(event.target)) {
        item.hide();
      }
    });
  });
})();
