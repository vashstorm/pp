/*
 * Behaviour for the bilingual guide pages built by scripts/tran2html.py.
 * Loaded in <head> so the selected language applies before first paint; DOM work waits for readiness.
 */
(() => {
  const root = document.documentElement;
  const STORE_KEY = "pp-lang";
  const HEADINGS = "article h1[id], article h2[id], article h3[id]";
  const MOBILE_WIDTH = 900;
  const ACTIVE_SLACK = 4;

  const doc = (lang) => document.querySelector(`.doc[data-doc="${lang}"]`);
  const currentLang = () => (root.getAttribute("data-lang") === "zh" ? "zh" : "en");
  const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  function readStored() {
    try {
      return localStorage.getItem(STORE_KEY);
    } catch {
      return null;
    }
  }

  function writeStored(lang) {
    try {
      localStorage.setItem(STORE_KEY, lang);
    } catch {
      // Storage can be unavailable (private mode, sandboxed iframes); the choice still applies.
    }
  }

  function applyLang(lang) {
    root.setAttribute("data-lang", lang);
    root.lang = lang === "zh" ? "zh-CN" : "en";
    const title = doc(lang)?.dataset.title;
    if (title) document.title = title;
  }

  function initialLang() {
    const hash = /^#(en|zh)-/.exec(location.hash);
    if (hash) return hash[1];
    const query = new URLSearchParams(location.search).get("lang");
    if (query === "zh" || query === "en") return query;
    return readStored() === "zh" ? "zh" : "en";
  }

  applyLang(initialLang());

  function whenReady(fn) {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", fn);
    else fn();
  }

  whenReady(() => {
    const rootStyle = getComputedStyle(root);
    const offset =
      (parseFloat(rootStyle.fontSize) || 16) *
      (parseFloat(rootStyle.getPropertyValue("--offset")) || 5.5);
    const toTop = document.querySelector(".to-top");
    const scrim = document.querySelector(".scrim");
    const copyTimers = new WeakMap();
    const views = ["en", "zh"].map(buildView).filter(Boolean);
    let ticking = false;

    const currentView = () => views.find((view) => view.lang === currentLang());

    function buildView(lang) {
      const el = doc(lang);
      if (!el) return null;
      const view = {
        lang,
        el,
        headings: [...el.querySelectorAll(HEADINGS)].map((heading) => ({
          el: heading,
          level: Number(heading.tagName[1]),
          text: heading.textContent.trim(),
        })),
        links: [...el.querySelectorAll(".toc a")],
        rail: el.querySelector(".rail"),
        sheet: el.querySelector(".sheet"),
        filter: el.querySelector(".filter input"),
        filterClear: el.querySelector(".filter-clear"),
        empty: el.querySelector(".toc-empty"),
        section: el.querySelector(".running-section"),
        flight: el.querySelector(".flight"),
        menu: el.querySelector(".menu"),
        active: -2,
      };
      decorate(view);
      return view;
    }

    function icon(name) {
      return `<svg class="icon" aria-hidden="true"><use href="#i-${name}"/></svg>`;
    }

    function decorate(view) {
      for (const heading of view.headings) {
        const anchor = document.createElement("a");
        anchor.className = "anchor";
        anchor.href = `#${heading.el.id}`;
        anchor.setAttribute("aria-label", view.el.dataset.permalink);
        anchor.innerHTML = icon("link");
        heading.el.appendChild(anchor);
      }
      for (const pre of view.el.querySelectorAll("main pre")) {
        const code = pre.querySelector("code");
        if (!code) continue;
        const language = /language-([\w+-]+)/.exec(code.className);
        if (language) pre.dataset.lang = language[1];
        const button = document.createElement("button");
        button.type = "button";
        button.className = "copy";
        button.setAttribute("aria-label", view.el.dataset.copy);
        button.innerHTML = icon("copy");
        button.addEventListener("click", () => copyCode(view, pre, button));
        pre.appendChild(button);
      }
    }

    function copyText(text) {
      if (navigator.clipboard && window.isSecureContext) return navigator.clipboard.writeText(text);
      return new Promise((resolve, reject) => {
        const area = document.createElement("textarea");
        area.value = text;
        area.readOnly = true;
        area.style.position = "fixed";
        area.style.opacity = "0";
        document.body.appendChild(area);
        area.select();
        try {
          document.execCommand("copy");
          resolve();
        } catch (error) {
          reject(error);
        } finally {
          area.remove();
        }
      });
    }

    function copyCode(view, pre, button) {
      const code = pre.querySelector("code");
      if (!code) return;
      copyText(code.textContent).then(
        () => {
          button.classList.add("is-done");
          button.setAttribute("aria-label", view.el.dataset.copied);
          button.innerHTML = icon("check");
          clearTimeout(copyTimers.get(button));
          copyTimers.set(
            button,
            setTimeout(() => {
              button.classList.remove("is-done");
              button.setAttribute("aria-label", view.el.dataset.copy);
              button.innerHTML = icon("copy");
            }, 1600),
          );
        },
        () => {
          // Clipboard access denied: select the code so the reader can copy it manually.
          const selection = window.getSelection();
          if (!selection) return;
          selection.removeAllRanges();
          selection.selectAllChildren(code);
        },
      );
    }

    function runFilter(view) {
      const query = view.filter.value.trim().toLowerCase();
      view.filterClear.hidden = query === "";
      view.rail.classList.toggle("filtering", query !== "");
      for (const item of view.el.querySelectorAll(".toc li")) {
        item.hidden = query !== "" && !item.textContent.toLowerCase().includes(query);
      }
      view.empty.hidden = view.el.querySelector(".toc li:not([hidden])") !== null;
    }

    function activeIndex(view) {
      // A heading jumped to from the rail lands exactly on the offset; the slack keeps it active.
      if (!view.headings.length) return -1;
      // The last few sections may be too short to reach the sticky header.
      if (window.scrollY + window.innerHeight >= root.scrollHeight - 1) {
        const target = view.headings.findIndex(({ el }) =>
          location.hash === `#${encodeURIComponent(el.id)}` &&
          el.getBoundingClientRect().top >= offset - ACTIVE_SLACK
        );
        if (target >= 0) return target;
        if (window.scrollY > 0) return view.headings.length - 1;
      }
      let index = 0;
      for (let i = 0; i < view.headings.length; i++) {
        if (view.headings[i].el.getBoundingClientRect().top > offset + ACTIVE_SLACK) break;
        index = i;
      }
      return index;
    }

    function revealInRail(rail, link) {
      if (rail.scrollHeight <= rail.clientHeight) return;
      const box = rail.getBoundingClientRect();
      const item = link.getBoundingClientRect();
      if (item.top < box.top + 8) rail.scrollTop -= box.top + 8 - item.top;
      else if (item.bottom > box.bottom - 8) rail.scrollTop += item.bottom - box.bottom + 8;
    }

    function setActive(view, index) {
      if (index === view.active) return;
      view.active = index;
      const id = index >= 0 ? view.headings[index].el.id : null;
      let activeLink = null;
      for (const link of view.links) {
        const on = id !== null && link.getAttribute("href") === `#${id}`;
        link.classList.toggle("is-active", on);
        if (on) activeLink = link;
        if (link.getAttribute("aria-current") === "page") continue;
        if (on) link.setAttribute("aria-current", "location");
        else link.removeAttribute("aria-current");
      }
      let section = "";
      for (let i = index; i >= 0; i--) {
        const heading = view.headings[i];
        if (heading.level === 2) {
          section = heading.text;
          break;
        }
      }
      view.section.textContent = section;
      if (activeLink) revealInRail(view.rail, activeLink);
    }

    // Legacy bookmarks point to index.html#<language>-<heading>.
    function followHash() {
      const lang = /^#(en|zh)-/.exec(location.hash)?.[1];
      if (lang) applyLang(lang);
      const view = currentView();
      if (!view || !location.hash) return;
      const link = view.links.find((item) => item.hash === location.hash);
      if (link && link.pathname !== location.pathname) {
        location.replace(link.href);
      }
    }

    function update() {
      ticking = false;
      const view = currentView();
      if (!view) return;
      const max = root.scrollHeight - window.innerHeight;
      const progress = max > 0 ? Math.min(1, Math.max(0, window.scrollY / max)) : 0;
      view.flight.style.setProperty("--p", progress.toFixed(4));
      view.flight.classList.toggle("is-moving", progress > 0);
      toTop.hidden = window.scrollY < offset * 6;
      toTop.setAttribute("aria-label", view.el.dataset.top);
      setActive(view, activeIndex(view));
    }

    function onScroll() {
      if (ticking) return;
      ticking = true;
      requestAnimationFrame(update);
    }

    function setNav(open) {
      root.classList.toggle("nav-open", open);
      toTop.inert = open;
      for (const view of views) {
        view.menu.setAttribute("aria-expanded", String(open));
        view.sheet.inert = open;
      }
    }

    function closeNav(restoreFocus) {
      if (!root.classList.contains("nav-open")) return;
      setNav(false);
      if (restoreFocus) currentView()?.menu.focus();
    }

    function switchLang(lang) {
      if (lang !== "en" && lang !== "zh") return;
      const index = currentView() ? activeIndex(currentView()) : -1;
      applyLang(lang);
      writeStored(lang);
      closeNav(false);
      const target = index >= 0 ? doc(lang)?.querySelectorAll(HEADINGS)[index] : null;
      if (target) {
        window.scrollTo(0, target.getBoundingClientRect().top + window.scrollY - offset);
        history.replaceState(null, "", `#${target.id}`);
      } else {
        window.scrollTo(0, 0);
        history.replaceState(null, "", `#${lang}-top`);
      }
      update();
    }

    document.addEventListener("click", (event) => {
      const link = event.target instanceof Element ? event.target.closest("a") : null;
      if (!link) return;
      const lang = link.getAttribute("data-lang");
      if (lang !== null) {
        event.preventDefault();
        switchLang(lang);
        return;
      }
      // In-page links scroll smoothly here; CSS scroll-behavior would also animate deep links on load.
      const href = link.getAttribute("href");
      if (!href || href === "#" || !href.startsWith("#")) return;
      if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey)
        return;
      const target = document.getElementById(href.slice(1));
      if (!target) return;
      event.preventDefault();
      window.scrollTo({
        top: target.getBoundingClientRect().top + window.scrollY - offset,
        behavior: reducedMotion() ? "auto" : "smooth",
      });
      history.pushState(null, "", href);
      onScroll();
      // The skip link must also move focus, which the prevented default would have done.
      if (link.classList.contains("skip-link")) target.focus({ preventScroll: true });
    });

    document.addEventListener("keydown", (event) => {
      const view = currentView();
      if (!view) return;
      if (event.key === "Escape") {
        if (document.activeElement === view.filter && view.filter.value) {
          view.filter.value = "";
          runFilter(view);
        } else closeNav(true);
        return;
      }
      if (event.key !== "/" || event.ctrlKey || event.metaKey || event.altKey) return;
      const active = document.activeElement;
      if (
        active instanceof HTMLElement &&
        (active.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(active.tagName))
      )
        return;
      event.preventDefault();
      if (window.innerWidth <= MOBILE_WIDTH) setNav(true);
      view.filter.focus();
    });

    for (const view of views) {
      view.filter.addEventListener("input", () => runFilter(view));
      view.filterClear.addEventListener("click", () => {
        view.filter.value = "";
        runFilter(view);
        view.filter.focus();
      });
      view.menu.addEventListener("click", () => setNav(!root.classList.contains("nav-open")));
      view.rail.addEventListener("click", (event) => {
        if (event.target instanceof Element && event.target.closest("a")) closeNav(false);
      });
    }

    scrim.addEventListener("click", () => closeNav(true));
    toTop.addEventListener("click", () =>
      window.scrollTo({ top: 0, behavior: reducedMotion() ? "auto" : "smooth" }),
    );
    window.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("resize", () => {
      if (window.innerWidth > MOBILE_WIDTH) closeNav(false);
      onScroll();
    });

    window.addEventListener("hashchange", () => {
      followHash();
      update();
    });
    applyLang(currentLang());
    followHash();
    update();
  });
})();
