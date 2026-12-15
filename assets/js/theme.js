// Loaded blocking in <head>: sets data-theme before first paint so there is no
// flash, then wires every [data-theme-toggle] button and registers the PWA worker.
(function () {
    var root = document.documentElement;
    try { root.toggleAttribute("data-compact-sidebar", localStorage.getItem("compact-sidebar") === "1"); } catch (e) {}
    var apply = function (dark) {
        root.setAttribute("data-theme", dark ? "dark" : "light");
        root.setAttribute("data-color-mode", dark ? "dark" : "light");
        root.style.colorScheme = dark ? "dark" : "light";
    };
    var stored = function () {
        try { return localStorage.getItem("theme"); } catch (e) { return null; }
    };
    var mql = window.matchMedia("(prefers-color-scheme: dark)");
    var s = stored();
    apply(s === "dark" || s === "light" ? s === "dark" : mql.matches);
    mql.addEventListener("change", function (e) {
        var s = stored();
        if (s !== "dark" && s !== "light") apply(e.matches);
    });
    document.addEventListener("click", function (e) {
        if (!e.target.closest("[data-theme-toggle]")) return;
        var dark = root.getAttribute("data-theme") !== "dark";
        apply(dark);
        try { localStorage.setItem("theme", dark ? "dark" : "light"); } catch (e) {}
    });
    // PWA install. The worker is inert on localhost (see src/server/pwa.rs).
    if ("serviceWorker" in navigator) {
        window.addEventListener("load", function () {
            navigator.serviceWorker.register("/sw.js").catch(function () {});
        });
    }
})();
