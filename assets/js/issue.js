// The issue page's "on this page" nav: marks the section in view with aria-current. One passive
// scroll listener over the anchors rather than an observer per section: the section whose top
// most recently passed under the header wins, which is also right when the rail puts `activity`
// beside the main column. Above the first of them, the first one is current — a nav with
// nothing marked reads as one that does not work.
(function () {
    var links = Array.prototype.slice.call(document.querySelectorAll("[data-section-nav] [data-section]"));
    if (!links.length) return;

    function spy() {
        var best = "", top = -1e9;
        links.forEach(function (link) {
            var el = document.getElementById(link.dataset.section);
            if (!el) return;
            var y = el.getBoundingClientRect().top;
            if (y <= 96 && y > top) { best = link.dataset.section; top = y; }
        });
        best = best || links[0].dataset.section;
        links.forEach(function (link) {
            link.setAttribute("aria-current", link.dataset.section === best ? "true" : "false");
        });
    }

    document.addEventListener("scroll", spy, { passive: true });
    spy();
})();
