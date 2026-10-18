// Page conveniences that need a browser: toast dismissal and copy buttons.
//
//   [data-toast="ms"]   dismissed on click, and after that many milliseconds
//   [data-copy="text"]  copies its value to the clipboard, then says so in place
(function () {
    function dismiss(toast) {
        toast.classList.remove("animate-toast-in");
        toast.classList.add("animate-toast-out");
        setTimeout(function () { toast.remove(); }, 250);
    }

    document.querySelectorAll("[data-toast]").forEach(function (toast) {
        setTimeout(function () { dismiss(toast); }, Number(toast.dataset.toast) || 4000);
    });

    document.addEventListener("click", function (e) {
        var toast = e.target.closest("[data-toast]");
        if (toast) {
            dismiss(toast);
            return;
        }
        var copy = e.target.closest("[data-copy]");
        if (!copy || !navigator.clipboard) return;
        e.preventDefault();
        navigator.clipboard.writeText(copy.dataset.copy).then(function () {
            var label = copy.querySelector("[data-copy-label]");
            if (!label) return;
            var was = label.textContent;
            label.textContent = "Copied";
            setTimeout(function () { label.textContent = was; }, 1500);
        });
    });
})();
