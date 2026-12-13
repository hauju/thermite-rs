// ⌘K / Ctrl+K: jump to a project or page by name, or to an issue by id, from anywhere in the app.
// The dialog and its project list are rendered by the shell; this opens it, filters the list as
// you type, and moves the highlight. Enter submits the form to /jump, which applies the same
// rule on the server (src/web/jump.rs) — so a highlighted row is followed, and anything else is
// decided there.
(function () {
    var dialog = document.getElementById("palette");
    if (!dialog) return;
    var input = dialog.querySelector("input[name=q]");
    var issue = dialog.querySelector("[data-palette-issue]");
    var rows = Array.prototype.slice.call(dialog.querySelectorAll("[data-palette-project]"));
    var empty = dialog.querySelector("[data-palette-empty]");
    var max = Number(dialog.dataset.max) || 8;
    var highlight = 0;

    function visible() {
        return [issue].concat(rows).filter(function (row) { return row && !row.hidden; });
    }

    function mark() {
        var shown = visible();
        [issue].concat(rows).forEach(function (row) {
            row.classList.toggle("menu-active", shown.indexOf(row) === highlight);
        });
    }

    function filter() {
        var query = input.value.trim();
        var digits = query.replace(/^#/, "");
        var isId = /^\d+$/.test(digits);
        issue.hidden = !isId;
        if (isId) {
            issue.href = "/issues/" + digits;
            issue.querySelector("[data-palette-id]").textContent = "#" + digits;
        }
        var needle = digits.toLowerCase();
        var shown = 0;
        rows.forEach(function (row) {
            var hit = row.dataset.name.indexOf(needle) >= 0 || row.dataset.slug.indexOf(needle) >= 0;
            // Pages are offered only once something is typed, the same rule as /jump.
            var match = row.hasAttribute("data-page") ? !!needle && hit : !needle || hit;
            row.hidden = !match || shown >= max;
            if (!row.hidden) shown++;
        });
        empty.hidden = isId || shown > 0;
        highlight = 0;
        mark();
    }

    function open() {
        input.value = "";
        filter();
        dialog.showModal();
        input.focus();
    }

    document.addEventListener("keydown", function (e) {
        if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
            e.preventDefault();
            if (dialog.open) dialog.close(); else open();
        }
    });
    document.addEventListener("click", function (e) {
        if (e.target.closest("[data-palette-open]")) open();
        // A click on the backdrop lands on the dialog itself.
        else if (e.target === dialog) dialog.close();
    });

    input.addEventListener("input", filter);
    input.addEventListener("keydown", function (e) {
        var list = visible();
        if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            e.preventDefault();
            highlight = e.key === "ArrowDown"
                ? Math.min(highlight + 1, list.length - 1)
                : Math.max(highlight - 1, 0);
            mark();
        } else if (e.key === "Enter" && list[highlight]) {
            e.preventDefault();
            window.location.href = list[highlight].href;
        }
    });
})();
