// Code tabs. Each `.tabs` block holds `.tab` children with `data-tab` and
// `data-label`. Picking a tab switches every block of the same `data-group`
// on every page and is remembered in this browser. Without JavaScript all
// tabs show, labelled.
(function () {
  "use strict";
  var PREFIX = "funlink-docs-tab-";

  function load(group) {
    try {
      return window.localStorage.getItem(PREFIX + group);
    } catch (e) {
      return null;
    }
  }

  function save(group, value) {
    try {
      window.localStorage.setItem(PREFIX + group, value);
    } catch (e) {
      /* storage blocked: the choice lasts for this page only */
    }
  }

  function apply(group, choice) {
    document.querySelectorAll('.tabs[data-group="' + group + '"]').forEach(function (block) {
      var tabs = block.querySelectorAll(":scope > .tab");
      var has = Array.prototype.some.call(tabs, function (tab) {
        return tab.dataset.tab === choice;
      });
      var active = has ? choice : tabs[0] && tabs[0].dataset.tab;
      tabs.forEach(function (tab) {
        tab.classList.toggle("active", tab.dataset.tab === active);
      });
      block.querySelectorAll(":scope > .tab-bar button").forEach(function (button) {
        var selected = button.dataset.tab === active;
        button.classList.toggle("active", selected);
        button.setAttribute("aria-pressed", selected ? "true" : "false");
      });
    });
  }

  function init() {
    var blocks = document.querySelectorAll(".tabs");
    if (!blocks.length) return;
    document.documentElement.classList.add("tabs-js");
    var groups = {};
    blocks.forEach(function (block) {
      var group = block.dataset.group || "default";
      block.dataset.group = group;
      groups[group] = true;
      var bar = document.createElement("div");
      bar.className = "tab-bar";
      bar.setAttribute("role", "group");
      bar.setAttribute("aria-label", block.dataset.label || "Language");
      block.querySelectorAll(":scope > .tab").forEach(function (tab) {
        var button = document.createElement("button");
        button.type = "button";
        button.dataset.tab = tab.dataset.tab;
        button.textContent = tab.dataset.label || tab.dataset.tab;
        button.addEventListener("click", function () {
          var before = block.getBoundingClientRect().top;
          save(group, tab.dataset.tab);
          apply(group, tab.dataset.tab);
          window.scrollBy(0, block.getBoundingClientRect().top - before);
        });
        bar.appendChild(button);
      });
      block.insertBefore(bar, block.firstChild);
    });
    Object.keys(groups).forEach(function (group) {
      apply(group, load(group));
    });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
