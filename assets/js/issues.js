// The issue board's conveniences. The page works without any of this: filters are links and a
// GET form, the bulk bar is a POST form, and a reload brings the board up to date.
//
//   j / k      move the cursor          ↵    open the issue under it
//   x          tick it                  r/i  resolve / ignore it
//   Esc        clear cursor and ticks
//
// [data-auto-refresh="ms"] reloads the page on that interval — but never while someone is
// mid-way through ticking rows, typing, or looking at another tab.
(function () {
    var form = document.querySelector("[data-bulk-form]");
    var rows = function () {
        return Array.prototype.slice.call(document.querySelectorAll("[data-issue-row]"));
    };
    var cursor = -1;

    function move(next) {
        var list = rows();
        if (!list.length) return;
        cursor = Math.max(0, Math.min(list.length - 1, next));
        list.forEach(function (row, i) {
            if (i === cursor) row.setAttribute("data-cursor", "");
            else row.removeAttribute("data-cursor");
        });
        list[cursor].scrollIntoView({ block: "nearest" });
    }

    function current() {
        return rows()[cursor] || null;
    }

    function boxes() {
        return Array.prototype.slice.call(document.querySelectorAll("input[name=ids]"));
    }

    function count() {
        var label = document.querySelector("[data-selected-count]");
        if (!label) return;
        var n = boxes().filter(function (b) { return b.checked; }).length;
        label.textContent = n + " selected";
    }

    // Acts on the row under the cursor alone, whatever else is ticked.
    function act(action) {
        var row = current();
        var box = row && row.querySelector("input[name=ids]");
        if (!form || !box) return;
        boxes().forEach(function (b) { b.checked = b === box; });
        var button = form.querySelector('button[name=action][value="' + action + '"]');
        if (button) form.requestSubmit(button);
    }

    document.addEventListener("change", function (e) {
        if (e.target.name === "ids") count();
        // A dropdown filter applies as soon as it is picked.
        if (e.target.tagName === "SELECT" && e.target.closest("[data-filter-form]")) {
            e.target.form.requestSubmit();
        }
    });
    if (form) form.addEventListener("reset", function () { setTimeout(count, 0); });

    document.addEventListener("keydown", function (e) {
        var t = e.target;
        if (t && t.closest && t.closest("input, textarea, select, button, a, [contenteditable]")) return;
        if (e.metaKey || e.ctrlKey || e.altKey) return;
        var row = current();
        switch (e.key) {
            case "j": move(cursor + 1); break;
            case "k": move(cursor < 0 ? 0 : cursor - 1); break;
            case "Enter":
                if (!row) return;
                window.location.href = row.dataset.href;
                break;
            case "x": {
                var box = row && row.querySelector("input[name=ids]");
                if (!box) return;
                box.checked = !box.checked;
                count();
                break;
            }
            case "r": act("resolve"); break;
            case "i": act("ignore"); break;
            case "Escape":
                cursor = -1;
                rows().forEach(function (r) { r.removeAttribute("data-cursor"); });
                boxes().forEach(function (b) { b.checked = false; });
                count();
                break;
            default: return;
        }
        e.preventDefault();
    });

    var refresh = document.querySelector("[data-auto-refresh]");
    if (refresh) {
        setInterval(function () {
            var busy = document.hidden
                || document.querySelector("#dashboard-drawer:checked, dialog[open]")
                || boxes().some(function (b) { return b.checked; })
                || (document.activeElement && document.activeElement.matches("input, textarea, select"));
            if (!busy) window.location.reload();
        }, Number(refresh.dataset.autoRefresh) || 30000);
    }
})();
