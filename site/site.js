// Light / dark toggle (remembered) and, on the manual, highlighting the chapter being read.
(function () {
  var root = document.documentElement;
  var saved = null;
  try { saved = localStorage.getItem("rustplug-theme"); } catch (e) {}
  var dark = saved ? saved === "dark" : window.matchMedia("(prefers-color-scheme: dark)").matches;
  root.setAttribute("data-theme", dark ? "dark" : "light");

  document.addEventListener("DOMContentLoaded", function () {
    var btn = document.querySelector(".theme-btn");
    function label() { if (btn) btn.textContent = root.getAttribute("data-theme") === "dark" ? "☀ Light" : "☾ Dark"; }
    label();
    if (btn) btn.addEventListener("click", function () {
      var next = root.getAttribute("data-theme") === "dark" ? "light" : "dark";
      root.setAttribute("data-theme", next);
      try { localStorage.setItem("rustplug-theme", next); } catch (e) {}
      label();
    });

    var links = document.querySelectorAll(".toc > ol > li > a");
    if (!links.length || !("IntersectionObserver" in window)) return;
    var byId = {};
    links.forEach(function (a) { byId[a.getAttribute("href").slice(1)] = a; });
    var obs = new IntersectionObserver(function (entries) {
      entries.forEach(function (e) {
        if (!e.isIntersecting) return;
        links.forEach(function (a) { a.classList.remove("on"); });
        var a = byId[e.target.id];
        if (a) a.classList.add("on");
      });
    }, { rootMargin: "-60px 0px -70% 0px" });
    document.querySelectorAll(".chapter").forEach(function (c) { obs.observe(c); });
  });
})();
